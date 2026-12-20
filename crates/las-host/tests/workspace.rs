use futures_util::StreamExt;
use las_application::rooms::RoomRepository;
use las_client::RoomClient;
use las_domain::{
    workspace::{
        Block, BlockKind, Color, Item, Priority, Status, TaskDetails, Template,
        WorkspaceCommand as Change,
    },
    Counter, CreateRoom, Role, RoomCommand,
};
use las_protocol::{CommandRequest, ServerFrame};
use las_storage::SqliteRoomRepository;
use std::{path::Path, time::Duration};
use uuid::Uuid;

struct Fixture {
    _dir: tempfile::TempDir,
    store: SqliteRoomRepository,
    owner: las_domain::Principal,
    host: las_host::HostHandle,
}
impl Fixture {
    async fn open() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteRoomRepository::open(dir.path().join("workspace.sqlite"))
            .await
            .unwrap();
        let room = store
            .create_local_room(
                Uuid::new_v4(),
                CreateRoom {
                    name: "Planning".into(),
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
        Self {
            _dir: dir,
            store,
            owner,
            host,
        }
    }
    async fn connect(&self, role: Role, name: &str) -> RoomClient {
        let invite = self
            .store
            .create_invitation(self.owner, role)
            .await
            .unwrap();
        RoomClient::join(
            format!("https://{}", self.host.address),
            self.host.certificate.clone(),
            invite.token,
            name.into(),
        )
        .await
        .unwrap()
    }
    async fn run(
        &self,
        change: Change,
    ) -> Result<las_domain::Receipt, las_application::rooms::RoomError> {
        self.store
            .execute(
                self.owner,
                Uuid::new_v4(),
                RoomCommand::Workspace { change },
            )
            .await
    }
    async fn close(self) {
        self.host.stop().await;
        self.store.close().await;
    }
    fn path(&self) -> &Path {
        self._dir.path()
    }
}
fn request(change: Change) -> CommandRequest {
    CommandRequest {
        command_id: Uuid::new_v4(),
        command: RoomCommand::Workspace { change },
    }
}
fn block(title: &str) -> Block {
    Block {
        kind: BlockKind::Idea,
        title: title.into(),
        text: String::new(),
        x: 14,
        y: 29,
        width: 190,
        height: 120,
        color: Color::Blue,
        from: None,
        to: None,
        parent: None,
        image: None,
        connector: None,
        ink: None,
        attachment: None,
    }
}
fn task(title: &str) -> TaskDetails {
    TaskDetails {
        title: title.into(),
        description: "Definition".into(),
        criteria: "Reviewed against the brief".into(),
        priority: Priority::Normal,
        tags: vec!["design".into()],
        assignee: None,
        dependencies: vec![],
        idea: None,
    }
}

#[tokio::test]
async fn attachments_sync_as_metadata_and_download_only_with_room_read_access() {
    use las_domain::workspace::AttachmentUpload;
    let fixture = Fixture::open().await;
    let editor = fixture.connect(Role::Developer, "File editor").await;
    let observer = fixture.connect(Role::Observer, "File reader").await;
    let upload = AttachmentUpload {
        command_id: Uuid::new_v4(),
        name: "тест.txt".into(),
        data: "YWFh".repeat(104_000),
        x: 139,
        y: 224,
    };
    let denial = observer.import_file(&upload).await.unwrap_err();
    assert_eq!(denial, "ACCESS_DENIED");
    let receipt = editor.import_file(&upload).await.unwrap();
    assert_eq!(editor.import_file(&upload).await.unwrap(), receipt);
    let content = observer.attachment(receipt.resource_id).await.unwrap();
    assert_eq!(
        (content.name, content.data),
        (upload.name.clone(), upload.data.clone())
    );

    let state = observer.workspace().await.unwrap();
    assert_eq!(state.entries.len(), 1);
    let Item::Block(block) = &state.entries[0].item else {
        panic!("attachment block")
    };
    assert_eq!(block.attachment.as_ref().unwrap().size, 312_000);
    let mut events = observer.subscribe(Counter::ZERO).await.unwrap();
    let payload = tokio::time::timeout(Duration::from_secs(8), async {
        while let Some(Ok(message)) = events.next().await {
            if let Ok(ServerFrame::Event { event }) =
                serde_json::from_str::<ServerFrame>(message.to_text().unwrap_or_default())
            {
                if event.sequence == receipt.sequence {
                    return event.payload;
                }
            }
        }
        panic!("file event missing")
    })
    .await
    .unwrap();
    assert!(payload["change"]["data"].is_null());
    assert!(payload["change"]["digest"].as_str().is_some());
    drop(events);

    let deletion = editor
        .execute(&request(Change::DeleteBlock {
            id: receipt.resource_id,
            expected_version: receipt.version,
        }))
        .await
        .unwrap();
    assert_eq!(
        observer.attachment(receipt.resource_id).await.err(),
        Some("NOT_FOUND")
    );
    editor
        .execute(&request(Change::UndoBlock {
            id: receipt.resource_id,
            expected_version: deletion.version,
        }))
        .await
        .unwrap();
    assert!(observer.attachment(receipt.resource_id).await.is_ok());
    fixture.close().await;
}

#[tokio::test]
async fn templates_are_atomic_and_group_cycles_and_invalid_jpeg_are_rejected() {
    let f = Fixture::open().await;
    let editor = f.connect(Role::Developer, "Editor").await;
    let template = request(Change::ApplyTemplate {
        template: Template::SprintPlanning,
        position: None,
    });
    let inserted = editor.execute(&template).await.unwrap();
    assert_eq!(editor.execute(&template).await.unwrap(), inserted);
    let items = editor.workspace().await.unwrap();
    assert_eq!(items.entries.len(), 4);
    assert_eq!(items.entries.iter().filter(|entry| matches!(&entry.item, Item::Block(block) if block.parent == Some(inserted.resource_id))).count(), 3);

    let group = Block {
        kind: BlockKind::Group,
        parent: Some(inserted.resource_id),
        ..block("Nested group")
    };
    let nested = f.run(Change::CreateBlock { block: group }).await.unwrap();
    let cycle = Block {
        kind: BlockKind::Section,
        parent: Some(nested.resource_id),
        ..block("Cycle")
    };
    assert!(f
        .run(Change::UpdateBlock {
            id: inserted.resource_id,
            expected_version: inserted.version,
            block: cycle
        })
        .await
        .is_err());
    assert!(f
        .run(Change::DeleteBlock {
            id: inserted.resource_id,
            expected_version: inserted.version
        })
        .await
        .is_err());
    let invalid_image = Block {
        kind: BlockKind::Image,
        image: Some("PHN2Zz48L3N2Zz4=".into()),
        ..block("Invalid format")
    };
    assert!(f
        .run(Change::CreateBlock {
            block: invalid_image
        })
        .await
        .is_err());
    let items = editor.workspace().await.unwrap();
    assert_eq!(items.entries.len(), 5);
    assert_eq!(
        items.sequence, nested.sequence,
        "rejected changes do not publish events"
    );
    f.close().await;
}

#[tokio::test]
async fn concurrent_holst_changes_are_versioned_shared_and_persisted() {
    let f = Fixture::open().await;
    let editor = f.connect(Role::Developer, "Editor").await;
    let other = f.connect(Role::Developer, "Second editor").await;
    let observer = f.connect(Role::Observer, "Observer").await;
    let reviewer = f.connect(Role::Reviewer, "Reviewer").await;
    let first = request(Change::CreateBlock {
        block: block("Idea 1"),
    });
    let a = editor.execute(&first).await.unwrap();
    assert_eq!(editor.execute(&first).await.unwrap(), a);
    let b = other
        .execute(&request(Change::CreateBlock {
            block: block("Idea 2"),
        }))
        .await
        .unwrap();
    let before = observer.workspace().await.unwrap();
    assert_eq!(before.entries.len(), 2);
    let mut ws = observer.subscribe(before.sequence).await.unwrap();
    let mut edit_a = block("Changed A");
    edit_a.x = 552;
    edit_a.height = 210;
    let change_a = request(Change::UpdateBlock {
        id: a.resource_id,
        expected_version: a.version,
        block: edit_a.clone(),
    });
    let change_b = request(Change::UpdateBlock {
        id: b.resource_id,
        expected_version: b.version,
        block: block("Changed B"),
    });
    let (left, right) = tokio::join!(editor.execute(&change_a), other.execute(&change_b));
    let a2 = left.unwrap();
    right.unwrap();
    let stale = other
        .execute(&request(Change::UpdateBlock {
            id: a.resource_id,
            expected_version: a.version,
            block: block("Must not overwrite"),
        }))
        .await;
    assert_eq!(stale.unwrap_err(), "VERSION_CONFLICT");
    assert_eq!(
        observer
            .execute(&request(Change::Comment {
                item_id: a.resource_id,
                text: "Read only".into()
            }))
            .await
            .unwrap_err(),
        "ACCESS_DENIED"
    );
    assert_eq!(
        other
            .execute(&request(Change::UndoBlock {
                id: a.resource_id,
                expected_version: a2.version
            }))
            .await
            .unwrap_err(),
        "ACCESS_DENIED"
    );
    let undo = editor
        .execute(&request(Change::UndoBlock {
            id: a.resource_id,
            expected_version: a2.version,
        }))
        .await
        .unwrap();
    let after_undo = observer.workspace().await.unwrap();
    assert!(after_undo
        .entries
        .iter()
        .any(|entry| entry.id == a.resource_id && entry.item == Item::Block(block("Idea 1"))));
    editor
        .execute(&request(Change::RedoBlock {
            id: a.resource_id,
            expected_version: undo.version,
        }))
        .await
        .unwrap();
    let mut arrow = block("Connection");
    arrow.kind = BlockKind::Arrow;
    arrow.from = Some(a.resource_id);
    arrow.to = Some(b.resource_id);
    let edge = editor
        .execute(&request(Change::CreateBlock { block: arrow }))
        .await
        .unwrap();
    let latest = observer.workspace().await.unwrap();
    let a_version = latest
        .entries
        .iter()
        .find(|entry| entry.id == a.resource_id)
        .unwrap()
        .version;
    assert!(editor
        .execute(&request(Change::DeleteBlock {
            id: a.resource_id,
            expected_version: a_version
        }))
        .await
        .is_err());
    editor
        .execute(&request(Change::DeleteBlock {
            id: edge.resource_id,
            expected_version: edge.version,
        }))
        .await
        .unwrap();
    reviewer
        .execute(&request(Change::Comment {
            item_id: a.resource_id,
            text: "Reviewed this idea".into(),
        }))
        .await
        .unwrap();
    assert!(reviewer
        .execute(&request(Change::CreateBlock {
            block: block("Rejected")
        }))
        .await
        .is_err());
    let seen = tokio::time::timeout(Duration::from_secs(8), async {
        while let Some(Ok(message)) = ws.next().await {
            if let Ok(ServerFrame::Event { event }) =
                serde_json::from_str::<ServerFrame>(message.to_text().unwrap_or_default())
            {
                if event.sequence == a2.sequence {
                    return event.kind;
                }
            }
        }
        panic!("Missing workspace event");
    })
    .await
    .unwrap();
    assert_eq!(seen, "workspace.block_updated");
    let reopen = SqliteRoomRepository::open(f.path().join("workspace.sqlite"))
        .await
        .unwrap();
    let persisted = reopen.local_workspace(f.owner).await.unwrap();
    assert!(persisted
        .entries
        .iter()
        .any(|entry| entry.id == a.resource_id
            && matches!(&entry.item, Item::Block(value) if value == &edit_a)));
    assert_eq!(persisted.comments[0].text, "Reviewed this idea");
    assert!(persisted
        .history
        .iter()
        .any(|revision| revision.item_id == a.resource_id
            && revision.action == "workspace.comment_added"));
    let other_room = f
        .store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "Other".into(),
                owner_name: "Owner".into(),
            },
        )
        .await
        .unwrap();
    let other_owner = f.store.local_principal(other_room.id).await.unwrap();
    assert!(f
        .store
        .execute(
            other_owner,
            Uuid::new_v4(),
            RoomCommand::Workspace {
                change: Change::Comment {
                    item_id: a.resource_id,
                    text: "Wrong room".into()
                }
            }
        )
        .await
        .is_err());
    reopen.close().await;
    drop(ws);
    f.close().await;
}

#[tokio::test]
async fn kanban_rejects_competing_cycle_and_requires_explicit_acceptance() {
    let f = Fixture::open().await;
    let editor = f.connect(Role::Developer, "Developer").await;
    let reviewer = f.connect(Role::Reviewer, "Reviewer").await;
    let idea = f
        .run(Change::CreateBlock {
            block: block("Source idea"),
        })
        .await
        .unwrap();
    let mut first = task("Tag & link");
    first.idea = Some(idea.resource_id);
    first.assignee = Some(editor.record.member_id);
    let a = f
        .run(Change::CreateTask {
            details: first.clone(),
        })
        .await
        .unwrap();
    let mut second = task("Dependent");
    second.assignee = Some(editor.record.member_id);
    let b = f
        .run(Change::CreateTask {
            details: second.clone(),
        })
        .await
        .unwrap();
    first.dependencies = vec![b.resource_id];
    second.dependencies = vec![a.resource_id];
    let (left, right) = tokio::join!(
        f.run(Change::UpdateTask {
            id: a.resource_id,
            expected_version: Counter::ONE,
            details: first
        }),
        f.run(Change::UpdateTask {
            id: b.resource_id,
            expected_version: Counter::ONE,
            details: second
        })
    );
    let (prerequisite, dependent, dependent_version) = match (left, right) {
        (Ok(result), Err(_)) => (b.resource_id, a.resource_id, result.version),
        (Err(_), Ok(result)) => (a.resource_id, b.resource_id, result.version),
        _ => panic!("Exactly one dependency edit must commit"),
    };
    assert!(f
        .run(Change::DeleteBlock {
            id: idea.resource_id,
            expected_version: idea.version
        })
        .await
        .is_err());
    let mut version = dependent_version;
    for status in [Status::Planning, Status::Ready] {
        version = f
            .run(Change::MoveTask {
                id: dependent,
                expected_version: version,
                status,
            })
            .await
            .unwrap()
            .version;
    }
    assert!(f
        .run(Change::MoveTask {
            id: dependent,
            expected_version: version,
            status: Status::InProgress
        })
        .await
        .is_err());
    assert!(f
        .run(Change::MoveTask {
            id: prerequisite,
            expected_version: Counter::ONE,
            status: Status::Done
        })
        .await
        .is_err());
    let mut prerequisite_version = Counter::ONE;
    for status in [
        Status::Planning,
        Status::Ready,
        Status::InProgress,
        Status::Review,
    ] {
        prerequisite_version = f
            .run(Change::MoveTask {
                id: prerequisite,
                expected_version: prerequisite_version,
                status,
            })
            .await
            .unwrap()
            .version;
    }
    assert!(editor
        .execute(&request(Change::AcceptTask {
            id: prerequisite,
            expected_version: prerequisite_version
        }))
        .await
        .is_err());
    let accepted = reviewer
        .execute(&request(Change::AcceptTask {
            id: prerequisite,
            expected_version: prerequisite_version,
        }))
        .await
        .unwrap();
    f.run(Change::MoveTask {
        id: dependent,
        expected_version: version,
        status: Status::InProgress,
    })
    .await
    .unwrap();
    assert!(f
        .run(Change::MoveTask {
            id: prerequisite,
            expected_version: accepted.version,
            status: Status::Planning
        })
        .await
        .is_err());
    let workspace = editor.workspace().await.unwrap();
    assert!(workspace
        .entries
        .iter()
        .any(|entry| entry.id == prerequisite
            && matches!(
                entry.item,
                Item::Task {
                    status: Status::Done,
                    ..
                }
            )));
    f.close().await;
}
