use las_application::rooms::RoomRepository;
use las_client::{bridge::Bridge, RoomClient};
use las_domain::{
    workspace::{Item, Priority, Status, TaskDetails, WorkspaceCommand as Change},
    CreateRoom, Principal, Receipt, Role, RoomCommand,
};
use las_protocol::lasp::{Operation, PatchUpload};
use las_storage::SqliteRoomRepository;
use serde_json::{json, Value};
use uuid::Uuid;

async fn join(
    store: &SqliteRoomRepository,
    owner: Principal,
    host: &las_host::HostHandle,
    role: Role,
    name: &str,
) -> RoomClient {
    let invite = store.create_invitation(owner, role).await.unwrap();
    RoomClient::join(
        format!("https://{}", host.address),
        host.certificate.clone(),
        invite.token,
        name.into(),
    )
    .await
    .unwrap()
}

async fn change(store: &SqliteRoomRepository, owner: Principal, change: Change) -> Receipt {
    store
        .execute(owner, Uuid::new_v4(), RoomCommand::Workspace { change })
        .await
        .unwrap()
}

async fn call(
    bridge: &mut Bridge,
    client: &RoomClient,
    op: Operation,
    input: Value,
) -> Result<Value, &'static str> {
    bridge.call(client, op, Uuid::new_v4(), input).await
}

#[tokio::test]
async fn leased_bridge_resyncs_rechecks_permissions_and_retains_git_submission() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("room.sqlite");
    let store = SqliteRoomRepository::open(&file).await.unwrap();
    let room = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "Bridge".into(),
                owner_name: "Owner".into(),
            },
        )
        .await
        .unwrap();
    let owner = store.local_principal(room.id).await.unwrap();
    let identity = las_host::identity::generate(vec!["127.0.0.1".into()]).unwrap();
    let host = las_host::start(store.clone(), "127.0.0.1:0".parse().unwrap(), identity)
        .await
        .unwrap();
    let worker = join(&store, owner, &host, Role::Developer, "Worker").await;
    let other = join(&store, owner, &host, Role::Developer, "Another member").await;
    let observer = join(&store, owner, &host, Role::Observer, "Observer").await;

    let mut details = TaskDetails {
        title: "Edit a note".into(),
        description: "SCOPED_NOTE_TASK".into(),
        criteria: "Notes can update".into(),
        priority: Priority::High,
        tags: vec![],
        assignee: Some(worker.record.member_id),
        dependencies: vec![],
        idea: None,
    };
    let task = change(
        &store,
        owner,
        Change::CreateTask {
            details: details.clone(),
        },
    )
    .await;
    let task_id = task.resource_id;
    let task = change(
        &store,
        owner,
        Change::MoveTask {
            id: task_id,
            expected_version: task.version,
            status: Status::Planning,
        },
    )
    .await;
    let task = change(
        &store,
        owner,
        Change::MoveTask {
            id: task_id,
            expected_version: task.version,
            status: Status::Ready,
        },
    )
    .await;
    store
        .execute(
            owner,
            Uuid::new_v4(),
            RoomCommand::PostMessage {
                text: "PRIVATE_ROOM_CHAT".into(),
            },
        )
        .await
        .unwrap();

    let mut bridge = Bridge::default();
    let mut outsider = Bridge::default();
    let tasks = call(
        &mut bridge,
        &worker,
        Operation::GetTasks,
        json!({"limit":1}),
    )
    .await
    .unwrap();
    assert_eq!(tasks["tasks"][0]["task_id"], json!(task_id));
    assert_eq!(
        call(
            &mut outsider,
            &other,
            Operation::GetTasks,
            json!({"limit":5})
        )
        .await
        .unwrap()["tasks"],
        json!([])
    );
    assert_eq!(
        call(
            &mut Bridge::default(),
            &observer,
            Operation::GetTasks,
            json!({"limit":1})
        )
        .await
        .unwrap_err(),
        "ACCESS_DENIED"
    );
    let start = json!({"task_id":task_id,"expected_task_version":task.version});
    let request_id = Uuid::new_v4();
    let claim = bridge
        .call(&worker, Operation::TaskStarted, request_id, start.clone())
        .await
        .unwrap();
    let mut context =
        json!({"task_id":task_id,"attempt_id":claim["attempt_id"],"scope":["task","contracts"]});
    let authorized = call(&mut bridge, &worker, Operation::GetContext, context.clone())
        .await
        .unwrap();
    assert!(authorized.to_string().contains("SCOPED_NOTE_TASK"));
    assert!(!authorized.to_string().contains("PRIVATE_ROOM_CHAT"));
    assert_eq!(
        call(
            &mut outsider,
            &other,
            Operation::GetContext,
            context.clone()
        )
        .await
        .unwrap_err(),
        "STALE_ATTEMPT"
    );
    context["scope"] = json!(["files"]);
    assert_eq!(
        call(&mut bridge, &worker, Operation::GetContext, context.clone())
            .await
            .unwrap_err(),
        "ACCESS_DENIED"
    );
    context["scope"] = json!(["task"]);

    let worker = worker.refresh().await.unwrap();
    let recovered = call(
        &mut bridge,
        &worker,
        Operation::GetTasks,
        json!({"limit":50}),
    )
    .await
    .unwrap();
    assert_eq!(
        recovered["tasks"][0]["active_attempt"]["attempt_id"],
        claim["attempt_id"]
    );
    assert_eq!(
        bridge
            .call(&worker, Operation::TaskStarted, request_id, start.clone())
            .await
            .unwrap(),
        claim
    );
    assert_eq!(
        bridge
            .call(
                &worker,
                Operation::TaskStarted,
                request_id,
                json!({"task_id":task_id,"expected_task_version":"1"})
            )
            .await
            .unwrap_err(),
        "IDEMPOTENCY_CONFLICT"
    );
    assert_eq!(
        call(&mut bridge, &worker, Operation::TaskStarted, start.clone())
            .await
            .unwrap_err(),
        "CONFLICT"
    );

    let pool =
        sqlx::SqlitePool::connect_with(sqlx::sqlite::SqliteConnectOptions::new().filename(&file))
            .await
            .unwrap();
    sqlx::query("UPDATE lasp_attempts SET expires_at=0 WHERE task_id=?")
        .bind(task_id.to_string())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        call(&mut bridge, &worker, Operation::GetContext, context.clone())
            .await
            .unwrap_err(),
        "LEASE_EXPIRED"
    );
    let taken = call(&mut bridge, &worker, Operation::TaskStarted, start)
        .await
        .unwrap();
    assert_eq!(
        call(&mut bridge, &worker, Operation::GetContext, context)
            .await
            .unwrap_err(),
        "STALE_ATTEMPT"
    );
    let attempt_id: Uuid = serde_json::from_value(taken["attempt_id"].clone()).unwrap();
    let tracking =
        json!({"task_id":task_id,"attempt_id":attempt_id,"progress":42,"message":"Working"});
    call(&mut bridge, &worker, Operation::ProgressUpdate, tracking)
        .await
        .unwrap();
    assert_eq!(
        store
            .lasp_local_submissions(room.id, task_id)
            .await
            .unwrap()
            .active
            .unwrap()
            .progress,
        Some(42.0)
    );

    let patch = PatchUpload { task_id, attempt_id, artifact_id: Uuid::new_v4(), patch: "diff --git a/notes.txt b/notes.txt\n--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1 @@\n-before\n+after\n".into() };
    worker.lasp_patch(&patch).await.unwrap();
    assert_eq!(worker.lasp_patch(&patch).await.unwrap(), patch.artifact_id);
    let mut changes = json!({"task_id":task_id,"attempt_id":attempt_id,"change_set":{"repository_id":room.id,"branch":"main","base_commit":"1".repeat(40),"head_commit":"2".repeat(40),"changed_files":["notes.txt"],"artifact_ids":[patch.artifact_id]}});
    assert_eq!(
        call(
            &mut bridge,
            &worker,
            Operation::SubmitChanges,
            changes.clone()
        )
        .await
        .unwrap_err(),
        "INVALID_MESSAGE"
    );
    changes["change_set"]["branch"] = json!("work/notes");
    let changes = call(&mut bridge, &worker, Operation::SubmitChanges, changes)
        .await
        .unwrap();
    let review =
        json!({"task_id":task_id,"attempt_id":attempt_id,"change_set_id":changes["resource_id"]});
    let review_id = Uuid::new_v4();
    let queued = bridge
        .call(&worker, Operation::RequestReview, review_id, review.clone())
        .await
        .unwrap();
    assert_eq!(
        bridge
            .call(&worker, Operation::RequestReview, review_id, review)
            .await
            .unwrap(),
        queued
    );
    assert!(
        store
            .lasp_local_submissions(room.id, task_id)
            .await
            .unwrap()
            .submissions[0]
            .review_queued
    );
    let diagnostic_id = Uuid::new_v4();
    let diagnostic = json!({"task_id":task_id,"attempt_id":attempt_id,"code":"TEST_ERROR","message":"PRIVATE_DIAGNOSTIC_TEXT_MUST_NOT_PERSIST"});
    bridge
        .call(
            &worker,
            Operation::ErrorReport,
            diagnostic_id,
            diagnostic.clone(),
        )
        .await
        .unwrap();
    bridge
        .call(&worker, Operation::ErrorReport, diagnostic_id, diagnostic)
        .await
        .unwrap();
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM lasp_diagnostics WHERE code='TEST_ERROR'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 1);
    let summary = call(&mut bridge, &worker, Operation::SubmitResult, json!({"task_id":task_id,"attempt_id":attempt_id,"summary":"Edited notes","artifact_ids":[],"test_report_ids":[]})).await.unwrap();
    let complete =
        json!({"task_id":task_id,"attempt_id":attempt_id,"submission_id":summary["resource_id"]});
    let complete_id = Uuid::new_v4();
    let receipt = bridge
        .call(
            &worker,
            Operation::TaskCompleted,
            complete_id,
            complete.clone(),
        )
        .await
        .unwrap();
    assert_eq!(
        bridge
            .call(&worker, Operation::TaskCompleted, complete_id, complete)
            .await
            .unwrap(),
        receipt
    );
    let report = store
        .lasp_local_submissions(room.id, task_id)
        .await
        .unwrap();
    assert!(report.active.is_none());
    assert_eq!(report.submissions.len(), 1);
    assert!(report.submissions[0].completed);
    assert_eq!(
        report.submissions[0].patch.as_deref(),
        Some(patch.patch.as_str())
    );
    assert!(matches!(
        other.lasp_submissions(task_id).await,
        Err("ACCESS_DENIED")
    ));
    assert!(matches!(
        store.local_workspace(owner).await.unwrap().entries[0].item,
        Item::Task {
            status: Status::Ready,
            ..
        }
    ));

    details.assignee = Some(other.record.member_id);
    details.title = "Reassigned note".into();
    let updated = change(
        &store,
        owner,
        Change::UpdateTask {
            id: task_id,
            expected_version: task.version,
            details,
        },
    )
    .await;
    let new = call(
        &mut outsider,
        &other,
        Operation::TaskStarted,
        json!({"task_id":task_id,"expected_task_version":updated.version}),
    )
    .await
    .unwrap();
    assert_ne!(new["attempt_id"], json!(attempt_id));
    assert_eq!(call(&mut bridge, &worker, Operation::SubmitResult, json!({"task_id":task_id,"attempt_id":attempt_id,"summary":"late","artifact_ids":[],"test_report_ids":[]})).await.unwrap_err(), "STALE_ATTEMPT");
    other.logout().await.unwrap();
    assert_eq!(
        call(
            &mut outsider,
            &other,
            Operation::Heartbeat,
            json!({"last_received_sequence":"0","active_attempt_ids":[]})
        )
        .await
        .unwrap_err(),
        "ACCESS_DENIED"
    );
    drop((bridge, outsider));
    host.stop().await;
    pool.close().await;
    store.close().await;
    let reopened = SqliteRoomRepository::open(file).await.unwrap();
    assert_eq!(
        reopened
            .lasp_local_submissions(room.id, task_id)
            .await
            .unwrap()
            .submissions
            .len(),
        1
    );
}
