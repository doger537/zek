//! HTTPS/WSS Room server. Native clients only; no arbitrary code execution.
pub mod ai;
mod bridge;
pub mod identity;
mod limits;
use axum::{
    extract::{
        ws::{Message, WebSocket},
        ConnectInfo, DefaultBodyLimit, Path, Query, State, WebSocketUpgrade,
    },
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use futures_util::SinkExt;
use las_application::rooms::RoomError;
use las_domain::{Counter, DomainError};
use las_protocol::{
    ApiError, ClientFrame, CommandRequest, Presence, RedeemRequest, ServerFrame, MAX_FRAME,
};
use las_storage::SqliteRoomRepository;
use serde::Deserialize;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

#[derive(Clone)]
struct App {
    store: SqliteRoomRepository,
    ai: ai::Broker,
    rates: Arc<Mutex<HashMap<IpAddr, (Instant, u32)>>>,
    sockets: Arc<Semaphore>,
    requests: Arc<Semaphore>,
    presence: Arc<Mutex<HashMap<Uuid, PresenceLease>>>,
    stop: tokio::sync::watch::Receiver<bool>,
}
struct PresenceLease {
    room_id: Uuid,
    member_id: Uuid,
    last_ack: Instant,
}
pub struct HostHandle {
    pub address: SocketAddr,
    pub certificate: String,
    shutdown: axum_server::Handle,
    stop: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}
impl HostHandle {
    pub fn running(&self) -> bool {
        !self.task.is_finished()
    }
    pub async fn stop(self) {
        let _ = self.stop.send(true);
        self.shutdown
            .graceful_shutdown(Some(Duration::from_secs(2)));
        let _ = self.task.await;
    }
}
impl App {
    fn presence(&self, room_id: Uuid) -> Vec<Presence> {
        let Ok(mut map) = self.presence.lock() else {
            return vec![];
        };
        let mut counts = HashMap::<Uuid, u32>::new();
        map.retain(|_, lease| lease.last_ack.elapsed() < Duration::from_secs(20));
        for lease in map.values() {
            if lease.room_id == room_id {
                *counts.entry(lease.member_id).or_default() += 1;
            }
        }
        let mut result: Vec<_> = counts
            .into_iter()
            .map(|(member_id, connections)| Presence {
                member_id,
                connections,
            })
            .collect();
        result.sort_by_key(|p| p.member_id);
        result
    }
}

pub async fn start(
    store: SqliteRoomRepository,
    address: SocketAddr,
    identity: identity::Identity,
) -> Result<HostHandle, &'static str> {
    start_with_pool(store, address, identity, ai::Broker::default()).await
}

pub async fn start_with_pool(
    store: SqliteRoomRepository,
    address: SocketAddr,
    identity: identity::Identity,
    pool: ai::Broker,
) -> Result<HostHandle, &'static str> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let config = axum_server::tls_rustls::RustlsConfig::from_pem(
        identity.certificate.as_bytes().to_vec(),
        identity.private_key.as_bytes().to_vec(),
    )
    .await
    .map_err(|_| "TLS_CONFIG_FAILED")?;
    let listener = std::net::TcpListener::bind(address).map_err(|_| "BIND_FAILED")?;
    listener.set_nonblocking(true).map_err(|_| "BIND_FAILED")?;
    let address = listener.local_addr().map_err(|_| "BIND_FAILED")?;
    let (stop, receiver) = tokio::sync::watch::channel(false);
    let app = App {
        store,
        ai: pool,
        rates: Arc::default(),
        sockets: Arc::new(Semaphore::new(64)),
        requests: Arc::new(Semaphore::new(64)),
        presence: Arc::default(),
        stop: receiver,
    };
    let router = Router::new()
        .route(
            "/health/live",
            get(|| async { Json(serde_json::json!({"status":"alive"})) }),
        )
        .route("/api/v1/invitations/redeem", post(redeem))
        .route("/api/v1/sessions/refresh", post(refresh))
        .route("/api/v1/sessions/current", delete(logout))
        .route("/api/v1/rooms/{room_id}/snapshot", get(snapshot))
        .route("/api/v1/rooms/{room_id}/workspace", get(workspace))
        .route("/api/v1/rooms/{room_id}/commands", post(command))
        .route("/api/v1/rooms/{room_id}/ai", post(ai::dispatch))
        .route("/api/v1/rooms/{room_id}/events", get(events))
        .route("/api/v1/rooms/{room_id}/lasp", get(bridge::upgrade))
        .route(
            "/api/v1/rooms/{room_id}/lasp/artifacts",
            post(bridge::upload),
        )
        .route(
            "/api/v1/rooms/{room_id}/lasp/submissions/{task_id}",
            get(bridge::submissions),
        )
        .layer(DefaultBodyLimit::max(MAX_FRAME))
        .route(
            "/api/v1/rooms/{room_id}/workspace/files",
            post(upload_file).layer(DefaultBodyLimit::max(
                las_domain::workspace::MAX_FILE_BASE64 + 2048,
            )),
        )
        .route(
            "/api/v1/rooms/{room_id}/workspace/files/{item_id}",
            get(download_file),
        )
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app);
    let shutdown = axum_server::Handle::new();
    let acceptor = axum_server::tls_rustls::RustlsAcceptor::new(config)
        .handshake_timeout(Duration::from_secs(5));
    let server = axum_server::from_tcp(listener)
        .acceptor(limits::LimitedAcceptor::new(acceptor, 128))
        .handle(shutdown.clone());
    let task =
        tokio::spawn(server.serve(router.into_make_service_with_connect_info::<SocketAddr>()));
    Ok(HostHandle {
        address,
        certificate: identity.certificate,
        shutdown,
        stop,
        task,
    })
}

fn error(status: StatusCode, code: &str) -> Response {
    (status, Json(ApiError { code: code.into() })).into_response()
}
fn room_error(reason: RoomError) -> Response {
    match reason {
        RoomError::Domain(DomainError::Forbidden) => error(StatusCode::FORBIDDEN, "FORBIDDEN"),
        RoomError::Domain(DomainError::NotFound) => error(StatusCode::NOT_FOUND, "NOT_FOUND"),
        RoomError::Domain(DomainError::VersionConflict) => {
            error(StatusCode::CONFLICT, "VERSION_CONFLICT")
        }
        RoomError::Domain(DomainError::IdempotencyConflict) => {
            error(StatusCode::CONFLICT, "IDEMPOTENCY_CONFLICT")
        }
        RoomError::Domain(DomainError::InvalidInput(_)) => {
            error(StatusCode::BAD_REQUEST, "INVALID_INPUT")
        }
        RoomError::Storage => error(StatusCode::SERVICE_UNAVAILABLE, "STORAGE"),
    }
}
fn bearer(headers: &HeaderMap) -> Result<&str, Response> {
    let value = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| v.len() == 64)
        .ok_or_else(|| error(StatusCode::UNAUTHORIZED, "UNAUTHENTICATED"))?;
    Ok(value)
}
async fn guard(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let Ok(_permit) = app.requests.clone().try_acquire_owned() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "BUSY");
    };
    if request.headers().contains_key("origin") {
        return error(StatusCode::FORBIDDEN, "NATIVE_CLIENT_REQUIRED");
    }
    let allowed = {
        let Ok(mut rates) = app.rates.lock() else {
            return error(StatusCode::SERVICE_UNAVAILABLE, "BUSY");
        };
        rates.retain(|_, (started, _)| started.elapsed() < Duration::from_secs(60));
        if rates.len() >= 4096 && !rates.contains_key(&peer.ip()) {
            false
        } else {
            let entry = rates.entry(peer.ip()).or_insert((Instant::now(), 0));
            entry.1 += 1;
            entry.1 <= 240
        }
    };
    if !allowed {
        return error(StatusCode::TOO_MANY_REQUESTS, "RATE_LIMITED");
    }
    let mut response = match tokio::time::timeout(Duration::from_secs(20), next.run(request)).await
    {
        Ok(response) => response,
        Err(_) => error(StatusCode::REQUEST_TIMEOUT, "TIMEOUT"),
    };
    if matches!(
        response.status(),
        StatusCode::BAD_REQUEST
            | StatusCode::UNPROCESSABLE_ENTITY
            | StatusCode::PAYLOAD_TOO_LARGE
            | StatusCode::UNSUPPORTED_MEDIA_TYPE
    ) {
        response = error(response.status(), "INVALID_REQUEST");
    }
    response
        .headers_mut()
        .insert("cache-control", "no-store".parse().expect("static header"));
    response
}
async fn redeem(State(app): State<App>, Json(input): Json<RedeemRequest>) -> Response {
    match app
        .store
        .redeem(&input.invitation, &input.display_name)
        .await
    {
        Ok(grant) => Json(grant).into_response(),
        Err(reason) => room_error(reason),
    }
}
async fn refresh(State(app): State<App>, headers: HeaderMap) -> Response {
    let credential = match bearer(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    match app.store.refresh_session(credential).await {
        Ok(grant) => Json(grant).into_response(),
        Err(reason) => room_error(reason),
    }
}
async fn logout(State(app): State<App>, headers: HeaderMap) -> Response {
    let credential = match bearer(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    match app.store.logout(credential).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(reason) => room_error(reason),
    }
}
async fn snapshot(
    State(app): State<App>,
    Path(room_id): Path<Uuid>,
    headers: HeaderMap,
) -> Response {
    let credential = match bearer(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    match app.store.session_snapshot(room_id, credential).await {
        Ok(value) => Json(value).into_response(),
        Err(reason) => room_error(reason),
    }
}
async fn workspace(
    State(app): State<App>,
    Path(room_id): Path<Uuid>,
    headers: HeaderMap,
) -> Response {
    let credential = match bearer(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    match app.store.session_workspace(room_id, credential).await {
        Ok(value) => Json(value).into_response(),
        Err(reason) => room_error(reason),
    }
}

async fn upload_file(
    State(app): State<App>,
    Path(room): Path<Uuid>,
    headers: HeaderMap,
    Json(upload): Json<las_domain::workspace::AttachmentUpload>,
) -> Response {
    let credential = match bearer(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let (id, command) = upload.into_command();
    match app
        .store
        .session_execute(room, credential, id, command)
        .await
    {
        Ok(receipt) => Json(receipt).into_response(),
        Err(reason) => room_error(reason),
    }
}

async fn download_file(
    State(app): State<App>,
    Path((room, item)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Response {
    let credential = match bearer(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    match app.store.session_attachment(room, credential, item).await {
        Ok(content) => Json(content).into_response(),
        Err(reason) => room_error(reason),
    }
}

async fn command(
    State(app): State<App>,
    Path(room_id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<CommandRequest>,
) -> Response {
    let credential = match bearer(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    match app
        .store
        .session_execute(room_id, credential, input.command_id, input.command)
        .await
    {
        Ok(value) => Json(value).into_response(),
        Err(reason) => room_error(reason),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    after: Counter,
}
async fn events(
    State(app): State<App>,
    Path(room_id): Path<Uuid>,
    Query(cursor): Query<Cursor>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let credential = match bearer(&headers) {
        Ok(value) => value.to_owned(),
        Err(response) => return response,
    };
    let session = match app.store.authenticate(&credential).await {
        Ok(value) if value.principal.room_id == room_id => value,
        Ok(_) => return error(StatusCode::FORBIDDEN, "FORBIDDEN"),
        Err(reason) => return room_error(reason),
    };
    let permit = match app.sockets.clone().try_acquire_owned() {
        Ok(value) => value,
        Err(_) => return error(StatusCode::TOO_MANY_REQUESTS, "CONNECTION_LIMIT"),
    };
    upgrade
        .max_message_size(MAX_FRAME)
        .max_frame_size(MAX_FRAME)
        .on_upgrade(move |socket| {
            stream(
                socket,
                app,
                room_id,
                session.principal.member_id,
                credential,
                cursor.after,
                permit,
            )
        })
        .into_response()
}
async fn send(socket: &mut WebSocket, frame: ServerFrame) -> bool {
    let Ok(text) = serde_json::to_string(&frame) else {
        return false;
    };
    if text.len() > MAX_FRAME {
        return false;
    }
    matches!(
        tokio::time::timeout(
            Duration::from_secs(5),
            socket.send(Message::Text(text.into()))
        )
        .await,
        Ok(Ok(()))
    )
}
async fn stream(
    mut socket: WebSocket,
    mut app: App,
    room_id: Uuid,
    member_id: Uuid,
    credential: String,
    mut cursor: Counter,
    _permit: OwnedSemaphorePermit,
) {
    let connection_id = Uuid::new_v4();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut heartbeat = Instant::now() - Duration::from_secs(5);
    let mut ack_at = Instant::now();
    let mut acked = cursor;
    loop {
        tokio::select! {
            _ = app.stop.changed() => break,
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(ClientFrame::Ack {sequence}) = serde_json::from_str::<ClientFrame>(&text) else {break;};
                        // Snapshot may advance beyond last sent event; verify against journal.
                        let Ok((current,_)) = app.store.session_events(room_id,&credential,Counter::ZERO).await else {break;};
                        if sequence < acked || sequence > current {break;}
                        acked=sequence; ack_at=Instant::now();
                        if let Ok(mut map)=app.presence.lock(){map.insert(connection_id,PresenceLease{room_id,member_id,last_ack:Instant::now()});}
                    }
                    Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {},
                    _ => break,
                }
            }
            _ = tick.tick() => {
                if ack_at.elapsed()>Duration::from_secs(20){break;}
                match app.store.session_events(room_id,&credential,cursor).await {
                    Ok((current,events)) => {
                        for event in events {
                            cursor=event.sequence;
                            if !send(&mut socket,ServerFrame::Event {event}).await {return cleanup(&app,connection_id);}
                        }
                        if heartbeat.elapsed()>=Duration::from_secs(5) {
                            if !send(&mut socket,ServerFrame::Heartbeat {sequence:current,presence:app.presence(room_id)}).await {break;}
                            heartbeat=Instant::now();
                        }
                    }
                    Err(RoomError::Domain(DomainError::VersionConflict))=>{send(&mut socket,ServerFrame::ResyncRequired).await;break;}
                    Err(_)=>{send(&mut socket,ServerFrame::AccessRevoked).await;break;}
                }
            }
        }
    }
    cleanup(&app, connection_id);
    let _ = socket.close().await;
}
fn cleanup(app: &App, id: Uuid) {
    if let Ok(mut map) = app.presence.lock() {
        map.remove(&id);
    }
}
