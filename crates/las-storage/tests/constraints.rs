use las_application::rooms::RoomRepository;
use las_domain::{Counter, CreateRoom, RoomCommand};
use las_storage::SqliteRoomRepository;
use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
use uuid::Uuid;

#[tokio::test]
async fn bootstrap_ledger_failure_leaves_no_owner_or_orphan_room_and_retry_can_succeed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bootstrap.sqlite");
    let store = SqliteRoomRepository::open(&path).await.unwrap();
    let mut conn = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&path)
            .foreign_keys(true),
    )
    .await
    .unwrap();
    sqlx::query("CREATE TRIGGER fail_bootstrap BEFORE INSERT ON bootstrap_commands BEGIN SELECT RAISE(ABORT,'injected'); END").execute(&mut conn).await.unwrap();
    let command_id = Uuid::new_v4();
    let input = CreateRoom {
        name: "Atomic".into(),
        owner_name: "Owner".into(),
    };
    assert!(store
        .create_local_room(command_id, input.clone())
        .await
        .is_err());
    assert!(store.list_local_rooms().await.unwrap().is_empty());
    let counts: (i64, i64, i64, i64, i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM rooms), (SELECT COUNT(*) FROM members), (SELECT COUNT(*) FROM roles), (SELECT COUNT(*) FROM room_events), (SELECT COUNT(*) FROM audit_entries)").fetch_one(&mut conn).await.unwrap();
    assert_eq!(counts, (0, 0, 0, 0, 0));
    sqlx::query("DROP TRIGGER fail_bootstrap")
        .execute(&mut conn)
        .await
        .unwrap();
    store.create_local_room(command_id, input).await.unwrap();
    assert_eq!(store.list_local_rooms().await.unwrap().len(), 1);
    conn.close().await.unwrap();
    store.close().await;
}

#[tokio::test]
async fn composite_foreign_keys_reject_cross_room_authors_and_missing_events() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("constraints.sqlite");
    let store = SqliteRoomRepository::open(&path).await.unwrap();
    let a = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "A".into(),
                owner_name: "A owner".into(),
            },
        )
        .await
        .unwrap();
    let b = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "B".into(),
                owner_name: "B owner".into(),
            },
        )
        .await
        .unwrap();
    let mut conn = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&path)
            .foreign_keys(true),
    )
    .await
    .unwrap();
    assert!(sqlx::query("INSERT INTO chat_messages (room_id,id,author_member_id,text,version,sequence) VALUES (?, ?, ?, 'wrong author',1,1)")
        .bind(a.id.to_string()).bind(Uuid::new_v4().to_string()).bind(b.owner_member_id.to_string()).execute(&mut conn).await.is_err());
    assert!(sqlx::query("INSERT INTO chat_messages (room_id,id,author_member_id,text,version,sequence) VALUES (?, ?, ?, 'no event',1,999)")
        .bind(a.id.to_string()).bind(Uuid::new_v4().to_string()).bind(a.owner_member_id.to_string()).execute(&mut conn).await.is_err());
    // Deferred owner constraint must still reject an incomplete bootstrap at commit.
    let mut tx = conn.begin().await.unwrap();
    sqlx::query("INSERT INTO rooms (id,name,owner_member_id,version) VALUES (?, 'orphan', ?, 1)")
        .bind(Uuid::new_v4().to_string())
        .bind(Uuid::new_v4().to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(tx.commit().await.is_err());
    assert_eq!(store.list_local_rooms().await.unwrap().len(), 2);
    conn.close().await.unwrap();
    store.close().await;
}

#[tokio::test]
async fn replay_after_restart_returns_original_receipt_even_after_later_mutations() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("replay.sqlite");
    let store = SqliteRoomRepository::open(&path).await.unwrap();
    let room = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "Room".into(),
                owner_name: "Owner".into(),
            },
        )
        .await
        .unwrap();
    let principal = store.local_principal(room.id).await.unwrap();
    let command_id = Uuid::new_v4();
    let command = RoomCommand::RenameRoom {
        name: "Version 2".into(),
        expected_version: Counter::ONE,
    };
    let original = store
        .execute(principal, command_id, command.clone())
        .await
        .unwrap();
    store
        .execute(
            principal,
            Uuid::new_v4(),
            RoomCommand::RenameRoom {
                name: "Version 3".into(),
                expected_version: Counter::new(2).unwrap(),
            },
        )
        .await
        .unwrap();
    store.close().await;
    let reopened = SqliteRoomRepository::open(&path).await.unwrap();
    assert_eq!(
        reopened
            .execute(principal, command_id, command)
            .await
            .unwrap(),
        original
    );
    let snapshot = reopened.snapshot(principal).await.unwrap();
    assert_eq!(snapshot.room.name, "Version 3");
    assert_eq!(snapshot.sequence.get(), 3);
    reopened.close().await;
}

#[tokio::test]
async fn failed_migration_validation_does_not_return_a_partially_usable_repository() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("migration.sqlite");
    let store = SqliteRoomRepository::open(&path).await.unwrap();
    store.close().await;
    let mut conn = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&path))
        .await
        .unwrap();
    sqlx::query("UPDATE _sqlx_migrations SET checksum = X'00' WHERE version = 1")
        .execute(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();
    assert!(SqliteRoomRepository::open(&path).await.is_err());
}
