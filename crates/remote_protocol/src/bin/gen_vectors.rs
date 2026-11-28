//! Writes `schema/` and `testdata/` from the code. Run after changing the
//! protocol: `cargo run -p remote_protocol --bin gen_vectors`.

use std::path::Path;

fn main() -> std::io::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::write(
        root.join("schema/remote-protocol.schema.json"),
        remote_protocol::schema::generate(),
    )?;
    for (name, contents) in remote_protocol::vectors::generate() {
        std::fs::write(root.join("testdata").join(name), contents)?;
    }
    println!("wrote schema/ and testdata/");
    Ok(())
}
