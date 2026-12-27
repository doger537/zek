use std::time::{Duration, Instant};

use axum::{
    extract::{
        ws::{Message, WebSocket},
        Path, State, WebSocketUpgrade,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use las_protocol::{
    lasp::{self, Frame, Kind, Operation, PatchUpload},
    MAX_FRAME,
};
use serde_json::json;
use uuid::Uuid;

use crate::{bearer, error, App};

fn failure(code: &'static str) -> Response {
    let status = match code {
        "UNAUTHENTICATED" => StatusCode::UNAUTHORIZED,
        "FORBIDDEN" => StatusCode::FORBIDDEN,
        "NOT_FOUND" => StatusCode::NOT_FOUND,
        "INTERNAL" => StatusCode::INTERNAL_SERVER_ERROR,
        "CONFLICT" | "LEASE_EXPIRED" | "STALE_ATTEMPT" => StatusCode::CONFLICT,
        _ => StatusCode::BAD_REQUEST,
    };
    error(status, code)
}

pub(crate) async fn upgrade(
    State(app): State<App>,
    Path(room): Path<Uuid>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let credential = match bearer(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let device = match app.store.lasp_identity(room, credential).await {
        Ok(value) => value,
        Err(code) => return failure(code),
    };
    let Ok(permit) = app.sockets.clone().try_acquire_owned() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "RATE_LIMITED");
    };
    let credential = credential.to_owned();
    ws.max_frame_size(MAX_FRAME)
        .max_message_size(MAX_FRAME)
        .on_upgrade(move |socket| async move {
            let _permit = permit;
            serve(socket, app, credential, room, device).await;
        })
}

async fn serve(mut socket: WebSocket, app: App, credential: String, room: Uuid, device: Uuid) {
    let mut stop = app.stop.clone();
    let mut session = None;
    let mut last = Instant::now();
    let mut window = last;
    let mut requests = 0_u32;
    let mut after = las_domain::Counter::ZERO;
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let idle = Duration::from_secs(if session.is_some() { 20 } else { 6 });
        let remaining = idle.saturating_sub(last.elapsed());
        let message = tokio::select! {
            _ = stop.changed() => break,
            _ = ticker.tick(), if session.is_some() => {
                if last.elapsed() >= Duration::from_secs(20) { break; }
                let Some(session) = session else { break; };
                match app.store.lasp_events(room, &credential, session, after).await {
                    Ok(events) => {
                        for event in events {
                            if !send(&mut socket, &event).await { return; }
                            if let Some(sequence) = event.event_sequence { after = sequence; }
                        }
                    }
                    Err(code) => {
                        if !matches!(code, "RESYNC_REQUIRED" | "UNAUTHENTICATED" | "FORBIDDEN") { break; }
                        let operation = if code == "RESYNC_REQUIRED" { Operation::ResyncRequired } else { Operation::SessionRevoked };
                        let Ok(sequence) = after.next() else { break; };
                        let event = Frame::event(room, device, session, Uuid::new_v4(), sequence, operation, json!({"reason":"Event stream requires a new authenticated connection"}));
                        send(&mut socket, &event).await;
                        break;
                    }
                }
                continue;
            },
            value = tokio::time::timeout(remaining, socket.recv()) => value,
        };
        let Ok(Some(Ok(message))) = message else {
            break;
        };
        if window.elapsed() >= Duration::from_secs(60) {
            window = Instant::now();
            requests = 0;
        }
        requests += 1;
        if requests > 90 {
            break;
        }
        let text = match message {
            Message::Text(text) => text,
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => break,
        };
        let Ok(request) = Frame::decode(&text, Kind::Request) else {
            break;
        };
        if request.room_id != room || request.agent_id != device || request.session_id != session {
            break;
        }
        let response = if session.is_none() {
            if request.operation != Operation::Connect {
                break;
            }
            if !request.payload["supported_versions"]
                .as_array()
                .is_some_and(|versions| versions.iter().any(|v| v == "0.1"))
            {
                request.response(None, lasp::rejected("UNSUPPORTED_VERSION"))
            } else {
                match app.store.lasp_connect(&credential, &request).await {
                    Ok(connected) => {
                        session = Some(connected.session);
                        after = connected.after;
                        request.response(session, json!({"status":"accepted","negotiated_version":"0.1","heartbeat_interval_seconds":lasp::HEARTBEAT_SECONDS,"max_frame_bytes":MAX_FRAME,"resume_status":connected.resume_status}))
                    }
                    Err(code) => request.response(None, lasp::rejected(code)),
                }
            }
        } else {
            let payload = match tokio::time::timeout(
                Duration::from_secs(8),
                app.store.lasp_request(&credential, &request),
            )
            .await
            {
                Ok(Ok(value)) => value,
                Ok(Err(code)) => lasp::rejected(code),
                Err(_) => break,
            };
            request.response(session, payload)
        };
        let disconnected = session.is_none()
            || matches!(
                response.payload["error"]["code"].as_str(),
                Some("UNAUTHENTICATED")
            );
        let Ok(encoded) = serde_json::to_string(&response) else {
            break;
        };
        if encoded.len() > MAX_FRAME
            || !matches!(
                tokio::time::timeout(
                    Duration::from_secs(5),
                    socket.send(Message::Text(encoded.into()))
                )
                .await,
                Ok(Ok(()))
            )
        {
            break;
        }
        if disconnected {
            break;
        }
        last = Instant::now();
    }
}

async fn send(socket: &mut WebSocket, frame: &Frame) -> bool {
    let Ok(text) = serde_json::to_string(frame) else {
        return false;
    };
    text.len() <= MAX_FRAME
        && matches!(
            tokio::time::timeout(
                Duration::from_secs(5),
                socket.send(Message::Text(text.into()))
            )
            .await,
            Ok(Ok(()))
        )
}

pub(crate) async fn upload(
    State(app): State<App>,
    Path(room): Path<Uuid>,
    headers: HeaderMap,
    Json(upload): Json<PatchUpload>,
) -> Response {
    let credential = match bearer(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    match app.store.lasp_upload_patch(room, credential, upload).await {
        Ok(id) => Json(id).into_response(),
        Err(code) => failure(code),
    }
}

pub(crate) async fn submissions(
    State(app): State<App>,
    Path((room, task)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Response {
    let credential = match bearer(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    match app
        .store
        .lasp_session_submissions(room, credential, task)
        .await
    {
        Ok(value) => Json(value).into_response(),
        Err(code) => failure(code),
    }
}
