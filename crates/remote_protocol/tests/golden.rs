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
    use remote_protocol::{push::PushBody, relay, rpc};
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
}
