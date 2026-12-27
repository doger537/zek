use std::sync::LazyLock;

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::MAX_FRAME;

pub const HEARTBEAT_SECONDS: u64 = 5;
pub const LEASE_SECONDS: i64 = 120;
pub const PATCH_LIMIT: usize = 96 * 1024;

static VALIDATOR: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    let schema = serde_json::from_str(include_str!("../../../contracts/lasp/v0.1.schema.json"))
        .expect("embedded LASP JSON schema");
    jsonschema::draft7::options()
        .should_validate_formats(true)
        .build(&schema)
        .expect("valid LASP schema")
});

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Connect,
    GetTasks,
    GetContext,
    TaskStarted,
    ProgressUpdate,
    SubmitResult,
    SubmitChanges,
    RequestReview,
    TaskCompleted,
    Heartbeat,
    CancelTask,
    ErrorReport,
    TaskAvailable,
    TaskCancelled,
    SessionRevoked,
    ResyncRequired,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Request,
    Response,
    Event,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    protocol: String,
    version: String,
    pub kind: Kind,
    pub message_id: Uuid,
    pub room_id: Uuid,
    pub agent_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_sequence: Option<las_domain::Counter>,
    pub operation: Operation,
    pub payload: Value,
}

impl Frame {
    pub fn decode(text: &str, kind: Kind) -> Result<Self, &'static str> {
        if text.len() > MAX_FRAME {
            return Err("RESOURCE_LIMIT");
        }
        // Typed parsing first rejects duplicate envelope fields.
        let frame: Self = serde_json::from_str(text).map_err(|_| "INVALID_MESSAGE")?;
        if frame.version != "0.1" {
            return Err("UNSUPPORTED_VERSION");
        }
        let wire: Value = serde_json::from_str(text).map_err(|_| "INVALID_MESSAGE")?;
        if frame.kind != kind || !VALIDATOR.is_valid(&wire) {
            return Err("INVALID_MESSAGE");
        }
        Ok(frame)
    }

    pub fn request(
        room_id: Uuid,
        agent_id: Uuid,
        session_id: Option<Uuid>,
        id: Uuid,
        operation: Operation,
        payload: Value,
    ) -> Self {
        Self {
            protocol: "lasp".into(),
            version: "0.1".into(),
            kind: Kind::Request,
            message_id: id,
            room_id,
            agent_id,
            session_id,
            correlation_id: None,
            event_sequence: None,
            operation,
            payload,
        }
    }

    pub fn response(&self, session_id: Option<Uuid>, payload: Value) -> Self {
        Self {
            kind: Kind::Response,
            message_id: Uuid::new_v4(),
            session_id,
            correlation_id: Some(self.message_id),
            event_sequence: None,
            payload,
            ..self.clone()
        }
    }

    pub fn event(
        room: Uuid,
        device: Uuid,
        session: Uuid,
        id: Uuid,
        sequence: las_domain::Counter,
        operation: Operation,
        payload: Value,
    ) -> Self {
        Self {
            protocol: "lasp".into(),
            version: "0.1".into(),
            kind: Kind::Event,
            message_id: id,
            room_id: room,
            agent_id: device,
            session_id: Some(session),
            correlation_id: None,
            event_sequence: Some(sequence),
            operation,
            payload,
        }
    }

    pub fn payload<T: DeserializeOwned>(&self) -> Result<T, &'static str> {
        serde_json::from_value(self.payload.clone()).map_err(|_| "INVALID_MESSAGE")
    }
}

pub fn rejected(code: &'static str) -> Value {
    json!({"status":"rejected","error":{"code":code,"message":code,"retryable":false}})
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchUpload {
    pub task_id: Uuid,
    pub attempt_id: Uuid,
    pub artifact_id: Uuid,
    pub patch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ChangeSet {
    pub repository_id: Uuid,
    pub base_commit: String,
    pub head_commit: String,
    pub branch: String,
    pub changed_files: Vec<String>,
    pub artifact_ids: Vec<Uuid>,
}

pub fn object_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn safe_branch(branch: &str) -> bool {
    !branch.is_empty()
        && branch.len() <= 200
        && !branch.starts_with('-')
        && !matches!(
            branch.to_ascii_lowercase().as_str(),
            "main" | "master" | "head" | "@"
        )
        && !branch.contains("..")
        && !branch.contains("@{")
        && !branch.ends_with('.')
        && branch
            .bytes()
            .all(|b| b > b' ' && b != 127 && !b"~^:?*[\\".contains(&b))
        && branch
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

pub fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && !path
            .chars()
            .any(|ch| ch.is_control() || "\\:*?\"<>|".contains(ch))
        && path
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with([' ', '.']))
}

#[derive(Serialize, Deserialize)]
pub struct Submission {
    pub id: Uuid,
    pub member_id: Uuid,
    pub summary: String,
    pub completed: bool,
    pub change_set: Option<ChangeSet>,
    pub patch: Option<String>,
    #[serde(default)]
    pub review_queued: bool,
}

#[derive(Serialize, Deserialize)]
pub struct TaskReport {
    pub active: Option<ActiveReport>,
    pub submissions: Vec<Submission>,
}

#[derive(Serialize, Deserialize)]
pub struct ActiveReport {
    pub member_id: Uuid,
    pub lease_expires_at: String,
    pub progress: Option<f64>,
    pub message: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_schema_accepts_the_published_wire_examples() {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../../../contracts/lasp/v0.1.examples.json"))
                .unwrap();
        for case in cases {
            let wire = &case["message"];
            assert!(VALIDATOR.is_valid(wire), "fixture {}", case["name"]);
            match wire["kind"].as_str() {
                Some("request") => {
                    Frame::decode(&wire.to_string(), Kind::Request).unwrap();
                }
                Some("response") => {
                    Frame::decode(&wire.to_string(), Kind::Response).unwrap();
                }
                Some("event") => {
                    Frame::decode(&wire.to_string(), Kind::Event).unwrap();
                }
                _ => panic!("unknown fixture kind"),
            }
        }
    }

    #[test]
    fn runtime_rejects_wrong_version_unknown_operation_and_invalid_scope() {
        let id = Uuid::new_v4();
        let frame = Frame::request(
            id,
            id,
            Some(id),
            id,
            Operation::GetContext,
            json!({"task_id":id,"attempt_id":id,"scope":["task"]}),
        );
        let encoded = serde_json::to_string(&frame).unwrap();
        assert!(Frame::decode(&encoded, Kind::Request).is_ok());
        assert_eq!(
            Frame::decode(&encoded.replace("0.1", "9.1"), Kind::Request).unwrap_err(),
            "UNSUPPORTED_VERSION"
        );
        assert!(
            Frame::decode(&encoded.replace("get_context", "run_shell"), Kind::Request).is_err()
        );
        assert!(Frame::decode(
            &encoded.replace("[\"task\"]", "[\"task\",\"task\"]"),
            Kind::Request
        )
        .is_err());
        assert!(!safe_path("data/../x"));
        assert!(!safe_path("foo/bar. "));
        assert!(!safe_branch("main"));
        assert!(safe_branch("task/login"));
    }
}
