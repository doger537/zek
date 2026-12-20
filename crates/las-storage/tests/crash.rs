use las_application::rooms::RoomRepository;
use las_domain::{CreateRoom, RoomCommand};
use las_storage::SqliteRoomRepository;
use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
use std::{io::Write, path::PathBuf, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, BufReader};
use uuid::Uuid;

// Helper is spawned explicitly by the parent test, not skipped coverage of recovery.
#[test]
#[ignore = "child-process crash fixture, executed by kill_during_transaction_preserves_commits"]
fn crash_child() {
    let path =
        PathBuf::from(std::env::var_os("LAS_CRASH_TEST_DB").expect("test-only child database"));
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let store = SqliteRoomRepository::open(&path).await.unwrap();
        let room = store.create_local_room(Uuid::new_v4(), CreateRoom { name: "Committed room".into(), owner_name: "Owner".into() }).await.unwrap();
        let principal = store.local_principal(room.id).await.unwrap();
        store.execute(principal, Uuid::new_v4(), RoomCommand::PostMessage { text: "committed message".into() }).await.unwrap();
        // Keep repository connections open so committed data can still be in WAL.
        let mut conn = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&path).foreign_keys(true)).await.unwrap();
        let mut tx = conn.begin_with("BEGIN IMMEDIATE").await.unwrap();
        sqlx::query("UPDATE rooms SET name = 'UNCOMMITTED' WHERE id = ?").bind(room.id.to_string()).execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO chat_messages (room_id,id,author_member_id,text,version,sequence) VALUES (?, ?, ?, 'UNCOMMITTED',1,3)")
            .bind(room.id.to_string()).bind(Uuid::new_v4().to_string()).bind(principal.member_id.to_string()).execute(&mut *tx).await.unwrap();
        println!("CRASH_READY");
        std::io::stdout().flush().unwrap();
        // Parent kills this process; intentionally no commit, rollback or clean close.
        std::future::pending::<()>().await;
        drop(tx);
    });
}

#[tokio::test]
async fn kill_during_transaction_preserves_commits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crash.sqlite");
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "crash_child", "--nocapture"])
        .env("LAS_CRASH_TEST_DB", &path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if line == "CRASH_READY" {
                return;
            }
        }
        panic!("crash fixture exited before opening its transaction");
    })
    .await
    .expect("child must signal readiness");
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    assert!(
        path.with_extension("sqlite-wal").exists(),
        "test must exercise an unclean WAL shutdown"
    );
    let store = SqliteRoomRepository::open(&path).await.unwrap();
    let rooms = store.list_local_rooms().await.unwrap();
    assert_eq!(rooms.len(), 1);
    assert_eq!(rooms[0].name, "Committed room");
    let snapshot = store
        .snapshot(store.local_principal(rooms[0].id).await.unwrap())
        .await
        .unwrap();
    assert_eq!(snapshot.messages.len(), 1);
    assert_eq!(snapshot.messages[0].text, "committed message");
    assert_eq!(snapshot.sequence.get(), 2);
    let mut conn = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&path))
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("PRAGMA integrity_check")
            .fetch_one(&mut conn)
            .await
            .unwrap(),
        "ok"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM command_results")
            .fetch_one(&mut conn)
            .await
            .unwrap(),
        1
    );
    conn.close().await.unwrap();
    store.close().await;
}
