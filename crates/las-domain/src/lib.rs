//! Pure room invariants. No database, transport or desktop dependencies.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{fmt, str::FromStr};
use uuid::Uuid;
pub mod ai;
pub mod planning;
pub mod workspace;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DomainError {
    #[error("invalid {0}")]
    InvalidInput(&'static str),
    #[error("resource not found")]
    NotFound,
    #[error("permission denied")]
    Forbidden,
    #[error("version conflict")]
    VersionConflict,
    #[error("command ID was already used with different content")]
    IdempotencyConflict,
}

/// SQLite-compatible counter; serialized as a decimal string, never a JS number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Counter(i64);

impl Counter {
    pub const ZERO: Self = Self(0);
    pub const ONE: Self = Self(1);
    pub fn new(value: i64) -> Result<Self, DomainError> {
        if value < 0 {
            Err(DomainError::InvalidInput("counter"))
        } else {
            Ok(Self(value))
        }
    }
    pub fn get(self) -> i64 {
        self.0
    }
    pub fn next(self) -> Result<Self, DomainError> {
        self.0
            .checked_add(1)
            .map(Self)
            .ok_or(DomainError::InvalidInput("counter overflow"))
    }
}

impl fmt::Display for Counter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl FromStr for Counter {
    type Err = DomainError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.is_empty()
            || !value.bytes().all(|b| b.is_ascii_digit())
            || (value.len() > 1 && value.starts_with('0'))
        {
            return Err(DomainError::InvalidInput("counter"));
        }
        Self::new(
            value
                .parse()
                .map_err(|_| DomainError::InvalidInput("counter"))?,
        )
    }
}
impl Serialize for Counter {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}
impl<'de> Deserialize<'de> for Counter {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Host,
    TeamLead,
    Developer,
    Reviewer,
    Observer,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::TeamLead => "team_lead",
            Self::Developer => "developer",
            Self::Reviewer => "reviewer",
            Self::Observer => "observer",
        }
    }
    pub fn can_write_chat(self) -> bool {
        self != Self::Observer
    }
    pub fn can_manage_room(self) -> bool {
        matches!(self, Self::Host | Self::TeamLead)
    }
}
impl FromStr for Role {
    type Err = DomainError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "host" => Ok(Self::Host),
            "team_lead" => Ok(Self::TeamLead),
            "developer" => Ok(Self::Developer),
            "reviewer" => Ok(Self::Reviewer),
            "observer" => Ok(Self::Observer),
            _ => Err(DomainError::InvalidInput("role")),
        }
    }
}

pub fn validate_name(value: &str) -> Result<(), DomainError> {
    if value.trim().is_empty() || value.len() > 200 || value.chars().any(char::is_control) {
        return Err(DomainError::InvalidInput(
            "name (1..200 UTF-8 bytes, no controls)",
        ));
    }
    Ok(())
}
pub fn validate_chat(value: &str) -> Result<(), DomainError> {
    if value.trim().is_empty()
        || value.len() > 16 * 1024
        || value
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(DomainError::InvalidInput(
            "chat text (1..16384 UTF-8 bytes)",
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CreateRoom {
    pub name: String,
    pub owner_name: String,
}
impl CreateRoom {
    pub fn validate(&self) -> Result<(), DomainError> {
        validate_name(&self.name)?;
        validate_name(&self.owner_name)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum RoomCommand {
    Workspace {
        change: workspace::WorkspaceCommand,
    },
    RenameRoom {
        name: String,
        expected_version: Counter,
    },
    AddMember {
        display_name: String,
        role: Role,
        expected_version: Counter,
    },
    RevokeMember {
        member_id: Uuid,
        expected_version: Counter,
    },
    ChangeMemberRole {
        member_id: Uuid,
        role: Role,
        expected_version: Counter,
    },
    PostMessage {
        text: String,
    },
    EditMessage {
        message_id: Uuid,
        text: String,
        expected_version: Counter,
    },
}
impl RoomCommand {
    pub fn validate(&self) -> Result<(), DomainError> {
        match self {
            Self::Workspace { change } => change.validate(),
            Self::RenameRoom { name, .. } => validate_name(name),
            Self::AddMember {
                display_name, role, ..
            } => {
                if *role == Role::Host {
                    return Err(DomainError::Forbidden);
                }
                validate_name(display_name)
            }
            Self::PostMessage { text } | Self::EditMessage { text, .. } => validate_chat(text),
            Self::ChangeMemberRole {
                role: Role::Host, ..
            } => Err(DomainError::Forbidden),
            Self::RevokeMember { .. } | Self::ChangeMemberRole { .. } => Ok(()),
        }
    }
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Workspace { change } => change.event(),
            Self::RenameRoom { .. } => "room.renamed",
            Self::AddMember { .. } => "member.added",
            Self::RevokeMember { .. } => "member.revoked",
            Self::ChangeMemberRole { .. } => "member.role_changed",
            Self::PostMessage { .. } => "message.posted",
            Self::EditMessage { .. } => "message.edited",
        }
    }
    pub fn allowed_for(&self, role: Role) -> bool {
        match self {
            Self::Workspace { change } => change.allowed_for(role),
            Self::RenameRoom { .. } => role.can_manage_room(),
            Self::AddMember { .. } | Self::RevokeMember { .. } | Self::ChangeMemberRole { .. } => {
                role == Role::Host
            }
            Self::PostMessage { .. } | Self::EditMessage { .. } => role.can_write_chat(),
        }
    }
}

/// Trusted application context, NOT an authentication credential or renderer input.
#[derive(Debug, Clone, Copy)]
pub struct Principal {
    pub room_id: Uuid,
    pub member_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Receipt {
    pub resource_id: Uuid,
    pub version: Counter,
    pub sequence: Counter,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalRoom {
    pub id: Uuid,
    pub name: String,
    pub owner_member_id: Uuid,
    pub version: Counter,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Member {
    pub id: Uuid,
    pub display_name: String,
    pub role: Role,
    pub revoked: bool,
    pub version: Counter,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatMessage {
    pub id: Uuid,
    pub author_member_id: Uuid,
    pub text: String,
    pub version: Counter,
    pub created_at: String,
    pub edited_at: Option<String>,
    pub sequence: Counter,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Snapshot {
    pub room: LocalRoom,
    pub members: Vec<Member>,
    pub messages: Vec<ChatMessage>,
    pub has_older_messages: bool,
    pub sequence: Counter,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counters_are_canonical_bounded_strings() {
        for value in ["0", "1", "9007199254740993", "9223372036854775807"] {
            let counter: Counter = value.parse().unwrap();
            assert_eq!(
                serde_json::to_string(&counter).unwrap(),
                format!("\"{value}\"")
            );
            assert_eq!(
                serde_json::from_str::<Counter>(&format!("\"{value}\"")).unwrap(),
                counter
            );
        }
        for value in ["", "01", "-1", "+1", "1.0", "1e3", "9223372036854775808"] {
            assert!(value.parse::<Counter>().is_err());
        }
        assert!(serde_json::from_str::<Counter>("1").is_err());
        assert!(Counter::new(i64::MAX).unwrap().next().is_err());
    }
    #[test]
    fn text_validation_counts_bytes_and_never_executes_markup() {
        for value in ["", " \n ", "bad\0text", "bad\rtext"] {
            assert!(validate_chat(value).is_err());
        }
        assert!(validate_chat(&"я".repeat(8192)).is_ok());
        assert!(validate_chat(&"я".repeat(8193)).is_err());
        assert!(validate_chat("<script>alert(1)</script>\n\ttext").is_ok());
        assert!(validate_name(&"я".repeat(100)).is_ok());
        assert!(validate_name(&"я".repeat(101)).is_err());
        assert!(validate_name("bad\nname").is_err());
    }
    #[test]
    fn presets_do_not_give_observers_write_access_or_create_second_hosts() {
        assert!(!Role::Observer.can_write_chat());
        assert!(Role::Reviewer.can_write_chat());
        assert!(RoomCommand::AddMember {
            display_name: "Owner".into(),
            role: Role::Host,
            expected_version: Counter::ONE
        }
        .validate()
        .is_err());
        assert!(!RoomCommand::RevokeMember {
            member_id: Uuid::new_v4(),
            expected_version: Counter::ONE
        }
        .allowed_for(Role::TeamLead));
    }
    #[test]
    fn commands_reject_unknown_fields() {
        assert!(serde_json::from_str::<RoomCommand>(
            r#"{"type":"post_message","text":"hi","role":"host"}"#
        )
        .is_err());
    }
}
