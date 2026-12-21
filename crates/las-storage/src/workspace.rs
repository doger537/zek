use crate::{
    authorize, counter, decode_member, id, json, network::Authority, storage, SqliteRoomRepository,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use las_application::rooms::RoomError;
use las_domain::{
    workspace::{
        Attachment, AttachmentContent, Block, BlockKind, Color, Item, Status, TaskDetails,
        Workspace, WorkspaceCommand, WorkspaceComment, WorkspaceEntry, WorkspaceHistory,
        MAX_FILE_BYTES,
    },
    Counter, DomainError, Principal, Receipt,
};
use sqlx::{Row, SqliteConnection};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

async fn load(
    conn: &mut SqliteConnection,
    room: &str,
) -> Result<HashMap<Uuid, WorkspaceEntry>, RoomError> {
    load_filtered(conn, room, false).await
}

pub(crate) async fn load_tasks(
    conn: &mut SqliteConnection,
    room: &str,
) -> Result<HashMap<Uuid, WorkspaceEntry>, RoomError> {
    load_filtered(conn, room, true).await
}

async fn load_filtered(
    conn: &mut SqliteConnection,
    room: &str,
    tasks_only: bool,
) -> Result<HashMap<Uuid, WorkspaceEntry>, RoomError> {
    let rows = sqlx::query("SELECT * FROM workspace_items WHERE room_id = ? AND (NOT ? OR json_extract(data, '$.kind') = 'task')")
        .bind(room)
        .bind(tasks_only)
        .fetch_all(conn)
        .await
        .map_err(storage)?;
    rows.into_iter()
        .map(|row| {
            let entry = WorkspaceEntry {
                id: id(row.try_get("id").map_err(storage)?)?,
                version: counter(&row, "version")?,
                deleted: row.try_get("deleted").map_err(storage)?,
                item: serde_json::from_str(row.try_get("data").map_err(storage)?)
                    .map_err(storage)?,
                last_actor: id(row.try_get("last_actor").map_err(storage)?)?,
                last_action: row.try_get("last_action").map_err(storage)?,
            };
            Ok((entry.id, entry))
        })
        .collect()
}

impl SqliteRoomRepository {
    pub async fn local_attachment(
        &self,
        principal: Principal,
        item: Uuid,
    ) -> Result<AttachmentContent, RoomError> {
        self.read_attachment(Authority::Local(principal), item)
            .await
    }

    pub async fn session_attachment(
        &self,
        room_id: Uuid,
        credential: &str,
        item: Uuid,
    ) -> Result<AttachmentContent, RoomError> {
        self.read_attachment(
            Authority::Session {
                room_id,
                credential,
            },
            item,
        )
        .await
    }

    async fn read_attachment(
        &self,
        authority: Authority<'_>,
        item: Uuid,
    ) -> Result<AttachmentContent, RoomError> {
        let mut tx = self.pool.begin().await.map_err(storage)?;
        let principal = authority.resolve(&mut tx).await?;
        authorize(&mut tx, principal).await?;
        let (name, data): (String, Vec<u8>) = sqlx::query_as("SELECT a.name,a.data FROM workspace_attachments a JOIN workspace_items w ON w.room_id=a.room_id AND w.id=a.item_id WHERE a.room_id=? AND a.item_id=? AND w.deleted=0")
            .bind(principal.room_id.to_string()).bind(item.to_string()).fetch_optional(&mut *tx).await.map_err(storage)?.ok_or(DomainError::NotFound)?;
        tx.commit().await.map_err(storage)?;
        Ok(AttachmentContent {
            name,
            data: STANDARD.encode(data),
        })
    }
    pub async fn local_workspace(&self, principal: Principal) -> Result<Workspace, RoomError> {
        self.read_workspace(Authority::Local(principal)).await
    }

    pub async fn session_workspace(
        &self,
        room_id: Uuid,
        credential: &str,
    ) -> Result<Workspace, RoomError> {
        self.read_workspace(Authority::Session {
            room_id,
            credential,
        })
        .await
    }

    async fn read_workspace(&self, authority: Authority<'_>) -> Result<Workspace, RoomError> {
        let mut tx = self.pool.begin().await.map_err(storage)?;
        let principal = authority.resolve(&mut tx).await?;
        let role = authorize(&mut tx, principal).await?;
        let room = principal.room_id.to_string();
        let watermark: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(sequence), 0) FROM room_events WHERE room_id = ?",
        )
        .bind(&room)
        .fetch_one(&mut *tx)
        .await
        .map_err(storage)?;
        let mut entries: Vec<_> = load(&mut tx, &room).await?.into_values().collect();
        entries.sort_by_key(|entry| entry.id);
        let members =
            sqlx::query("SELECT * FROM members WHERE room_id = ? ORDER BY created_at, id")
                .bind(&room)
                .fetch_all(&mut *tx)
                .await
                .map_err(storage)?
                .into_iter()
                .map(decode_member)
                .collect::<Result<_, _>>()?;
        let comments =
            sqlx::query("SELECT * FROM workspace_comments WHERE room_id = ? ORDER BY sequence")
                .bind(&room)
                .fetch_all(&mut *tx)
                .await
                .map_err(storage)?
                .into_iter()
                .map(|row| {
                    Ok(WorkspaceComment {
                        id: id(row.try_get("id").map_err(storage)?)?,
                        item_id: id(row.try_get("item_id").map_err(storage)?)?,
                        author_id: id(row.try_get("author_id").map_err(storage)?)?,
                        text: row.try_get("text").map_err(storage)?,
                        created_at: row.try_get("created_at").map_err(storage)?,
                    })
                })
                .collect::<Result<_, RoomError>>()?;
        let history = sqlx::query("SELECT sequence, actor_id, type, occurred_at, CASE WHEN type = 'workspace.comment_added' THEN json_extract(payload, '$.change.item_id') ELSE aggregate_id END AS item_id FROM room_events WHERE room_id = ? AND type >= 'workspace.' AND type < 'workspace/' ORDER BY sequence DESC LIMIT 100")
            .bind(&room).fetch_all(&mut *tx).await.map_err(storage)?.into_iter().map(|row| {
                Ok(WorkspaceHistory {
                    sequence: counter(&row, "sequence")?, item_id: id(row.try_get("item_id").map_err(storage)?)?,
                    actor_id: id(row.try_get("actor_id").map_err(storage)?)?, action: row.try_get("type").map_err(storage)?, occurred_at: row.try_get("occurred_at").map_err(storage)?,
                })
            }).collect::<Result<_, RoomError>>()?;
        let planning = crate::planning::read(&mut tx, &room).await?;
        tx.commit().await.map_err(storage)?;
        Ok(Workspace {
            planning,
            actor_id: principal.member_id,
            role,
            sequence: Counter::new(watermark)?,
            members,
            entries,
            comments,
            history,
        })
    }
}

fn live(items: &HashMap<Uuid, WorkspaceEntry>, id: Uuid) -> Result<&WorkspaceEntry, DomainError> {
    items
        .get(&id)
        .filter(|entry| !entry.deleted)
        .ok_or(DomainError::NotFound)
}
fn checked(
    items: &HashMap<Uuid, WorkspaceEntry>,
    id: Uuid,
    expected: Counter,
) -> Result<&WorkspaceEntry, DomainError> {
    let entry = items.get(&id).ok_or(DomainError::NotFound)?;
    if entry.version != expected {
        return Err(DomainError::VersionConflict);
    }
    Ok(entry)
}
fn task(item: &Item) -> Result<(&TaskDetails, Status), DomainError> {
    match item {
        Item::Task { details, status } => Ok((details, *status)),
        _ => Err(DomainError::NotFound),
    }
}

fn validate_block_links(
    items: &HashMap<Uuid, WorkspaceEntry>,
    item_id: Uuid,
    new: &Item,
    deleted: bool,
) -> Result<(), DomainError> {
    let Item::Block(block) = new else {
        return Err(DomainError::NotFound);
    };
    let active_children = items.values().any(|entry| {
        !entry.deleted && matches!(&entry.item, Item::Block(child) if child.parent == Some(item_id))
    });
    if active_children && (deleted || !block.kind.is_container()) {
        return Err(DomainError::InvalidInput(
            "move child blocks out of this group first",
        ));
    }
    if deleted || block.kind == BlockKind::Arrow {
        for entry in items
            .values()
            .filter(|entry| !entry.deleted && entry.id != item_id)
        {
            if matches!(&entry.item, Item::Block(other) if other.from == Some(item_id) || other.to == Some(item_id))
            {
                return Err(DomainError::InvalidInput("block has linked arrows"));
            }
        }
    }
    if (deleted || block.kind != BlockKind::Idea) && items.values().any(|entry| matches!(&entry.item, Item::Task { details, .. } if details.idea == Some(item_id))) {
        return Err(DomainError::InvalidInput("idea has linked tasks"));
    }
    if !deleted {
        validate_group_tree(items, item_id, block)?;
        if let Some(encoded) = &block.image {
            let used = items.values().filter(|entry| entry.id != item_id && matches!(&entry.item, Item::Block(value) if value.kind == BlockKind::Image)).count();
            if used >= 16 {
                return Err(DomainError::InvalidInput("room image limit"));
            }
            validate_image(encoded)?;
        }
        for endpoint in [block.from, block.to].into_iter().flatten() {
            if endpoint == item_id
                || !matches!(&live(items, endpoint)?.item, Item::Block(other) if other.kind != BlockKind::Arrow)
            {
                return Err(DomainError::InvalidInput(
                    "arrow must connect visible blocks",
                ));
            }
        }
    }
    Ok(())
}

fn validate_group_tree(
    items: &HashMap<Uuid, WorkspaceEntry>,
    changed_id: Uuid,
    changed: &Block,
) -> Result<(), DomainError> {
    // Substitute the proposed parent when validating descendants as well as the edited block.
    let originals = items.values().filter_map(|entry| match &entry.item {
        Item::Block(block) if entry.id != changed_id && !entry.deleted => Some((entry.id, block)),
        _ => None,
    });
    for (id, block) in originals.chain(std::iter::once((changed_id, changed))) {
        let mut next = block.parent;
        let mut depth = 0;
        while let Some(parent_id) = next {
            depth += 1;
            if parent_id == id || depth > 4 {
                return Err(DomainError::InvalidInput("group cycle or nesting limit"));
            }
            let parent = if parent_id == changed_id {
                changed
            } else {
                let Item::Block(parent) = &live(items, parent_id)?.item else {
                    return Err(DomainError::NotFound);
                };
                parent
            };
            if !parent.kind.is_container() {
                return Err(DomainError::InvalidInput(
                    "parent must be a group or section",
                ));
            }
            next = parent.parent;
        }
    }
    Ok(())
}

fn validate_image(encoded: &str) -> Result<(), DomainError> {
    let invalid = DomainError::InvalidInput("bounded JPEG image required");
    if encoded.len() > 65_536 {
        return Err(invalid);
    }
    let bytes = STANDARD.decode(encoded).map_err(|_| invalid.clone())?;
    if !bytes.starts_with(&[0xff, 0xd8, 0xff]) || !bytes.ends_with(&[0xff, 0xd9]) {
        return Err(invalid);
    }
    let reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Jpeg);
    let (width, height) = reader.into_dimensions().map_err(|_| invalid.clone())?;
    if width == 0 || height == 0 || width > 640 || height > 480 {
        return Err(invalid);
    }
    Ok(())
}

fn validate_task_links(
    items: &HashMap<Uuid, WorkspaceEntry>,
    item_id: Uuid,
    details: &TaskDetails,
    status: Status,
) -> Result<(), RoomError> {
    if let Some(idea) = details.idea {
        if !matches!(&live(items, idea)?.item, Item::Block(block) if block.kind == BlockKind::Idea)
        {
            return Err(DomainError::InvalidInput("task source must be an idea").into());
        }
    }
    let mut stack = details.dependencies.clone();
    let mut visited = HashSet::new();
    while let Some(dependency) = stack.pop() {
        if dependency == item_id {
            return Err(DomainError::InvalidInput("dependency cycle").into());
        }
        if visited.insert(dependency) {
            let (next, _) = task(&live(items, dependency)?.item)?;
            stack.extend(&next.dependencies);
        }
    }
    if status.needs_dependencies() {
        for dependency in &details.dependencies {
            if task(&live(items, *dependency)?.item)?.1 != Status::Done {
                return Err(DomainError::InvalidInput("dependencies must be done").into());
            }
        }
    }
    Ok(())
}

pub(crate) struct Mutation {
    pub id: Uuid,
    pub item: Item,
    pub deleted: bool,
    pub previous: Option<(Item, bool)>,
}

fn new_block(id: Uuid, block: Block) -> Mutation {
    let item = Item::Block(block);
    Mutation {
        id,
        previous: Some((item.clone(), true)),
        item,
        deleted: false,
    }
}

pub(crate) async fn write_item(
    conn: &mut SqliteConnection,
    room: &str,
    actor: &str,
    action: &str,
    version: Counter,
    mutation: Mutation,
) -> Result<(), RoomError> {
    let item_id = mutation.id.to_string();
    sqlx::query("INSERT INTO workspace_items (room_id,id,data,version,deleted,last_actor,last_action) VALUES (?,?,?,?,?,?,?) ON CONFLICT(room_id,id) DO UPDATE SET data=excluded.data,version=excluded.version,deleted=excluded.deleted,last_actor=excluded.last_actor,last_action=excluded.last_action")
        .bind(room).bind(&item_id).bind(json(&mutation.item)?).bind(version.get()).bind(mutation.deleted).bind(actor).bind(action).execute(&mut *conn).await.map_err(storage)?;
    if let Some((previous, deleted)) = mutation.previous {
        sqlx::query("INSERT INTO block_revisions (room_id,item_id,version,previous_data,previous_deleted) VALUES (?,?,?,?,?)")
            .bind(room).bind(&item_id).bind(version.get()).bind(json(&previous)?).bind(deleted).execute(conn).await.map_err(storage)?;
    }
    Ok(())
}

pub(crate) async fn apply(
    conn: &mut SqliteConnection,
    principal: Principal,
    sequence: Counter,
    change: &WorkspaceCommand,
) -> Result<Receipt, RoomError> {
    use WorkspaceCommand::*;
    let room = principal.room_id.to_string();
    let actor = principal.member_id.to_string();
    let items = load(conn, &room).await?;
    if let Planning { command } = change {
        return crate::planning::apply(conn, principal, sequence, items, command).await;
    }
    let block_count = items
        .values()
        .filter(|entry| matches!(entry.item, Item::Block(_)))
        .count();
    if let ImportFile { name, data, x, y } = change {
        let bytes = STANDARD
            .decode(data)
            .map_err(|_| DomainError::InvalidInput("file encoding"))?;
        let used: i64 = sqlx::query_scalar(
            "SELECT coalesce(sum(length(data)),0) FROM workspace_attachments WHERE room_id=?",
        )
        .bind(&room)
        .fetch_one(&mut *conn)
        .await
        .map_err(storage)?;
        if block_count >= 160
            || bytes.is_empty()
            || bytes.len() > MAX_FILE_BYTES
            || used + bytes.len() as i64 > 16 * 1024 * 1024
        {
            return Err(DomainError::InvalidInput("file or room limit").into());
        }
        let resource_id = Uuid::new_v4();
        let block = Block {
            kind: BlockKind::File,
            title: name.clone(),
            text: String::new(),
            x: *x,
            y: *y,
            width: 235,
            height: 110,
            color: Color::Slate,
            from: None,
            to: None,
            parent: None,
            image: None,
            connector: None,
            ink: None,
            attachment: Some(Attachment {
                name: name.clone(),
                size: bytes.len() as u32,
            }),
        };
        write_item(
            conn,
            &room,
            &actor,
            change.event(),
            Counter::ONE,
            new_block(resource_id, block),
        )
        .await?;
        sqlx::query(
            "INSERT INTO workspace_attachments (room_id,item_id,name,data) VALUES (?,?,?,?)",
        )
        .bind(&room)
        .bind(resource_id.to_string())
        .bind(name)
        .bind(bytes)
        .execute(conn)
        .await
        .map_err(storage)?;
        return Ok(Receipt {
            resource_id,
            version: Counter::ONE,
            sequence,
        });
    }
    if let ApplyTemplate { template, position } = change {
        if block_count + 4 > 160 {
            return Err(DomainError::InvalidInput("Holst element limit").into());
        }
        let (title, children) = template.layout();
        let root = Uuid::new_v4();
        let offset = ((block_count / 4) % 4) as u16;
        let frame = Block {
            kind: BlockKind::Section,
            title: title.into(),
            text: String::new(),
            x: position.map_or(32 + offset * 90, |point| point.x),
            y: position.map_or(32 + offset * 170, |point| point.y),
            width: 520,
            height: 215,
            color: Color::Blue,
            from: None,
            to: None,
            parent: None,
            image: None,
            connector: None,
            ink: None,
            attachment: None,
        };
        write_item(
            conn,
            &room,
            &actor,
            change.event(),
            Counter::ONE,
            new_block(root, frame.clone()),
        )
        .await?;
        for (index, (title, kind, text)) in children.into_iter().enumerate() {
            let child = Block {
                kind,
                title: title.into(),
                text: text.into(),
                x: 20 + index as u16 * 164,
                y: 66,
                width: 150,
                height: 120,
                color: Color::Slate,
                parent: Some(root),
                ..frame.clone()
            };
            write_item(
                conn,
                &room,
                &actor,
                change.event(),
                Counter::ONE,
                new_block(Uuid::new_v4(), child),
            )
            .await?;
        }
        return Ok(Receipt {
            resource_id: root,
            version: Counter::ONE,
            sequence,
        });
    }
    if let Comment { item_id, text } = change {
        live(&items, *item_id)?;
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM workspace_comments WHERE room_id = ?")
                .bind(&room)
                .fetch_one(&mut *conn)
                .await
                .map_err(storage)?;
        if count >= 250 {
            return Err(DomainError::InvalidInput("workspace comment limit").into());
        }
        let comment_id = Uuid::new_v4();
        sqlx::query("INSERT INTO workspace_comments (room_id,id,item_id,author_id,text,sequence) VALUES (?,?,?,?,?,?)")
            .bind(&room).bind(comment_id.to_string()).bind(item_id.to_string()).bind(&actor).bind(text).bind(sequence.get()).execute(conn).await.map_err(storage)?;
        return Ok(Receipt {
            resource_id: comment_id,
            version: Counter::ONE,
            sequence,
        });
    }
    let change_item = match change {
        Planning { .. } => unreachable!("handled above"),
        CreateBlock { block } => {
            if block_count >= 160 || block.kind == BlockKind::File {
                return Err(DomainError::InvalidInput("Holst element limit").into());
            }
            new_block(Uuid::new_v4(), block.clone())
        }
        CreateTask { details } => {
            if items
                .values()
                .filter(|entry| matches!(entry.item, Item::Task { .. }))
                .count()
                >= 120
            {
                return Err(DomainError::InvalidInput("workspace task limit").into());
            }
            Mutation {
                id: Uuid::new_v4(),
                item: Item::Task {
                    details: details.clone(),
                    status: Status::Backlog,
                },
                deleted: false,
                previous: None,
            }
        }
        UpdateBlock {
            id,
            expected_version,
            block,
        } => {
            let old = checked(&items, *id, *expected_version)?;
            let Item::Block(before) = &old.item else {
                return Err(DomainError::NotFound.into());
            };
            if old.deleted {
                return Err(DomainError::NotFound.into());
            }
            if before.attachment != block.attachment {
                return Err(DomainError::InvalidInput("attachment metadata is immutable").into());
            }
            Mutation {
                id: *id,
                item: Item::Block(block.clone()),
                deleted: false,
                previous: Some((old.item.clone(), false)),
            }
        }
        DeleteBlock {
            id,
            expected_version,
        } => {
            let old = checked(&items, *id, *expected_version)?;
            if old.deleted || !matches!(&old.item, Item::Block(_)) {
                return Err(DomainError::NotFound.into());
            }
            Mutation {
                id: *id,
                item: old.item.clone(),
                deleted: true,
                previous: Some((old.item.clone(), false)),
            }
        }
        UndoBlock {
            id: item_id,
            expected_version,
        }
        | RedoBlock {
            id: item_id,
            expected_version,
        } => {
            let old = checked(&items, *item_id, *expected_version)?;
            let redo = matches!(change, RedoBlock { .. });
            if !matches!(&old.item, Item::Block(_))
                || old.last_actor != principal.member_id
                || redo != (old.last_action == "workspace.block_undone")
            {
                return Err(DomainError::Forbidden.into());
            }
            let (previous, deleted): (String, bool) = sqlx::query_as("SELECT previous_data,previous_deleted FROM block_revisions WHERE room_id=? AND item_id=? AND version=?")
                .bind(&room).bind(item_id.to_string()).bind(old.version.get()).fetch_one(&mut *conn).await.map_err(storage)?;
            Mutation {
                id: *item_id,
                item: serde_json::from_str(&previous).map_err(storage)?,
                deleted,
                previous: Some((old.item.clone(), old.deleted)),
            }
        }
        UpdateTask {
            id,
            expected_version,
            details,
        } => {
            let (_, status) = task(&checked(&items, *id, *expected_version)?.item)?;
            if status == Status::Done {
                return Err(
                    DomainError::InvalidInput("reopen accepted task before editing").into(),
                );
            }
            Mutation {
                id: *id,
                item: Item::Task {
                    details: details.clone(),
                    status,
                },
                deleted: false,
                previous: None,
            }
        }
        MoveTask {
            id,
            expected_version,
            status,
        } => {
            let (details, current) = task(&checked(&items, *id, *expected_version)?.item)?;
            if !current.permits_move(*status) {
                return Err(DomainError::InvalidInput("task transition").into());
            }
            if current == Status::Done && items.values().any(|entry| matches!(&entry.item, Item::Task { details, status } if status.needs_dependencies() && details.dependencies.contains(id))) {
                return Err(DomainError::InvalidInput("active tasks depend on this result").into());
            }
            Mutation {
                id: *id,
                item: Item::Task {
                    details: details.clone(),
                    status: *status,
                },
                deleted: false,
                previous: None,
            }
        }
        AcceptTask {
            id,
            expected_version,
        } => {
            let (details, status) = task(&checked(&items, *id, *expected_version)?.item)?;
            if status != Status::Review || details.criteria.trim().is_empty() {
                return Err(
                    DomainError::InvalidInput("review and acceptance criteria required").into(),
                );
            }
            Mutation {
                id: *id,
                item: Item::Task {
                    details: details.clone(),
                    status: Status::Done,
                },
                deleted: false,
                previous: None,
            }
        }
        Comment { .. } | ApplyTemplate { .. } | ImportFile { .. } => unreachable!("handled above"),
    };
    match &change_item.item {
        Item::Block(_) => validate_block_links(
            &items,
            change_item.id,
            &change_item.item,
            change_item.deleted,
        )?,
        Item::Task { details, status } => {
            let entering_work = matches!(
                change,
                MoveTask {
                    status: Status::InProgress,
                    ..
                }
            );
            if entering_work && details.assignee.is_none() {
                return Err(
                    DomainError::InvalidInput("assign a member before starting work").into(),
                );
            }
            if let Some(assignee) = details.assignee.filter(|_| {
                entering_work || matches!(change, CreateTask { .. } | UpdateTask { .. })
            }) {
                let eligible: i64 = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM members WHERE room_id = ? AND id = ? AND revoked = 0 AND role != 'observer')")
                    .bind(&room).bind(assignee.to_string()).fetch_one(&mut *conn).await.map_err(storage)?;
                if eligible == 0 {
                    return Err(DomainError::InvalidInput("assignee unavailable").into());
                }
            }
            validate_task_links(&items, change_item.id, details, *status)?;
        }
    }
    let version = items
        .get(&change_item.id)
        .map_or(Ok(Counter::ONE), |entry| entry.version.next())?;
    let resource_id = change_item.id;
    write_item(conn, &room, &actor, change.event(), version, change_item).await?;
    Ok(Receipt {
        resource_id,
        version,
        sequence,
    })
}
