//! A process-wide tokio runtime. GPUI has its own executor, so networking,
//! the proxy and child-process IO run here and are awaited from GPUI tasks
//! through their (executor-agnostic) join handles.

use std::{future::Future, sync::OnceLock};

use anyhow::{Result, anyhow};

static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

pub fn rt() -> &'static tokio::runtime::Runtime {
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .thread_name("zedpilot-io")
            .build()
            .expect("tokio runtime")
    })
}

/// Run `fut` on the tokio runtime and await its result from any executor.
pub async fn on_tokio<F, T>(fut: F) -> Result<T>
where
    F: Future<Output = Result<T>> + Send + 'static,
    T: Send + 'static,
{
    rt().spawn(fut)
        .await
        .map_err(|e| anyhow!("background task failed: {e}"))?
}
