//! Prints every provider's sign-in status and model count.
//!
//! `cargo run -p providers --example status`

#[tokio::main]
async fn main() {
    let path = std::env::temp_dir().join("zedpilot-providers-status.json");
    let registry = providers::Registry::load(&path);
    for p in registry.providers() {
        match p.connect().await {
            Ok(Some(c)) => println!(
                "{:<22} {} ({}) — {} models, default {:?}",
                p.name(),
                c.account,
                c.detail.clone().unwrap_or_default(),
                c.models.len(),
                c.default_model().map(|m| &m.id)
            ),
            Ok(None) => println!("{:<22} signed out", p.name()),
            Err(e) => println!("{:<22} error: {e:#}", p.name()),
        }
    }
}
