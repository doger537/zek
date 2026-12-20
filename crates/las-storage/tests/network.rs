use las_application::rooms::RoomRepository;
use las_domain::{CreateRoom, Role, RoomCommand};
use las_storage::SqliteRoomRepository;
use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
use uuid::Uuid;

#[tokio::test]
async fn invitations_sessions_rotation_revocation_and_secret_storage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.sqlite");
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
    let owner = store.local_principal(room.id).await.unwrap();
    assert!(store.create_invitation(owner, Role::Host).await.is_err());
    let invite = store
        .create_invitation(owner, Role::Developer)
        .await
        .unwrap();
    let grant = store.redeem(&invite.token, "Remote dev").await.unwrap();
    assert!(store.redeem(&invite.token, "Replay").await.is_err());
    let post = RoomCommand::PostMessage {
        text: "hello".into(),
    };
    let command_id = Uuid::new_v4();
    let receipt = store
        .session_execute(room.id, &grant.credential, command_id, post.clone())
        .await
        .unwrap();
    assert_eq!(
        store
            .session_execute(room.id, &grant.credential, command_id, post.clone())
            .await
            .unwrap(),
        receipt
    );
    let other = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "Other".into(),
                owner_name: "Owner".into(),
            },
        )
        .await
        .unwrap();
    assert!(store
        .session_snapshot(other.id, &grant.credential)
        .await
        .is_err());
    let next = store.refresh_session(&grant.credential).await.unwrap();
    assert!(store.authenticate(&grant.credential).await.is_err());
    assert!(store.authenticate(&next.credential).await.is_ok());
    assert!(store.refresh_session(&grant.credential).await.is_err());
    assert!(
        store.authenticate(&next.credential).await.is_err(),
        "reused old refresh revokes family"
    );
    let reader = store
        .create_invitation(owner, Role::Observer)
        .await
        .unwrap();
    let observer = store.redeem(&reader.token, "Observer").await.unwrap();
    assert!(store
        .session_snapshot(room.id, &observer.credential)
        .await
        .is_ok());
    assert!(store
        .session_execute(room.id, &observer.credential, Uuid::new_v4(), post.clone())
        .await
        .is_err());
    store.logout(&observer.credential).await.unwrap();
    assert!(store
        .session_snapshot(room.id, &observer.credential)
        .await
        .is_err());
    let invite = store
        .create_invitation(owner, Role::Developer)
        .await
        .unwrap();
    let developer = store
        .redeem(&invite.token, "Revoked developer")
        .await
        .unwrap();
    let command_id = Uuid::new_v4();
    store
        .session_execute(room.id, &developer.credential, command_id, post.clone())
        .await
        .unwrap();
    let version = store.snapshot(owner).await.unwrap().room.version;
    store
        .execute(
            owner,
            Uuid::new_v4(),
            RoomCommand::RevokeMember {
                member_id: developer.member_id,
                expected_version: version,
            },
        )
        .await
        .unwrap();
    assert!(store
        .session_execute(room.id, &developer.credential, command_id, post)
        .await
        .is_err());
    let pending = store
        .create_invitation(owner, Role::Reviewer)
        .await
        .unwrap();
    store.revoke_invitations(owner).await.unwrap();
    assert!(store.redeem(&pending.token, "Late").await.is_err());
    let mut conn = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&path))
        .await
        .unwrap();
    sqlx::query("UPDATE invitations SET expires_at = 0")
        .execute(&mut conn)
        .await
        .unwrap();
    let expired = store
        .create_invitation(owner, Role::Developer)
        .await
        .unwrap();
    sqlx::query("UPDATE invitations SET expires_at = 0")
        .execute(&mut conn)
        .await
        .unwrap();
    assert!(store.redeem(&expired.token, "Expired").await.is_err());
    let invite = store
        .create_invitation(owner, Role::Developer)
        .await
        .unwrap();
    let expiring = store.redeem(&invite.token, "Expires").await.unwrap();
    sqlx::query("UPDATE sessions SET expires_at = 0")
        .execute(&mut conn)
        .await
        .unwrap();
    assert!(store.authenticate(&expiring.credential).await.is_err());
    conn.close().await.unwrap();
    let active_invite = store
        .create_invitation(owner, Role::Developer)
        .await
        .unwrap();
    let active_session = store
        .redeem(&active_invite.token, "Before backup")
        .await
        .unwrap();
    let unused_invite = store
        .create_invitation(owner, Role::Developer)
        .await
        .unwrap();
    let backup = dir.path().join("backup.sqlite");
    store.backup(&backup).await.unwrap();
    assert!(store.backup(&backup).await.is_err());
    let bytes = std::fs::read(&backup).unwrap();
    for secret in [
        &grant.credential,
        &next.credential,
        &developer.credential,
        &invite.token,
    ] {
        assert!(!bytes
            .windows(secret.len())
            .any(|part| part == secret.as_bytes()));
    }
    let restored_path = dir.path().join("restored.sqlite");
    SqliteRoomRepository::restore_backup(&backup, &restored_path)
        .await
        .unwrap();
    assert!(
        SqliteRoomRepository::restore_backup(&backup, &restored_path)
            .await
            .is_err()
    );
    let restored = SqliteRoomRepository::open(&restored_path).await.unwrap();
    assert!(
        restored
            .authenticate(&active_session.credential)
            .await
            .is_err(),
        "restore must not resurrect sessions"
    );
    assert!(restored
        .redeem(&unused_invite.token, "No replay after restore")
        .await
        .is_err());
    assert_eq!(
        restored.snapshot(owner).await.unwrap(),
        store.snapshot(owner).await.unwrap()
    );
    restored.close().await;
    store.close().await;
}

#[tokio::test]
async fn concurrent_redemption_consumes_invitation_only_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("race.sqlite");
    let a = SqliteRoomRepository::open(&path).await.unwrap();
    let b = SqliteRoomRepository::open(&path).await.unwrap();
    let room = a
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "Room".into(),
                owner_name: "Owner".into(),
            },
        )
        .await
        .unwrap();
    let owner = a.local_principal(room.id).await.unwrap();
    let invite = a.create_invitation(owner, Role::Developer).await.unwrap();
    let (left, right) = tokio::join!(a.redeem(&invite.token, "A"), b.redeem(&invite.token, "B"));
    assert_eq!(usize::from(left.is_ok()) + usize::from(right.is_ok()), 1);
    assert_eq!(a.snapshot(owner).await.unwrap().members.len(), 2);
    a.close().await;
    b.close().await;
}
