use las_application::rooms::{RoomError, RoomRepository};
use las_domain::{Counter, CreateRoom, DomainError, LocalRoom, Principal, Role, RoomCommand};
use las_storage::SqliteRoomRepository;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::{path::Path, time::Duration};
use tempfile::TempDir;
use uuid::Uuid;

async fn fixture() -> (TempDir, SqliteRoomRepository, LocalRoom, Principal) {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteRoomRepository::open(dir.path().join("room.sqlite"))
        .await
        .unwrap();
    let room = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "Команда".into(),
                owner_name: "Владелец".into(),
            },
        )
        .await
        .unwrap();
    let principal = store.local_principal(room.id).await.unwrap();
    (dir, store, room, principal)
}
async fn raw(path: &Path) -> SqliteConnection {
    SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(path)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(10)),
    )
    .await
    .unwrap()
}
fn domain(error: RoomError, expected: DomainError) {
    assert!(
        matches!(&error, RoomError::Domain(actual) if *actual == expected),
        "{error:?}"
    );
}
async fn counts(conn: &mut SqliteConnection) -> (i64, i64, i64, i64) {
    sqlx::query_as("SELECT (SELECT COUNT(*) FROM chat_messages), (SELECT COUNT(*) FROM room_events), (SELECT COUNT(*) FROM audit_entries), (SELECT COUNT(*) FROM command_results)")
        .fetch_one(conn).await.unwrap()
}

#[tokio::test]
async fn bootstrap_is_atomic_idempotent_and_survives_reopen() {
    let (dir, store, room, principal) = fixture().await;
    let command_id = Uuid::new_v4();
    let request = CreateRoom {
        name: "Другая".into(),
        owner_name: "Lead".into(),
    };
    let created = store
        .create_local_room(command_id, request.clone())
        .await
        .unwrap();
    assert_eq!(
        store.create_local_room(command_id, request).await.unwrap(),
        created
    );
    domain(
        store
            .create_local_room(
                command_id,
                CreateRoom {
                    name: "changed".into(),
                    owner_name: "Lead".into(),
                },
            )
            .await
            .unwrap_err(),
        DomainError::IdempotencyConflict,
    );
    assert_eq!(store.list_local_rooms().await.unwrap().len(), 2);
    let before = store.snapshot(principal).await.unwrap();
    assert_eq!(before.sequence, Counter::ONE);
    assert_eq!(before.members.len(), 1);
    assert_eq!(before.members[0].role, Role::Host);
    assert_eq!(before.room, room);
    store.close().await;
    let reopened = SqliteRoomRepository::open(dir.path().join("room.sqlite"))
        .await
        .unwrap();
    assert_eq!(reopened.snapshot(principal).await.unwrap(), before);
    reopened.close().await;
}

#[tokio::test]
async fn chat_preserves_text_and_records_event_audit_and_receipt_once() {
    let (dir, store, _, principal) = fixture().await;
    let command_id = Uuid::new_v4();
    let command = RoomCommand::PostMessage {
        text: "Привет\n<script>no execution</script>".into(),
    };
    let receipt = store
        .execute(principal, command_id, command.clone())
        .await
        .unwrap();
    assert_eq!(
        store.execute(principal, command_id, command).await.unwrap(),
        receipt
    );
    domain(
        store
            .execute(
                principal,
                command_id,
                RoomCommand::PostMessage {
                    text: "different".into(),
                },
            )
            .await
            .unwrap_err(),
        DomainError::IdempotencyConflict,
    );
    let snapshot = store.snapshot(principal).await.unwrap();
    assert_eq!(snapshot.messages.len(), 1);
    assert_eq!(snapshot.messages[0].id, receipt.resource_id);
    assert!(snapshot.messages[0].text.contains("<script>"));
    assert_eq!(snapshot.sequence.get(), 2);
    let mut conn = raw(&dir.path().join("room.sqlite")).await;
    assert_eq!(counts(&mut conn).await, (1, 2, 2, 1));
    let columns = sqlx::query("PRAGMA table_info(audit_entries)")
        .fetch_all(&mut conn)
        .await
        .unwrap();
    assert!(!columns
        .iter()
        .any(|row| ["text", "canonical_request", "payload", "secret"]
            .contains(&row.get::<&str, _>("name"))));
    conn.close().await.unwrap();
    store.close().await;
}

#[tokio::test]
async fn optimistic_updates_conflict_but_replay_returns_original_receipt() {
    let (_dir, store, _, principal) = fixture().await;
    let command_id = Uuid::new_v4();
    let rename = RoomCommand::RenameRoom {
        name: "Новое имя".into(),
        expected_version: Counter::ONE,
    };
    let receipt = store
        .execute(principal, command_id, rename.clone())
        .await
        .unwrap();
    assert_eq!(receipt.version.get(), 2);
    assert_eq!(
        store
            .execute(principal, command_id, rename.clone())
            .await
            .unwrap(),
        receipt
    );
    domain(
        store
            .execute(principal, Uuid::new_v4(), rename)
            .await
            .unwrap_err(),
        DomainError::VersionConflict,
    );
    assert_eq!(store.snapshot(principal).await.unwrap().sequence.get(), 2);
    store.close().await;
}

#[tokio::test]
async fn membership_presets_revoke_and_cross_room_boundaries_are_enforced() {
    let (_dir, store, room, owner) = fixture().await;
    let observer = store
        .execute(
            owner,
            Uuid::new_v4(),
            RoomCommand::AddMember {
                display_name: "Читатель".into(),
                role: Role::Observer,
                expected_version: Counter::ONE,
            },
        )
        .await
        .unwrap();
    let reader = Principal {
        room_id: room.id,
        member_id: observer.resource_id,
    };
    assert!(store.snapshot(reader).await.is_ok());
    domain(
        store
            .execute(
                reader,
                Uuid::new_v4(),
                RoomCommand::PostMessage { text: "no".into() },
            )
            .await
            .unwrap_err(),
        DomainError::Forbidden,
    );
    let dev = store
        .execute(
            owner,
            Uuid::new_v4(),
            RoomCommand::AddMember {
                display_name: "Разработчик".into(),
                role: Role::Developer,
                expected_version: Counter::new(2).unwrap(),
            },
        )
        .await
        .unwrap();
    let actor = Principal {
        room_id: room.id,
        member_id: dev.resource_id,
    };
    let post_id = Uuid::new_v4();
    let post = RoomCommand::PostMessage {
        text: "from dev".into(),
    };
    store.execute(actor, post_id, post.clone()).await.unwrap();
    domain(
        store
            .execute(
                actor,
                Uuid::new_v4(),
                RoomCommand::RenameRoom {
                    name: "not allowed".into(),
                    expected_version: Counter::new(3).unwrap(),
                },
            )
            .await
            .unwrap_err(),
        DomainError::Forbidden,
    );
    domain(
        store
            .execute(
                owner,
                Uuid::new_v4(),
                RoomCommand::RevokeMember {
                    member_id: owner.member_id,
                    expected_version: Counter::new(3).unwrap(),
                },
            )
            .await
            .unwrap_err(),
        DomainError::Forbidden,
    );
    domain(
        store
            .execute(
                owner,
                Uuid::new_v4(),
                RoomCommand::AddMember {
                    display_name: "second host".into(),
                    role: Role::Host,
                    expected_version: Counter::new(3).unwrap(),
                },
            )
            .await
            .unwrap_err(),
        DomainError::Forbidden,
    );
    let other = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "Other".into(),
                owner_name: "Other".into(),
            },
        )
        .await
        .unwrap();
    domain(
        store
            .snapshot(Principal {
                room_id: other.id,
                member_id: actor.member_id,
            })
            .await
            .unwrap_err(),
        DomainError::Forbidden,
    );
    let other_owner = store.local_principal(other.id).await.unwrap();
    domain(
        store
            .execute(
                other_owner,
                Uuid::new_v4(),
                RoomCommand::RevokeMember {
                    member_id: actor.member_id,
                    expected_version: Counter::ONE,
                },
            )
            .await
            .unwrap_err(),
        DomainError::NotFound,
    );
    store
        .execute(
            owner,
            Uuid::new_v4(),
            RoomCommand::RevokeMember {
                member_id: actor.member_id,
                expected_version: Counter::new(3).unwrap(),
            },
        )
        .await
        .unwrap();
    domain(
        store.snapshot(actor).await.unwrap_err(),
        DomainError::Forbidden,
    );
    domain(
        store.execute(actor, post_id, post).await.unwrap_err(),
        DomainError::Forbidden,
    );
    assert_eq!(store.snapshot(owner).await.unwrap().messages.len(), 1);
    store.close().await;
}

#[tokio::test]
async fn edits_require_authorship_and_exact_version_in_the_same_room() {
    let (_dir, store, room, owner) = fixture().await;
    let dev = store
        .execute(
            owner,
            Uuid::new_v4(),
            RoomCommand::AddMember {
                display_name: "Dev".into(),
                role: Role::Developer,
                expected_version: Counter::ONE,
            },
        )
        .await
        .unwrap();
    let actor = Principal {
        room_id: room.id,
        member_id: dev.resource_id,
    };
    let message = store
        .execute(
            actor,
            Uuid::new_v4(),
            RoomCommand::PostMessage {
                text: "original".into(),
            },
        )
        .await
        .unwrap();
    let edit = RoomCommand::EditMessage {
        message_id: message.resource_id,
        text: "edited".into(),
        expected_version: Counter::ONE,
    };
    domain(
        store
            .execute(owner, Uuid::new_v4(), edit.clone())
            .await
            .unwrap_err(),
        DomainError::Forbidden,
    );
    let command_id = Uuid::new_v4();
    let receipt = store
        .execute(actor, command_id, edit.clone())
        .await
        .unwrap();
    assert_eq!(
        store
            .execute(actor, command_id, edit.clone())
            .await
            .unwrap(),
        receipt
    );
    domain(
        store
            .execute(actor, Uuid::new_v4(), edit)
            .await
            .unwrap_err(),
        DomainError::VersionConflict,
    );
    let snapshot = store.snapshot(owner).await.unwrap();
    assert_eq!(snapshot.messages[0].text, "edited");
    assert_eq!(snapshot.messages[0].version.get(), 2);
    assert!(snapshot.messages[0].edited_at.is_some());
    store.close().await;
}

#[tokio::test]
async fn two_independent_pools_serialize_duplicate_and_competing_writes() {
    let (dir, store, room, owner) = fixture().await;
    let second = SqliteRoomRepository::open(dir.path().join("room.sqlite"))
        .await
        .unwrap();
    let command_id = Uuid::new_v4();
    let post = RoomCommand::PostMessage {
        text: "once".into(),
    };
    let (left, right) = tokio::join!(
        store.execute(owner, command_id, post.clone()),
        second.execute(owner, command_id, post)
    );
    assert_eq!(left.unwrap(), right.unwrap());
    let a = RoomCommand::RenameRoom {
        name: "A".into(),
        expected_version: room.version,
    };
    let b = RoomCommand::RenameRoom {
        name: "B".into(),
        expected_version: room.version,
    };
    let (left, right) = tokio::join!(
        store.execute(owner, Uuid::new_v4(), a),
        second.execute(owner, Uuid::new_v4(), b)
    );
    assert_eq!(usize::from(left.is_ok()) + usize::from(right.is_ok()), 1);
    domain(
        if left.is_err() {
            left.unwrap_err()
        } else {
            right.unwrap_err()
        },
        DomainError::VersionConflict,
    );
    assert_eq!(store.snapshot(owner).await.unwrap().messages.len(), 1);
    second.close().await;
    store.close().await;
}

#[tokio::test]
async fn failures_after_state_or_event_write_roll_back_the_entire_command() {
    let (dir, store, _, owner) = fixture().await;
    let mut conn = raw(&dir.path().join("room.sqlite")).await;
    let initial = counts(&mut conn).await;
    for table in ["room_events", "audit_entries", "command_results"] {
        let ddl = format!("CREATE TRIGGER injected_failure BEFORE INSERT ON {table} BEGIN SELECT RAISE(ABORT, 'injected test failure'); END");
        sqlx::query(&ddl).execute(&mut conn).await.unwrap();
        let command_id = Uuid::new_v4();
        let command = RoomCommand::PostMessage {
            text: "must rollback".into(),
        };
        assert!(matches!(
            store.execute(owner, command_id, command).await,
            Err(RoomError::Storage)
        ));
        assert!(store.snapshot(owner).await.unwrap().messages.is_empty());
        assert_eq!(counts(&mut conn).await, initial);
        sqlx::query("DROP TRIGGER injected_failure")
            .execute(&mut conn)
            .await
            .unwrap();
    }
    conn.close().await.unwrap();
    store.close().await;
}

#[tokio::test]
async fn database_guards_preserve_owner_and_append_only_history() {
    let (dir, store, room, owner) = fixture().await;
    let mut conn = raw(&dir.path().join("room.sqlite")).await;
    for query in [
        "UPDATE members SET revoked = 1 WHERE role = 'host'",
        "UPDATE members SET role = 'observer' WHERE role = 'host'",
        "DELETE FROM members WHERE role = 'host'",
        "UPDATE audit_entries SET action = 'fake'",
        "DELETE FROM room_events",
    ] {
        assert!(
            sqlx::query(query).execute(&mut conn).await.is_err(),
            "{query}"
        );
    }
    assert!(
        sqlx::query("UPDATE rooms SET owner_member_id = ? WHERE id = ?")
            .bind(Uuid::new_v4().to_string())
            .bind(room.id.to_string())
            .execute(&mut conn)
            .await
            .is_err()
    );
    assert_eq!(store.snapshot(owner).await.unwrap().members.len(), 1);
    conn.close().await.unwrap();
    store.close().await;
}

#[tokio::test]
async fn upgrade_from_migration_one_preserves_existing_membership() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("upgrade.sqlite");
    let mut conn = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .foreign_keys(true),
    )
    .await
    .unwrap();
    let mut first = sqlx::migrate::Migrator::new(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/migrations"
    )))
    .await
    .unwrap();
    first.migrations = first
        .migrations
        .iter()
        .filter(|migration| migration.version == 1)
        .cloned()
        .collect::<Vec<_>>()
        .into();
    first.run(&mut conn).await.unwrap();
    let room_id = Uuid::new_v4();
    let member_id = Uuid::new_v4();
    let mut tx = conn.begin().await.unwrap();
    sqlx::query("INSERT INTO rooms (id,name,owner_member_id,version) VALUES (?, 'v1 room', ?, 1)")
        .bind(room_id.to_string())
        .bind(member_id.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO roles (room_id,name) VALUES (?, 'host')")
        .bind(room_id.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO members (room_id,id,display_name,role,version) VALUES (?, ?, 'owner', 'host', 1)").bind(room_id.to_string()).bind(member_id.to_string()).execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO local_room_owners VALUES (?, ?)")
        .bind(room_id.to_string())
        .bind(member_id.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    conn.close().await.unwrap();
    let store = SqliteRoomRepository::open(&path).await.unwrap();
    let principal = store.local_principal(room_id).await.unwrap();
    assert_eq!(
        store.snapshot(principal).await.unwrap().room.name,
        "v1 room"
    );
    store
        .execute(
            principal,
            Uuid::new_v4(),
            RoomCommand::PostMessage {
                text: "after upgrade".into(),
            },
        )
        .await
        .unwrap();
    store.close().await;
}

#[tokio::test]
async fn invalid_inputs_do_not_write_and_snapshot_is_explicitly_bounded() {
    let (_dir, store, _, principal) = fixture().await;
    for text in [String::new(), " ".into(), "x".repeat(16385)] {
        assert!(store
            .execute(principal, Uuid::new_v4(), RoomCommand::PostMessage { text })
            .await
            .is_err());
    }
    for index in 0..105 {
        store
            .execute(
                principal,
                Uuid::new_v4(),
                RoomCommand::PostMessage {
                    text: format!("message {index}"),
                },
            )
            .await
            .unwrap();
    }
    let snapshot = store.snapshot(principal).await.unwrap();
    assert_eq!(snapshot.messages.len(), 100);
    assert!(snapshot.has_older_messages);
    assert_eq!(snapshot.messages[0].text, "message 5");
    assert_eq!(snapshot.messages[99].text, "message 104");
    assert_eq!(snapshot.sequence.get(), 106);
    store.close().await;
}
