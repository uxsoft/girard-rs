//! The embedded browser as agents see it: one DevTools connection to
//! Chromium, who owns each page, and a way for an agent to open a page.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow};
use futures::channel::{mpsc, oneshot};

use super::cdp::Cdp;
use super::{Owner, Owners};

/// An agent session asking for a new page (`Target.createTarget`); answered
/// with the page's target id once it shows in a canvas tab.
pub struct OpenPage {
    pub session: String,
    pub url: String,
    pub reply: oneshot::Sender<Result<String, String>>,
}

pub struct BrowserHost {
    pub cdp: Cdp,
    /// Shared with the agents' proxy connections.
    pub owners: Arc<Mutex<Owners>>,
    /// Agents connected through the proxy.
    clients: Arc<AtomicUsize>,
    open_page: mpsc::UnboundedSender<OpenPage>,
}

/// Counts a connected agent while it lives.
pub struct ClientGuard(Arc<AtomicUsize>);

impl Drop for ClientGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl BrowserHost {
    pub fn new(
        cdp: Cdp,
        owners: Arc<Mutex<Owners>>,
        open_page: mpsc::UnboundedSender<OpenPage>,
    ) -> Self {
        Self {
            cdp,
            owners,
            clients: Arc::default(),
            open_page,
        }
    }

    /// Opens a page at `url` for agent `session`, in a canvas tab of its
    /// scope; resolves to the page's target id.
    pub fn open_page(
        &self,
        session: &str,
        url: &str,
    ) -> impl Future<Output = Result<String>> + Send + 'static {
        let (reply, answer) = oneshot::channel();
        let sent = self.open_page.unbounded_send(OpenPage {
            session: session.to_string(),
            url: url.to_string(),
            reply,
        });
        let owners = self.owners.clone();
        let session = session.to_string();
        async move {
            sent.map_err(|_| anyhow!("Girard is closing"))?;
            let target = answer
                .await
                .map_err(|_| anyhow!("Girard is closing"))?
                .map_err(|e| anyhow!(e))?;
            let mut owners = owners.lock().unwrap_or_else(|e| e.into_inner());
            owners.set(target.clone(), Owner::Session(session));
            Ok(target)
        }
    }

    pub fn owners(&self) -> std::sync::MutexGuard<'_, Owners> {
        self.owners.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn client(&self) -> ClientGuard {
        self.clients.fetch_add(1, Ordering::Relaxed);
        ClientGuard(self.clients.clone())
    }
}
