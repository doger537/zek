use crate::{network::NetworkService, rooms::LocalStore};
use las_ai::{Answer, Configuration, Error, Gateway, Profile, Settings};
use las_application::rooms::RoomRepository;
use las_domain::ai::{Job, PoolAction, PoolReply};
use las_storage::ai::PoolAccess;
use serde::Deserialize;
use tauri::State;
use uuid::Uuid;

pub fn gateway() -> Gateway {
    #[cfg(debug_assertions)]
    if let Ok(id) = std::env::var("LAS_TEST_AI_PROFILE") {
        if let Ok(id) = uuid::Uuid::parse_str(&id) {
            return Gateway::new(format!("test-{id}"));
        }
    }
    Gateway::new("default".into())
}

#[tauri::command]
pub async fn ai_profile(gateway: State<'_, Gateway>) -> Result<Option<Profile>, Error> {
    gateway.profile().await
}

#[tauri::command]
pub async fn save_ai_profile(
    gateway: State<'_, Gateway>,
    configuration: Configuration,
) -> Result<Profile, Error> {
    gateway.save(configuration).await
}

#[tauri::command]
pub async fn forget_ai_profile(gateway: State<'_, Gateway>) -> Result<(), Error> {
    gateway.forget().await
}

#[tauri::command]
pub async fn ask_ai(
    gateway: State<'_, Gateway>,
    storage: State<'_, LocalStore>,
    profile: Profile,
    prompt: String,
    max_output_tokens: u32,
) -> Result<Answer, Error> {
    let store = storage.get().await.map_err(|_| Error::LedgerUnavailable)?;
    gateway
        .ask(store, profile, &prompt, max_output_tokens)
        .await
}

#[tauri::command]
pub async fn ai_settings(
    gateway: State<'_, Gateway>,
    storage: State<'_, LocalStore>,
) -> Result<Option<Settings>, Error> {
    gateway
        .settings(storage.get().await.map_err(|_| Error::LedgerUnavailable)?)
        .await
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Room {
    Local { room_id: Uuid },
    Remote { connection_id: Uuid },
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Intent {
    List,
    Publish {
        max_output_tokens: u32,
        #[serde(default)]
        participants: Vec<Uuid>,
    },
    Revoke {
        grant_id: Uuid,
    },
    Submit {
        id: Uuid,
        grant_id: Uuid,
        prompt: String,
        output_limit: u32,
    },
    Inbox,
    Poll {
        id: Uuid,
    },
    Cancel {
        id: Uuid,
    },
    Approve {
        job: Box<Job>,
    },
}

async fn pool_action(
    network: &NetworkService,
    storage: &LocalStore,
    room: &Room,
    action: PoolAction,
) -> Result<PoolReply, &'static str> {
    match *room {
        Room::Local { room_id } => {
            let store = storage.get().await.map_err(|_| "STORAGE")?;
            let principal = store
                .local_principal(room_id)
                .await
                .map_err(|_| "ACCESS_DENIED")?;
            network
                .ai_pool
                .run(store, PoolAccess::Local(principal), action)
                .await
                .map_err(|error| las_host::ai::pool_code(&error))
        }
        Room::Remote { connection_id } => network.client(connection_id).await?.pool(&action).await,
    }
}

#[derive(serde::Serialize)]
#[serde(untagged)]
pub enum PoolFailure {
    Ai(Error),
    Room(&'static str),
}

#[tauri::command]
pub async fn ai_pool(
    gateway: State<'_, Gateway>,
    network: State<'_, NetworkService>,
    storage: State<'_, LocalStore>,
    room: Room,
    intent: Intent,
) -> Result<PoolReply, PoolFailure> {
    let action = match intent {
        Intent::List => PoolAction::List,
        Intent::Publish {
            max_output_tokens,
            participants,
        } => {
            let mut offer = gateway
                .offer(max_output_tokens)
                .await
                .map_err(PoolFailure::Ai)?;
            offer.participants = participants;
            PoolAction::Publish { offer }
        }
        Intent::Revoke { grant_id } => PoolAction::Revoke { grant_id },
        Intent::Submit {
            id,
            grant_id,
            prompt,
            output_limit,
        } => PoolAction::Submit {
            id,
            grant_id,
            prompt,
            output_limit,
        },
        Intent::Inbox => PoolAction::Inbox,
        Intent::Poll { id } => PoolAction::Poll { id },
        Intent::Cancel { id } => PoolAction::Cancel { id },
        Intent::Approve { job } => {
            let store = storage
                .get()
                .await
                .map_err(|_| PoolFailure::Room("STORAGE"))?;
            let mut offer = gateway
                .offer(job.grant.offer.max_output_tokens)
                .await
                .map_err(PoolFailure::Ai)?;
            offer.participants.clone_from(&job.grant.offer.participants);
            if offer != job.grant.offer {
                return Err(PoolFailure::Ai(Error::NotConfigured));
            }
            let claimed = pool_action(
                &network,
                &storage,
                &room,
                PoolAction::Claim {
                    id: job.id,
                    offer: offer.clone(),
                },
            )
            .await
            .map_err(PoolFailure::Room)?;
            // Confirm that the relay did not substitute the request between review and execution.
            if !matches!(claimed, PoolReply::Claimed { job: ref claimed } if claimed.id == job.id && claimed.prompt == job.prompt
                && claimed.output_limit == job.output_limit && claimed.grant.id == job.grant.id && claimed.grant.offer == offer && claimed.requester == job.requester)
            {
                return Err(PoolFailure::Room("POOL_CHANGED"));
            }
            let result = gateway
                .execute_offer(store, job.id, &offer, &job.prompt, job.output_limit)
                .await;
            let mut answer = result.as_ref().ok().cloned();
            if let Some(answer) = &mut answer {
                if answer.text.len() > 24 * 1024 {
                    answer
                        .text
                        .truncate(answer.text.floor_char_boundary(24 * 1024));
                    answer.truncated = true;
                }
                if answer.model.as_ref().is_some_and(|model| model.len() > 512) {
                    answer.model = None;
                }
            }
            let reply = pool_action(
                &network,
                &storage,
                &room,
                PoolAction::Finish { id: job.id, answer },
            )
            .await
            .map_err(PoolFailure::Room)?;
            result.map_err(PoolFailure::Ai)?;
            return Ok(reply);
        }
    };
    pool_action(&network, &storage, &room, action)
        .await
        .map_err(PoolFailure::Room)
}
