use std::collections::BTreeMap;

use las_protocol::lasp::{Frame, Operation};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{Row, SqliteConnection};
use uuid::Uuid;

use super::{identity, internal, Attempt, BridgeResult, Scope};
use crate::{authorize, id, network::now, Counter, Principal, SqliteRoomRepository};

#[derive(Default, Serialize, Deserialize, PartialEq, Eq)]
struct Snapshot {
    tasks: BTreeMap<Uuid, Counter>,
    attempts: BTreeMap<Uuid, Uuid>,
    #[serde(default)]
    allowed: bool,
    #[serde(default)]
    contracts: BTreeMap<Uuid, (Uuid, Counter)>,
}

async fn append(
    conn: &mut SqliteConnection,
    room: &str,
    device: &str,
    operation: Operation,
    payload: Value,
) -> BridgeResult<()> {
    internal(
        sqlx::query("UPDATE lasp_streams SET sequence=sequence+1 WHERE room_id=? AND device_id=?")
            .bind(room)
            .bind(device)
            .execute(&mut *conn)
            .await,
    )?;
    let sequence: i64 = internal(
        sqlx::query_scalar("SELECT sequence FROM lasp_streams WHERE room_id=? AND device_id=?")
            .bind(room)
            .bind(device)
            .fetch_one(&mut *conn)
            .await,
    )?;
    let op = internal(serde_json::to_value(operation))?
        .as_str()
        .ok_or("INTERNAL")?
        .to_owned();
    internal(sqlx::query("INSERT INTO lasp_events(room_id,device_id,sequence,id,operation,payload) VALUES(?,?,?,?,?,?)")
        .bind(room).bind(device).bind(sequence).bind(Uuid::new_v4().to_string()).bind(op).bind(payload.to_string()).execute(&mut *conn).await)?;
    internal(
        sqlx::query("DELETE FROM lasp_events WHERE room_id=? AND device_id=? AND sequence<=?")
            .bind(room)
            .bind(device)
            .bind(sequence.saturating_sub(512))
            .execute(conn)
            .await,
    )?;
    Ok(())
}

pub(super) async fn capture_room(conn: &mut SqliteConnection, room: Uuid) -> BridgeResult<()> {
    let room_text = room.to_string();
    let rows = internal(
        sqlx::query("SELECT * FROM lasp_streams WHERE room_id=?")
            .bind(&room_text)
            .fetch_all(&mut *conn)
            .await,
    )?;
    if rows.is_empty() {
        return Ok(());
    }
    let scope = Scope::load(conn, &room_text).await?;
    let attempts: Vec<Attempt> = internal(
        sqlx::query_as("SELECT * FROM lasp_attempts WHERE room_id=?")
            .bind(&room_text)
            .fetch_all(&mut *conn)
            .await,
    )?;
    for attempt in &attempts {
        let member = internal(id(attempt.member_id.clone()))?;
        if !scope.current(attempt, member)
            || attempt.state == "cancelled"
            || (attempt.state == "active" && attempt.expires_at <= now())
            || !authorize(
                conn,
                Principal {
                    room_id: room,
                    member_id: member,
                },
            )
            .await
            .is_ok_and(las_domain::planning::assignable)
        {
            internal(
                sqlx::query(
                    "UPDATE lasp_review_queue SET state='stale' WHERE room_id=? AND attempt_id=?",
                )
                .bind(&room_text)
                .bind(&attempt.attempt_id)
                .execute(&mut *conn)
                .await,
            )?;
        }
    }
    for row in rows {
        let device: String = internal(row.try_get("device_id"))?;
        let member = internal(id(internal(row.try_get("member_id"))?))?;
        let previous: Snapshot =
            internal(serde_json::from_str(internal(row.try_get("snapshot"))?))?;
        let allowed = authorize(
            conn,
            Principal {
                room_id: room,
                member_id: member,
            },
        )
        .await
        .is_ok_and(las_domain::planning::assignable);
        let tasks: BTreeMap<_, _> = scope
            .tasks
            .iter()
            .filter_map(|(id, entry)| {
                (allowed && super::eligible(&scope.tasks, *id, member).is_some())
                    .then_some((*id, entry.version))
            })
            .collect();
        let mut active = BTreeMap::new();
        let contracts: BTreeMap<_, _> = tasks
            .keys()
            .filter_map(|task| {
                scope
                    .contract(*task)
                    .map(|plan| (*task, (plan.id, plan.version)))
            })
            .collect();
        for attempt in &attempts {
            if allowed
                && attempt.member_id == member.to_string()
                && attempt.device_id == device
                && attempt.state == "active"
                && attempt.expires_at > now()
                && scope.current(attempt, member)
            {
                active.insert(
                    internal(id(attempt.attempt_id.clone()))?,
                    internal(id(attempt.task_id.clone()))?,
                );
            }
        }
        for (attempt_id, task_id) in &previous.attempts {
            if !active.contains_key(attempt_id) {
                let completed = attempts.iter().any(|row| {
                    row.attempt_id == attempt_id.to_string() && row.state == "completed"
                });
                if !completed {
                    append(conn, &room_text, &device, Operation::TaskCancelled, json!({"task_id":task_id,"attempt_id":attempt_id,"reason":"Attempt cancelled, expired or scope changed"})).await?;
                }
            }
        }
        if allowed && previous.tasks.keys().any(|task| !tasks.contains_key(task)) {
            append(
                conn,
                &room_text,
                &device,
                Operation::ResyncRequired,
                json!({"reason":"Task visibility changed"}),
            )
            .await?;
        }
        for (task, version) in &tasks {
            if previous.tasks.get(task) != Some(version)
                || previous.contracts.get(task) != contracts.get(task)
            {
                append(
                    conn,
                    &room_text,
                    &device,
                    Operation::TaskAvailable,
                    json!({"task_id":task,"task_version":version}),
                )
                .await?;
            }
        }
        let next = Snapshot {
            tasks,
            attempts: active,
            allowed,
            contracts,
        };
        if next != previous {
            let snapshot = internal(serde_json::to_string(&next))?;
            internal(
                sqlx::query("UPDATE lasp_streams SET snapshot=? WHERE room_id=? AND device_id=?")
                    .bind(snapshot)
                    .bind(&room_text)
                    .bind(&device)
                    .execute(&mut *conn)
                    .await,
            )?;
        }
    }
    internal(sqlx::query("UPDATE lasp_review_queue SET state='stale' WHERE room_id=? AND NOT EXISTS (SELECT 1 FROM lasp_attempts a WHERE a.room_id=lasp_review_queue.room_id AND a.attempt_id=lasp_review_queue.attempt_id AND a.state IN ('active','completed'))").bind(&room_text).execute(conn).await)?;
    Ok(())
}

pub struct Connected {
    pub session: Uuid,
    pub after: Counter,
    pub resume_status: &'static str,
}

impl SqliteRoomRepository {
    pub(crate) async fn capture_lasp_events(
        conn: &mut SqliteConnection,
        room: Uuid,
    ) -> Result<(), las_application::rooms::RoomError> {
        capture_room(conn, room)
            .await
            .map_err(|_| las_application::rooms::RoomError::Storage)
    }

    pub async fn lasp_connect(&self, credential: &str, frame: &Frame) -> BridgeResult<Connected> {
        let mut tx = internal(self.writer().await)?;
        let auth = identity(&mut tx, frame.room_id, credential).await?;
        if auth.device_id != frame.agent_id || frame.operation != Operation::Connect {
            return Err("FORBIDDEN");
        }
        let room = frame.room_id.to_string();
        let device = auth.device_id.to_string();
        internal(sqlx::query("INSERT INTO lasp_streams(room_id,device_id,member_id) VALUES(?,?,?) ON CONFLICT DO NOTHING")
            .bind(&room).bind(&device).bind(auth.principal.member_id.to_string()).execute(&mut *tx).await)?;
        capture_room(&mut tx, frame.room_id).await?;
        let sequence: i64 = internal(
            sqlx::query_scalar("SELECT sequence FROM lasp_streams WHERE room_id=? AND device_id=?")
                .bind(&room)
                .bind(&device)
                .fetch_one(&mut *tx)
                .await,
        )?;
        let oldest: Option<i64> = internal(
            sqlx::query_scalar(
                "SELECT MIN(sequence) FROM lasp_events WHERE room_id=? AND device_id=?",
            )
            .bind(&room)
            .bind(&device)
            .fetch_one(&mut *tx)
            .await,
        )?;
        let cursor = frame
            .payload
            .get("resume_after_sequence")
            .map(|value| serde_json::from_value::<Counter>(value.clone()))
            .transpose()
            .map_err(|_| "INVALID_MESSAGE")?;
        let previous = frame
            .payload
            .get("resume_session_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let owns: bool = if let Some(previous) = &previous {
            internal(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM lasp_sessions WHERE id=? AND room_id=? AND device_id=? AND member_id=? AND expires_at>?)")
                .bind(previous).bind(&room).bind(&device).bind(auth.principal.member_id.to_string()).bind(now()).fetch_one(&mut *tx).await)?
        } else {
            false
        };
        let (after, status) = match (previous, cursor) {
            (None, None) if oldest.unwrap_or(1) <= 1 => (0, "new"),
            (Some(_), Some(cursor))
                if owns
                    && cursor.get() <= sequence
                    && cursor.get() >= oldest.unwrap_or(sequence + 1).saturating_sub(1) =>
            {
                (cursor.get(), "resumed")
            }
            _ => {
                append(
                    &mut tx,
                    &room,
                    &device,
                    Operation::ResyncRequired,
                    json!({"reason":"Event cursor is outside retained session history"}),
                )
                .await?;
                (sequence, "resync_required")
            }
        };
        let session = Uuid::new_v4();
        internal(
            sqlx::query("DELETE FROM lasp_sessions WHERE expires_at<=?")
                .bind(now())
                .execute(&mut *tx)
                .await,
        )?;
        internal(sqlx::query("INSERT INTO lasp_sessions(id,room_id,device_id,member_id,expires_at) VALUES(?,?,?,?,?)")
            .bind(session.to_string()).bind(&room).bind(&device).bind(auth.principal.member_id.to_string()).bind(now() + 86400).execute(&mut *tx).await)?;
        internal(sqlx::query("DELETE FROM lasp_sessions WHERE room_id=? AND device_id=? AND rowid NOT IN (SELECT rowid FROM lasp_sessions WHERE room_id=? AND device_id=? ORDER BY rowid DESC LIMIT 512)")
            .bind(&room).bind(&device).bind(&room).bind(&device).execute(&mut *tx).await)?;
        internal(tx.commit().await)?;
        Ok(Connected {
            session,
            after: internal(Counter::new(after))?,
            resume_status: status,
        })
    }

    pub async fn lasp_events(
        &self,
        room: Uuid,
        credential: &str,
        session: Uuid,
        after: Counter,
    ) -> BridgeResult<Vec<Frame>> {
        let mut tx = internal(self.writer().await)?;
        let auth = identity(&mut tx, room, credential).await?;
        let valid: bool = internal(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM lasp_sessions WHERE id=? AND room_id=? AND device_id=? AND member_id=? AND expires_at>?)")
            .bind(session.to_string()).bind(room.to_string()).bind(auth.device_id.to_string()).bind(auth.principal.member_id.to_string()).bind(now()).fetch_one(&mut *tx).await)?;
        if !valid {
            return Err("FORBIDDEN");
        }
        capture_room(&mut tx, room).await?;
        let room_text = room.to_string();
        let device = auth.device_id.to_string();
        let oldest: Option<i64> = internal(
            sqlx::query_scalar(
                "SELECT MIN(sequence) FROM lasp_events WHERE room_id=? AND device_id=?",
            )
            .bind(&room_text)
            .bind(&device)
            .fetch_one(&mut *tx)
            .await,
        )?;
        if oldest.is_some_and(|first| after.get() < first - 1) {
            return Err("RESYNC_REQUIRED");
        }
        let rows = internal(sqlx::query("SELECT * FROM lasp_events WHERE room_id=? AND device_id=? AND sequence>? ORDER BY sequence LIMIT 32")
            .bind(&room_text).bind(&device).bind(after.get()).fetch_all(&mut *tx).await)?;
        let mut events = Vec::new();
        for row in rows {
            let operation: String = internal(row.try_get("operation"))?;
            let operation = internal(serde_json::from_value(json!(operation)))?;
            let payload: String = internal(row.try_get("payload"))?;
            events.push(Frame::event(
                room,
                auth.device_id,
                session,
                internal(id(internal(row.try_get("id"))?))?,
                internal(Counter::new(internal(row.try_get("sequence"))?))?,
                operation,
                internal(serde_json::from_str(&payload))?,
            ));
        }
        internal(tx.commit().await)?;
        Ok(events)
    }
}
