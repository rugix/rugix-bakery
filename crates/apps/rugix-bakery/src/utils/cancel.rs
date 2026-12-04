//! Cancellation of the running command when the user presses Ctrl-C.
//!
//! [`install_handler`] registers the signal handler. Long-running work calls
//! [`check_canceled`] between steps and runs asynchronous work with [`block_on`], which
//! stops waiting once the command has been canceled. Both return an error after
//! cancellation, so the command unwinds through ordinary error propagation and
//! destructors terminate the subprocesses it started.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::LazyLock;

use reportify::{bail, ResultExt};
use tokio::runtime::Runtime;
use tokio::sync::Notify;
use tracing::info;

use crate::BakeryResult;

/// Whether the command has been canceled.
static CANCELED: AtomicBool = AtomicBool::new(false);

/// Wakes up [`block_on`] calls waiting when the command is canceled.
static CANCELED_NOTIFY: Notify = Notify::const_new();

/// Runtime for asynchronous work.
static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("the Tokio runtime is built only with valid options")
});

/// Make the runtime the context of the calling thread until the guard is dropped.
///
/// Spawning subprocesses and tasks with Tokio requires a runtime context, also outside
/// of [`block_on`].
pub fn enter_runtime() -> tokio::runtime::EnterGuard<'static> {
    RUNTIME.enter()
}

/// Cancel the command when the user presses Ctrl-C.
pub fn install_handler() -> BakeryResult<()> {
    ctrlc::set_handler(|| {
        if !CANCELED.swap(true, Ordering::SeqCst) {
            info!("Shutting down...");
        }
        CANCELED_NOTIFY.notify_waiters();
    })
    .whatever("unable to install Ctrl-C handler")
}

/// Check whether the command has been canceled.
pub fn is_canceled() -> bool {
    CANCELED.load(Ordering::SeqCst)
}

/// Return an error if the command has been canceled.
pub fn check_canceled() -> BakeryResult<()> {
    if is_canceled() {
        bail!("command has been canceled");
    }
    Ok(())
}

/// Run `future` to completion unless the command is canceled first.
///
/// Must not be called from within asynchronous code.
pub fn block_on<F: Future>(future: F) -> BakeryResult<F::Output> {
    let output = RUNTIME.block_on(async {
        let canceled = CANCELED_NOTIFY.notified();
        tokio::pin!(canceled);
        // Register for notifications before checking the flag, so a cancellation in
        // between is not missed.
        canceled.as_mut().enable();
        if is_canceled() {
            return None;
        }
        tokio::select! {
            output = future => Some(output),
            () = canceled => None,
        }
    });
    match output {
        Some(output) => Ok(output),
        None => bail!("command has been canceled"),
    }
}

#[cfg(test)]
mod tests {
    use super::{block_on, enter_runtime};

    /// Verifies that subprocesses spawned outside of `block_on` find the runtime.
    #[test]
    fn subprocesses_spawn_in_the_entered_runtime() {
        let _runtime = enter_runtime();
        let mut child = tokio::process::Command::new("true").spawn().unwrap();
        assert!(block_on(child.wait()).unwrap().unwrap().success());
    }
}
