//! The committed schema and vectors are what other implementations test
//! against, so they must match the code. Regenerate them with
//! `cargo run -p remote_protocol --bin gen_vectors`.

use std::path::Path;

fn committed(path: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn schema_matches_the_code() {
    assert!(
        committed("schema/remote-protocol.schema.json") == remote_protocol::schema::generate(),
        "the schema is stale: run `cargo run -p remote_protocol --bin gen_vectors`"
    );
}

#[test]
fn vectors_match_the_code() {
    for (name, contents) in remote_protocol::vectors::generate() {
        assert!(
            committed(&format!("testdata/{name}")) == contents,
            "testdata/{name} is stale: run `cargo run -p remote_protocol --bin gen_vectors`"
        );
    }
}

/// Every example message decodes and re-encodes to the same JSON, which is
/// what the Swift side checks too.
#[test]
fn example_messages_round_trip() {
    use remote_protocol::{
        push::{ForwardPush, ForwardResult, PushBody},
        relay, rpc,
    };
    use serde_json::Value;

    fn check<T: serde::de::DeserializeOwned + serde::Serialize>(values: &Value) {
        for value in values.as_array().unwrap() {
            let decoded: T = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(&serde_json::to_value(decoded).unwrap(), value);
        }
    }
    let messages: Value = serde_json::from_str(&committed("testdata/messages.json")).unwrap();
    check::<rpc::ControllerMessage>(&messages["controller"]);
    check::<rpc::HostMessage>(&messages["host"]);
    check::<relay::ClientMessage>(&messages["relay_client"]);
    check::<relay::RelayMessage>(&messages["relay"]);
    check::<PushBody>(&messages["push"]);
    check::<ForwardPush>(&messages["push_forward"]);
    check::<ForwardResult>(&messages["push_forward_result"]);
}

/// `Call::METHODS` is exactly the methods the examples use, which cover
/// every `Call` variant, so `ControllerMessage::decode` tells a newer method
/// from bad parameters correctly.
#[test]
fn every_method_is_listed() {
    use std::collections::BTreeSet;

    let messages: serde_json::Value =
        serde_json::from_str(&committed("testdata/messages.json")).unwrap();
    let used: BTreeSet<&str> = messages["controller"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["method"].as_str())
        .collect();
    let listed: BTreeSet<&str> = remote_protocol::rpc::Call::METHODS
        .iter()
        .copied()
        .collect();
    assert_eq!(used, listed);
}

/// Messages from a newer minor version decode rather than fail.
#[test]
fn newer_messages_decode() {
    use remote_protocol::{relay, rpc};

    let messages: serde_json::Value =
        serde_json::from_str(&committed("testdata/messages.json")).unwrap();
    for case in messages["newer"].as_array().unwrap() {
        let json = case["json"].clone();
        let unknown = case["expect"] == "unknown";
        let decoded_unknown = match case["decode_as"].as_str().unwrap() {
            "host" => serde_json::from_value::<rpc::HostMessage>(json)
                .map(|m| m == rpc::HostMessage::Unknown),
            "controller" => serde_json::from_value::<rpc::ControllerMessage>(json)
                .map(|m| m == rpc::ControllerMessage::Unknown),
            "relay" => serde_json::from_value::<relay::RelayMessage>(json)
                .map(|m| m == relay::RelayMessage::Unknown),
            "relay_client" => serde_json::from_value::<relay::ClientMessage>(json)
                .map(|m| m == relay::ClientMessage::Unknown),
            other => panic!("unknown decode_as {other}"),
        };
        let decoded_unknown = decoded_unknown.unwrap_or_else(|e| panic!("{case}: {e}"));
        assert_eq!(decoded_unknown, unknown, "{case}");
    }
}
