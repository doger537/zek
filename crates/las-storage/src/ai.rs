//! Atomic reservations. No prompts, answers or credentials are written to the ledger.
use crate::{authorize, network::Authority, storage, SqliteRoomRepository};
use las_application::rooms::RoomError;
use las_domain::{
    ai::{Budget, Grant, Meter, Offer, Participant, Usage},
    DomainError, Principal, Role,
};
use sqlx::{Row, SqliteConnection};
use uuid::Uuid;

#[derive(Debug, PartialEq, Eq)]
pub enum LedgerError {
    BudgetExceeded,
    Storage,
}

#[derive(Debug)]
pub enum PoolError {
    Access,
    Invalid,
    Missing,
    Exists,
    Budget,
    Busy,
    Storage,
}

impl From<RoomError> for PoolError {
    fn from(error: RoomError) -> Self {
        match error {
            RoomError::Domain(DomainError::Forbidden) => Self::Access,
            RoomError::Domain(DomainError::NotFound) => Self::Missing,
            _ => Self::Storage,
        }
    }
}

pub enum PoolAccess<'a> {
    Local(Principal),
    Session { room_id: Uuid, credential: &'a str },
}
impl PoolAccess<'_> {
    async fn resolve(&self, conn: &mut SqliteConnection) -> Result<Principal, PoolError> {
        let principal = match *self {
            Self::Local(principal) => principal,
            Self::Session {
                room_id,
                credential,
            } => {
                Authority::Session {
                    room_id,
                    credential,
                }
                .resolve(conn)
                .await?
            }
        };
        if authorize(conn, principal).await? == Role::Observer {
            return Err(PoolError::Access);
        }
        Ok(principal)
    }
}

async fn charged(conn: &mut SqliteConnection, bucket: &str, id: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT coalesce(sum(amount),0) FROM ai_usage WHERE bucket=? AND bucket_id=?",
    )
    .bind(bucket)
    .bind(id.to_string())
    .fetch_one(conn)
    .await
}

async fn reserve(
    conn: &mut SqliteConnection,
    bucket: &str,
    bucket_id: Uuid,
    request: Uuid,
    policy: Option<Budget>,
    amount: u64,
) -> Result<(), LedgerError> {
    if let Some(policy) = policy {
        let used = charged(conn, bucket, bucket_id)
            .await
            .map_err(|_| LedgerError::Storage)? as u64;
        if used.saturating_add(amount) > policy.limit {
            return Err(LedgerError::BudgetExceeded);
        }
    }
    sqlx::query("INSERT INTO ai_usage (id,bucket,bucket_id,amount) VALUES (?,?,?,?)")
        .bind(request.to_string())
        .bind(bucket)
        .bind(bucket_id.to_string())
        .bind(amount as i64)
        .execute(conn)
        .await
        .map_err(|_| LedgerError::Storage)?;
    Ok(())
}

async fn settle(
    conn: &mut SqliteConnection,
    bucket: &str,
    request: Uuid,
    policy: Option<Budget>,
    usage: Option<&Usage>,
) -> Result<(), sqlx::Error> {
    let cost = match (policy, usage) {
        (Some(policy), Some(usage)) => policy.reported_cost(usage),
        (None, Some(_)) => Some(0),
        _ => None,
    };
    sqlx::query("UPDATE ai_usage SET amount=coalesce(?,amount), settled=?, prompt_tokens=?, completion_tokens=? WHERE bucket=? AND id=? AND settled=0")
        .bind(cost.map(|value| value as i64)).bind(cost.is_some())
        .bind(usage.and_then(|value| value.prompt_tokens).unwrap_or(0))
        .bind(usage.and_then(|value| value.completion_tokens).unwrap_or(0))
        .bind(bucket).bind(request.to_string()).execute(conn).await?;
    Ok(())
}

fn valid_offer(offer: &Offer) -> bool {
    offer.budget.valid()
        && (1..=4096).contains(&offer.max_output_tokens)
        && offer.budget.reserve(offer.max_output_tokens) <= offer.budget.limit
        && !offer.profile_id.is_nil()
        && las_domain::validate_name(&offer.model).is_ok()
        && offer.destination.len() <= 512
        && !offer.destination.chars().any(char::is_control)
        && (offer.destination.starts_with("https://") || offer.destination.starts_with("http://"))
        && offer.participants.len() <= 32
        && offer
            .participants
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            == offer.participants.len()
}

fn grant(row: sqlx::sqlite::SqliteRow) -> Result<Grant, PoolError> {
    let parse_id = |name| -> Result<Uuid, PoolError> {
        let value: &str = row.try_get(name).map_err(|_| PoolError::Storage)?;
        Uuid::parse_str(value).map_err(|_| PoolError::Storage)
    };
    Ok(Grant {
        id: parse_id("id")?,
        owner: parse_id("owner_id")?,
        offer: serde_json::from_str(row.try_get("offer").map_err(|_| PoolError::Storage)?)
            .map_err(|_| PoolError::Storage)?,
        charged: row
            .try_get::<i64, _>("charged")
            .map_err(|_| PoolError::Storage)? as u64,
    })
}

const ACTIVE: &str = "SELECT g.*, coalesce((SELECT sum(amount) FROM ai_usage WHERE bucket='pool' AND bucket_id=g.id),0) AS charged
    FROM ai_grants g JOIN members m ON m.id=g.owner_id AND m.room_id=g.room_id WHERE g.room_id=? AND g.revoked=0 AND m.revoked=0 AND m.role != 'observer'";

impl SqliteRoomRepository {
    pub async fn reserve_local_ai(
        &self,
        id: Uuid,
        request: Uuid,
        policy: Option<Budget>,
        amount: u64,
    ) -> Result<(), LedgerError> {
        let mut tx = self.writer().await.map_err(|_| LedgerError::Storage)?;
        reserve(&mut tx, "local", id, request, policy, amount).await?;
        tx.commit().await.map_err(|_| LedgerError::Storage)
    }
    pub async fn settle_local_ai(
        &self,
        request: Uuid,
        policy: Option<Budget>,
        usage: &Usage,
    ) -> Result<(), LedgerError> {
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(|_| LedgerError::Storage)?;
        settle(&mut conn, "local", request, policy, Some(usage))
            .await
            .map_err(|_| LedgerError::Storage)
    }
    pub async fn local_ai_meter(&self, id: Uuid) -> Result<Meter, LedgerError> {
        let values: (i64, i64, i64, i64, i64) = sqlx::query_as("SELECT count(*),coalesce(sum(CASE WHEN settled=1 THEN amount END),0),coalesce(sum(CASE WHEN settled=0 THEN amount END),0),coalesce(sum(prompt_tokens),0),coalesce(sum(completion_tokens),0) FROM ai_usage WHERE bucket='local' AND bucket_id=?")
            .bind(id.to_string()).fetch_one(&self.pool).await.map_err(|_| LedgerError::Storage)?;
        Ok(Meter {
            requests: values.0 as u64,
            exact_estimates: values.1 as u64,
            held: values.2 as u64,
            charged: (values.1 + values.2) as u64,
            prompt_tokens: values.3 as u64,
            completion_tokens: values.4 as u64,
        })
    }
    pub async fn pool_member(&self, access: &PoolAccess<'_>) -> Result<Principal, PoolError> {
        let mut tx = self.pool.begin().await.map_err(storage)?;
        let principal = access.resolve(&mut tx).await?;
        tx.commit().await.map_err(storage)?;
        Ok(principal)
    }
    pub async fn pool_active_member(&self, principal: Principal) -> Result<bool, PoolError> {
        let exists: i64 = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM members WHERE room_id=? AND id=? AND revoked=0 AND role!='observer')")
            .bind(principal.room_id.to_string()).bind(principal.member_id.to_string()).fetch_one(&self.pool).await.map_err(storage)?;
        Ok(exists != 0)
    }
    pub async fn pool_list(
        &self,
        access: &PoolAccess<'_>,
    ) -> Result<(Principal, Vec<Grant>, Vec<Participant>), PoolError> {
        let mut tx = self.pool.begin().await.map_err(storage)?;
        let principal = access.resolve(&mut tx).await?;
        let grants = sqlx::query(ACTIVE)
            .bind(principal.room_id.to_string())
            .fetch_all(&mut *tx)
            .await
            .map_err(storage)?;
        let members: Vec<(String, String)> = sqlx::query_as("SELECT id,display_name FROM members WHERE room_id=? AND revoked=0 AND role!='observer' ORDER BY display_name,id")
            .bind(principal.room_id.to_string()).fetch_all(&mut *tx).await.map_err(storage)?;
        tx.commit().await.map_err(storage)?;
        let participants = members
            .into_iter()
            .map(|(id, name)| {
                Ok(Participant {
                    id: Uuid::parse_str(&id).map_err(|_| PoolError::Storage)?,
                    name,
                })
            })
            .collect::<Result<_, PoolError>>()?;
        let mut visible = Vec::new();
        for row in grants {
            let value = grant(row)?;
            if value.permits(principal.member_id) {
                visible.push(value);
            }
        }
        Ok((principal, visible, participants))
    }
    pub async fn pool_publish(
        &self,
        access: &PoolAccess<'_>,
        offer: Offer,
    ) -> Result<Grant, PoolError> {
        if !valid_offer(&offer) {
            return Err(PoolError::Invalid);
        }
        let mut tx = self.writer().await?;
        let principal = access.resolve(&mut tx).await?;
        for member in &offer.participants {
            let eligible: i64 = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM members WHERE id=? AND room_id=? AND revoked=0 AND role!='observer')")
                .bind(member.to_string()).bind(principal.room_id.to_string()).fetch_one(&mut *tx).await.map_err(storage)?;
            if eligible == 0 {
                return Err(PoolError::Access);
            }
        }
        let id = Uuid::new_v4();
        let inserted = sqlx::query(
            "INSERT OR IGNORE INTO ai_grants (id,room_id,owner_id,offer) VALUES (?,?,?,?)",
        )
        .bind(id.to_string())
        .bind(principal.room_id.to_string())
        .bind(principal.member_id.to_string())
        .bind(crate::json(&offer)?)
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
        if inserted.rows_affected() != 1 {
            return Err(PoolError::Exists);
        }
        tx.commit().await.map_err(storage)?;
        Ok(Grant {
            id,
            owner: principal.member_id,
            offer,
            charged: 0,
        })
    }
    pub async fn pool_revoke(
        &self,
        access: &PoolAccess<'_>,
        id: Uuid,
    ) -> Result<Principal, PoolError> {
        let mut tx = self.writer().await?;
        let principal = access.resolve(&mut tx).await?;
        let changed =
            sqlx::query("UPDATE ai_grants SET revoked=1 WHERE room_id=? AND id=? AND owner_id=?")
                .bind(principal.room_id.to_string())
                .bind(id.to_string())
                .bind(principal.member_id.to_string())
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
        if changed.rows_affected() != 1 {
            return Err(PoolError::Missing);
        }
        tx.commit().await.map_err(storage)?;
        Ok(principal)
    }
    pub async fn pool_reserve(
        &self,
        access: &PoolAccess<'_>,
        grant_id: Uuid,
        id: Uuid,
        output_limit: u32,
    ) -> Result<(Principal, Grant), PoolError> {
        let mut tx = self.writer().await?;
        let principal = access.resolve(&mut tx).await?;
        let query = format!("{ACTIVE} AND g.id=?");
        let mut grant = grant(
            sqlx::query(&query)
                .bind(principal.room_id.to_string())
                .bind(grant_id.to_string())
                .fetch_optional(&mut *tx)
                .await
                .map_err(storage)?
                .ok_or(PoolError::Missing)?,
        )?;
        if !grant.permits(principal.member_id) {
            return Err(PoolError::Access);
        }
        if !(1..=grant.offer.max_output_tokens).contains(&output_limit) {
            return Err(PoolError::Invalid);
        }
        let existing: i64 = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM ai_usage WHERE bucket='pool' AND id=?)",
        )
        .bind(id.to_string())
        .fetch_one(&mut *tx)
        .await
        .map_err(storage)?;
        if existing != 0 {
            return Err(PoolError::Exists);
        }
        let amount = grant.offer.budget.reserve(output_limit);
        reserve(
            &mut tx,
            "pool",
            grant.id,
            id,
            Some(grant.offer.budget),
            amount,
        )
        .await
        .map_err(|error| match error {
            LedgerError::BudgetExceeded => PoolError::Budget,
            _ => PoolError::Storage,
        })?;
        tx.commit().await.map_err(storage)?;
        grant.charged += amount;
        Ok((principal, grant))
    }
    pub async fn pool_settle(
        &self,
        id: Uuid,
        budget: Budget,
        usage: Option<&Usage>,
    ) -> Result<(), PoolError> {
        let mut conn = self.pool.acquire().await.map_err(storage)?;
        settle(&mut conn, "pool", id, Some(budget), usage)
            .await
            .map_err(storage)?;
        Ok(())
    }
    pub async fn pool_release_unsent(&self, id: Uuid) -> Result<(), PoolError> {
        sqlx::query(
            "UPDATE ai_usage SET amount=0,settled=1 WHERE bucket='pool' AND id=? AND settled=0",
        )
        .bind(id.to_string())
        .execute(&self.pool)
        .await
        .map_err(storage)?;
        Ok(())
    }
}
