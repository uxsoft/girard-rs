//! ChatGPT Plus/Pro subscription, signed in through Codex.

use agent_core::ProviderKind;
use anyhow::Result;
use codex_harness::{Account, AppServer};
use futures::future::BoxFuture;

use crate::{CHATGPT_ID, Connection, LoginPrompt, PromptFn, Provider};

#[derive(Default)]
pub struct ChatGptProvider;

impl Provider for ChatGptProvider {
    fn id(&self) -> &str {
        CHATGPT_ID
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::ChatGpt
    }

    fn name(&self) -> String {
        "ChatGPT subscription".into()
    }

    fn connect(&self) -> BoxFuture<'_, Result<Option<Connection>>> {
        Box::pin(async move {
            let server = AppServer::start().await?;
            let (account, detail) = match server.account().await? {
                Some(Account::ChatGpt { email, plan }) => (
                    email.unwrap_or_else(|| "ChatGPT account".into()),
                    plan.map(|p| format!("ChatGPT {p}")),
                ),
                Some(Account::ApiKey) => ("OpenAI API key".into(), Some("via Codex".into())),
                None => return Ok(None),
            };
            Ok(Some(Connection {
                account,
                detail,
                models: server.models().await?,
                upstream: None,
                direct: None,
                env: Vec::new(),
            }))
        })
    }

    fn login(&self, prompt: PromptFn) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let server = AppServer::start().await?;
            server
                .login_chatgpt(|url| prompt(LoginPrompt::Browser { url, opened: false }))
                .await?;
            Ok(())
        })
    }

    fn logout(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move { AppServer::start().await?.logout().await })
    }
}
