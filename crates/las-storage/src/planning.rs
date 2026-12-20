use std::collections::HashMap;

use las_application::rooms::RoomError;
use las_domain::{
    planning::{self, MemberCapacity, Plan, PlanTask, Planning, PlanningCommand},
    workspace::{BlockKind, Item, Status, TaskDetails, WorkspaceEntry},
    Counter, DomainError, Principal, Receipt,
};
use sqlx::{Row, SqliteConnection};
use uuid::Uuid;

use crate::{
    authorize, counter, decode_member, id, json, storage,
    workspace::{write_item, Mutation},
};

pub(crate) async fn read(conn: &mut SqliteConnection, room: &str) -> Result<Planning, RoomError> {
    let plans: Vec<String> = sqlx::query_scalar(
        "SELECT document FROM workspace_plans WHERE room_id=? ORDER BY rowid DESC",
    )
    .bind(room)
    .fetch_all(&mut *conn)
    .await
    .map_err(storage)?;
    let profiles = sqlx::query("SELECT member_id, version, document FROM workspace_capacity WHERE room_id=? ORDER BY member_id")
        .bind(room).fetch_all(conn).await.map_err(storage)?;
    Ok(Planning {
        plans: plans
            .iter()
            .map(|doc| serde_json::from_str(doc).map_err(storage))
            .collect::<Result<_, _>>()?,
        capacities: profiles
            .into_iter()
            .map(|row| {
                Ok(MemberCapacity {
                    member_id: id(row.try_get("member_id").map_err(storage)?)?,
                    version: counter(&row, "version")?,
                    capacity: serde_json::from_str(row.try_get("document").map_err(storage)?)
                        .map_err(storage)?,
                })
            })
            .collect::<Result<_, RoomError>>()?,
    })
}

fn entry(items: &HashMap<Uuid, WorkspaceEntry>, id: Uuid) -> Result<&WorkspaceEntry, RoomError> {
    items
        .get(&id)
        .filter(|entry| !entry.deleted)
        .ok_or(DomainError::NotFound.into())
}

fn check_version(current: Counter, expected: Counter) -> Result<(), RoomError> {
    if current != expected {
        return Err(DomainError::VersionConflict.into());
    }
    Ok(())
}

async fn store_plan(conn: &mut SqliteConnection, room: &str, plan: &Plan) -> Result<(), RoomError> {
    sqlx::query("UPDATE workspace_plans SET document=?,version=? WHERE room_id=? AND id=?")
        .bind(json(plan)?)
        .bind(plan.version.get())
        .bind(room)
        .bind(plan.id.to_string())
        .execute(conn)
        .await
        .map_err(storage)?;
    Ok(())
}

pub(crate) async fn apply(
    conn: &mut SqliteConnection,
    principal: Principal,
    sequence: Counter,
    items: HashMap<Uuid, WorkspaceEntry>,
    command: &PlanningCommand,
) -> Result<Receipt, RoomError> {
    let room = principal.room_id.to_string();
    let actor = principal.member_id.to_string();
    let (resource_id, version) = match command {
        PlanningCommand::Publish { proposal } => {
            for (i, source) in proposal.sources.iter().enumerate() {
                let source_entry = entry(&items, source.id)?;
                check_version(source_entry.version, source.version)?;
                if !matches!(&source_entry.item, Item::Block(block) if matches!(block.kind, BlockKind::Idea | BlockKind::Text | BlockKind::Note) && (i != 0 || block.kind == BlockKind::Idea))
                {
                    return Err(DomainError::InvalidInput(
                        "selected context must start with a Holst idea",
                    )
                    .into());
                }
            }
            let task_count = items
                .values()
                .filter(|item| matches!(item.item, Item::Task { .. }))
                .count();
            let plan_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM workspace_plans WHERE room_id=?")
                    .bind(&room)
                    .fetch_one(&mut *conn)
                    .await
                    .map_err(storage)?;
            if task_count + proposal.tasks.len() > 120 || plan_count >= 20 {
                return Err(DomainError::InvalidInput("workspace planning limit").into());
            }
            let ids: Vec<_> = proposal.tasks.iter().map(|_| Uuid::new_v4()).collect();
            let mut linked_tasks = Vec::with_capacity(ids.len());
            for (task, &task_id) in proposal.tasks.iter().zip(&ids) {
                let details = TaskDetails {
                    title: task.title.clone(),
                    description: format!("{}\n\nРезультат: {}", task.description, task.deliverable),
                    criteria: task.criteria.clone(),
                    priority: task.priority,
                    tags: task.tags.clone(),
                    assignee: None,
                    dependencies: task.depends_on.iter().map(|&i| ids[i]).collect(),
                    idea: Some(proposal.sources[0].id),
                };
                write_item(
                    conn,
                    &room,
                    &actor,
                    command.event(),
                    Counter::ONE,
                    Mutation {
                        id: task_id,
                        item: Item::Task {
                            details,
                            status: Status::Backlog,
                        },
                        deleted: false,
                        previous: None,
                    },
                )
                .await?;
                linked_tasks.push(PlanTask {
                    id: task_id,
                    tools: task.tools.clone(),
                    resources: task.resources.clone(),
                    seen_version: Counter::ONE,
                });
            }
            let plan = Plan {
                id: Uuid::new_v4(),
                sources: proposal.sources.clone(),
                architecture: proposal.architecture.clone(),
                contract: proposal.contract.clone(),
                version: Counter::ONE,
                tasks: linked_tasks,
            };
            sqlx::query("INSERT INTO workspace_plans(room_id,id,version,document) VALUES(?,?,?,?)")
                .bind(&room)
                .bind(plan.id.to_string())
                .bind(plan.version.get())
                .bind(json(&plan)?)
                .execute(conn)
                .await
                .map_err(storage)?;
            (plan.id, plan.version)
        }
        PlanningCommand::ReviseContract {
            plan_id,
            expected_version,
            contract,
        } => {
            let mut plan = read(conn, &room)
                .await?
                .plans
                .into_iter()
                .find(|plan| plan.id == *plan_id)
                .ok_or(DomainError::NotFound)?;
            check_version(plan.version, *expected_version)?;
            if plan.contract == *contract {
                return Err(DomainError::InvalidInput("contract unchanged").into());
            }
            plan.version = plan.version.next()?;
            plan.contract = contract.clone();
            store_plan(conn, &room, &plan).await?;
            (plan.id, plan.version)
        }
        PlanningCommand::Acknowledge {
            plan_id,
            task_id,
            expected_version,
        } => {
            let mut plan = read(conn, &room)
                .await?
                .plans
                .into_iter()
                .find(|plan| plan.id == *plan_id)
                .ok_or(DomainError::NotFound)?;
            check_version(plan.version, *expected_version)?;
            let Item::Task { details, .. } = &entry(&items, *task_id)?.item else {
                return Err(DomainError::NotFound.into());
            };
            if details.assignee != Some(principal.member_id)
                && !planning::may_publish(authorize(conn, principal).await?)
            {
                return Err(DomainError::Forbidden.into());
            }
            let task = plan
                .tasks
                .iter_mut()
                .find(|task| task.id == *task_id)
                .ok_or(DomainError::NotFound)?;
            if task.seen_version == plan.version {
                return Err(DomainError::InvalidInput("contract already acknowledged").into());
            }
            task.seen_version = plan.version;
            store_plan(conn, &room, &plan).await?;
            (*task_id, plan.version)
        }
        PlanningCommand::SetCapacity {
            capacity,
            expected_version,
        } => {
            let stored = sqlx::query(
                "SELECT version FROM workspace_capacity WHERE room_id=? AND member_id=?",
            )
            .bind(&room)
            .bind(&actor)
            .fetch_optional(&mut *conn)
            .await
            .map_err(storage)?
            .as_ref()
            .map(|row| counter(row, "version"))
            .transpose()?;
            if stored != *expected_version {
                return Err(DomainError::VersionConflict.into());
            }
            let version = stored
                .map(Counter::next)
                .transpose()?
                .unwrap_or(Counter::ONE);
            sqlx::query("INSERT INTO workspace_capacity(room_id,member_id,version,document) VALUES(?,?,?,?) ON CONFLICT(room_id,member_id) DO UPDATE SET version=excluded.version,document=excluded.document")
                .bind(&room).bind(&actor).bind(version.get()).bind(json(capacity)?).execute(conn).await.map_err(storage)?;
            (principal.member_id, version)
        }
        PlanningCommand::Assign {
            task_id,
            member_id,
            expected_version,
        } => {
            let task = entry(&items, *task_id)?;
            check_version(task.version, *expected_version)?;
            let Item::Task { details, status } = &task.item else {
                return Err(DomainError::NotFound.into());
            };
            if details.assignee == Some(*member_id) {
                return Err(DomainError::InvalidInput("already assigned").into());
            }
            let members = sqlx::query("SELECT * FROM members WHERE room_id=?")
                .bind(&room)
                .fetch_all(&mut *conn)
                .await
                .map_err(storage)?
                .into_iter()
                .map(decode_member)
                .collect::<Result<Vec<_>, _>>()?;
            let planning = read(conn, &room).await?;
            let mut details = details.clone();
            let status = *status;
            let version = task.version.next()?;
            let entries: Vec<_> = items.into_values().collect();
            if !planning::suggest(*task_id, &entries, &members, &planning)
                .iter()
                .any(|member| member.member_id == *member_id)
            {
                return Err(DomainError::InvalidInput("assignee is no longer eligible").into());
            }
            details.assignee = Some(*member_id);
            write_item(
                conn,
                &room,
                &actor,
                command.event(),
                version,
                Mutation {
                    id: *task_id,
                    item: Item::Task { details, status },
                    deleted: false,
                    previous: None,
                },
            )
            .await?;
            (*task_id, version)
        }
    };
    Ok(Receipt {
        resource_id,
        version,
        sequence,
    })
}
