//! Native HTTPS/WSS client with explicit TLS roots; never disables verification.
use futures_util::StreamExt;
use las_domain::{Counter, Receipt, Snapshot};
use las_protocol::{
    ApiError, CommandRequest, RedeemRequest, SessionGrant, MAX_FRAME, MAX_RESPONSE,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{io::Cursor, sync::Arc, time::Duration};
use tokio_tungstenite::{
    tungstenite::client::IntoClientRequest, Connector, MaybeTlsStream, WebSocketStream,
};
use uuid::Uuid;

pub type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
pub type ClientResult<T> = Result<T, &'static str>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionRecord {
    pub id: Uuid,
    pub endpoint: String,
    pub certificate: String,
    pub room_id: Uuid,
    pub member_id: Uuid,
    pub device_id: Uuid,
    pub session_id: Uuid,
    pub expires_at: i64,
}

#[derive(Clone)]
pub struct RoomClient {
    pub record: ConnectionRecord,
    credential: Arc<String>,
    http: reqwest::Client,
    tls: Arc<rustls::ClientConfig>,
}

fn transports(
    endpoint: &str,
    certificate: &str,
) -> ClientResult<(reqwest::Client, Arc<rustls::ClientConfig>)> {
    let url = reqwest::Url::parse(endpoint).map_err(|_| "INVALID_ENDPOINT")?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
        || endpoint.len() > 1024
    {
        return Err("INVALID_ENDPOINT");
    }
    if certificate.len() > 16384 {
        return Err("INVALID_CERTIFICATE");
    }
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let cert = reqwest::Certificate::from_pem(certificate.as_bytes())
        .map_err(|_| "INVALID_CERTIFICATE")?;
    let http = reqwest::Client::builder()
        .https_only(true)
        .tls_built_in_root_certs(false)
        .add_root_certificate(cert)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| "TLS_CONFIG_FAILED")?;
    let mut roots = rustls::RootCertStore::empty();
    let certs = rustls_pemfile::certs(&mut Cursor::new(certificate))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "INVALID_CERTIFICATE")?;
    if certs.is_empty() {
        return Err("INVALID_CERTIFICATE");
    }
    for cert in certs {
        roots.add(cert).map_err(|_| "INVALID_CERTIFICATE")?;
    }
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|_| "TLS_CONFIG_FAILED")?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok((http, Arc::new(tls)))
}

async fn decode<T: DeserializeOwned>(response: reqwest::Response) -> ClientResult<T> {
    let status = response.status();
    if response
        .content_length()
        .is_some_and(|size| size > MAX_RESPONSE as u64)
    {
        return Err("RESPONSE_LIMIT");
    }
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| "NETWORK_ERROR")?;
        if bytes.len() + chunk.len() > MAX_RESPONSE {
            return Err("RESPONSE_LIMIT");
        }
        bytes.extend_from_slice(&chunk);
    }
    if !status.is_success() {
        let error = serde_json::from_slice::<ApiError>(&bytes).ok();
        return Err(match error.as_ref().map(|error| error.code.as_str()) {
            Some("FORBIDDEN" | "UNAUTHENTICATED") => "ACCESS_DENIED",
            Some("VERSION_CONFLICT") => "VERSION_CONFLICT",
            Some("IDEMPOTENCY_CONFLICT") => "IDEMPOTENCY_CONFLICT",
            Some("RATE_LIMITED") => "RATE_LIMITED",
            Some("INVALID_INPUT") => "INVALID_INPUT",
            Some("NOT_FOUND") => "NOT_FOUND",
            Some("INVALID_REQUEST") => "INVALID_REQUEST",
            Some("POOL_MISSING") => "POOL_MISSING",
            Some("POOL_EXISTS") => "POOL_EXISTS",
            Some("POOL_BUDGET") => "POOL_BUDGET",
            Some("POOL_BUSY") => "POOL_BUSY",
            _ => "REMOTE_ERROR",
        });
    }
    serde_json::from_slice(&bytes).map_err(|_| "INVALID_RESPONSE")
}

impl RoomClient {
    pub async fn import_file(
        &self,
        upload: &las_domain::workspace::AttachmentUpload,
    ) -> ClientResult<Receipt> {
        decode(
            self.http
                .post(self.url(&format!("rooms/{}/workspace/files", self.record.room_id)))
                .bearer_auth(&*self.credential)
                .json(upload)
                .send()
                .await
                .map_err(|_| "TLS_OR_NETWORK_ERROR")?,
        )
        .await
    }
    pub async fn attachment(
        &self,
        item_id: Uuid,
    ) -> ClientResult<las_domain::workspace::AttachmentContent> {
        decode(
            self.http
                .get(self.url(&format!(
                    "rooms/{}/workspace/files/{item_id}",
                    self.record.room_id
                )))
                .bearer_auth(&*self.credential)
                .send()
                .await
                .map_err(|_| "TLS_OR_NETWORK_ERROR")?,
        )
        .await
    }
    pub async fn pool(
        &self,
        action: &las_domain::ai::PoolAction,
    ) -> ClientResult<las_domain::ai::PoolReply> {
        decode(
            self.http
                .post(self.url(&format!("rooms/{}/ai", self.record.room_id)))
                .bearer_auth(&*self.credential)
                .json(action)
                .send()
                .await
                .map_err(|_| "TLS_OR_NETWORK_ERROR")?,
        )
        .await
    }
    pub async fn workspace(&self) -> ClientResult<las_domain::workspace::Workspace> {
        decode(
            self.http
                .get(self.url(&format!("rooms/{}/workspace", self.record.room_id)))
                .bearer_auth(&*self.credential)
                .send()
                .await
                .map_err(|_| "TLS_OR_NETWORK_ERROR")?,
        )
        .await
    }
    pub async fn join(
        endpoint: String,
        certificate: String,
        invitation: String,
        display_name: String,
    ) -> ClientResult<Self> {
        let (http, _) = transports(&endpoint, &certificate)?;
        let response = http
            .post(format!(
                "{}/api/v1/invitations/redeem",
                endpoint.trim_end_matches('/')
            ))
            .json(&RedeemRequest {
                invitation,
                display_name,
            })
            .send()
            .await
            .map_err(|_| "TLS_OR_NETWORK_ERROR")?;
        let grant: SessionGrant = decode(response).await?;
        Self::from_grant(endpoint, certificate, grant)
    }
    pub fn from_grant(
        endpoint: String,
        certificate: String,
        grant: SessionGrant,
    ) -> ClientResult<Self> {
        let record = ConnectionRecord {
            id: Uuid::new_v4(),
            endpoint,
            certificate,
            room_id: grant.room_id,
            member_id: grant.member_id,
            device_id: grant.device_id,
            session_id: grant.session_id,
            expires_at: grant.expires_at,
        };
        Self::with_secret(record, grant.credential)
    }
    fn with_secret(record: ConnectionRecord, credential: String) -> ClientResult<Self> {
        if credential.len() != 64 {
            return Err("INVALID_CREDENTIAL");
        }
        let (http, tls) = transports(&record.endpoint, &record.certificate)?;
        Ok(Self {
            record,
            credential: Arc::new(credential),
            http,
            tls,
        })
    }
    fn url(&self, suffix: &str) -> String {
        format!(
            "{}/api/v1/{suffix}",
            self.record.endpoint.trim_end_matches('/')
        )
    }
    pub async fn snapshot(&self) -> ClientResult<Snapshot> {
        decode(
            self.http
                .get(self.url(&format!("rooms/{}/snapshot", self.record.room_id)))
                .bearer_auth(&*self.credential)
                .send()
                .await
                .map_err(|_| "TLS_OR_NETWORK_ERROR")?,
        )
        .await
    }
    pub async fn execute(&self, input: &CommandRequest) -> ClientResult<Receipt> {
        decode(
            self.http
                .post(self.url(&format!("rooms/{}/commands", self.record.room_id)))
                .bearer_auth(&*self.credential)
                .json(input)
                .send()
                .await
                .map_err(|_| "TLS_OR_NETWORK_ERROR")?,
        )
        .await
    }
    pub async fn logout(&self) -> ClientResult<()> {
        let response = self
            .http
            .delete(self.url("sessions/current"))
            .bearer_auth(&*self.credential)
            .send()
            .await
            .map_err(|_| "TLS_OR_NETWORK_ERROR")?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err("ACCESS_DENIED")
        }
    }
    pub async fn refresh(&self) -> ClientResult<Self> {
        let grant: SessionGrant = decode(
            self.http
                .post(self.url("sessions/refresh"))
                .bearer_auth(&*self.credential)
                .send()
                .await
                .map_err(|_| "TLS_OR_NETWORK_ERROR")?,
        )
        .await?;
        let mut next = Self::from_grant(
            self.record.endpoint.clone(),
            self.record.certificate.clone(),
            grant,
        )?;
        next.record.id = self.record.id;
        Ok(next)
    }
    pub async fn subscribe(&self, after: Counter) -> ClientResult<Socket> {
        self.open_socket(&format!("events?after={after}")).await
    }

    async fn open_socket(&self, path: &str) -> ClientResult<Socket> {
        let url = format!(
            "{}/api/v1/rooms/{}/{path}",
            self.record
                .endpoint
                .trim_end_matches('/')
                .replacen("https://", "wss://", 1),
            self.record.room_id
        );
        let mut request = url.into_client_request().map_err(|_| "INVALID_ENDPOINT")?;
        request.headers_mut().insert(
            "authorization",
            format!("Bearer {}", self.credential)
                .parse()
                .map_err(|_| "INVALID_CREDENTIAL")?,
        );
        let config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
            .max_message_size(Some(MAX_FRAME))
            .max_frame_size(Some(MAX_FRAME));
        tokio::time::timeout(
            Duration::from_secs(10),
            tokio_tungstenite::connect_async_tls_with_config(
                request,
                Some(config),
                false,
                Some(Connector::Rustls(self.tls.clone())),
            ),
        )
        .await
        .map_err(|_| "NETWORK_TIMEOUT")?
        .map(|(socket, _)| socket)
        .map_err(|reason| match reason {
            tokio_tungstenite::tungstenite::Error::Http(response)
                if matches!(response.status().as_u16(), 401 | 403) =>
            {
                "ACCESS_DENIED"
            }
            _ => "TLS_OR_NETWORK_ERROR",
        })
    }
    pub async fn save_credential(&self) -> ClientResult<()> {
        let id = self.record.id.to_string();
        let credential = self.credential.clone();
        tokio::task::spawn_blocking(move || {
            keyring::Entry::new("local-ai-studio-session", &id)
                .and_then(|entry| entry.set_password(&credential))
                .map_err(|_| "OS_SECRET_STORE_UNAVAILABLE")
        })
        .await
        .map_err(|_| "OS_SECRET_STORE_UNAVAILABLE")?
    }
    pub async fn restore(record: ConnectionRecord) -> ClientResult<Self> {
        let id = record.id.to_string();
        let credential = tokio::task::spawn_blocking(move || {
            keyring::Entry::new("local-ai-studio-session", &id)
                .and_then(|entry| entry.get_password())
                .map_err(|_| "OS_SECRET_STORE_UNAVAILABLE")
        })
        .await
        .map_err(|_| "OS_SECRET_STORE_UNAVAILABLE")??;
        Self::with_secret(record, credential)
    }
    pub async fn forget(&self) -> ClientResult<()> {
        let id = self.record.id.to_string();
        tokio::task::spawn_blocking(move || {
            keyring::Entry::new("local-ai-studio-session", &id)
                .and_then(|entry| entry.delete_credential())
                .map_err(|_| "OS_SECRET_STORE_UNAVAILABLE")
        })
        .await
        .map_err(|_| "OS_SECRET_STORE_UNAVAILABLE")?
    }
}
pub mod bridge;
