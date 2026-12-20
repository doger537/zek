use las_domain::Counter;
use las_protocol::{ClientFrame, CommandRequest, ServerFrame};

#[test]
fn commands_never_accept_a_client_supplied_actor_or_numeric_versions() {
    assert!(serde_json::from_str::<CommandRequest>(r#"{"command_id":"11111111-1111-4111-8111-111111111111","command":{"type":"post_message","text":"hello"},"actor_id":"spoof"}"#).is_err());
    assert!(
        serde_json::from_str::<ClientFrame>(r#"{"type":"ack","sequence":9007199254740993}"#)
            .is_err()
    );
    assert!(serde_json::from_str::<ClientFrame>(
        r#"{"type":"ack","sequence":"1","credential":"forbidden"}"#
    )
    .is_err());
}
#[test]
fn frames_round_trip_canonical_decimal_strings() {
    let frame = ClientFrame::Ack {
        sequence: Counter::new(9007199254740993).unwrap(),
    };
    assert_eq!(
        serde_json::to_string(&frame).unwrap(),
        r#"{"type":"ack","sequence":"9007199254740993"}"#
    );
    let heartbeat = ServerFrame::Heartbeat {
        sequence: Counter::ONE,
        presence: vec![],
    };
    let bytes = serde_json::to_vec(&heartbeat).unwrap();
    assert!(matches!(
        serde_json::from_slice::<ServerFrame>(&bytes).unwrap(),
        ServerFrame::Heartbeat { .. }
    ));
}
