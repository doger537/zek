use las_application::rooms::{RoomError, RoomRepository};
use las_domain::{
    planning::{Capacity, PlanningCommand, Proposal},
    workspace::{Item, Status, WorkspaceCommand},
    Counter, CreateRoom, DomainError, Principal, Role, RoomCommand,
};
use las_storage::SqliteRoomRepository;
use serde_json::json;
use uuid::Uuid;

fn command(command: PlanningCommand) -> RoomCommand {
    RoomCommand::Workspace {
        change: WorkspaceCommand::Planning { command },
    }
}

#[tokio::test]
async fn plan_publication_is_versioned_atomic_and_idempotent() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("room.sqlite");
    let store = SqliteRoomRepository::open(&file).await.unwrap();
    let room = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "Notes".into(),
                owner_name: "Owner".into(),
            },
        )
        .await
        .unwrap();
    let owner = store.local_principal(room.id).await.unwrap();
    let developer = store
        .execute(
            owner,
            Uuid::new_v4(),
            RoomCommand::AddMember {
                display_name: "Developer".into(),
                role: Role::Developer,
                expected_version: room.version,
            },
        )
        .await
        .unwrap();
    let developer = Principal {
        room_id: room.id,
        member_id: developer.resource_id,
    };
    let idea = store.execute(owner, Uuid::new_v4(), serde_json::from_value(json!({
        "type": "workspace", "change": { "operation": "create_block", "block": {
            "kind": "idea", "title": "Notes", "text": "Allow shared editing", "x": 0, "y": 0, "width": 180, "height": 120, "color": "blue"
        } }
    })).unwrap()).await.unwrap();

    let mut proposal: Proposal = serde_json::from_value(json!({
        "sources": [{ "id": idea.resource_id, "version": "2" }],
        "architecture": { "summary": "Notes application", "stack": ["Rust"], "modules": [{ "name": "Notes", "purpose": "Store notes" }], "steps": ["Define storage"] },
        "tasks": [
            { "title": "List notes", "description": "Read notes from storage", "criteria": "Lists records", "deliverable": "Read endpoint", "priority": "normal", "tags": ["backend"], "tools": [], "resources": [], "depends_on": [1] },
            { "title": "Store notes", "description": "Build note storage", "criteria": "Persists records", "deliverable": "Storage module", "priority": "high", "tags": ["backend"], "tools": ["rust"], "resources": ["sqlite"], "depends_on": [] }
        ],
        "contract": { "name": "Notes API", "endpoints": [{ "method": "GET", "path": "/notes", "description": "List notes", "auth": "none", "request": null, "response": { "notes": "array" }, "errors": [500] }] }
    })).unwrap();
    let before = store.local_workspace(owner).await.unwrap();
    let stale = command(PlanningCommand::Publish {
        proposal: proposal.clone(),
    });
    assert!(matches!(
        store.execute(owner, Uuid::new_v4(), stale).await,
        Err(RoomError::Domain(DomainError::VersionConflict))
    ));
    proposal.sources[0].version = idea.version;
    let mut cyclic = proposal.clone();
    cyclic.tasks[1].depends_on.push(0);
    assert!(matches!(
        store
            .execute(
                owner,
                Uuid::new_v4(),
                command(PlanningCommand::Publish { proposal: cyclic })
            )
            .await,
        Err(RoomError::Domain(DomainError::InvalidInput(
            "dependency cycle"
        )))
    ));
    let publish = command(PlanningCommand::Publish {
        proposal: proposal.clone(),
    });
    assert!(matches!(
        store
            .execute(developer, Uuid::new_v4(), publish.clone())
            .await,
        Err(RoomError::Domain(DomainError::Forbidden))
    ));
    let unchanged = store.local_workspace(owner).await.unwrap();
    assert_eq!(unchanged.sequence, before.sequence);
    assert_eq!(unchanged.entries.len(), before.entries.len());
    assert!(unchanged.planning.plans.is_empty());

    let request = Uuid::new_v4();
    let receipt = store
        .execute(owner, request, publish.clone())
        .await
        .unwrap();
    assert_eq!(
        store.execute(owner, request, publish).await.unwrap(),
        receipt
    );
    let workspace = store.local_workspace(developer).await.unwrap();
    let [plan] = workspace.planning.plans.as_slice() else {
        panic!("expected one plan")
    };
    let [listing, storage] = plan.tasks.as_slice() else {
        panic!("expected two linked tasks")
    };
    assert_eq!(workspace.entries.len(), 3);
    let listing_task = workspace
        .entries
        .iter()
        .find(|entry| entry.id == listing.id)
        .unwrap();
    let Item::Task { details, status } = &listing_task.item else {
        panic!("expected a task")
    };
    assert_eq!(
        (*status, details.idea, details.assignee),
        (Status::Backlog, Some(idea.resource_id), None)
    );
    assert_eq!(details.dependencies, [storage.id]);
    assert_eq!(plan.version, Counter::ONE);

    let capacity = Capacity {
        available: true,
        max_active: 1,
        tags: vec!["backend".into()],
        tools: vec!["rust".into()],
        resources: vec!["sqlite".into()],
    };
    let set_capacity = command(PlanningCommand::SetCapacity {
        expected_version: None,
        capacity,
    });
    store
        .execute(developer, Uuid::new_v4(), set_capacity.clone())
        .await
        .unwrap();
    assert!(matches!(
        store.execute(developer, Uuid::new_v4(), set_capacity).await,
        Err(RoomError::Domain(DomainError::VersionConflict))
    ));
    let assign = |task_id| {
        command(PlanningCommand::Assign {
            task_id,
            member_id: developer.member_id,
            expected_version: Counter::ONE,
        })
    };
    assert!(matches!(
        store
            .execute(owner, Uuid::new_v4(), assign(listing.id))
            .await,
        Err(RoomError::Domain(DomainError::InvalidInput(
            "assignee is no longer eligible"
        )))
    ));
    store
        .execute(owner, Uuid::new_v4(), assign(storage.id))
        .await
        .unwrap();
    assert!(matches!(
        store
            .execute(owner, Uuid::new_v4(), assign(storage.id))
            .await,
        Err(RoomError::Domain(DomainError::VersionConflict))
    ));

    let mut contract = proposal.contract;
    contract.name = "Notes v2".into();
    let revised = store
        .execute(
            owner,
            Uuid::new_v4(),
            command(PlanningCommand::ReviseContract {
                plan_id: plan.id,
                expected_version: plan.version,
                contract,
            }),
        )
        .await
        .unwrap();
    let ack = |task_id, expected_version| {
        command(PlanningCommand::Acknowledge {
            plan_id: plan.id,
            task_id,
            expected_version,
        })
    };
    assert!(matches!(
        store
            .execute(developer, Uuid::new_v4(), ack(storage.id, plan.version))
            .await,
        Err(RoomError::Domain(DomainError::VersionConflict))
    ));
    assert!(matches!(
        store
            .execute(developer, Uuid::new_v4(), ack(listing.id, revised.version))
            .await,
        Err(RoomError::Domain(DomainError::Forbidden))
    ));
    store
        .execute(developer, Uuid::new_v4(), ack(storage.id, revised.version))
        .await
        .unwrap();
    store.close().await;

    let store = SqliteRoomRepository::open(file).await.unwrap();
    let workspace = store.local_workspace(owner).await.unwrap();
    let updated = &workspace.planning.plans[0];
    assert_eq!(updated.version, revised.version);
    assert_eq!(updated.tasks[0].seen_version, Counter::ONE);
    assert_eq!(updated.tasks[1].seen_version, revised.version);
}
