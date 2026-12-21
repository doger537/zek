use crate::rooms::LocalStore;
use futures_util::{SinkExt, StreamExt};
use las_application::rooms::RoomRepository;
use las_client::{ConnectionRecord, RoomClient};
use las_domain::{Counter, Receipt, Role, Snapshot};
use las_protocol::{ClientFrame, CommandRequest, Invitation, Presence, ServerFrame};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::sync::{Mutex, OnceCell, RwLock};
use uuid::Uuid;

#[derive(Clone, Serialize)]
pub struct HostView {
    pub running: bool,
    pub address: String,
    pub endpoint: String,
    pub certificate: String,
}
#[derive(Clone, Serialize)]
pub struct ConnectionView {
    pub id: Uuid,
    pub endpoint: String,
    pub room_id: Uuid,
    pub member_id: Uuid,
    pub expires_at: i64,
    pub status: String,
    pub error: Option<String>,
    pub snapshot: Option<Snapshot>,
    pub presence: Vec<Presence>,
}
struct LiveConnection {
    client: RoomClient,
    view: Arc<RwLock<ConnectionView>>,
    stop: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}
#[derive(Default)]
struct NetworkData {
    host: Option<las_host::HostHandle>,
    host_view: Option<HostView>,
    connections: HashMap<Uuid, LiveConnection>,
}
pub struct NetworkService {
    pub(crate) ai_pool: las_host::ai::Broker,
    directory: PathBuf,
    data: Mutex<NetworkData>,
    initialized: OnceCell<()>,
}
impl NetworkService {
    pub(crate) fn directory(&self) -> &std::path::Path {
        &self.directory
    }

    pub fn new(directory: PathBuf) -> Self {
        Self {
            ai_pool: las_host::ai::Broker::default(),
            directory,
            data: Mutex::default(),
            initialized: OnceCell::new(),
        }
    }
    pub(crate) async fn client(&self, id: Uuid) -> Result<RoomClient, &'static str> {
        self.initialize()
            .await
            .map_err(|_| "CONNECTION_NOT_FOUND")?;
        self.data
            .lock()
            .await
            .connections
            .get(&id)
            .map(|connection| connection.client.clone())
            .ok_or("CONNECTION_NOT_FOUND")
    }
    async fn initialize(&self) -> Result<(), String> {
        self.initialized
            .get_or_try_init(|| async {
                let path = self.directory.join("connections.json");
                if path.exists() {
                    let records: Vec<ConnectionRecord> = serde_json::from_slice(
                        &std::fs::read(path).map_err(|_| "CONNECTIONS_READ_FAILED")?,
                    )
                    .map_err(|_| "CONNECTIONS_INVALID")?;
                    if records.len() > 16 {
                        return Err("CONNECTION_LIMIT".to_string());
                    }
                    let mut clients = Vec::new();
                    for record in records {
                        let client = RoomClient::restore(record).await.map_err(str::to_owned)?;
                        clients.push(client);
                    }
                    let mut data = self.data.lock().await;
                    for client in clients {
                        data.connections.insert(client.record.id, launch(client));
                    }
                }
                Ok(())
            })
            .await
            .map(|_| ())
    }
    fn save(&self, data: &NetworkData) -> Result<(), String> {
        let records: Vec<_> = data
            .connections
            .values()
            .map(|live| &live.client.record)
            .collect();
        let bytes = serde_json::to_vec_pretty(&records).map_err(|_| "CONNECTIONS_SAVE_FAILED")?;
        let temporary = self.directory.join("connections.json.new");
        std::fs::write(&temporary, bytes).map_err(|_| "CONNECTIONS_SAVE_FAILED")?;
        std::fs::rename(temporary, self.directory.join("connections.json"))
            .map_err(|_| "CONNECTIONS_SAVE_FAILED".to_string())
    }
}
fn launch(client: RoomClient) -> LiveConnection {
    let record = &client.record;
    let view = Arc::new(RwLock::new(ConnectionView {
        id: record.id,
        endpoint: record.endpoint.clone(),
        room_id: record.room_id,
        member_id: record.member_id,
        expires_at: record.expires_at,
        status: "connecting".into(),
        error: None,
        snapshot: None,
        presence: vec![],
    }));
    let (stop, receiver) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(synchronize(client.clone(), view.clone(), receiver));
    LiveConnection {
        client,
        view,
        stop,
        task,
    }
}
async fn synchronize(
    client: RoomClient,
    view: Arc<RwLock<ConnectionView>>,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    let mut delay = 1u64;
    loop {
        if *stop.borrow() {
            break;
        }
        {
            let mut state = view.write().await;
            state.status = "connecting".into();
            state.presence.clear();
        }
        let run = sync_once(&client, &view);
        let result = tokio::select! {_ = stop.changed()=>break,result=run=>result};
        {
            let mut state = view.write().await;
            state.status = if result == Err("ACCESS_DENIED") {
                state.snapshot = None;
                "access_denied"
            } else {
                "reconnecting"
            }
            .into();
            state.error = result.err().map(str::to_owned);
            state.presence.clear();
        }
        if result == Err("ACCESS_DENIED") {
            break;
        }
        tokio::select! {_ = stop.changed()=>break,_=tokio::time::sleep(Duration::from_secs(delay))=>{}}
        delay = (delay * 2).min(15);
    }
}
async fn sync_once(
    client: &RoomClient,
    view: &Arc<RwLock<ConnectionView>>,
) -> Result<(), &'static str> {
    let snapshot = client.snapshot().await?;
    let mut sequence = snapshot.sequence;
    let mut socket = client.subscribe(sequence).await?;
    {
        let mut state = view.write().await;
        state.snapshot = Some(snapshot);
        state.status = "online".into();
        state.error = None;
    }
    let mut heartbeat = tokio::time::interval(Duration::from_secs(5));
    let mut last_received = std::time::Instant::now();
    loop {
        tokio::select! {
            _=heartbeat.tick()=>{
                if last_received.elapsed()>Duration::from_secs(15){return Err("NETWORK_TIMEOUT");}
                socket.send(serde_frame(sequence)?).await.map_err(|_|"NETWORK_ERROR")?;
            }
            message=tokio::time::timeout(Duration::from_secs(15),socket.next())=>{
                let message=message.map_err(|_|"NETWORK_TIMEOUT")?.ok_or("DISCONNECTED")?.map_err(|_|"NETWORK_ERROR")?;
                last_received=std::time::Instant::now();
                if message.is_ping()||message.is_pong(){continue;}
                if message.is_close(){return Err("DISCONNECTED");}
                let frame:ServerFrame=serde_json::from_str(message.to_text().map_err(|_|"INVALID_RESPONSE")?).map_err(|_|"INVALID_RESPONSE")?;
                let current=match frame {
                    ServerFrame::AccessRevoked=>return Err("ACCESS_DENIED"),
                    ServerFrame::ResyncRequired=>return Err("RESYNC_REQUIRED"),
                    ServerFrame::Heartbeat{sequence,presence}=>{view.write().await.presence=presence;sequence},
                    ServerFrame::Event{event}=>event.sequence,
                };
                if current>sequence {
                    let snapshot=client.snapshot().await?;
                    sequence=snapshot.sequence;
                    view.write().await.snapshot=Some(snapshot);
                }
                socket.send(serde_frame(sequence)?).await.map_err(|_|"NETWORK_ERROR")?;
            }
        }
    }
}

#[tauri::command]
pub async fn remote_workspace(
    service: tauri::State<'_, NetworkService>,
    connection_id: Uuid,
) -> Result<las_domain::workspace::Workspace, String> {
    service.initialize().await?;
    let client = service
        .data
        .lock()
        .await
        .connections
        .get(&connection_id)
        .ok_or("CONNECTION_NOT_FOUND")?
        .client
        .clone();
    client.workspace().await.map_err(str::to_owned)
}

#[tauri::command]
pub async fn remote_import_file(
    service: tauri::State<'_, NetworkService>,
    connection_id: Uuid,
    upload: las_domain::workspace::AttachmentUpload,
) -> Result<Receipt, String> {
    service
        .client(connection_id)
        .await?
        .import_file(&upload)
        .await
        .map_err(str::to_owned)
}

#[tauri::command]
pub async fn remote_attachment(
    service: tauri::State<'_, NetworkService>,
    connection_id: Uuid,
    item_id: Uuid,
) -> Result<las_domain::workspace::AttachmentContent, String> {
    service
        .client(connection_id)
        .await?
        .attachment(item_id)
        .await
        .map_err(str::to_owned)
}
fn serde_frame(sequence: Counter) -> Result<tokio_tungstenite::tungstenite::Message, &'static str> {
    serde_json::to_string(&ClientFrame::Ack { sequence })
        .map(|text| tokio_tungstenite::tungstenite::Message::Text(text.into()))
        .map_err(|_| "INVALID_RESPONSE")
}

#[derive(Serialize)]
pub struct NetworkView {
    pub host: Option<HostView>,
    pub connections: Vec<ConnectionView>,
}
#[tauri::command]
pub async fn network_state(
    service: tauri::State<'_, NetworkService>,
) -> Result<NetworkView, String> {
    service.initialize().await?;
    let data = service.data.lock().await;
    let mut host = data.host_view.clone();
    if let Some(view) = &mut host {
        view.running = data.host.as_ref().is_some_and(|host| host.running());
    }
    let mut connections = Vec::new();
    for live in data.connections.values() {
        connections.push(live.view.read().await.clone());
    }
    connections.sort_by_key(|view| view.id);
    Ok(NetworkView { host, connections })
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostInput {
    pub bind_ip: IpAddr,
    pub port: u16,
    pub advertised_host: String,
    pub allow_lan: bool,
    pub rotate_certificate: bool,
}
#[tauri::command]
pub async fn start_host(
    service: tauri::State<'_, NetworkService>,
    store: tauri::State<'_, LocalStore>,
    input: HostInput,
) -> Result<HostView, String> {
    if !input.bind_ip.is_loopback() && !input.allow_lan {
        return Err("LAN_CONFIRMATION_REQUIRED".into());
    }
    if input.advertised_host.is_empty()
        || input.advertised_host.len() > 253
        || input
            .advertised_host
            .chars()
            .any(|c| !c.is_ascii_alphanumeric() && !".-:".contains(c))
    {
        return Err("INVALID_HOSTNAME".into());
    }
    let mut data = service.data.lock().await;
    if data.host.is_some() {
        return Err("HOST_ALREADY_RUNNING".into());
    }
    let directory = service.directory.clone();
    let names = vec![input.advertised_host.clone()];
    let identity = tokio::task::spawn_blocking(move || {
        if input.rotate_certificate {
            las_host::identity::rotate(&directory, names)
        } else {
            las_host::identity::load_or_create(&directory, names)
        }
    })
    .await
    .map_err(|_| "TLS_CONFIG_FAILED")?
    .map_err(str::to_owned)?;
    let repository = store.get().await.map_err(|_| "STORAGE")?.clone();
    let host = las_host::start_with_pool(
        repository,
        SocketAddr::new(input.bind_ip, input.port),
        identity,
        service.ai_pool.clone(),
    )
    .await
    .map_err(str::to_owned)?;
    let advertised = if input.advertised_host.contains(':') {
        format!("[{}]", input.advertised_host)
    } else {
        input.advertised_host
    };
    let view = HostView {
        running: true,
        address: host.address.to_string(),
        endpoint: format!("https://{advertised}:{}", host.address.port()),
        certificate: host.certificate.clone(),
    };
    data.host = Some(host);
    data.host_view = Some(view.clone());
    Ok(view)
}
#[tauri::command]
pub async fn stop_host(service: tauri::State<'_, NetworkService>) -> Result<(), String> {
    let mut data = service.data.lock().await;
    if let Some(host) = data.host.take() {
        host.stop().await;
    }
    data.host_view = None;
    Ok(())
}
#[tauri::command]
pub async fn create_invitation(
    store: tauri::State<'_, LocalStore>,
    room_id: Uuid,
    role: Role,
) -> Result<Invitation, String> {
    let repository = store.get().await.map_err(|_| "STORAGE")?;
    let owner = repository
        .local_principal(room_id)
        .await
        .map_err(|_| "FORBIDDEN")?;
    repository
        .create_invitation(owner, role)
        .await
        .map_err(|_| "INVITATION_FAILED".into())
}
#[tauri::command]
pub async fn revoke_invitations(
    store: tauri::State<'_, LocalStore>,
    room_id: Uuid,
) -> Result<(), String> {
    let repository = store.get().await.map_err(|_| "STORAGE")?;
    let owner = repository
        .local_principal(room_id)
        .await
        .map_err(|_| "FORBIDDEN")?;
    repository
        .revoke_invitations(owner)
        .await
        .map_err(|_| "INVITATION_FAILED".into())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinInput {
    endpoint: String,
    certificate: String,
    invitation: String,
    display_name: String,
    trust_confirmed: bool,
}
#[tauri::command]
pub async fn join_remote(
    service: tauri::State<'_, NetworkService>,
    input: JoinInput,
) -> Result<Uuid, String> {
    if !input.trust_confirmed {
        return Err("CERTIFICATE_TRUST_REQUIRED".into());
    }
    service.initialize().await?;
    let mut data = service.data.lock().await;
    if data.connections.len() >= 16 {
        return Err("CONNECTION_LIMIT".into());
    }
    let client = RoomClient::join(
        input.endpoint,
        input.certificate,
        input.invitation,
        input.display_name,
    )
    .await
    .map_err(str::to_owned)?;
    if let Err(error) = client.save_credential().await {
        let _ = client.logout().await;
        return Err(error.into());
    }
    let id = client.record.id;
    data.connections.insert(id, launch(client));
    if let Err(error) = service.save(&data) {
        if let Some(live) = data.connections.remove(&id) {
            let _ = live.stop.send(true);
            live.task.abort();
            let _ = live.client.logout().await;
            let _ = live.client.forget().await;
        }
        return Err(error);
    }
    Ok(id)
}
#[tauri::command]
pub async fn remote_command(
    service: tauri::State<'_, NetworkService>,
    connection_id: Uuid,
    input: CommandRequest,
) -> Result<Receipt, String> {
    let data = service.data.lock().await;
    let live = data
        .connections
        .get(&connection_id)
        .ok_or("CONNECTION_NOT_FOUND")?;
    live.client.execute(&input).await.map_err(str::to_owned)
}
#[tauri::command]
pub async fn leave_remote(
    service: tauri::State<'_, NetworkService>,
    connection_id: Uuid,
) -> Result<(), String> {
    let mut data = service.data.lock().await;
    let live = data
        .connections
        .get(&connection_id)
        .ok_or("CONNECTION_NOT_FOUND")?;
    match live.client.logout().await {
        Ok(()) | Err("ACCESS_DENIED") => {}
        Err(reason) => return Err(reason.into()),
    }
    live.client.forget().await.map_err(str::to_owned)?;
    if let Some(live) = data.connections.remove(&connection_id) {
        let _ = live.stop.send(true);
        live.task.abort();
    }
    service.save(&data)
}
#[tauri::command]
pub async fn refresh_remote_session(
    service: tauri::State<'_, NetworkService>,
    connection_id: Uuid,
) -> Result<(), String> {
    let mut data = service.data.lock().await;
    let live = data
        .connections
        .get(&connection_id)
        .ok_or("CONNECTION_NOT_FOUND")?;
    let client = live.client.refresh().await.map_err(str::to_owned)?;
    if let Err(reason) = client.save_credential().await {
        let _ = client.logout().await;
        return Err(reason.into());
    }
    if let Some(old) = data.connections.remove(&connection_id) {
        let _ = old.stop.send(true);
        old.task.abort();
    }
    data.connections.insert(connection_id, launch(client));
    service.save(&data)
}

#[tauri::command]
pub async fn forget_remote(
    service: tauri::State<'_, NetworkService>,
    connection_id: Uuid,
    acknowledge_not_revoked: bool,
) -> Result<(), String> {
    if !acknowledge_not_revoked {
        return Err("CONFIRMATION_REQUIRED".into());
    }
    let mut data = service.data.lock().await;
    let live = data
        .connections
        .remove(&connection_id)
        .ok_or("CONNECTION_NOT_FOUND")?;
    if let Err(reason) = service.save(&data) {
        data.connections.insert(connection_id, live);
        return Err(reason);
    }
    let _ = live.stop.send(true);
    live.task.abort();
    live.client.forget().await.map_err(str::to_owned)
}
