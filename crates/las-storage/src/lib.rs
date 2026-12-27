//! SQLx implementation of the atomic room persistence port.
pub mod ai;
mod bridge;
pub mod network;
mod planning;
mod workspace;
use las_application::rooms::{RoomError, RoomRepository};
use las_domain::{
    ChatMessage, Counter, CreateRoom, DomainError, LocalRoom, Member, Principal, Receipt, Role,
    RoomCommand, Snapshot,
};
use serde::Serialize;
use sqlx::{
    sqlite::{
        SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow, SqliteSynchronous,
    },
    Row, Sqlite, SqliteConnection, SqlitePool, Transaction,
};
use std::{path::Path, str::FromStr, time::Duration};
use uuid::Uuid;

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

#[derive(Clone)]
pub struct SqliteRoomRepository {
    pool: SqlitePool,
}

fn storage<E>(_: E) -> RoomError {
    RoomError::Storage
}
fn json(value: &impl Serialize) -> Result<String, RoomError> {
    serde_json::to_string(value).map_err(storage)
}
fn id(value: String) -> Result<Uuid, RoomError> {
    Uuid::parse_str(&value).map_err(storage)
}
fn counter(row: &SqliteRow, column: &str) -> Result<Counter, RoomError> {
    Counter::new(row.try_get(column).map_err(storage)?).map_err(storage)
}
fn decode_room(row: SqliteRow) -> Result<LocalRoom, RoomError> {
    Ok(LocalRoom {
        id: id(row.try_get("id").map_err(storage)?)?,
        name: row.try_get("name").map_err(storage)?,
        owner_member_id: id(row.try_get("owner_member_id").map_err(storage)?)?,
        version: counter(&row, "version")?,
    })
}
fn decode_member(row: SqliteRow) -> Result<Member, RoomError> {
    Ok(Member {
        id: id(row.try_get("id").map_err(storage)?)?,
        display_name: row.try_get("display_name").map_err(storage)?,
        role: Role::from_str(row.try_get("role").map_err(storage)?).map_err(storage)?,
        revoked: row.try_get("revoked").map_err(storage)?,
        version: counter(&row, "version")?,
    })
}
fn decode_message(row: SqliteRow) -> Result<ChatMessage, RoomError> {
    Ok(ChatMessage {
        id: id(row.try_get("id").map_err(storage)?)?,
        author_member_id: id(row.try_get("author_member_id").map_err(storage)?)?,
        text: row.try_get("text").map_err(storage)?,
        version: counter(&row, "version")?,
        created_at: row.try_get("created_at").map_err(storage)?,
        edited_at: row.try_get("edited_at").map_err(storage)?,
        sequence: counter(&row, "sequence")?,
    })
}

impl SqliteRoomRepository {
    pub async fn open(path: impl AsRef<Path>) -> Result<Self, RoomError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .busy_timeout(Duration::from_secs(10));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .acquire_timeout(Duration::from_secs(15))
            .connect_with(options)
            .await
            .map_err(storage)?;
        if MIGRATOR.run(&pool).await.is_err() {
            pool.close().await;
            return Err(RoomError::Storage);
        }
        Ok(Self { pool })
    }
    pub async fn close(&self) {
        self.pool.close().await;
    }

    async fn writer(&self) -> Result<Transaction<'static, Sqlite>, RoomError> {
        self.pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(storage)
    }
}

async fn authorize(conn: &mut SqliteConnection, principal: Principal) -> Result<Role, RoomError> {
    let row = sqlx::query("SELECT role, revoked FROM members WHERE room_id = ? AND id = ?")
        .bind(principal.room_id.to_string())
        .bind(principal.member_id.to_string())
        .fetch_optional(&mut *conn)
        .await
        .map_err(storage)?
        .ok_or(DomainError::Forbidden)?;
    if row.try_get::<bool, _>("revoked").map_err(storage)? {
        return Err(DomainError::Forbidden.into());
    }
    Role::from_str(row.try_get("role").map_err(storage)?).map_err(storage)
}

async fn bump_room(
    conn: &mut SqliteConnection,
    room_id: Uuid,
    expected: Counter,
) -> Result<(), RoomError> {
    let next = expected.next()?;
    let result = sqlx::query("UPDATE rooms SET version = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ? AND version = ?")
        .bind(next.get()).bind(room_id.to_string()).bind(expected.get()).execute(conn).await.map_err(storage)?;
    if result.rows_affected() != 1 {
        return Err(DomainError::VersionConflict.into());
    }
    Ok(())
}

async fn next_sequence(conn: &mut SqliteConnection, room_id: Uuid) -> Result<Counter, RoomError> {
    let value: i64 =
        sqlx::query_scalar("SELECT COALESCE(MAX(sequence), 0) FROM room_events WHERE room_id = ?")
            .bind(room_id.to_string())
            .fetch_one(conn)
            .await
            .map_err(storage)?;
    Ok(Counter::new(value)?.next()?)
}

async fn record(
    conn: &mut SqliteConnection,
    principal: Principal,
    command_id: Uuid,
    kind: &str,
    payload: &str,
    receipt: &Receipt,
) -> Result<(), RoomError> {
    sqlx::query("INSERT INTO room_events (room_id, sequence, event_id, type, schema_version, aggregate_id, aggregate_version, actor_id, command_id, payload) VALUES (?, ?, ?, ?, 1, ?, ?, ?, ?, ?)")
        .bind(principal.room_id.to_string()).bind(receipt.sequence.get()).bind(Uuid::new_v4().to_string()).bind(kind)
        .bind(receipt.resource_id.to_string()).bind(receipt.version.get()).bind(principal.member_id.to_string()).bind(command_id.to_string()).bind(payload)
        .execute(&mut *conn).await.map_err(storage)?;
    // No message text, request JSON, paths or credentials in the technical audit.
    sqlx::query("INSERT INTO audit_entries (id, room_id, actor_id, action, resource_id, command_id, outcome) VALUES (?, ?, ?, ?, ?, ?, 'committed')")
        .bind(Uuid::new_v4().to_string()).bind(principal.room_id.to_string()).bind(principal.member_id.to_string()).bind(kind)
        .bind(receipt.resource_id.to_string()).bind(command_id.to_string()).execute(conn).await.map_err(storage)?;
    Ok(())
}

impl RoomRepository for SqliteRoomRepository {
    async fn create_local_room(
        &self,
        command_id: Uuid,
        input: CreateRoom,
    ) -> Result<LocalRoom, RoomError> {
        input.validate()?;
        let request = json(&input)?;
        let mut tx = self.writer().await?;
        if let Some(row) = sqlx::query(
            "SELECT canonical_request, result FROM bootstrap_commands WHERE command_id = ?",
        )
        .bind(command_id.to_string())
        .fetch_optional(&mut *tx)
        .await
        .map_err(storage)?
        {
            if row
                .try_get::<String, _>("canonical_request")
                .map_err(storage)?
                != request
            {
                return Err(DomainError::IdempotencyConflict.into());
            }
            let result =
                serde_json::from_str(row.try_get("result").map_err(storage)?).map_err(storage)?;
            tx.commit().await.map_err(storage)?;
            return Ok(result);
        }
        let room = LocalRoom {
            id: Uuid::new_v4(),
            name: input.name.clone(),
            owner_member_id: Uuid::new_v4(),
            version: Counter::ONE,
        };
        sqlx::query("INSERT INTO rooms (id, name, owner_member_id, version) VALUES (?, ?, ?, 1)")
            .bind(room.id.to_string())
            .bind(&input.name)
            .bind(room.owner_member_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        for role in [
            Role::Host,
            Role::TeamLead,
            Role::Developer,
            Role::Reviewer,
            Role::Observer,
        ] {
            sqlx::query("INSERT INTO roles (room_id, name) VALUES (?, ?)")
                .bind(room.id.to_string())
                .bind(role.as_str())
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
        }
        sqlx::query("INSERT INTO members (room_id, id, display_name, role, version) VALUES (?, ?, ?, 'host', 1)")
            .bind(room.id.to_string()).bind(room.owner_member_id.to_string()).bind(&input.owner_name).execute(&mut *tx).await.map_err(storage)?;
        sqlx::query("INSERT INTO local_room_owners (room_id, member_id) VALUES (?, ?)")
            .bind(room.id.to_string())
            .bind(room.owner_member_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        let principal = Principal {
            room_id: room.id,
            member_id: room.owner_member_id,
        };
        let receipt = Receipt {
            resource_id: room.id,
            version: Counter::ONE,
            sequence: Counter::ONE,
        };
        record(
            &mut tx,
            principal,
            command_id,
            "room.created",
            &request,
            &receipt,
        )
        .await?;
        sqlx::query("INSERT INTO bootstrap_commands (command_id, canonical_request, result, room_id) VALUES (?, ?, ?, ?)")
            .bind(command_id.to_string()).bind(request).bind(json(&room)?).bind(room.id.to_string()).execute(&mut *tx).await.map_err(storage)?;
        tx.commit().await.map_err(storage)?;
        Ok(room)
    }

    async fn list_local_rooms(&self) -> Result<Vec<LocalRoom>, RoomError> {
        sqlx::query("SELECT r.* FROM rooms r JOIN local_room_owners o ON o.room_id = r.id JOIN members m ON m.room_id = o.room_id AND m.id = o.member_id WHERE m.revoked = 0 AND m.role = 'host' ORDER BY r.created_at, r.id")
            .fetch_all(&self.pool).await.map_err(storage)?.into_iter().map(decode_room).collect()
    }

    async fn local_principal(&self, room_id: Uuid) -> Result<Principal, RoomError> {
        let member: Option<String> = sqlx::query_scalar("SELECT o.member_id FROM local_room_owners o JOIN members m ON m.room_id = o.room_id AND m.id = o.member_id WHERE o.room_id = ? AND m.revoked = 0 AND m.role = 'host'")
            .bind(room_id.to_string()).fetch_optional(&self.pool).await.map_err(storage)?;
        Ok(Principal {
            room_id,
            member_id: id(member.ok_or(DomainError::Forbidden)?)?,
        })
    }

    async fn execute(
        &self,
        principal: Principal,
        command_id: Uuid,
        command: RoomCommand,
    ) -> Result<Receipt, RoomError> {
        self.execute_checked(network::Authority::Local(principal), command_id, command)
            .await
    }

    async fn snapshot(&self, principal: Principal) -> Result<Snapshot, RoomError> {
        self.snapshot_checked(network::Authority::Local(principal))
            .await
    }
}

impl SqliteRoomRepository {
    async fn execute_checked(
        &self,
        authority: network::Authority<'_>,
        command_id: Uuid,
        command: RoomCommand,
    ) -> Result<Receipt, RoomError> {
        command.validate()?;
        let request = match &command {
            RoomCommand::Workspace {
                change: las_domain::workspace::WorkspaceCommand::ImportFile { name, data, x, y },
            } => {
                use sha2::{Digest, Sha256};
                json(
                    &serde_json::json!({"type":"workspace","change":{"operation":"import_file","name":name,"x":x,"y":y,"digest":hex::encode(Sha256::digest(data.as_bytes()))}}),
                )?
            }
            _ => json(&command)?,
        };
        let mut tx = self.writer().await?;
        let principal = authority.resolve(&mut tx).await?;
        let role = authorize(&mut tx, principal).await?;
        if !command.allowed_for(role) {
            return Err(DomainError::Forbidden.into());
        }
        if let Some(row) = sqlx::query("SELECT canonical_request, result FROM command_results WHERE room_id = ? AND principal_id = ? AND command_id = ?")
            .bind(principal.room_id.to_string()).bind(principal.member_id.to_string()).bind(command_id.to_string()).fetch_optional(&mut *tx).await.map_err(storage)? {
            if row.try_get::<String, _>("canonical_request").map_err(storage)? != request { return Err(DomainError::IdempotencyConflict.into()); }
            let result = serde_json::from_str(row.try_get("result").map_err(storage)?).map_err(storage)?;
            tx.commit().await.map_err(storage)?;
            return Ok(result);
        }
        let sequence = next_sequence(&mut tx, principal.room_id).await?;
        let receipt = match &command {
            RoomCommand::Workspace { change } => {
                workspace::apply(&mut tx, principal, sequence, change).await?
            }
            RoomCommand::RenameRoom {
                name,
                expected_version,
            } => {
                bump_room(&mut tx, principal.room_id, *expected_version).await?;
                sqlx::query("UPDATE rooms SET name = ? WHERE id = ?")
                    .bind(name)
                    .bind(principal.room_id.to_string())
                    .execute(&mut *tx)
                    .await
                    .map_err(storage)?;
                Receipt {
                    resource_id: principal.room_id,
                    version: expected_version.next()?,
                    sequence,
                }
            }
            RoomCommand::AddMember {
                display_name,
                role,
                expected_version,
            } => {
                bump_room(&mut tx, principal.room_id, *expected_version).await?;
                let count: i64 =
                    sqlx::query_scalar("SELECT COUNT(*) FROM members WHERE room_id = ?")
                        .bind(principal.room_id.to_string())
                        .fetch_one(&mut *tx)
                        .await
                        .map_err(storage)?;
                if count >= 1000 {
                    return Err(DomainError::InvalidInput("member limit (1000)").into());
                }
                let member_id = Uuid::new_v4();
                sqlx::query("INSERT INTO members (room_id, id, display_name, role, version) VALUES (?, ?, ?, ?, 1)")
                    .bind(principal.room_id.to_string()).bind(member_id.to_string()).bind(display_name).bind(role.as_str()).execute(&mut *tx).await.map_err(storage)?;
                Receipt {
                    resource_id: member_id,
                    version: Counter::ONE,
                    sequence,
                }
            }
            RoomCommand::RevokeMember {
                member_id,
                expected_version,
            } => {
                let owner: String =
                    sqlx::query_scalar("SELECT owner_member_id FROM rooms WHERE id = ?")
                        .bind(principal.room_id.to_string())
                        .fetch_one(&mut *tx)
                        .await
                        .map_err(storage)?;
                if owner == member_id.to_string() {
                    return Err(DomainError::Forbidden.into());
                }
                let row = sqlx::query(
                    "SELECT version, revoked FROM members WHERE room_id = ? AND id = ?",
                )
                .bind(principal.room_id.to_string())
                .bind(member_id.to_string())
                .fetch_optional(&mut *tx)
                .await
                .map_err(storage)?
                .ok_or(DomainError::NotFound)?;
                if row.try_get::<bool, _>("revoked").map_err(storage)? {
                    return Err(DomainError::InvalidInput("member already revoked").into());
                }
                let version = counter(&row, "version")?.next()?;
                bump_room(&mut tx, principal.room_id, *expected_version).await?;
                sqlx::query("UPDATE members SET revoked = 1, version = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE room_id = ? AND id = ?")
                    .bind(version.get()).bind(principal.room_id.to_string()).bind(member_id.to_string()).execute(&mut *tx).await.map_err(storage)?;
                Receipt {
                    resource_id: *member_id,
                    version,
                    sequence,
                }
            }
            RoomCommand::ChangeMemberRole {
                member_id,
                role,
                expected_version,
            } => {
                let row = sqlx::query(
                    "SELECT version,role,revoked FROM members WHERE room_id = ? AND id = ?",
                )
                .bind(principal.room_id.to_string())
                .bind(member_id.to_string())
                .fetch_optional(&mut *tx)
                .await
                .map_err(storage)?
                .ok_or(DomainError::NotFound)?;
                if row.try_get::<String, _>("role").map_err(storage)? == "host"
                    || row.try_get::<bool, _>("revoked").map_err(storage)?
                {
                    return Err(DomainError::Forbidden.into());
                }
                let version = counter(&row, "version")?.next()?;
                bump_room(&mut tx, principal.room_id, *expected_version).await?;
                sqlx::query("UPDATE members SET role = ?, version = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE room_id = ? AND id = ?").bind(role.as_str()).bind(version.get()).bind(principal.room_id.to_string()).bind(member_id.to_string()).execute(&mut *tx).await.map_err(storage)?;
                Receipt {
                    resource_id: *member_id,
                    version,
                    sequence,
                }
            }
            RoomCommand::PostMessage { text } => {
                let message_id = Uuid::new_v4();
                sqlx::query("INSERT INTO chat_messages (room_id, id, author_member_id, text, version, sequence) VALUES (?, ?, ?, ?, 1, ?)")
                    .bind(principal.room_id.to_string()).bind(message_id.to_string()).bind(principal.member_id.to_string()).bind(text).bind(sequence.get()).execute(&mut *tx).await.map_err(storage)?;
                Receipt {
                    resource_id: message_id,
                    version: Counter::ONE,
                    sequence,
                }
            }
            RoomCommand::EditMessage {
                message_id,
                text,
                expected_version,
            } => {
                let row = sqlx::query("SELECT author_member_id, version FROM chat_messages WHERE room_id = ? AND id = ?")
                    .bind(principal.room_id.to_string()).bind(message_id.to_string()).fetch_optional(&mut *tx).await.map_err(storage)?.ok_or(DomainError::NotFound)?;
                if row
                    .try_get::<String, _>("author_member_id")
                    .map_err(storage)?
                    != principal.member_id.to_string()
                {
                    return Err(DomainError::Forbidden.into());
                }
                if counter(&row, "version")? != *expected_version {
                    return Err(DomainError::VersionConflict.into());
                }
                let version = expected_version.next()?;
                sqlx::query("UPDATE chat_messages SET text = ?, version = ?, edited_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE room_id = ? AND id = ?")
                    .bind(text).bind(version.get()).bind(principal.room_id.to_string()).bind(message_id.to_string()).execute(&mut *tx).await.map_err(storage)?;
                Receipt {
                    resource_id: *message_id,
                    version,
                    sequence,
                }
            }
        };
        record(
            &mut tx,
            principal,
            command_id,
            command.kind(),
            &request,
            &receipt,
        )
        .await?;
        if matches!(
            command,
            RoomCommand::Workspace { .. }
                | RoomCommand::RevokeMember { .. }
                | RoomCommand::ChangeMemberRole { .. }
        ) {
            Self::capture_lasp_events(&mut tx, principal.room_id).await?;
        }
        sqlx::query("INSERT INTO command_results (room_id, principal_id, command_id, canonical_request, result) VALUES (?, ?, ?, ?, ?)")
            .bind(principal.room_id.to_string()).bind(principal.member_id.to_string()).bind(command_id.to_string()).bind(request).bind(json(&receipt)?).execute(&mut *tx).await.map_err(storage)?;
        tx.commit().await.map_err(storage)?;
        Ok(receipt)
    }

    async fn snapshot_checked(
        &self,
        authority: network::Authority<'_>,
    ) -> Result<Snapshot, RoomError> {
        let mut tx = self.pool.begin().await.map_err(storage)?;
        let principal = authority.resolve(&mut tx).await?;
        authorize(&mut tx, principal).await?;
        let room = decode_room(
            sqlx::query("SELECT * FROM rooms WHERE id = ?")
                .bind(principal.room_id.to_string())
                .fetch_one(&mut *tx)
                .await
                .map_err(storage)?,
        )?;
        let members =
            sqlx::query("SELECT * FROM members WHERE room_id = ? ORDER BY created_at, id")
                .bind(principal.room_id.to_string())
                .fetch_all(&mut *tx)
                .await
                .map_err(storage)?
                .into_iter()
                .map(decode_member)
                .collect::<Result<_, _>>()?;
        let mut messages = sqlx::query(
            "SELECT * FROM chat_messages WHERE room_id = ? ORDER BY sequence DESC LIMIT 101",
        )
        .bind(principal.room_id.to_string())
        .fetch_all(&mut *tx)
        .await
        .map_err(storage)?
        .into_iter()
        .map(decode_message)
        .collect::<Result<Vec<_>, _>>()?;
        let has_older_messages = messages.len() > 100;
        messages.truncate(100);
        messages.reverse();
        let value: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(sequence), 0) FROM room_events WHERE room_id = ?",
        )
        .bind(principal.room_id.to_string())
        .fetch_one(&mut *tx)
        .await
        .map_err(storage)?;
        tx.commit().await.map_err(storage)?;
        Ok(Snapshot {
            room,
            members,
            messages,
            has_older_messages,
            sequence: Counter::new(value)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn actual_repository_pool_configures_every_connection_for_durable_safe_writes() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteRoomRepository::open(dir.path().join("pragmas.sqlite"))
            .await
            .unwrap();
        let mut held = Vec::new();
        for _ in 0..4 {
            let mut connection = store.pool.acquire().await.unwrap();
            assert_eq!(
                sqlx::query_scalar::<_, i64>("PRAGMA foreign_keys")
                    .fetch_one(&mut *connection)
                    .await
                    .unwrap(),
                1
            );
            assert_eq!(
                sqlx::query_scalar::<_, i64>("PRAGMA synchronous")
                    .fetch_one(&mut *connection)
                    .await
                    .unwrap(),
                2
            );
            assert_eq!(
                sqlx::query_scalar::<_, String>("PRAGMA journal_mode")
                    .fetch_one(&mut *connection)
                    .await
                    .unwrap(),
                "wal"
            );
            assert_eq!(
                sqlx::query_scalar::<_, i64>("PRAGMA busy_timeout")
                    .fetch_one(&mut *connection)
                    .await
                    .unwrap(),
                10000
            );
            assert!(sqlx::query(
                "INSERT INTO roles (room_id, name) VALUES ('missing', 'observer')"
            )
            .execute(&mut *connection)
            .await
            .is_err());
            held.push(connection);
        }
        drop(held);
        store.close().await;
    }
}
