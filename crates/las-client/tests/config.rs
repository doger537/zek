use las_client::RoomClient;
use las_protocol::SessionGrant;
use uuid::Uuid;

fn grant() -> SessionGrant {
    SessionGrant {
        credential: "a".repeat(64),
        session_id: Uuid::new_v4(),
        device_id: Uuid::new_v4(),
        room_id: Uuid::new_v4(),
        member_id: Uuid::new_v4(),
        expires_at: 0,
    }
}
#[test]
fn unencrypted_urls_credentials_queries_and_arbitrary_paths_are_rejected() {
    for endpoint in [
        "http://127.0.0.1:8000",
        "https://user:password@localhost",
        "https://localhost/path",
        "https://localhost?credential=x",
        "https://localhost#fragment",
        "file:///C:/secret",
    ] {
        assert!(
            RoomClient::from_grant(endpoint.into(), "not a certificate".into(), grant()).is_err()
        );
    }
}
#[test]
fn malformed_certificates_fail_closed_instead_of_enabling_insecure_tls() {
    assert!(RoomClient::from_grant(
        "https://localhost".into(),
        "not a certificate".into(),
        grant()
    )
    .is_err());
}
#[test]
fn client_persistence_metadata_has_no_credential_field() {
    let value = serde_json::json!({"id":Uuid::new_v4(),"endpoint":"https://localhost","certificate":"public","room_id":Uuid::new_v4(),"member_id":Uuid::new_v4(),"device_id":Uuid::new_v4(),"session_id":Uuid::new_v4(),"expires_at":0,"credential":"never accept this field"});
    assert!(serde_json::from_value::<las_client::ConnectionRecord>(value).is_err());
}
