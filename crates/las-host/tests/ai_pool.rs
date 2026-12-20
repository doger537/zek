use las_application::rooms::RoomRepository;
use las_client::RoomClient;
use las_domain::{
    ai::{Answer, Budget, Offer, PoolAction, PoolReply, Usage},
    CreateRoom, Principal, Role,
};
use las_host::{identity::generate, start};
use las_storage::SqliteRoomRepository;
use uuid::Uuid;

async fn join(
    store: &SqliteRoomRepository,
    owner: Principal,
    endpoint: &str,
    certificate: &str,
    role: Role,
    name: &str,
) -> RoomClient {
    let invitation = store.create_invitation(owner, role).await.unwrap();
    RoomClient::join(
        endpoint.into(),
        certificate.into(),
        invitation.token,
        name.into(),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn remote_contributor_pool_reserves_and_enforces_access_and_revocation() {
    let temporary = tempfile::tempdir().unwrap();
    let store = SqliteRoomRepository::open(temporary.path().join("room.sqlite"))
        .await
        .unwrap();
    let room = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "AI room".into(),
                owner_name: "Host".into(),
            },
        )
        .await
        .unwrap();
    let owner = store.local_principal(room.id).await.unwrap();
    let host = start(
        store.clone(),
        "127.0.0.1:0".parse().unwrap(),
        generate(vec!["127.0.0.1".into()]).unwrap(),
    )
    .await
    .unwrap();
    let endpoint = format!("https://{}", host.address);
    let contributor = join(
        &store,
        owner,
        &endpoint,
        &host.certificate,
        Role::Developer,
        "Contributor",
    )
    .await;
    let requester = join(
        &store,
        owner,
        &endpoint,
        &host.certificate,
        Role::Developer,
        "Requester",
    )
    .await;
    let other = join(
        &store,
        owner,
        &endpoint,
        &host.certificate,
        Role::Developer,
        "Other developer",
    )
    .await;
    let observer = join(
        &store,
        owner,
        &endpoint,
        &host.certificate,
        Role::Observer,
        "Observer",
    )
    .await;
    let offer = Offer {
        profile_id: Uuid::new_v4(),
        model: "fixture".into(),
        destination: "https://example.org/v1".into(),
        max_output_tokens: 40,
        budget: Budget {
            limit: 1000,
            input_rate: 1_000_000,
            output_rate: 1_000_000,
            input_ceiling: 600,
        },
        participants: vec![requester.record.member_id],
    };
    assert_eq!(
        observer.pool(&PoolAction::List).await.unwrap_err(),
        "ACCESS_DENIED"
    );
    let PoolReply::Published { grant } = contributor
        .pool(&PoolAction::Publish {
            offer: offer.clone(),
        })
        .await
        .unwrap()
    else {
        panic!("grant")
    };
    assert!(
        matches!(other.pool(&PoolAction::List).await.unwrap(), PoolReply::Listed { grants, .. } if grants.is_empty())
    );

    let id = Uuid::new_v4();
    let submit = |id| PoolAction::Submit {
        id,
        grant_id: grant.id,
        prompt: "Only the requester and the contributor may see this job".into(),
        output_limit: 40,
    };
    assert_eq!(other.pool(&submit(id)).await.unwrap_err(), "ACCESS_DENIED");
    assert!(matches!(
        requester.pool(&submit(id)).await.unwrap(),
        PoolReply::Pending
    ));
    assert_eq!(
        requester.pool(&submit(Uuid::new_v4())).await.unwrap_err(),
        "POOL_BUDGET"
    );
    assert_eq!(
        requester.pool(&submit(id)).await.unwrap_err(),
        "POOL_EXISTS"
    );
    assert!(
        matches!(requester.pool(&PoolAction::Inbox).await.unwrap(), PoolReply::Inbox { jobs } if jobs.is_empty())
    );
    assert_eq!(
        requester
            .pool(&PoolAction::Claim {
                id,
                offer: offer.clone()
            })
            .await
            .unwrap_err(),
        "POOL_MISSING"
    );
    assert!(matches!(
        contributor
            .pool(&PoolAction::Claim {
                id,
                offer: offer.clone()
            })
            .await
            .unwrap(),
        PoolReply::Claimed { .. }
    ));
    assert_eq!(
        requester
            .pool(&PoolAction::Cancel { id })
            .await
            .unwrap_err(),
        "POOL_EXISTS"
    );
    let answer = Answer {
        text: "Approved".into(),
        model: None,
        usage: Some(Usage {
            prompt_tokens: Some(55),
            completion_tokens: Some(40),
            total_tokens: None,
        }),
        truncated: false,
    };
    contributor
        .pool(&PoolAction::Finish {
            id,
            answer: Some(answer.clone()),
        })
        .await
        .unwrap();
    assert!(
        matches!(requester.pool(&PoolAction::Poll { id }).await.unwrap(), PoolReply::Finished { answer: value } if value == answer)
    );
    assert_eq!(
        other.pool(&PoolAction::Poll { id }).await.unwrap_err(),
        "POOL_MISSING"
    );

    let waiting = Uuid::new_v4();
    requester.pool(&submit(waiting)).await.unwrap();
    contributor
        .pool(&PoolAction::Revoke { grant_id: grant.id })
        .await
        .unwrap();
    assert!(matches!(
        requester
            .pool(&PoolAction::Poll { id: waiting })
            .await
            .unwrap(),
        PoolReply::Failed
    ));
    assert_eq!(
        requester.pool(&submit(Uuid::new_v4())).await.unwrap_err(),
        "POOL_MISSING"
    );
    let raw = std::fs::read(temporary.path().join("room.sqlite")).unwrap();
    assert!(!raw
        .windows(b"Only the requester".len())
        .any(|bytes| bytes == b"Only the requester"));
    host.stop().await;
}
