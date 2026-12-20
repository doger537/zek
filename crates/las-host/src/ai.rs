//! Session-scoped relay. Text stays in a bounded in-memory queue; spending reservations are durable.
use crate::{bearer, error, App};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use las_domain::{
    ai::{Answer, Job, PoolAction, PoolReply},
    Principal,
};
use las_storage::{
    ai::{PoolAccess, PoolError},
    SqliteRoomRepository,
};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use uuid::Uuid;

#[derive(Clone, Default)]
pub struct Broker {
    queue: Arc<Mutex<HashMap<Uuid, QueueEntry>>>,
}
struct QueueEntry {
    room: Uuid,
    job: Job,
    arrived: Instant,
    state: JobState,
}
enum JobState {
    Queued,
    Claimed,
    Finished(Answer),
    Failed,
}

const RETENTION: Duration = Duration::from_secs(600);

impl Broker {
    pub async fn run(
        &self,
        store: &SqliteRoomRepository,
        access: PoolAccess<'_>,
        action: PoolAction,
    ) -> Result<PoolReply, PoolError> {
        use PoolAction::*;
        // Acquire the queue before changes in the ledger so claim, revoke and release are ordered.
        let mut queue = self.queue.lock().await;
        let expired: Vec<_> = queue
            .iter()
            .filter(|(_, entry)| entry.arrived.elapsed() >= RETENTION)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            if queue
                .remove(&id)
                .is_some_and(|entry| matches!(entry.state, JobState::Queued))
            {
                store.pool_release_unsent(id).await?;
            }
        }
        match action {
            List => {
                let (who, grants, participants) = store.pool_list(&access).await?;
                Ok(PoolReply::Listed {
                    member: who.member_id,
                    grants,
                    participants,
                })
            }
            Publish { offer } => Ok(PoolReply::Published {
                grant: store.pool_publish(&access, offer).await?,
            }),
            Revoke { grant_id } => {
                let who = store.pool_revoke(&access, grant_id).await?;
                for entry in queue.values_mut().filter(|entry| {
                    entry.room == who.room_id
                        && entry.job.grant.id == grant_id
                        && matches!(entry.state, JobState::Queued)
                }) {
                    entry.state = JobState::Failed;
                    entry.job.prompt.clear();
                    store.pool_release_unsent(entry.job.id).await?;
                }
                Ok(PoolReply::Accepted)
            }
            Submit {
                id,
                grant_id,
                prompt,
                output_limit,
            } => {
                if id.is_nil() || prompt.trim().is_empty() || prompt.len() > 16 * 1024 {
                    return Err(PoolError::Invalid);
                }
                if queue.len() >= 64
                    || queue
                        .values()
                        .filter(|entry| {
                            entry.job.grant.id == grant_id
                                && matches!(entry.state, JobState::Queued | JobState::Claimed)
                        })
                        .count()
                        >= 4
                {
                    return Err(PoolError::Busy);
                }
                let (who, grant) = store
                    .pool_reserve(&access, grant_id, id, output_limit)
                    .await?;
                queue.insert(
                    id,
                    QueueEntry {
                        room: who.room_id,
                        job: Job {
                            id,
                            grant,
                            requester: who.member_id,
                            prompt,
                            output_limit,
                        },
                        arrived: Instant::now(),
                        state: JobState::Queued,
                    },
                );
                let broker = self.clone();
                let store = store.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(RETENTION).await;
                    let entry = broker.queue.lock().await.remove(&id);
                    if entry.is_some_and(|entry| matches!(entry.state, JobState::Queued)) {
                        // A failure leaves a conservative hold rather than permitting untracked usage.
                        let _ = store.pool_release_unsent(id).await;
                    }
                });
                Ok(PoolReply::Pending)
            }
            Inbox => {
                let (who, grants, _) = store.pool_list(&access).await?;
                let jobs = queue
                    .values()
                    .filter(|entry| {
                        entry.room == who.room_id
                            && entry.job.grant.owner == who.member_id
                            && matches!(entry.state, JobState::Queued)
                            && grants.iter().any(|grant| grant.id == entry.job.grant.id)
                    })
                    .map(|entry| entry.job.clone())
                    .collect();
                Ok(PoolReply::Inbox { jobs })
            }
            Claim { id, offer } => {
                let (who, grants, _) = store.pool_list(&access).await?;
                let entry = own_job(&mut queue, who, id)?;
                if !matches!(entry.state, JobState::Queued)
                    || entry.job.grant.offer != offer
                    || !grants.iter().any(|grant| grant.id == entry.job.grant.id)
                {
                    return Err(PoolError::Missing);
                }
                let requester = Principal {
                    room_id: who.room_id,
                    member_id: entry.job.requester,
                };
                if !store.pool_active_member(requester).await? {
                    entry.state = JobState::Failed;
                    entry.job.prompt.clear();
                    store.pool_release_unsent(id).await?;
                    return Err(PoolError::Access);
                }
                entry.state = JobState::Claimed;
                let job = entry.job.clone();
                entry.job.prompt.clear();
                Ok(PoolReply::Claimed { job })
            }
            Cancel { id } => {
                let who = store.pool_member(&access).await?;
                let entry = room_job(&mut queue, who, id)?;
                if entry.job.requester != who.member_id && entry.job.grant.owner != who.member_id {
                    return Err(PoolError::Missing);
                }
                if !matches!(entry.state, JobState::Queued) {
                    return Err(PoolError::Exists);
                }
                entry.state = JobState::Failed;
                entry.job.prompt.clear();
                store.pool_release_unsent(id).await?;
                Ok(PoolReply::Accepted)
            }
            Finish { id, answer } => {
                let who = store.pool_member(&access).await?;
                let entry = own_job(&mut queue, who, id)?;
                if !matches!(entry.state, JobState::Claimed) {
                    return Err(PoolError::Exists);
                }
                if answer.as_ref().is_some_and(|answer| {
                    answer.text.len() > 128 * 1024
                        || answer.model.as_ref().is_some_and(|model| model.len() > 512)
                }) {
                    return Err(PoolError::Invalid);
                }
                store
                    .pool_settle(
                        id,
                        entry.job.grant.offer.budget,
                        answer.as_ref().and_then(|answer| answer.usage.as_ref()),
                    )
                    .await?;
                entry.state = answer.map_or(JobState::Failed, JobState::Finished);
                Ok(PoolReply::Accepted)
            }
            Poll { id } => {
                let who = store.pool_member(&access).await?;
                let entry = room_job(&mut queue, who, id)?;
                if entry.job.requester != who.member_id {
                    return Err(PoolError::Missing);
                }
                let response = match &entry.state {
                    JobState::Queued | JobState::Claimed => return Ok(PoolReply::Pending),
                    JobState::Finished(answer) => PoolReply::Finished {
                        answer: answer.clone(),
                    },
                    JobState::Failed => PoolReply::Failed,
                };
                // Keep the bounded response briefly so a dropped TLS reply can be recovered.
                Ok(response)
            }
        }
    }
}

fn room_job(
    queue: &mut HashMap<Uuid, QueueEntry>,
    who: Principal,
    id: Uuid,
) -> Result<&mut QueueEntry, PoolError> {
    queue
        .get_mut(&id)
        .filter(|entry| entry.room == who.room_id)
        .ok_or(PoolError::Missing)
}
fn own_job(
    queue: &mut HashMap<Uuid, QueueEntry>,
    who: Principal,
    id: Uuid,
) -> Result<&mut QueueEntry, PoolError> {
    let entry = room_job(queue, who, id)?;
    if entry.job.grant.owner != who.member_id {
        return Err(PoolError::Missing);
    }
    Ok(entry)
}

pub(crate) async fn dispatch(
    State(app): State<App>,
    Path(room_id): Path<Uuid>,
    headers: HeaderMap,
    Json(action): Json<PoolAction>,
) -> Response {
    let credential = match bearer(&headers) {
        Ok(credential) => credential,
        Err(response) => return response,
    };
    match app
        .ai
        .run(
            &app.store,
            PoolAccess::Session {
                room_id,
                credential,
            },
            action,
        )
        .await
    {
        Ok(reply) => Json(reply).into_response(),
        Err(reason) => {
            let status = match reason {
                PoolError::Access => StatusCode::FORBIDDEN,
                PoolError::Invalid => StatusCode::UNPROCESSABLE_ENTITY,
                PoolError::Missing => StatusCode::NOT_FOUND,
                PoolError::Exists | PoolError::Budget => StatusCode::CONFLICT,
                PoolError::Busy => StatusCode::TOO_MANY_REQUESTS,
                PoolError::Storage => StatusCode::SERVICE_UNAVAILABLE,
            };
            // Handle invalid input like other protocol validation failures.
            error(status, pool_code(&reason))
        }
    }
}

pub fn pool_code(error: &PoolError) -> &'static str {
    match error {
        PoolError::Access => "FORBIDDEN",
        PoolError::Invalid => "INVALID_REQUEST",
        PoolError::Missing => "POOL_MISSING",
        PoolError::Exists => "POOL_EXISTS",
        PoolError::Budget => "POOL_BUDGET",
        PoolError::Busy => "POOL_BUSY",
        PoolError::Storage => "STORAGE",
    }
}
