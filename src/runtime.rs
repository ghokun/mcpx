//! Bridge between GPUI's executor and tokio.
//!
//! rmcp, reqwest and `tokio::process` need a tokio reactor, which GPUI's
//! executor does not provide. All network/process work runs on one global
//! tokio runtime; GPUI tasks await the result through a oneshot channel,
//! which is executor-agnostic.

use std::future::Future;
use std::sync::OnceLock;

use anyhow::{Result, anyhow};
use tokio::runtime::Runtime;

pub fn runtime() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("mcpx-io")
            .enable_all()
            .build()
            .expect("failed to start tokio runtime")
    })
}

/// Run `fut` on the tokio runtime; the returned future can be awaited from
/// any executor (including GPUI's `cx.spawn`).
pub fn run<F, T>(fut: F) -> impl Future<Output = Result<T>> + Send + 'static
where
    F: Future<Output = Result<T>> + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = tokio::sync::oneshot::channel();
    runtime().spawn(async move {
        let _ = tx.send(fut.await);
    });
    async move {
        rx.await
            .map_err(|_| anyhow!("background task was cancelled"))?
    }
}
