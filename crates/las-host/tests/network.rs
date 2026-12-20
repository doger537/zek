use futures_util::{SinkExt, StreamExt};
use las_application::rooms::RoomRepository;
use las_client::RoomClient;
use las_domain::{Counter, CreateRoom, Role, RoomCommand};
use las_host::{identity, start};
use las_protocol::{ClientFrame, CommandRequest, ServerFrame};
use las_storage::SqliteRoomRepository;
use std::time::Duration;
use uuid::Uuid;

async fn frame(socket: &mut las_client::Socket) -> ServerFrame {
    let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}
async fn ack(socket: &mut las_client::Socket, sequence: Counter) {
    socket
        .send(tokio_tungstenite::tungstenite::Message::Text(
            serde_json::to_string(&ClientFrame::Ack { sequence })
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
}

#[tokio::test]
async fn real_https_wss_trust_replay_commands_reconnect_and_revoke() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteRoomRepository::open(dir.path().join("host.sqlite"))
        .await
        .unwrap();
    let room = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "Network room".into(),
                owner_name: "Owner".into(),
            },
        )
        .await
        .unwrap();
    let owner = store.local_principal(room.id).await.unwrap();
    let generated = identity::generate(vec!["127.0.0.1".into()]).unwrap();
    let cert = generated.certificate.clone();
    let key = generated.private_key.clone();
    let host = start(store.clone(), "127.0.0.1:0".parse().unwrap(), generated)
        .await
        .unwrap();
    let address = host.address;
    let endpoint = format!("https://{address}");
    let invite = store
        .create_invitation(owner, Role::Developer)
        .await
        .unwrap();
    let wrong = identity::generate(vec!["127.0.0.1".into()]).unwrap();
    assert!(RoomClient::join(
        endpoint.clone(),
        wrong.certificate,
        invite.token.clone(),
        "Wrong trust".into()
    )
    .await
    .is_err());
    assert!(RoomClient::join(
        endpoint.replace("127.0.0.1", "localhost"),
        cert.clone(),
        invite.token.clone(),
        "Wrong name".into()
    )
    .await
    .is_err());
    let client = RoomClient::join(
        endpoint.clone(),
        cert.clone(),
        invite.token.clone(),
        "Remote developer".into(),
    )
    .await
    .unwrap();
    assert!(RoomClient::join(
        endpoint.clone(),
        cert.clone(),
        invite.token,
        "Replay invite".into()
    )
    .await
    .is_err());
    let snapshot = client.snapshot().await.unwrap();
    let input = CommandRequest {
        command_id: Uuid::new_v4(),
        command: RoomCommand::PostMessage {
            text: "before subscribe".into(),
        },
    };
    let receipt = client.execute(&input).await.unwrap();
    assert_eq!(client.execute(&input).await.unwrap(), receipt);
    let mut socket = client.subscribe(snapshot.sequence).await.unwrap();
    loop {
        if let ServerFrame::Event { event } = frame(&mut socket).await {
            assert_eq!(event.sequence, receipt.sequence);
            break;
        }
    }
    ack(&mut socket, receipt.sequence).await;
    socket.close(None).await.unwrap();
    let later = client
        .execute(&CommandRequest {
            command_id: Uuid::new_v4(),
            command: RoomCommand::PostMessage {
                text: "while disconnected".into(),
            },
        })
        .await
        .unwrap();
    host.stop().await;
    let host = start(
        store.clone(),
        address,
        identity::Identity {
            certificate: cert.clone(),
            private_key: key,
        },
    )
    .await
    .unwrap();
    let mut socket = client.subscribe(receipt.sequence).await.unwrap();
    loop {
        if let ServerFrame::Event { event } = frame(&mut socket).await {
            assert_eq!(event.sequence, later.sequence);
            break;
        }
    }
    ack(&mut socket, later.sequence).await;
    assert_eq!(client.snapshot().await.unwrap().messages.len(), 2);
    let observer = store
        .create_invitation(owner, Role::Observer)
        .await
        .unwrap();
    let observer = RoomClient::join(
        endpoint.clone(),
        cert.clone(),
        observer.token,
        "Observer".into(),
    )
    .await
    .unwrap();
    assert!(observer.execute(&input).await.is_err());
    assert!(observer.snapshot().await.is_ok());
    let version = store.snapshot(owner).await.unwrap().room.version;
    store
        .execute(
            owner,
            Uuid::new_v4(),
            RoomCommand::RevokeMember {
                member_id: client.record.member_id,
                expected_version: version,
            },
        )
        .await
        .unwrap();
    let mut revoked = false;
    for _ in 0..10 {
        if matches!(frame(&mut socket).await, ServerFrame::AccessRevoked) {
            revoked = true;
            break;
        }
    }
    assert!(revoked);
    assert!(client.snapshot().await.is_err());
    assert!(client.execute(&input).await.is_err());
    let rotated = observer.refresh().await.unwrap();
    assert!(observer.snapshot().await.is_err());
    assert!(rotated.snapshot().await.is_ok());
    assert!(observer.refresh().await.is_err());
    assert!(rotated.snapshot().await.is_err());
    let invite = store
        .create_invitation(owner, Role::Developer)
        .await
        .unwrap();
    let editable = RoomClient::join(
        endpoint.clone(),
        cert.clone(),
        invite.token,
        "Role change".into(),
    )
    .await
    .unwrap();
    let snapshot = editable.snapshot().await.unwrap();
    let mut role_socket = editable.subscribe(snapshot.sequence).await.unwrap();
    ack(&mut role_socket, snapshot.sequence).await;
    store
        .execute(
            owner,
            Uuid::new_v4(),
            RoomCommand::ChangeMemberRole {
                member_id: editable.record.member_id,
                role: Role::Observer,
                expected_version: snapshot.room.version,
            },
        )
        .await
        .unwrap();
    assert!(editable.execute(&input).await.is_err());
    assert!(editable.snapshot().await.is_ok());
    let after = editable.snapshot().await.unwrap().sequence;
    let mut gap = editable
        .subscribe(Counter::new(after.get() + 10).unwrap())
        .await
        .unwrap();
    assert!(matches!(frame(&mut gap).await, ServerFrame::ResyncRequired));
    editable.logout().await.unwrap();
    for _ in 0..10 {
        if matches!(frame(&mut role_socket).await, ServerFrame::AccessRevoked) {
            break;
        }
    }
    let http = reqwest::Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(cert.as_bytes()).unwrap())
        .no_proxy()
        .build()
        .unwrap();
    assert_eq!(
        http.get(format!("{endpoint}/api/v1/rooms/{}/snapshot", room.id))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        http.get(format!("{endpoint}/health/live"))
            .header("Origin", "https://attacker.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        http.post(format!("{endpoint}/api/v1/invitations/redeem"))
            .header("content-type", "application/json")
            .body("x".repeat(300000))
            .send()
            .await
            .unwrap()
            .status(),
        413
    );
    let mut limited = false;
    for _ in 0..250 {
        if http
            .get(format!("{endpoint}/health/live"))
            .send()
            .await
            .unwrap()
            .status()
            == 429
        {
            limited = true;
            break;
        }
    }
    assert!(limited);
    host.stop().await;
    store.close().await;
}

#[tokio::test]
async fn websocket_ack_validation_presence_scope_and_expiry_are_enforced() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteRoomRepository::open(dir.path().join("stream.sqlite"))
        .await
        .unwrap();
    let a = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "A".into(),
                owner_name: "Owner A".into(),
            },
        )
        .await
        .unwrap();
    let b = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "B".into(),
                owner_name: "Owner B".into(),
            },
        )
        .await
        .unwrap();
    let host = start(
        store.clone(),
        "127.0.0.1:0".parse().unwrap(),
        identity::generate(vec!["127.0.0.1".into()]).unwrap(),
    )
    .await
    .unwrap();
    let endpoint = format!("https://{}", host.address);
    let ia = store
        .create_invitation(store.local_principal(a.id).await.unwrap(), Role::Developer)
        .await
        .unwrap();
    let ib = store
        .create_invitation(store.local_principal(b.id).await.unwrap(), Role::Developer)
        .await
        .unwrap();
    let ca = RoomClient::join(
        endpoint.clone(),
        host.certificate.clone(),
        ia.token,
        "A member".into(),
    )
    .await
    .unwrap();
    let cb = RoomClient::join(
        endpoint,
        host.certificate.clone(),
        ib.token,
        "B member".into(),
    )
    .await
    .unwrap();
    let sa = ca.snapshot().await.unwrap();
    let sb = cb.snapshot().await.unwrap();
    let mut wa = ca.subscribe(sa.sequence).await.unwrap();
    let mut wb = cb.subscribe(sb.sequence).await.unwrap();
    ack(&mut wa, sa.sequence).await;
    ack(&mut wb, sb.sequence).await;
    let mut scoped = false;
    for _ in 0..4 {
        if let ServerFrame::Heartbeat { presence, .. } = frame(&mut wa).await {
            assert!(presence.iter().all(|p| p.member_id != cb.record.member_id));
            if presence.iter().any(|p| p.member_id == ca.record.member_id) {
                scoped = true;
                break;
            }
        }
    }
    assert!(scoped);
    ack(&mut wa, Counter::new(sa.sequence.get() + 100).unwrap()).await;
    let closed = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(message) = wa.next().await {
            if message.is_err() || message.unwrap().is_close() {
                return;
            }
        }
    })
    .await;
    assert!(
        closed.is_ok(),
        "ACK beyond durable journal must close socket"
    );
    // B deliberately sends no further ACKs. Server must expire it, not advertise it forever.
    tokio::time::timeout(Duration::from_secs(25), async {
        while let Some(message) = wb.next().await {
            if message.is_err() || message.unwrap().is_close() {
                return;
            }
        }
    })
    .await
    .unwrap();
    ca.logout().await.unwrap();
    cb.logout().await.unwrap();
    host.stop().await;
    store.close().await;
}

#[tokio::test]
async fn expired_server_certificate_is_rejected_even_when_explicitly_trusted() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteRoomRepository::open(dir.path().join("expiry.sqlite"))
        .await
        .unwrap();
    let room = store
        .create_local_room(
            Uuid::new_v4(),
            CreateRoom {
                name: "Expiry".into(),
                owner_name: "Owner".into(),
            },
        )
        .await
        .unwrap();
    let invite = store
        .create_invitation(
            store.local_principal(room.id).await.unwrap(),
            Role::Developer,
        )
        .await
        .unwrap();
    let key = rcgen::KeyPair::generate().unwrap();
    let mut params = rcgen::CertificateParams::new(vec!["127.0.0.1".into()]).unwrap();
    params.not_before = time::OffsetDateTime::now_utc() - time::Duration::days(2);
    params.not_after = time::OffsetDateTime::now_utc() - time::Duration::days(1);
    let certificate = params.self_signed(&key).unwrap().pem();
    let host = start(
        store.clone(),
        "127.0.0.1:0".parse().unwrap(),
        identity::Identity {
            certificate: certificate.clone(),
            private_key: key.serialize_pem(),
        },
    )
    .await
    .unwrap();
    assert!(RoomClient::join(
        format!("https://{}", host.address),
        certificate,
        invite.token,
        "Must fail".into()
    )
    .await
    .is_err());
    assert!(
        reqwest::get(format!("http://{}/health/live", host.address))
            .await
            .is_err(),
        "TLS port must not serve plaintext HTTP"
    );
    host.stop().await;
    store.close().await;
}
