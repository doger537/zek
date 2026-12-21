//! Versioned native Room API DTOs. Never Debug-print credential-bearing types.
use las_domain::{Counter, Role, RoomCommand};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub mod lasp;

pub const MAX_FRAME: usize = 256 * 1024;
pub const MAX_RESPONSE: usize = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedeemRequest {
    pub invitation: String,
    pub display_name: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionGrant {
    pub credential: String,
    pub session_id: Uuid,
    pub device_id: Uuid,
    pub room_id: Uuid,
    pub member_id: Uuid,
    pub expires_at: i64,
}

#[derive(Serialize, Deserialize)]
pub struct Invitation {
    pub token: String,
    pub room_id: Uuid,
    pub expires_at: i64,
    pub role: Role,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandRequest {
    pub command_id: Uuid,
    pub command: RoomCommand,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomEvent {
    pub event_id: Uuid,
    pub sequence: Counter,
    pub kind: String,
    pub aggregate_id: Uuid,
    pub aggregate_version: Counter,
    pub actor_id: Uuid,
    pub command_id: Uuid,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Presence {
    pub member_id: Uuid,
    pub connections: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServerFrame {
    Event {
        event: RoomEvent,
    },
    Heartbeat {
        sequence: Counter,
        presence: Vec<Presence>,
    },
    ResyncRequired,
    AccessRevoked,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientFrame {
    Ack { sequence: Counter },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiError {
    pub code: String,
}
