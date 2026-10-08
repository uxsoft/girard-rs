//! A process-wide tokio runtime. GPUI has its own executor, so networking,
//! the proxy and child-process IO run here and are awaited from GPUI tasks
//! through their (executor-agnostic) join handles.

use std::{future::Future, sync::OnceLock};

use anyhow::{Result, anyhow};

/// Names the runtime's threads, so the crash hook can tell them apart.
pub const THREAD_NAME: &str = "zedpilot-io";

static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

pub fn rt() -> &'static tokio::runtime::Runtime {
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .thread_name(THREAD_NAME)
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
    rt().spawn(fut).await.map_err(join_error)?
}

/// Like [`on_tokio`], but dropping the returned future cancels `fut`.
pub async fn on_tokio_cancellable<F, T>(fut: F) -> Result<T>
where
    F: Future<Output = Result<T>> + Send + 'static,
    T: Send + 'static,
{
    struct AbortOnDrop(tokio::task::AbortHandle);
    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let handle = rt().spawn(fut);
    let _guard = AbortOnDrop(handle.abort_handle());
    handle.await.map_err(join_error)?
}

fn join_error(err: tokio::task::JoinError) -> anyhow::Error {
    if err.is_panic() {
        anyhow!(
            "Failed unexpectedly; details in {}",
            crate::crash::log_path().display()
        )
    } else {
        anyhow!("Background task was cancelled")
    }
}
