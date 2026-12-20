use super::{validate_name, Counter, DomainError, Role};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    Idea,
    Note,
    Text,
    Link,
    Arrow,
    Image,
    Group,
    Section,
    Stroke,
    File,
}
impl BlockKind {
    pub fn is_container(self) -> bool {
        matches!(self, Self::Group | Self::Section)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Color {
    Slate,
    Blue,
    Green,
    Amber,
    Violet,
    Rose,
    Peach,
    Mint,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub x: u16,
    pub y: u16,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RouteStyle {
    Straight,
    Curve,
    Elbow,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Connector {
    pub start: Point,
    pub end: Point,
    pub bend: Point,
    pub style: RouteStyle,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub name: String,
    pub size: u32,
}
pub const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_FILE_BASE64: usize = MAX_FILE_BYTES.div_ceil(3) * 4;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachmentUpload {
    pub command_id: Uuid,
    pub name: String,
    pub data: String,
    pub x: u16,
    pub y: u16,
}

#[derive(Serialize, Deserialize)]
pub struct AttachmentContent {
    pub name: String,
    pub data: String,
}

impl AttachmentUpload {
    pub fn into_command(self) -> (Uuid, super::RoomCommand) {
        (
            self.command_id,
            super::RoomCommand::Workspace {
                change: WorkspaceCommand::ImportFile {
                    name: self.name,
                    data: self.data,
                    x: self.x,
                    y: self.y,
                },
            },
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Block {
    pub kind: BlockKind,
    pub title: String,
    pub text: String,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub color: Color,
    pub from: Option<Uuid>,
    pub to: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connector: Option<Connector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ink: Option<Vec<Point>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<Attachment>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Template {
    IdeaReview,
    SprintPlanning,
}
impl Template {
    pub fn layout(self) -> (&'static str, [(&'static str, BlockKind, &'static str); 3]) {
        match self {
            Self::IdeaReview => (
                "Разбор идеи",
                [
                    ("Идея", BlockKind::Idea, "Для кого мы это делаем?"),
                    ("Риски", BlockKind::Note, "Что может помешать?"),
                    ("Проверка", BlockKind::Text, "Как проверим гипотезу?"),
                ],
            ),
            Self::SprintPlanning => (
                "Планирование спринта",
                [
                    ("Цель спринта", BlockKind::Idea, "Какой результат нужен?"),
                    ("Ограничения", BlockKind::Note, "Что необходимо учесть?"),
                    (
                        "Критерии",
                        BlockKind::Text,
                        "Как поймём, что цель достигнута?",
                    ),
                ],
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Backlog,
    Planning,
    Ready,
    InProgress,
    Review,
    Testing,
    Integration,
    Done,
    Blocked,
}
impl Status {
    pub fn permits_move(self, next: Self) -> bool {
        use Status::*;
        matches!(
            (self, next),
            (Backlog, Planning | Blocked)
                | (Planning, Backlog | Ready | Blocked)
                | (Ready, Planning | InProgress | Blocked)
                | (InProgress, Review | Blocked)
                | (Review, InProgress | Testing | Blocked)
                | (Testing, InProgress | Integration | Review | Blocked)
                | (Integration, InProgress | Review | Blocked)
                | (Done, Planning)
                | (Blocked, Backlog | Planning | Ready | InProgress)
        )
    }
    pub fn needs_dependencies(self) -> bool {
        matches!(
            self,
            Self::InProgress | Self::Review | Self::Testing | Self::Integration | Self::Done
        )
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    Normal,
    High,
    Urgent,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TaskDetails {
    pub title: String,
    pub description: String,
    pub criteria: String,
    pub priority: Priority,
    pub tags: Vec<String>,
    pub assignee: Option<Uuid>,
    pub dependencies: Vec<Uuid>,
    pub idea: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Item {
    Block(Block),
    Task {
        details: TaskDetails,
        status: Status,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkspaceCommand {
    Planning {
        command: crate::planning::PlanningCommand,
    },
    ImportFile {
        name: String,
        data: String,
        x: u16,
        y: u16,
    },
    ApplyTemplate {
        template: Template,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position: Option<Point>,
    },
    CreateBlock {
        block: Block,
    },
    UpdateBlock {
        id: Uuid,
        expected_version: Counter,
        block: Block,
    },
    DeleteBlock {
        id: Uuid,
        expected_version: Counter,
    },
    UndoBlock {
        id: Uuid,
        expected_version: Counter,
    },
    RedoBlock {
        id: Uuid,
        expected_version: Counter,
    },
    CreateTask {
        details: TaskDetails,
    },
    UpdateTask {
        id: Uuid,
        expected_version: Counter,
        details: TaskDetails,
    },
    MoveTask {
        id: Uuid,
        expected_version: Counter,
        status: Status,
    },
    AcceptTask {
        id: Uuid,
        expected_version: Counter,
    },
    Comment {
        item_id: Uuid,
        text: String,
    },
}
impl WorkspaceCommand {
    pub fn event(&self) -> &'static str {
        match self {
            Self::Planning { command } => command.event(),
            Self::ImportFile { .. } => "workspace.file_imported",
            Self::ApplyTemplate { .. } => "workspace.template_applied",
            Self::CreateBlock { .. } => "workspace.block_created",
            Self::UpdateBlock { .. } => "workspace.block_updated",
            Self::DeleteBlock { .. } => "workspace.block_deleted",
            Self::UndoBlock { .. } => "workspace.block_undone",
            Self::RedoBlock { .. } => "workspace.block_redone",
            Self::CreateTask { .. } => "workspace.task_created",
            Self::UpdateTask { .. } => "workspace.task_updated",
            Self::MoveTask { .. } => "workspace.task_moved",
            Self::AcceptTask { .. } => "workspace.task_accepted",
            Self::Comment { .. } => "workspace.comment_added",
        }
    }
    pub fn allowed_for(&self, role: Role) -> bool {
        match self {
            Self::Planning { command } => command.allowed_for(role),
            Self::AcceptTask { .. } => matches!(role, Role::Host | Role::TeamLead | Role::Reviewer),
            Self::Comment { .. } => role != Role::Observer,
            _ => matches!(role, Role::Host | Role::TeamLead | Role::Developer),
        }
    }
    pub fn validate(&self) -> Result<(), DomainError> {
        match self {
            Self::Planning { command } => command.validate(),
            Self::ApplyTemplate {
                position: Some(point),
                ..
            } if point.x > 2200 || point.y > 1600 => {
                Err(DomainError::InvalidInput("template coordinates"))
            }
            Self::ImportFile { name, data, x, y } => {
                validate_name(name)?;
                if name.ends_with(['.', ' '])
                    || name.starts_with('.')
                    || name.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
                    || *x > 2200
                    || *y > 1600
                    || data.is_empty()
                    || data.len() > MAX_FILE_BASE64
                {
                    return Err(DomainError::InvalidInput("file name, size or coordinates"));
                }
                Ok(())
            }
            Self::CreateBlock { block } | Self::UpdateBlock { block, .. } => {
                validate_name(&block.title)?;
                text(&block.text, 3000, true)?;
                let (width, height) = if block.kind == BlockKind::Stroke {
                    (2..=2720, 2..=2020)
                } else {
                    (140..=520, 90..=420)
                };
                if block.x > 2200
                    || block.y > 1600
                    || !width.contains(&block.width)
                    || !height.contains(&block.height)
                {
                    return Err(DomainError::InvalidInput("block geometry"));
                }
                if block.kind == BlockKind::Image {
                    if !block
                        .image
                        .as_ref()
                        .is_some_and(|image| !image.is_empty() && image.len() <= 65_536)
                    {
                        return Err(DomainError::InvalidInput("image size"));
                    }
                } else if block.image.is_some() {
                    return Err(DomainError::InvalidInput("unexpected image attachment"));
                }
                if block.kind == BlockKind::Arrow && block.parent.is_some() {
                    return Err(DomainError::InvalidInput("arrows are not children"));
                }
                if block.ink.as_ref().is_some_and(|points| {
                    block.kind != BlockKind::Stroke
                        || !(2..=512).contains(&points.len())
                        || points.iter().any(|point| point.x > 1000 || point.y > 1000)
                }) || (block.kind == BlockKind::Stroke && block.ink.is_none())
                {
                    return Err(DomainError::InvalidInput("ink points"));
                }
                if block.connector.as_ref().is_some_and(|route| {
                    block.kind != BlockKind::Arrow
                        || [route.start, route.end, route.bend]
                            .iter()
                            .any(|point| point.x > 12500 || point.y > 10500)
                }) {
                    return Err(DomainError::InvalidInput("connector geometry"));
                }
                if block.attachment.is_some() != (block.kind == BlockKind::File) {
                    return Err(DomainError::InvalidInput("file metadata"));
                }
                match (block.kind, block.from, block.to) {
                    (BlockKind::Arrow, Some(from), Some(to)) if from != to => Ok(()),
                    (BlockKind::Arrow, from, to)
                        if block.connector.is_some() && (from.is_none() || to.is_none()) =>
                    {
                        Ok(())
                    }
                    (kind, None, None) if kind != BlockKind::Arrow => Ok(()),
                    _ => Err(DomainError::InvalidInput("arrow endpoints")),
                }
            }
            Self::CreateTask { details } | Self::UpdateTask { details, .. } => {
                validate_name(&details.title)?;
                text(&details.description, 4000, true)?;
                text(&details.criteria, 2000, true)?;
                if details.tags.len() > 12
                    || details.dependencies.len() > 20
                    || details.dependencies.iter().collect::<HashSet<_>>().len()
                        != details.dependencies.len()
                    || details.tags.iter().collect::<HashSet<_>>().len() != details.tags.len()
                    || details.tags.iter().any(|tag| {
                        tag.is_empty()
                            || tag.len() > 32
                            || !tag.bytes().all(|b| {
                                b.is_ascii_lowercase()
                                    || b.is_ascii_digit()
                                    || b == b'-'
                                    || b == b'_'
                            })
                    })
                {
                    return Err(DomainError::InvalidInput("tags or dependencies"));
                }
                Ok(())
            }
            Self::Comment { text: value, .. } => text(value, 2000, false),
            _ => Ok(()),
        }
    }
}
fn text(value: &str, max: usize, allow_empty: bool) -> Result<(), DomainError> {
    if value.len() > max
        || (!allow_empty && value.trim().is_empty())
        || value
            .chars()
            .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
    {
        Err(DomainError::InvalidInput("workspace text"))
    } else {
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WorkspaceEntry {
    pub id: Uuid,
    pub version: Counter,
    pub deleted: bool,
    pub item: Item,
    pub last_actor: Uuid,
    pub last_action: String,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct WorkspaceComment {
    pub id: Uuid,
    pub item_id: Uuid,
    pub author_id: Uuid,
    pub text: String,
    pub created_at: String,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct WorkspaceHistory {
    pub sequence: Counter,
    pub item_id: Uuid,
    pub actor_id: Uuid,
    pub action: String,
    pub occurred_at: String,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Workspace {
    #[serde(default)]
    pub planning: crate::planning::Planning,
    pub actor_id: Uuid,
    pub role: Role,
    pub sequence: Counter,
    pub members: Vec<super::Member>,
    pub entries: Vec<WorkspaceEntry>,
    pub comments: Vec<WorkspaceComment>,
    pub history: Vec<WorkspaceHistory>,
}
