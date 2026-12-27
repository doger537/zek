use las_domain::Counter;
use std::{collections::VecDeque, sync::Arc, time::Duration};

use futures_util::{SinkExt, StreamExt};
use las_protocol::lasp::{Frame, Kind, Operation, PatchUpload, TaskReport};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

use crate::{decode, ClientResult, RoomClient, Socket};

pub struct Bridge {
    active: Option<Connection>,
    previous: Option<Uuid>,
    cursor: Counter,
    events: VecDeque<Frame>,
    needs_resync: bool,
}

impl Default for Bridge {
    fn default() -> Self {
        Self {
            active: None,
            previous: None,
            cursor: Counter::ZERO,
            events: VecDeque::new(),
            needs_resync: false,
        }
    }
}

struct Connection {
    socket: Socket,
    session: Uuid,
    credential: Arc<String>,
}

enum ExchangeError {
    Transport,
    Invalid,
    Denied,
    Resync,
}

async fn exchange(
    socket: &mut Socket,
    frame: &Frame,
    cursor: &mut Counter,
    events: &mut VecDeque<Frame>,
    needs_resync: &mut bool,
) -> Result<Frame, ExchangeError> {
    let text = serde_json::to_string(frame).map_err(|_| ExchangeError::Invalid)?;
    tokio::time::timeout(Duration::from_secs(9), async {
        socket
            .send(Message::Text(text.into()))
            .await
            .map_err(|_| ExchangeError::Transport)?;
        while let Some(Ok(message)) = socket.next().await {
            match message {
                Message::Text(reply) => {
                    if let Ok(event) = Frame::decode(&reply, Kind::Event) {
                        if event.room_id != frame.room_id
                            || event.agent_id != frame.agent_id
                            || event.session_id != frame.session_id
                        {
                            return Err(ExchangeError::Invalid);
                        }
                        if event.operation == Operation::SessionRevoked {
                            return Err(ExchangeError::Denied);
                        }
                        let sequence = event.event_sequence.ok_or(ExchangeError::Invalid)?;
                        if sequence > *cursor {
                            *cursor = sequence;
                            if event.operation == Operation::ResyncRequired {
                                events.clear();
                                *needs_resync = true;
                            }
                            if events.len() >= 512 {
                                return Err(ExchangeError::Resync);
                            }
                            events.push_back(event);
                        }
                        continue;
                    }
                    let reply = Frame::decode(&reply, Kind::Response)
                        .map_err(|_| ExchangeError::Invalid)?;
                    if reply.correlation_id != Some(frame.message_id)
                        || reply.operation != frame.operation
                        || reply.room_id != frame.room_id
                        || reply.agent_id != frame.agent_id
                        || (frame.session_id.is_some() && reply.session_id != frame.session_id)
                    {
                        return Err(ExchangeError::Invalid);
                    }
                    return Ok(reply);
                }
                Message::Ping(_) | Message::Pong(_) => (),
                _ => break,
            }
        }
        Err(ExchangeError::Transport)
    })
    .await
    .unwrap_or(Err(ExchangeError::Transport))
}

fn code(response: &Frame) -> ClientResult<()> {
    if response.payload["status"] == "accepted" {
        return Ok(());
    }
    Err(match response.payload["error"]["code"].as_str() {
        Some("FORBIDDEN" | "UNAUTHENTICATED") => "ACCESS_DENIED",
        Some("CONFLICT") => "CONFLICT",
        Some("INVALID_STATE") => "INVALID_STATE",
        Some("IDEMPOTENCY_CONFLICT") => "IDEMPOTENCY_CONFLICT",
        Some("STALE_ATTEMPT") => "STALE_ATTEMPT",
        Some("LEASE_EXPIRED") => "LEASE_EXPIRED",
        Some("RESOURCE_LIMIT") => "RESOURCE_LIMIT",
        Some("NOT_FOUND") => "NOT_FOUND",
        Some("UNSUPPORTED_VERSION") => "UNSUPPORTED_VERSION",
        Some("INVALID_MESSAGE") => "INVALID_MESSAGE",
        _ => "REMOTE_ERROR",
    })
}

impl Bridge {
    pub fn drain_events(&mut self) -> Vec<Frame> {
        self.events.drain(..).collect()
    }

    pub fn event_cursor(&self) -> Counter {
        self.cursor
    }
    pub async fn task_context(
        &mut self,
        client: &RoomClient,
        task: Uuid,
        attempt: Uuid,
    ) -> ClientResult<String> {
        let reply = self
            .call(
                client,
                Operation::GetContext,
                Uuid::new_v4(),
                json!({"task_id":task,"attempt_id":attempt,"scope":["task","contracts"]}),
            )
            .await?;
        reply["instructions"]
            .as_str()
            .map(str::to_owned)
            .ok_or("INVALID_RESPONSE")
    }

    async fn connect(&mut self, client: &RoomClient) -> ClientResult<()> {
        let mut socket = client.open_socket("lasp").await?;
        let mut payload = json!({"supported_versions":["0.1"],"adapter":{"name":"local-ai-studio","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"specializations":[],"tools":["OpenCode","Git","MCP"],"max_concurrent_tasks":4,"supported_operations":[
                "get_tasks","get_context","task_started","progress_update","submit_result","submit_changes","request_review","error_report","task_completed","heartbeat","cancel_task"]}});
        if let Some(session) = self.previous {
            payload["resume_session_id"] = json!(session);
            payload["resume_after_sequence"] = json!(self.cursor);
        }
        let frame = Frame::request(
            client.record.room_id,
            client.record.device_id,
            None,
            Uuid::new_v4(),
            Operation::Connect,
            payload,
        );
        let response = exchange(
            &mut socket,
            &frame,
            &mut self.cursor,
            &mut self.events,
            &mut self.needs_resync,
        )
        .await
        .map_err(|error| match error {
            ExchangeError::Transport => "NETWORK_ERROR",
            ExchangeError::Invalid => "INVALID_RESPONSE",
            ExchangeError::Denied => "ACCESS_DENIED",
            ExchangeError::Resync => "RESYNC_REQUIRED",
        })?;
        code(&response)?;
        if response.payload["resume_status"] == "resync_required" {
            self.cursor = Counter::ZERO;
            self.events.clear();
            self.needs_resync = true;
        }
        let session = response.session_id.ok_or("INVALID_RESPONSE")?;
        self.previous = Some(session);
        self.active = Some(Connection {
            socket,
            session,
            credential: client.credential.clone(),
        });
        Ok(())
    }

    pub async fn call(
        &mut self,
        client: &RoomClient,
        operation: Operation,
        id: Uuid,
        mut payload: Value,
    ) -> ClientResult<Value> {
        for _ in 0..2 {
            if !self
                .active
                .as_ref()
                .is_some_and(|socket| Arc::ptr_eq(&socket.credential, &client.credential))
            {
                self.connect(client).await?;
            }
            if self.needs_resync && operation != Operation::GetTasks {
                let mut cursor = None;
                loop {
                    let mut input = json!({"limit":100});
                    if let Some(cursor) = &cursor {
                        input["cursor"] = json!(cursor);
                    }
                    let connection = self.active.as_mut().ok_or("NETWORK_ERROR")?;
                    let query = Frame::request(
                        client.record.room_id,
                        client.record.device_id,
                        Some(connection.session),
                        Uuid::new_v4(),
                        Operation::GetTasks,
                        input,
                    );
                    let reply = exchange(
                        &mut connection.socket,
                        &query,
                        &mut self.cursor,
                        &mut self.events,
                        &mut self.needs_resync,
                    )
                    .await
                    .map_err(|_| "RESYNC_REQUIRED")?;
                    code(&reply)?;
                    let next = reply.payload["next_cursor"].as_str().map(str::to_owned);
                    if next.is_none() {
                        break;
                    }
                    if next == cursor || cursor.is_some() {
                        return Err("INVALID_RESPONSE");
                    }
                    cursor = next;
                }
                self.needs_resync = false;
            }
            if operation == Operation::Heartbeat {
                payload["last_received_sequence"] = json!(self.cursor);
            }
            let connection = self.active.as_mut().ok_or("NETWORK_ERROR")?;
            let frame = Frame::request(
                client.record.room_id,
                client.record.device_id,
                Some(connection.session),
                id,
                operation,
                payload.clone(),
            );
            match exchange(
                &mut connection.socket,
                &frame,
                &mut self.cursor,
                &mut self.events,
                &mut self.needs_resync,
            )
            .await
            {
                Ok(response) => {
                    code(&response)?;
                    return Ok(response.payload);
                }
                Err(ExchangeError::Transport) => self.active = None,
                Err(ExchangeError::Invalid) => {
                    self.active = None;
                    return Err("INVALID_RESPONSE");
                }
                Err(ExchangeError::Denied) => {
                    self.active = None;
                    return Err("ACCESS_DENIED");
                }
                Err(ExchangeError::Resync) => {
                    self.active = None;
                    self.previous = None;
                    self.cursor = Counter::ZERO;
                    self.events.clear();
                    self.needs_resync = true;
                    return Err("RESYNC_REQUIRED");
                }
            }
        }
        Err("NETWORK_ERROR")
    }
}

impl RoomClient {
    /// Raw authenticated LASP stream for native adapters that implement their own event loop.
    pub async fn lasp_socket(&self) -> ClientResult<Socket> {
        self.open_socket("lasp").await
    }

    pub async fn lasp_patch(&self, upload: &PatchUpload) -> ClientResult<Uuid> {
        let response = self
            .http
            .post(self.url(&format!("rooms/{}/lasp/artifacts", self.record.room_id)))
            .bearer_auth(&*self.credential)
            .json(upload)
            .send()
            .await
            .map_err(|_| "TLS_OR_NETWORK_ERROR")?;
        decode(response).await
    }

    pub async fn lasp_submissions(&self, task: Uuid) -> ClientResult<TaskReport> {
        let response = self
            .http
            .get(self.url(&format!(
                "rooms/{}/lasp/submissions/{task}",
                self.record.room_id
            )))
            .bearer_auth(&*self.credential)
            .send()
            .await
            .map_err(|_| "TLS_OR_NETWORK_ERROR")?;
        decode(response).await
    }
}
