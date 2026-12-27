use std::collections::{HashMap, HashSet};

use las_domain::{
    planning::assignable,
    workspace::{Item, Status, TaskDetails, WorkspaceEntry},
    Role,
};
use las_protocol::lasp::{
    self, ActiveReport, ChangeSet, Frame, Operation, PatchUpload, Submission, TaskReport,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqliteConnection};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

use crate::{
    network::{authenticated, now, Authenticated, Authority},
    *,
};

type BridgeResult<T> = Result<T, &'static str>;
const ACCEPTED: &str = "accepted";

mod events;

fn internal<T>(result: Result<T, impl std::fmt::Debug>) -> BridgeResult<T> {
    result.map_err(|_| "INTERNAL")
}

fn expires(at: i64) -> BridgeResult<String> {
    internal(internal(OffsetDateTime::from_unix_timestamp(at))?.format(&Rfc3339))
}

async fn identity(
    conn: &mut SqliteConnection,
    room: Uuid,
    credential: &str,
) -> BridgeResult<Authenticated> {
    let auth = authenticated(conn, credential)
        .await
        .map_err(|_| "UNAUTHENTICATED")?;
    if auth.principal.room_id != room
        || !assignable(
            authorize(conn, auth.principal)
                .await
                .map_err(|_| "FORBIDDEN")?,
        )
    {
        return Err("FORBIDDEN");
    }
    Ok(auth)
}

#[derive(Deserialize)]
struct TaskVersion {
    task_id: Uuid,
    expected_task_version: Counter,
}

#[derive(Deserialize)]
struct AttemptKey {
    task_id: Uuid,
    attempt_id: Uuid,
}

#[derive(sqlx::FromRow)]
struct Attempt {
    task_id: String,
    attempt_id: String,
    member_id: String,
    device_id: String,
    task_version: i64,
    contract_id: Option<String>,
    contract_version: Option<i64>,
    expires_at: i64,
    state: String,
    progress: Option<f64>,
    message: Option<String>,
}

impl Attempt {
    fn matches(
        &self,
        entry: &WorkspaceEntry,
        contract: Option<&las_domain::planning::Plan>,
    ) -> bool {
        self.task_version == entry.version.get()
            && self.contract_id == contract.map(|plan| plan.id.to_string())
            && self.contract_version == contract.map(|plan| plan.version.get())
    }

    fn owned_by(&self, auth: &Authenticated) -> bool {
        self.member_id == auth.principal.member_id.to_string()
            && self.device_id == auth.device_id.to_string()
    }
}

fn eligible(
    entries: &HashMap<Uuid, WorkspaceEntry>,
    task: Uuid,
    member: Uuid,
) -> Option<(&WorkspaceEntry, &TaskDetails)> {
    let entry = entries.get(&task).filter(|entry| !entry.deleted)?;
    let Item::Task {
        status: Status::Ready | Status::InProgress,
        details,
    } = &entry.item
    else {
        return None;
    };
    (details.assignee == Some(member)
        && details.dependencies.iter().all(|dependency| {
            entries.get(dependency).is_some_and(|entry| {
                !entry.deleted
                    && matches!(
                        entry.item,
                        Item::Task {
                            status: Status::Done,
                            ..
                        }
                    )
            })
        }))
    .then_some((entry, details))
}

struct Scope {
    tasks: HashMap<Uuid, WorkspaceEntry>,
    plans: Vec<las_domain::planning::Plan>,
}

impl Scope {
    async fn load(conn: &mut SqliteConnection, room: &str) -> BridgeResult<Self> {
        let tasks = internal(workspace::load_tasks(conn, room).await)?;
        let plans = internal(crate::planning::read(conn, room).await)?.plans;
        Ok(Self { tasks, plans })
    }

    fn contract(&self, task: Uuid) -> Option<&las_domain::planning::Plan> {
        self.plans
            .iter()
            .find(|plan| plan.tasks.iter().any(|linked| linked.id == task))
    }

    fn current(&self, row: &Attempt, member: Uuid) -> bool {
        let Ok(task) = Uuid::parse_str(&row.task_id) else {
            return false;
        };
        eligible(&self.tasks, task, member)
            .is_some_and(|(entry, _)| row.matches(entry, self.contract(task)))
    }
}

async fn attempt(
    conn: &mut SqliteConnection,
    room: &str,
    task: Uuid,
) -> BridgeResult<Option<Attempt>> {
    internal(
        sqlx::query_as("SELECT * FROM lasp_attempts WHERE room_id=? AND task_id=?")
            .bind(room)
            .bind(task.to_string())
            .fetch_optional(conn)
            .await,
    )
}

async fn require_attempt(
    conn: &mut SqliteConnection,
    auth: &Authenticated,
    scope: &Scope,
    key: &AttemptKey,
) -> BridgeResult<()> {
    let row = attempt(conn, &auth.principal.room_id.to_string(), key.task_id)
        .await?
        .ok_or("STALE_ATTEMPT")?;
    if row.attempt_id != key.attempt_id.to_string()
        || !row.owned_by(auth)
        || row.state != "active"
        || !scope.current(&row, auth.principal.member_id)
    {
        return Err("STALE_ATTEMPT");
    }
    if row.expires_at <= now() {
        return Err("LEASE_EXPIRED");
    }
    Ok(())
}

impl SqliteRoomRepository {
    pub async fn lasp_identity(&self, room: Uuid, credential: &str) -> BridgeResult<Uuid> {
        let mut tx = internal(self.pool.begin().await)?;
        let auth = identity(&mut tx, room, credential).await?;
        Ok(auth.device_id)
    }

    pub async fn lasp_request(&self, credential: &str, frame: &Frame) -> BridgeResult<Value> {
        use Operation::*;
        let writes = !matches!(frame.operation, Connect | Heartbeat | GetTasks | GetContext);
        let mut tx = if writes {
            internal(self.writer().await)?
        } else {
            internal(self.pool.begin().await)?
        };
        let auth = identity(&mut tx, frame.room_id, credential).await?;
        if frame.agent_id != auth.device_id {
            return Err("FORBIDDEN");
        }
        match frame.operation {
            Connect => return Err("INVALID_STATE"),
            Heartbeat => return Ok(json!({"status":ACCEPTED})),
            _ => {}
        }
        let room = frame.room_id.to_string();
        let device = auth.device_id.to_string();
        let command = frame.message_id.to_string();
        let mut payload = frame.payload.clone();
        payload.sort_all_objects();
        let fingerprint = hex::encode(Sha256::digest(
            json!([frame.operation, payload]).to_string(),
        ));
        if writes {
            if let Some((previous, response)) = internal(sqlx::query_as::<_, (String,String)>("SELECT fingerprint,response FROM lasp_receipts WHERE room_id=? AND device_id=? AND message_id=?")
                .bind(&room).bind(&device).bind(&command).fetch_optional(&mut *tx).await)? {
                if previous != fingerprint { return Err("IDEMPOTENCY_CONFLICT"); }
                return internal(serde_json::from_str(&response));
            }
        }
        let scope = Scope::load(&mut tx, &room).await?;
        let response = dispatch(&mut tx, &auth, &scope, frame).await?;
        if writes {
            events::capture_room(&mut tx, frame.room_id).await?;
        }
        if writes {
            internal(sqlx::query("INSERT INTO lasp_receipts(room_id,device_id,message_id,fingerprint,response) VALUES(?,?,?,?,?)")
                .bind(&room).bind(&device).bind(&command).bind(&fingerprint).bind(response.to_string()).execute(&mut *tx).await)?;
        }
        internal(tx.commit().await)?;
        Ok(response)
    }

    pub async fn lasp_upload_patch(
        &self,
        room: Uuid,
        credential: &str,
        upload: PatchUpload,
    ) -> BridgeResult<Uuid> {
        if upload.patch.is_empty()
            || upload.patch.len() > lasp::PATCH_LIMIT
            || !upload.patch.starts_with("diff --git ")
            || upload.patch.contains('\0')
        {
            return Err("INVALID_MESSAGE");
        }
        let mut tx = internal(self.writer().await)?;
        let auth = identity(&mut tx, room, credential).await?;
        let room = room.to_string();
        let scope = Scope::load(&mut tx, &room).await?;
        let attempt_id = upload.attempt_id.to_string();
        let artifact_id = upload.artifact_id.to_string();
        let existing = internal(
            sqlx::query_as::<_, (String, String)>(
                "SELECT id,patch FROM lasp_artifacts WHERE room_id=? AND attempt_id=?",
            )
            .bind(&room)
            .bind(&attempt_id)
            .fetch_optional(&mut *tx)
            .await,
        )?;
        let key = AttemptKey {
            task_id: upload.task_id,
            attempt_id: upload.attempt_id,
        };
        let repeat = existing
            .as_ref()
            .is_some_and(|(id, patch)| *id == artifact_id && *patch == upload.patch);
        if repeat
            && attempt(&mut tx, &room, key.task_id)
                .await?
                .is_some_and(|row| {
                    row.attempt_id == attempt_id
                        && row.state == "completed"
                        && row.owned_by(&auth)
                        && scope.current(&row, auth.principal.member_id)
                })
        {
            return Ok(upload.artifact_id);
        }
        require_attempt(&mut tx, &auth, &scope, &key).await?;
        if let Some((id, patch)) = existing {
            if id == artifact_id && patch == upload.patch {
                return Ok(upload.artifact_id);
            }
            return Err("CONFLICT");
        }
        let result = internal(sqlx::query("INSERT INTO lasp_artifacts(room_id,attempt_id,id,patch) VALUES(?,?,?,?) ON CONFLICT DO NOTHING")
            .bind(&room).bind(&attempt_id).bind(&artifact_id).bind(upload.patch).execute(&mut *tx).await)?;
        if result.rows_affected() != 1 {
            return Err("CONFLICT");
        }
        internal(tx.commit().await)?;
        Ok(upload.artifact_id)
    }

    pub async fn lasp_local_submissions(&self, room: Uuid, task: Uuid) -> BridgeResult<TaskReport> {
        let principal = self.local_principal(room).await.map_err(|_| "FORBIDDEN")?;
        self.lasp_submissions(Authority::Local(principal), task)
            .await
    }

    pub async fn lasp_session_submissions(
        &self,
        room_id: Uuid,
        credential: &str,
        task: Uuid,
    ) -> BridgeResult<TaskReport> {
        self.lasp_submissions(
            Authority::Session {
                room_id,
                credential,
            },
            task,
        )
        .await
    }

    async fn lasp_submissions(
        &self,
        authority: Authority<'_>,
        task: Uuid,
    ) -> BridgeResult<TaskReport> {
        let mut tx = internal(self.pool.begin().await)?;
        let principal = authority.resolve(&mut tx).await.map_err(|_| "FORBIDDEN")?;
        let role = authorize(&mut tx, principal)
            .await
            .map_err(|_| "FORBIDDEN")?;
        let room = principal.room_id.to_string();
        let scope = Scope::load(&mut tx, &room).await?;
        let Some(WorkspaceEntry {
            item: Item::Task { details, .. },
            deleted: false,
            ..
        }) = scope.tasks.get(&task)
        else {
            return Err("NOT_FOUND");
        };
        if !matches!(role, Role::Host | Role::TeamLead | Role::Reviewer)
            && !(role == Role::Developer && details.assignee == Some(principal.member_id))
        {
            return Err("FORBIDDEN");
        }
        let mut active = None;
        if let Some(row) = attempt(&mut tx, &room, task)
            .await?
            .filter(|row| row.state == "active" && row.expires_at > now())
        {
            let member_id = internal(id(row.member_id.clone()))?;
            let owner = Principal {
                room_id: principal.room_id,
                member_id,
            };
            if scope.current(&row, member_id)
                && authorize(&mut tx, owner).await.is_ok_and(assignable)
            {
                active = Some(ActiveReport {
                    member_id,
                    lease_expires_at: expires(row.expires_at)?,
                    progress: row.progress,
                    message: row.message,
                });
            }
        }
        let rows = internal(sqlx::query("SELECT r.*,a.patch,EXISTS(SELECT 1 FROM lasp_review_queue q WHERE q.room_id=r.room_id AND q.attempt_id=r.attempt_id AND q.state='queued') AS review_queued FROM lasp_results r LEFT JOIN lasp_artifacts a ON a.room_id=r.room_id AND a.attempt_id=r.attempt_id AND r.change_id IS NOT NULL WHERE r.room_id=? AND r.task_id=? ORDER BY r.rowid DESC LIMIT 4")
            .bind(&room).bind(task.to_string()).fetch_all(&mut *tx).await)?;
        let submissions = rows
            .into_iter()
            .map(|row| {
                let contract: Option<String> = internal(row.try_get("change_set"))?;
                let summary: Option<String> = internal(row.try_get("summary"))?;
                Ok(Submission {
                    id: internal(id(internal(row.try_get("attempt_id"))?))?,
                    member_id: internal(id(internal(row.try_get("member_id"))?))?,
                    summary: summary.unwrap_or_default(),
                    completed: internal(row.try_get("completed"))?,
                    change_set: internal(
                        contract.as_deref().map(serde_json::from_str).transpose(),
                    )?,
                    patch: internal(row.try_get("patch"))?,
                    review_queued: internal(row.try_get("review_queued"))?,
                })
            })
            .collect::<BridgeResult<_>>()?;
        Ok(TaskReport {
            active,
            submissions,
        })
    }
}

async fn tasks_page(
    conn: &mut SqliteConnection,
    auth: &Authenticated,
    scope: &Scope,
    frame: &Frame,
) -> BridgeResult<Value> {
    let limit = frame.payload["limit"]
        .as_u64()
        .filter(|n| (1..=100).contains(n))
        .ok_or("INVALID_MESSAGE")? as usize;
    let cursor = internal(
        frame
            .payload
            .get("cursor")
            .and_then(Value::as_str)
            .map(Uuid::parse_str)
            .transpose(),
    )
    .map_err(|_| "INVALID_MESSAGE")?;
    let member = auth.principal.member_id;
    let room = auth.principal.room_id.to_string();
    let mut matching: Vec<_> = scope
        .tasks
        .keys()
        .filter(|id| cursor.is_none_or(|cursor| **id > cursor))
        .filter_map(|id| eligible(&scope.tasks, *id, member))
        .collect();
    matching.sort_by_key(|(entry, _)| entry.id);
    let has_more = matching.len() > limit;
    let mut tasks = Vec::new();
    let mut next = None;
    for (entry, details) in matching.into_iter().take(limit) {
        let row = attempt(conn, &room, entry.id).await?;
        let mut value =
            json!({"task_id":entry.id,"title":details.title,"task_version":entry.version});
        if let Some(row) = row.filter(|row| {
            row.owned_by(auth)
                && row.state == "active"
                && row.expires_at > now()
                && row.matches(entry, scope.contract(entry.id))
        }) {
            value["active_attempt"] =
                json!({"attempt_id":row.attempt_id,"lease_expires_at":expires(row.expires_at)?});
        }
        tasks.push(value);
        next = Some(entry.id.to_string());
    }
    Ok(json!({"status":ACCEPTED,"tasks":tasks,"next_cursor":next.filter(|_| has_more)}))
}

async fn start_attempt(
    conn: &mut SqliteConnection,
    auth: &Authenticated,
    scope: &Scope,
    input: TaskVersion,
) -> BridgeResult<Value> {
    let room = auth.principal.room_id.to_string();
    let member = auth.principal.member_id;
    let (entry, _) = eligible(&scope.tasks, input.task_id, member).ok_or("FORBIDDEN")?;
    if entry.version != input.expected_task_version {
        return Err("CONFLICT");
    }
    let contract = scope.contract(input.task_id);
    let at = now();
    if let Some(row) = attempt(conn, &room, input.task_id).await? {
        if row.matches(entry, contract)
            && (row.state == "completed" || (row.state == "active" && row.expires_at > at))
        {
            return Err("CONFLICT");
        }
    }
    let rows: Vec<Attempt> = internal(sqlx::query_as("SELECT * FROM lasp_attempts WHERE room_id=? AND device_id=? AND state='active' AND expires_at>?")
        .bind(&room).bind(auth.device_id.to_string()).bind(at).fetch_all(&mut *conn).await)?;
    if rows.iter().filter(|row| scope.current(row, member)).count() >= 4 {
        return Err("CONFLICT");
    }
    let count: i64 = internal(
        sqlx::query_scalar("SELECT COUNT(*) FROM lasp_results WHERE room_id=? AND task_id=?")
            .bind(&room)
            .bind(input.task_id.to_string())
            .fetch_one(&mut *conn)
            .await,
    )?;
    if count >= 16 {
        return Err("RESOURCE_LIMIT");
    }
    internal(sqlx::query("DELETE FROM lasp_artifacts WHERE room_id=? AND attempt_id IN (SELECT attempt_id FROM lasp_attempts WHERE room_id=? AND task_id=?) AND NOT EXISTS (SELECT 1 FROM lasp_results r WHERE r.room_id=lasp_artifacts.room_id AND r.attempt_id=lasp_artifacts.attempt_id AND r.change_id IS NOT NULL)")
        .bind(&room).bind(&room).bind(input.task_id.to_string()).execute(&mut *conn).await)?;
    let id = Uuid::new_v4();
    let deadline = at + lasp::LEASE_SECONDS;
    internal(sqlx::query("INSERT INTO lasp_attempts(room_id,task_id,attempt_id,member_id,device_id,task_version,contract_id,contract_version,expires_at,state) VALUES(?,?,?,?,?,?,?,?,?,'active') ON CONFLICT(room_id,task_id) DO UPDATE SET attempt_id=excluded.attempt_id,member_id=excluded.member_id,device_id=excluded.device_id,task_version=excluded.task_version,contract_id=excluded.contract_id,contract_version=excluded.contract_version,expires_at=excluded.expires_at,state='active',progress=NULL,message=NULL")
        .bind(&room).bind(input.task_id.to_string()).bind(id.to_string()).bind(member.to_string()).bind(auth.device_id.to_string())
        .bind(entry.version.get()).bind(contract.map(|plan| plan.id.to_string())).bind(contract.map(|plan| plan.version.get())).bind(deadline).execute(conn).await)?;
    Ok(json!({"status":ACCEPTED,"attempt_id":id,"lease_expires_at":expires(deadline)?}))
}

async fn dispatch(
    conn: &mut SqliteConnection,
    auth: &Authenticated,
    scope: &Scope,
    frame: &Frame,
) -> BridgeResult<Value> {
    use Operation::*;
    match frame.operation {
        GetTasks => return tasks_page(conn, auth, scope, frame).await,
        TaskStarted => return start_attempt(conn, auth, scope, frame.payload()?).await,
        ErrorReport => return diagnostic(conn, auth, scope, frame).await,
        _ => {}
    }
    let key: AttemptKey = frame.payload()?;
    require_attempt(conn, auth, scope, &key).await?;
    let room = frame.room_id.to_string();
    let attempt_id = key.attempt_id.to_string();
    match frame.operation {
        GetContext => context(scope, auth, &key, frame),
        ProgressUpdate => {
            let message = frame.payload["message"].as_str().ok_or("INVALID_MESSAGE")?;
            bounded(message, 2000)?;
            let deadline = now() + lasp::LEASE_SECONDS;
            internal(sqlx::query("UPDATE lasp_attempts SET expires_at=?,progress=?,message=? WHERE room_id=? AND attempt_id=?")
                .bind(deadline).bind(frame.payload["progress"].as_f64()).bind(message).bind(&room).bind(&attempt_id).execute(conn).await)?;
            Ok(json!({"status":ACCEPTED,"lease_expires_at":expires(deadline)?}))
        }
        SubmitChanges | SubmitResult => submit(conn, auth, key, frame).await,
        RequestReview => {
            let change: Uuid = serde_json::from_value(frame.payload["change_set_id"].clone())
                .map_err(|_| "INVALID_MESSAGE")?;
            let exists: bool = internal(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM lasp_results WHERE room_id=? AND attempt_id=? AND change_id=?)")
                .bind(&room).bind(&attempt_id).bind(change.to_string()).fetch_one(&mut *conn).await)?;
            if !exists {
                return Err("NOT_FOUND");
            }
            let id = Uuid::new_v4();
            internal(sqlx::query("INSERT INTO lasp_review_queue(room_id,attempt_id,change_id,id) VALUES(?,?,?,?) ON CONFLICT DO NOTHING")
                .bind(&room).bind(&attempt_id).bind(change.to_string()).bind(id.to_string()).execute(&mut *conn).await)?;
            let id: String = internal(
                sqlx::query_scalar(
                    "SELECT id FROM lasp_review_queue WHERE room_id=? AND attempt_id=?",
                )
                .bind(&room)
                .bind(&attempt_id)
                .fetch_one(conn)
                .await,
            )?;
            Ok(json!({"status":ACCEPTED,"resource_id":id}))
        }
        TaskCompleted => {
            let submission: Uuid = serde_json::from_value(frame.payload["submission_id"].clone())
                .map_err(|_| "INVALID_MESSAGE")?;
            let result = internal(sqlx::query("UPDATE lasp_results SET completed=1 WHERE room_id=? AND attempt_id=? AND summary_id=? AND completed=0")
                .bind(&room).bind(&attempt_id).bind(submission.to_string()).execute(&mut *conn).await)?;
            if result.rows_affected() != 1 {
                return Err("INVALID_STATE");
            }
            internal(
                sqlx::query(
                    "UPDATE lasp_attempts SET state='completed' WHERE room_id=? AND attempt_id=?",
                )
                .bind(&room)
                .bind(&attempt_id)
                .execute(conn)
                .await,
            )?;
            Ok(json!({"status":ACCEPTED}))
        }
        CancelTask => {
            internal(
                sqlx::query(
                    "UPDATE lasp_attempts SET state='cancelled' WHERE room_id=? AND attempt_id=?",
                )
                .bind(&room)
                .bind(&attempt_id)
                .execute(conn)
                .await,
            )?;
            Ok(json!({"status":ACCEPTED}))
        }
        _ => Err("INVALID_STATE"),
    }
}

async fn diagnostic(
    conn: &mut SqliteConnection,
    auth: &Authenticated,
    scope: &Scope,
    frame: &Frame,
) -> BridgeResult<Value> {
    let key = if frame.payload.get("task_id").is_some() {
        let key: AttemptKey = frame.payload()?;
        require_attempt(conn, auth, scope, &key).await?;
        Some(key)
    } else {
        None
    };
    let message = frame.payload["message"].as_str().ok_or("INVALID_MESSAGE")?;
    bounded(message, 2000)?;
    let code = frame.payload["code"].as_str().ok_or("INVALID_MESSAGE")?;
    internal(sqlx::query("INSERT INTO lasp_diagnostics(room_id,device_id,message_id,code,task_id,attempt_id,created_at) VALUES(?,?,?,?,?,?,?)")
        .bind(frame.room_id.to_string()).bind(auth.device_id.to_string()).bind(frame.message_id.to_string()).bind(code)
        .bind(key.as_ref().map(|key| key.task_id.to_string())).bind(key.map(|key| key.attempt_id.to_string())).bind(now()).execute(&mut *conn).await)?;
    internal(sqlx::query("DELETE FROM lasp_diagnostics WHERE room_id=? AND device_id=? AND rowid NOT IN (SELECT rowid FROM lasp_diagnostics WHERE room_id=? AND device_id=? ORDER BY rowid DESC LIMIT 100)")
        .bind(frame.room_id.to_string()).bind(auth.device_id.to_string()).bind(frame.room_id.to_string()).bind(auth.device_id.to_string()).execute(conn).await)?;
    Ok(json!({"status":ACCEPTED}))
}

fn context(
    scope: &Scope,
    auth: &Authenticated,
    key: &AttemptKey,
    frame: &Frame,
) -> BridgeResult<Value> {
    let requested = frame.payload["scope"].as_array().ok_or("INVALID_MESSAGE")?;
    if requested.iter().any(|item| item == "files") {
        return Err("FORBIDDEN");
    }
    let (entry, details) =
        eligible(&scope.tasks, key.task_id, auth.principal.member_id).ok_or("FORBIDDEN")?;
    let mut data = serde_json::Map::new();
    let mut versions = Vec::new();
    if requested.iter().any(|item| item == "task") {
        data.insert("task".into(), json!({"title": details.title, "description": details.description, "criteria": details.criteria, "tags": details.tags}));
        versions
            .push(json!({"resource_type":"task","resource_id":entry.id,"version":entry.version}));
    }
    if let Some(plan) = scope
        .contract(entry.id)
        .filter(|_| requested.iter().any(|item| item == "contracts"))
    {
        data.insert("contract".into(), json!(plan.contract));
        versions
            .push(json!({"resource_type":"contract","resource_id":plan.id,"version":plan.version}));
    }
    let instructions = internal(serde_json::to_string_pretty(&data))?;
    if instructions.len() > 16_000 {
        return Err("RESOURCE_LIMIT");
    }
    Ok(
        json!({"status":ACCEPTED,"bundle_id":Uuid::new_v4(),"instructions":instructions,"artifact_ids":[],"source_versions":versions,"token_budget":16_000}),
    )
}

fn bounded(text: &str, limit: usize) -> BridgeResult<()> {
    if text.trim().is_empty()
        || text.len() > limit
        || text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t' | '\r'))
    {
        return Err("INVALID_MESSAGE");
    }
    Ok(())
}

async fn submit(
    conn: &mut SqliteConnection,
    auth: &Authenticated,
    key: AttemptKey,
    frame: &Frame,
) -> BridgeResult<Value> {
    let room = frame.room_id.to_string();
    let attempt_id = key.attempt_id.to_string();
    let resource = Uuid::new_v4();
    let query = match frame.operation {
        Operation::SubmitChanges => {
            let change: ChangeSet =
                internal(serde_json::from_value(frame.payload["change_set"].clone()))
                    .map_err(|_| "INVALID_MESSAGE")?;
            if !lasp::object_id(&change.base_commit)
                || !lasp::object_id(&change.head_commit)
                || change.base_commit.len() != change.head_commit.len()
                || change.base_commit.eq_ignore_ascii_case(&change.head_commit)
                || !lasp::safe_branch(&change.branch)
                || change
                    .changed_files
                    .iter()
                    .any(|file| !lasp::safe_path(file))
                || change
                    .changed_files
                    .iter()
                    .map(|file| file.to_lowercase())
                    .collect::<HashSet<_>>()
                    .len()
                    != change.changed_files.len()
            {
                return Err("INVALID_MESSAGE");
            }
            let [artifact] = change.artifact_ids.as_slice() else {
                return Err("INVALID_STATE");
            };
            let owned: bool = internal(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM lasp_artifacts WHERE room_id=? AND attempt_id=? AND id=?)")
                .bind(&room).bind(&attempt_id).bind(artifact.to_string()).fetch_one(&mut *conn).await)?;
            if !owned {
                return Err("NOT_FOUND");
            }
            sqlx::query("INSERT INTO lasp_results(room_id,task_id,attempt_id,member_id,change_id,change_set) VALUES(?,?,?,?,?,?) ON CONFLICT(room_id,attempt_id) DO UPDATE SET change_id=excluded.change_id,change_set=excluded.change_set WHERE lasp_results.change_id IS NULL")
                .bind(&room).bind(key.task_id.to_string()).bind(&attempt_id).bind(auth.principal.member_id.to_string())
                .bind(resource.to_string()).bind(internal(serde_json::to_string(&change))?)
        }
        Operation::SubmitResult => {
            let summary = frame.payload["summary"].as_str().ok_or("INVALID_MESSAGE")?;
            bounded(summary, 16_000)?;
            if frame.payload["artifact_ids"] != json!([])
                || frame.payload["test_report_ids"] != json!([])
            {
                return Err("INVALID_STATE");
            }
            sqlx::query("INSERT INTO lasp_results(room_id,task_id,attempt_id,member_id,summary_id,summary) VALUES(?,?,?,?,?,?) ON CONFLICT(room_id,attempt_id) DO UPDATE SET summary_id=excluded.summary_id,summary=excluded.summary WHERE lasp_results.summary_id IS NULL")
                .bind(&room).bind(key.task_id.to_string()).bind(&attempt_id).bind(auth.principal.member_id.to_string())
                .bind(resource.to_string()).bind(summary)
        }
        _ => return Err("INVALID_STATE"),
    };
    let result = internal(query.execute(conn).await)?;
    if result.rows_affected() != 1 {
        return Err("CONFLICT");
    }
    Ok(json!({"status":ACCEPTED,"resource_id":resource}))
}
