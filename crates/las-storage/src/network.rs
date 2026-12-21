//! Credentials are never Debug-printed or persisted in plaintext.
use crate::*;
use las_protocol::{Invitation, RoomEvent, SessionGrant};
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) enum Authority<'a> {
    Local(Principal),
    Session { room_id: Uuid, credential: &'a str },
}
impl Authority<'_> {
    pub(crate) async fn resolve(self, conn: &mut SqliteConnection) -> Result<Principal, RoomError> {
        match self {
            Self::Local(principal) => Ok(principal),
            Self::Session {
                room_id,
                credential,
            } => {
                let session = authenticated(conn, credential).await?;
                if session.principal.room_id != room_id {
                    return Err(DomainError::Forbidden.into());
                }
                Ok(session.principal)
            }
        }
    }
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
fn secret() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}
fn verifier(value: &str) -> Result<String, RoomError> {
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(DomainError::Forbidden.into());
    }
    Ok(hex::encode(Sha256::digest(value.as_bytes())))
}
pub struct Authenticated {
    pub principal: Principal,
    pub session_id: Uuid,
    pub device_id: Uuid,
    pub expires_at: i64,
}

pub(crate) async fn authenticated(
    conn: &mut SqliteConnection,
    credential: &str,
) -> Result<Authenticated, RoomError> {
    let row = sqlx::query("SELECT id, room_id, member_id, device_id, expires_at FROM sessions WHERE verifier = ? AND revoked = 0 AND expires_at > ?")
        .bind(verifier(credential)?).bind(now()).fetch_optional(&mut *conn).await.map_err(storage)?.ok_or(DomainError::Forbidden)?;
    let principal = Principal {
        room_id: id(row.try_get("room_id").map_err(storage)?)?,
        member_id: id(row.try_get("member_id").map_err(storage)?)?,
    };
    authorize(conn, principal).await?;
    Ok(Authenticated {
        principal,
        session_id: id(row.try_get("id").map_err(storage)?)?,
        device_id: id(row.try_get("device_id").map_err(storage)?)?,
        expires_at: row.try_get("expires_at").map_err(storage)?,
    })
}
async fn audit(
    conn: &mut SqliteConnection,
    room_id: Option<Uuid>,
    member_id: Option<Uuid>,
    action: &str,
) -> Result<(), RoomError> {
    sqlx::query("INSERT INTO security_audit (id,room_id,member_id,action) VALUES (?, ?, ?, ?)")
        .bind(Uuid::new_v4().to_string())
        .bind(room_id.map(|v| v.to_string()))
        .bind(member_id.map(|v| v.to_string()))
        .bind(action)
        .execute(conn)
        .await
        .map_err(storage)?;
    Ok(())
}

impl SqliteRoomRepository {
    pub async fn create_invitation(
        &self,
        owner: Principal,
        role: Role,
    ) -> Result<Invitation, RoomError> {
        if role == Role::Host {
            return Err(DomainError::Forbidden.into());
        }
        let token = secret();
        let mut tx = self.writer().await?;
        if authorize(&mut tx, owner).await? != Role::Host {
            return Err(DomainError::Forbidden.into());
        }
        let expires_at = now() + 600;
        sqlx::query(
            "INSERT INTO invitations (verifier,room_id,role,expires_at) VALUES (?, ?, ?, ?)",
        )
        .bind(verifier(&token)?)
        .bind(owner.room_id.to_string())
        .bind(role.as_str())
        .bind(expires_at)
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
        audit(
            &mut tx,
            Some(owner.room_id),
            Some(owner.member_id),
            "invitation.created",
        )
        .await?;
        tx.commit().await.map_err(storage)?;
        Ok(Invitation {
            token,
            room_id: owner.room_id,
            expires_at,
            role,
        })
    }

    pub async fn revoke_invitations(&self, owner: Principal) -> Result<(), RoomError> {
        let mut tx = self.writer().await?;
        if authorize(&mut tx, owner).await? != Role::Host {
            return Err(DomainError::Forbidden.into());
        }
        sqlx::query("UPDATE invitations SET revoked = 1 WHERE room_id = ?")
            .bind(owner.room_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        audit(
            &mut tx,
            Some(owner.room_id),
            Some(owner.member_id),
            "invitations.revoked",
        )
        .await?;
        tx.commit().await.map_err(storage)
    }

    pub async fn redeem(
        &self,
        invitation: &str,
        display_name: &str,
    ) -> Result<SessionGrant, RoomError> {
        las_domain::validate_name(display_name)?;
        let hash = verifier(invitation)?;
        let mut tx = self.writer().await?;
        let row = sqlx::query("SELECT room_id,role FROM invitations WHERE verifier = ? AND used = 0 AND revoked = 0 AND expires_at > ?")
            .bind(&hash).bind(now()).fetch_optional(&mut *tx).await.map_err(storage)?;
        let Some(row) = row else {
            audit(&mut tx, None, None, "invitation.rejected").await?;
            tx.commit().await.map_err(storage)?;
            return Err(DomainError::Forbidden.into());
        };
        let room_id = id(row.try_get("room_id").map_err(storage)?)?;
        let role: &str = row.try_get("role").map_err(storage)?;
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM members WHERE room_id = ?")
            .bind(room_id.to_string())
            .fetch_one(&mut *tx)
            .await
            .map_err(storage)?;
        if count >= 1000 {
            return Err(DomainError::Forbidden.into());
        }
        let owner: String = sqlx::query_scalar("SELECT owner_member_id FROM rooms WHERE id = ?")
            .bind(room_id.to_string())
            .fetch_one(&mut *tx)
            .await
            .map_err(storage)?;
        let owner = Principal {
            room_id,
            member_id: id(owner)?,
        };
        authorize(&mut tx, owner).await?;
        let member_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO members (room_id,id,display_name,role,version) VALUES (?, ?, ?, ?, 1)",
        )
        .bind(room_id.to_string())
        .bind(member_id.to_string())
        .bind(display_name)
        .bind(role)
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
        sqlx::query("UPDATE rooms SET version = version + 1, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = ?").bind(room_id.to_string()).execute(&mut *tx).await.map_err(storage)?;
        sqlx::query("UPDATE invitations SET used = 1 WHERE verifier = ?")
            .bind(&hash)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        let device_id = Uuid::new_v4();
        let session_id = Uuid::new_v4();
        let credential = secret();
        let expires_at = now() + 86400;
        sqlx::query("INSERT INTO devices (id,room_id,member_id) VALUES (?, ?, ?)")
            .bind(device_id.to_string())
            .bind(room_id.to_string())
            .bind(member_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        sqlx::query("INSERT INTO sessions (id,room_id,member_id,device_id,verifier,expires_at) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(session_id.to_string()).bind(room_id.to_string()).bind(member_id.to_string()).bind(device_id.to_string()).bind(verifier(&credential)?).bind(expires_at).execute(&mut *tx).await.map_err(storage)?;
        let receipt = Receipt {
            resource_id: member_id,
            version: Counter::ONE,
            sequence: next_sequence(&mut tx, room_id).await?,
        };
        record(
            &mut tx,
            owner,
            Uuid::new_v4(),
            "member.joined",
            &json(
                &serde_json::json!({"member_id":member_id,"display_name":display_name,"role":role}),
            )?,
            &receipt,
        )
        .await?;
        audit(&mut tx, Some(room_id), Some(member_id), "session.created").await?;
        tx.commit().await.map_err(storage)?;
        Ok(SessionGrant {
            credential,
            session_id,
            device_id,
            room_id,
            member_id,
            expires_at,
        })
    }

    pub async fn authenticate(&self, credential: &str) -> Result<Authenticated, RoomError> {
        let mut conn = self.pool.acquire().await.map_err(storage)?;
        authenticated(&mut conn, credential).await
    }
    pub async fn session_execute(
        &self,
        room_id: Uuid,
        credential: &str,
        command_id: Uuid,
        command: RoomCommand,
    ) -> Result<Receipt, RoomError> {
        let result = self
            .execute_checked(
                Authority::Session {
                    room_id,
                    credential,
                },
                command_id,
                command,
            )
            .await;
        if matches!(&result, Err(RoomError::Domain(DomainError::Forbidden))) {
            self.record_security_denial().await?;
        }
        result
    }
    pub async fn session_snapshot(
        &self,
        room_id: Uuid,
        credential: &str,
    ) -> Result<Snapshot, RoomError> {
        let result = self
            .snapshot_checked(Authority::Session {
                room_id,
                credential,
            })
            .await;
        if matches!(&result, Err(RoomError::Domain(DomainError::Forbidden))) {
            self.record_security_denial().await?;
        }
        result
    }
    async fn record_security_denial(&self) -> Result<(), RoomError> {
        let mut tx = self.writer().await?;
        audit(&mut tx, None, None, "session.access_denied").await?;
        tx.commit().await.map_err(storage)
    }
    pub async fn logout(&self, credential: &str) -> Result<(), RoomError> {
        let mut tx = self.writer().await?;
        let session = authenticated(&mut tx, credential).await?;
        sqlx::query("UPDATE sessions SET revoked = 1 WHERE id = ?")
            .bind(session.session_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        audit(
            &mut tx,
            Some(session.principal.room_id),
            Some(session.principal.member_id),
            "session.revoked",
        )
        .await?;
        tx.commit().await.map_err(storage)
    }
    pub async fn refresh_session(&self, credential: &str) -> Result<SessionGrant, RoomError> {
        let hash = verifier(credential)?;
        let mut tx = self.writer().await?;
        let reused: Option<String> = sqlx::query_scalar(
            "SELECT session_id FROM used_session_credentials WHERE verifier = ?",
        )
        .bind(&hash)
        .fetch_optional(&mut *tx)
        .await
        .map_err(storage)?;
        if let Some(session_id) = reused {
            sqlx::query("UPDATE sessions SET revoked = 1 WHERE id = ?")
                .bind(session_id)
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
            audit(&mut tx, None, None, "session.refresh_reuse").await?;
            tx.commit().await.map_err(storage)?;
            return Err(DomainError::Forbidden.into());
        }
        let session = authenticated(&mut tx, credential).await?;
        let token = secret();
        let expires_at = now() + 86400;
        sqlx::query("INSERT INTO used_session_credentials (verifier,session_id) VALUES (?, ?)")
            .bind(hash)
            .bind(session.session_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        sqlx::query("UPDATE sessions SET verifier = ?, expires_at = ? WHERE id = ?")
            .bind(verifier(&token)?)
            .bind(expires_at)
            .bind(session.session_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        audit(
            &mut tx,
            Some(session.principal.room_id),
            Some(session.principal.member_id),
            "session.refreshed",
        )
        .await?;
        tx.commit().await.map_err(storage)?;
        Ok(SessionGrant {
            credential: token,
            session_id: session.session_id,
            device_id: session.device_id,
            room_id: session.principal.room_id,
            member_id: session.principal.member_id,
            expires_at,
        })
    }

    pub async fn session_events(
        &self,
        room_id: Uuid,
        credential: &str,
        after: Counter,
    ) -> Result<(Counter, Vec<RoomEvent>), RoomError> {
        let mut tx = self.pool.begin().await.map_err(storage)?;
        let principal = Authority::Session {
            room_id,
            credential,
        }
        .resolve(&mut tx)
        .await?;
        authorize(&mut tx, principal).await?;
        let current: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(sequence),0) FROM room_events WHERE room_id = ?",
        )
        .bind(room_id.to_string())
        .fetch_one(&mut *tx)
        .await
        .map_err(storage)?;
        if after.get() > current {
            return Err(DomainError::VersionConflict.into());
        }
        let rows = sqlx::query("SELECT * FROM room_events WHERE room_id = ? AND sequence > ? ORDER BY sequence LIMIT 32").bind(room_id.to_string()).bind(after.get()).fetch_all(&mut *tx).await.map_err(storage)?;
        let mut events = Vec::new();
        for row in rows {
            events.push(RoomEvent {
                event_id: id(row.try_get("event_id").map_err(storage)?)?,
                sequence: counter(&row, "sequence")?,
                kind: row.try_get("type").map_err(storage)?,
                aggregate_id: id(row.try_get("aggregate_id").map_err(storage)?)?,
                aggregate_version: counter(&row, "aggregate_version")?,
                actor_id: id(row.try_get("actor_id").map_err(storage)?)?,
                command_id: id(row.try_get("command_id").map_err(storage)?)?,
                payload: serde_json::from_str(row.try_get("payload").map_err(storage)?)
                    .map_err(storage)?,
            });
        }
        tx.commit().await.map_err(storage)?;
        Ok((Counter::new(current)?, events))
    }

    /// SQLite online backup (VACUUM INTO), includes committed WAL state. Never overwrites.
    /// Only native owner administration may choose paths; not exposed to room peers.
    pub async fn backup(&self, destination: &Path) -> Result<(), RoomError> {
        if destination.exists() {
            return Err(DomainError::InvalidInput("backup destination exists").into());
        }
        let name = destination
            .to_str()
            .ok_or(DomainError::InvalidInput("backup path"))?;
        sqlx::query("VACUUM INTO ?")
            .bind(name)
            .execute(&self.pool)
            .await
            .map_err(storage)?;
        Ok(())
    }

    /// Restore into a new file without changing the source or overwriting user data.
    /// All processes using the destination must be stopped; keyring identities are separate.
    pub async fn restore_backup(source: &Path, destination: &Path) -> Result<(), RoomError> {
        if !source.is_file() || destination.exists() {
            return Err(DomainError::InvalidInput("restore paths").into());
        }
        use sqlx::Connection;
        let options = SqliteConnectOptions::new()
            .filename(source)
            .read_only(true)
            .foreign_keys(true);
        let mut connection = SqliteConnection::connect_with(&options)
            .await
            .map_err(storage)?;
        let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
            .fetch_one(&mut connection)
            .await
            .map_err(storage)?;
        if integrity != "ok" {
            return Err(RoomError::Storage);
        }
        let name = destination
            .to_str()
            .ok_or(DomainError::InvalidInput("restore path"))?;
        sqlx::query("VACUUM INTO ?")
            .bind(name)
            .execute(&mut connection)
            .await
            .map_err(storage)?;
        connection.close().await.map_err(storage)?;
        // A backup may predate a logout/revoke. Never resurrect network access.
        let restored = Self::open(destination).await?;
        let mut tx = restored.writer().await?;
        sqlx::query("UPDATE sessions SET revoked = 1")
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        sqlx::query("UPDATE invitations SET revoked = 1")
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        sqlx::query("UPDATE ai_grants SET revoked = 1")
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        audit(&mut tx, None, None, "backup.restored_sessions_revoked").await?;
        tx.commit().await.map_err(storage)?;
        restored.close().await;
        Ok(())
    }
}
