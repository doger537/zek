use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use las_application::rooms::RoomRepository;
use las_client::{bridge::Bridge, RoomClient};
use las_domain::{
    workspace::{Priority, Status, TaskDetails, WorkspaceCommand},
    Counter, CreateRoom, Principal, Role, RoomCommand,
};
use las_protocol::lasp::{Frame, Kind, Operation};
use las_storage::SqliteRoomRepository;
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

async fn task(
    store: &SqliteRoomRepository,
    owner: Principal,
    worker: Uuid,
    title: &str,
) -> (Uuid, Counter) {
    let mut receipt = store
        .execute(
            owner,
            Uuid::new_v4(),
            RoomCommand::Workspace {
                change: WorkspaceCommand::CreateTask {
                    details: TaskDetails {
                        title: title.into(),
                        description: "private task text".into(),
                        criteria: "pass".into(),
                        priority: Priority::Normal,
                        tags: vec![],
                        assignee: Some(worker),
                        dependencies: vec![],
                        idea: None,
                    },
                },
            },
        )
        .await
        .unwrap();
    let id = receipt.resource_id;
    for status in [Status::Planning, Status::Ready] {
        receipt = store
            .execute(
                owner,
                Uuid::new_v4(),
                RoomCommand::Workspace {
                    change: WorkspaceCommand::MoveTask {
                        id,
                        expected_version: receipt.version,
                        status,
                    },
                },
            )
            .await
            .unwrap();
    }
    (id, receipt.version)
}

#[tokio::test]
async fn events_replay_after_reconnect_and_restart_with_auth_scope_and_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.sqlite");
    let store = SqliteRoomRepository::open(&path).await.unwrap();
    let room = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "Events".into(),
                owner_name: "Host".into(),
            },
        )
        .await
        .unwrap();
    let owner = store.local_principal(room.id).await.unwrap();
    let invite = store
        .create_invitation(owner, Role::Developer)
        .await
        .unwrap();
    let grant = store.redeem(&invite.token, "Worker").await.unwrap();
    let credential = grant.credential.clone();
    let frame = |operation, payload: Value| {
        Frame::request(
            room.id,
            grant.device_id,
            None,
            Uuid::new_v4(),
            operation,
            payload,
        )
    };
    let mut connect = frame(
        Operation::Connect,
        json!({"supported_versions":["0.1"],"adapter":{"name":"test","version":"1"},"capabilities":{"specializations":[],"tools":[],"max_concurrent_tasks":4,"supported_operations":["get_tasks"]}}),
    );
    let connected = store.lasp_connect(&credential, &connect).await.unwrap();
    assert_eq!(connected.resume_status, "new");
    let (task_id, version) = task(&store, owner, grant.member_id, "First").await;
    let events = store
        .lasp_events(room.id, &credential, connected.session, Counter::ZERO)
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].operation, Operation::TaskAvailable);
    assert_eq!(
        events[0].payload,
        json!({"task_id":task_id,"task_version":version})
    );
    assert!(!serde_json::to_string(&events)
        .unwrap()
        .contains("private task text"));
    Frame::decode(&serde_json::to_string(&events[0]).unwrap(), Kind::Event).unwrap();
    let first_id = events[0].message_id;
    connect.payload["resume_session_id"] = json!(connected.session);
    connect.payload["resume_after_sequence"] = json!("0");
    let resumed = store.lasp_connect(&credential, &connect).await.unwrap();
    assert_eq!(resumed.resume_status, "resumed");
    assert_eq!(
        store
            .lasp_events(room.id, &credential, resumed.session, resumed.after)
            .await
            .unwrap()[0]
            .message_id,
        first_id
    );
    let start = frame(
        Operation::TaskStarted,
        json!({"task_id":task_id,"expected_task_version":version}),
    );
    let lease = store.lasp_request(&credential, &start).await.unwrap();
    let cancel = frame(
        Operation::CancelTask,
        json!({"task_id":task_id,"attempt_id":lease["attempt_id"],"reason":"cancel"}),
    );
    store.lasp_request(&credential, &cancel).await.unwrap();
    store.lasp_request(&credential, &cancel).await.unwrap();
    let events = store
        .lasp_events(
            room.id,
            &credential,
            resumed.session,
            events[0].event_sequence.unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e.operation == Operation::TaskCancelled)
            .count(),
        1
    );
    let last = events.last().unwrap().event_sequence.unwrap();
    let mut new_start = start.clone();
    new_start.message_id = Uuid::new_v4();
    store.lasp_request(&credential, &new_start).await.unwrap();
    let pool =
        sqlx::SqlitePool::connect_with(sqlx::sqlite::SqliteConnectOptions::new().filename(&path))
            .await
            .unwrap();
    sqlx::query("UPDATE lasp_attempts SET expires_at=0 WHERE task_id=?")
        .bind(task_id.to_string())
        .execute(&pool)
        .await
        .unwrap();
    assert!(store
        .lasp_events(room.id, &credential, resumed.session, last)
        .await
        .unwrap()
        .iter()
        .any(|e| e.operation == Operation::TaskCancelled));
    let second = store
        .create_invitation(owner, Role::Developer)
        .await
        .unwrap();
    let other = store.redeem(&second.token, "Other").await.unwrap();
    assert!(matches!(
        store
            .lasp_events(room.id, &other.credential, resumed.session, Counter::ZERO)
            .await,
        Err("FORBIDDEN")
    ));
    let mut outsider = connect.clone();
    outsider.agent_id = other.device_id;
    let foreign_resume = store
        .lasp_connect(&other.credential, &outsider)
        .await
        .unwrap();
    assert_eq!(foreign_resume.resume_status, "resync_required");
    let isolated = store
        .lasp_events(
            room.id,
            &other.credential,
            foreign_resume.session,
            foreign_resume.after,
        )
        .await
        .unwrap();
    assert!(isolated
        .iter()
        .all(|event| event.operation == Operation::ResyncRequired));
    pool.close().await;
    store.close().await;
    let store = SqliteRoomRepository::open(&path).await.unwrap();
    let replayed = store.lasp_connect(&credential, &connect).await.unwrap();
    assert_eq!(replayed.resume_status, "resumed");
    assert_eq!(
        store
            .lasp_events(room.id, &credential, replayed.session, Counter::ZERO)
            .await
            .unwrap()[0]
            .message_id,
        first_id
    );
    store.logout(&credential).await.unwrap();
    assert!(matches!(
        store
            .lasp_events(room.id, &credential, replayed.session, Counter::ZERO)
            .await,
        Err("UNAUTHENTICATED")
    ));
}

#[tokio::test]
async fn live_wss_delivers_events_and_preserves_response_correlation() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteRoomRepository::open(dir.path().join("live.sqlite"))
        .await
        .unwrap();
    let room = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "Live".into(),
                owner_name: "Host".into(),
            },
        )
        .await
        .unwrap();
    let owner = store.local_principal(room.id).await.unwrap();
    let invite = store
        .create_invitation(owner, Role::Developer)
        .await
        .unwrap();
    let identity = las_host::identity::generate(vec!["127.0.0.1".into()]).unwrap();
    let host = las_host::start(store.clone(), "127.0.0.1:0".parse().unwrap(), identity)
        .await
        .unwrap();
    let client = RoomClient::join(
        format!("https://{}", host.address),
        host.certificate.clone(),
        invite.token,
        "Worker".into(),
    )
    .await
    .unwrap();
    let mut bridge = Bridge::default();
    bridge
        .call(
            &client,
            Operation::GetTasks,
            Uuid::new_v4(),
            json!({"limit":10}),
        )
        .await
        .unwrap();
    let (task_id, _) = task(&store, owner, client.record.member_id, "WSS task").await;
    let event = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            bridge
                .call(
                    &client,
                    Operation::Heartbeat,
                    Uuid::new_v4(),
                    json!({"last_received_sequence":"0","active_attempt_ids":[]}),
                )
                .await
                .unwrap();
            if let Some(event) = bridge
                .drain_events()
                .into_iter()
                .find(|event| event.operation == Operation::TaskAvailable)
            {
                break event;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(event.payload["task_id"], json!(task_id));
    host.stop().await;
    drop(bridge);
}

#[tokio::test]
async fn retention_limits_replay_and_four_distinct_attempts_are_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("retention.sqlite");
    let store = SqliteRoomRepository::open(&file).await.unwrap();
    let room = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "Retention".into(),
                owner_name: "Host".into(),
            },
        )
        .await
        .unwrap();
    let owner = store.local_principal(room.id).await.unwrap();
    let invite = store
        .create_invitation(owner, Role::Developer)
        .await
        .unwrap();
    let grant = store.redeem(&invite.token, "Worker").await.unwrap();
    let connect = Frame::request(
        room.id,
        grant.device_id,
        None,
        Uuid::new_v4(),
        Operation::Connect,
        json!({}),
    );
    let first = store
        .lasp_connect(&grant.credential, &connect)
        .await
        .unwrap();
    let mut keys = Vec::new();
    for index in 0..5 {
        let (task, version) = task(&store, owner, grant.member_id, &format!("Task {index}")).await;
        keys.push((task, version));
    }
    let start = |(task, version)| {
        Frame::request(
            room.id,
            grant.device_id,
            None,
            Uuid::new_v4(),
            Operation::TaskStarted,
            json!({"task_id":task,"expected_task_version":version}),
        )
    };
    for key in keys.iter().take(4) {
        store
            .lasp_request(&grant.credential, &start(*key))
            .await
            .unwrap();
    }
    assert!(matches!(
        store.lasp_request(&grant.credential, &start(keys[4])).await,
        Err("CONFLICT")
    ));
    let pool =
        sqlx::SqlitePool::connect_with(sqlx::sqlite::SqliteConnectOptions::new().filename(&file))
            .await
            .unwrap();
    // Fill only this fixture's durable event log to exercise the retained window.
    sqlx::query("UPDATE lasp_streams SET sequence=600 WHERE room_id=? AND device_id=?")
        .bind(room.id.to_string())
        .bind(grant.device_id.to_string())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM lasp_events WHERE room_id=? AND device_id=?")
        .bind(room.id.to_string())
        .bind(grant.device_id.to_string())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO lasp_events(room_id,device_id,sequence,id,operation,payload) VALUES(?,?,600,?,'resync_required','{\"reason\":\"fixture retention\"}')")
        .bind(room.id.to_string()).bind(grant.device_id.to_string()).bind(Uuid::new_v4().to_string()).execute(&pool).await.unwrap();
    let mut reconnect = connect.clone();
    reconnect.payload = json!({"resume_session_id":first.session,"resume_after_sequence":"0"});
    let resumed = store
        .lasp_connect(&grant.credential, &reconnect)
        .await
        .unwrap();
    assert_eq!(resumed.resume_status, "resync_required");
    assert_eq!(resumed.after.get(), 600);
    let events = store
        .lasp_events(room.id, &grant.credential, resumed.session, resumed.after)
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].operation, Operation::ResyncRequired);
    pool.close().await;
    store.close().await;
}

async fn raw_receive(socket: &mut las_client::Socket, kind: Kind) -> Frame {
    tokio::time::timeout(Duration::from_secs(8), async {
        while let Some(Ok(message)) = socket.next().await {
            if let Message::Text(text) = message {
                return Frame::decode(&text, kind).unwrap();
            }
        }
        panic!("expected LASP frame")
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn raw_wss_replays_same_event_ids_and_revokes_idle_connection() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteRoomRepository::open(dir.path().join("socket.sqlite"))
        .await
        .unwrap();
    let room = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "Raw stream".into(),
                owner_name: "Host".into(),
            },
        )
        .await
        .unwrap();
    let owner = store.local_principal(room.id).await.unwrap();
    let invitation = store
        .create_invitation(owner, Role::Developer)
        .await
        .unwrap();
    let grant = store.redeem(&invitation.token, "Worker").await.unwrap();
    let credential = grant.credential.clone();
    let identity = las_host::identity::generate(vec!["127.0.0.1".into()]).unwrap();
    let host = las_host::start(store.clone(), "127.0.0.1:0".parse().unwrap(), identity)
        .await
        .unwrap();
    let client = RoomClient::from_grant(
        format!("https://{}", host.address),
        host.certificate.clone(),
        grant,
    )
    .unwrap();
    let mut connect = Frame::request(
        room.id,
        client.record.device_id,
        None,
        Uuid::new_v4(),
        Operation::Connect,
        json!({"supported_versions":["0.1"],"adapter":{"name":"raw-test","version":"1"},"capabilities":{"specializations":[],"tools":[],"max_concurrent_tasks":1,"supported_operations":["get_tasks"]}}),
    );
    let mut first = client.lasp_socket().await.unwrap();
    first
        .send(Message::Text(
            serde_json::to_string(&connect).unwrap().into(),
        ))
        .await
        .unwrap();
    let reply = raw_receive(&mut first, Kind::Response).await;
    assert_eq!(reply.correlation_id, Some(connect.message_id));
    let (id, _) = task(&store, owner, client.record.member_id, "First raw task").await;
    let event = raw_receive(&mut first, Kind::Event).await;
    assert_eq!(event.operation, Operation::TaskAvailable);
    assert_eq!(event.payload["task_id"], json!(id));
    first.close(None).await.unwrap();
    drop(first);
    connect.message_id = Uuid::new_v4();
    connect.payload["resume_session_id"] = json!(reply.session_id);
    connect.payload["resume_after_sequence"] = json!("0");
    let mut second = client.lasp_socket().await.unwrap();
    second
        .send(Message::Text(
            serde_json::to_string(&connect).unwrap().into(),
        ))
        .await
        .unwrap();
    let resumed = raw_receive(&mut second, Kind::Response).await;
    assert_eq!(resumed.payload["resume_status"], "resumed");
    assert_ne!(resumed.session_id, reply.session_id);
    let replay = raw_receive(&mut second, Kind::Event).await;
    assert_eq!(replay.message_id, event.message_id);
    assert_eq!(replay.event_sequence, event.event_sequence);
    assert_eq!(replay.session_id, resumed.session_id);
    store.logout(&credential).await.unwrap();
    let revoked = raw_receive(&mut second, Kind::Event).await;
    assert_eq!(revoked.operation, Operation::SessionRevoked);
    assert!(client.lasp_socket().await.is_err());
    drop(second);
    host.stop().await;
    store.close().await;
}
