//! Prints the Codex sign-in state and the models it offers.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let server = codex_harness::AppServer::start().await?;
    println!("account: {:?}", server.account().await?);
    for m in server.models().await? {
        println!(
            "{}{} — {}",
            m.id,
            if m.is_default { " (default)" } else { "" },
            m.name
        );
    }
    Ok(())
}
