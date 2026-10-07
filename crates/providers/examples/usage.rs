//! Prints each built-in provider's plan, limits and spend (read only).
//!
//! `cargo run -p providers --example usage`

use providers::{ChatGptProvider, ClaudeProvider, CopilotProvider, Provider};

#[tokio::main]
async fn main() {
    let providers: [Box<dyn Provider>; 3] = [
        Box::new(ClaudeProvider),
        Box::new(ChatGptProvider),
        Box::new(CopilotProvider),
    ];
    for p in providers {
        println!("== {}", p.name());
        match p.usage().await {
            Ok(Some(u)) => {
                println!("  plan: {:?}  price: {:?}/mo", u.plan, u.monthly_price);
                for m in &u.meters {
                    println!(
                        "  {:<16} {:>5.1}%  {:?}  resets {:?}",
                        m.label, m.used_percent, m.detail, m.resets_at
                    );
                }
                if let Some(s) = &u.spend {
                    println!("  {}: {}", s.label, s.summary());
                }
                if let Some(v) = &u.api_value {
                    println!(
                        "  at API prices: ${:.2} ({} tokens, {}; unpriced {:?})",
                        v.amount_usd, v.tokens, v.source, v.unpriced
                    );
                }
                if let Some(n) = &u.note {
                    println!("  note: {n}");
                }
            }
            Ok(None) => println!("  not signed in / no usage"),
            Err(e) => println!("  error: {e:#}"),
        }
    }
}
