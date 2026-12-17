//! Deterministic teardown for driver accept tasks and private runtimes.
//!
//! A reload stops a face and immediately rebinds **the same** port. Two teardown
//! idioms turn that into a race, and on a live plant they produced an
//! unrecoverable `reload failed: …; rollback failed: …` — every face left
//! `failed` until the process restarted:
//!
//! * `JoinHandle::abort()` only *schedules* cancellation. The listener the task
//!   owns is dropped on some later poll, so the next bind can find the port still
//!   taken.
//! * A `tokio::runtime::Runtime` drop joins its worker threads, which is illegal
//!   inside an async context, so faces handed the drop to a plain thread — and
//!   did not wait for that thread. The sockets closed whenever it got scheduled.
//!
//! Both need the same thing: a signal that the teardown has actually finished,
//! waited on with a bound so a stuck teardown reports an error instead of hanging
//! the plant.
//!
//! Waiting is safe here because every runtime involved is multi-threaded
//! (`runner.rs`, each private runtime, and every `#[tokio::test]` in this crate),
//! so the task being waited on makes progress on another worker.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

/// How long a face first waits for its accept task to notice a graceful
/// cancellation. Normal teardown is sub-millisecond; this only bounds how long a
/// client that ignores the close handshake can delay a reload.
pub(crate) const GRACEFUL_TIMEOUT: Duration = Duration::from_millis(500);

/// How long a face then waits once it has forced the teardown (abort, or handed a
/// runtime drop to a thread). Reaching it means the port really may still be
/// held, so the caller must fail instead of pretending the face stopped.
///
/// The wait exists because a task that has not reached an await point cannot be
/// cancelled, and the very first poll of the async-opcua server is one such
/// stretch: it builds the standard address space, which in a debug build takes
/// tens of seconds once per process (warm reloads settle in ~0.1 s). A longer
/// budget would not fix that case, it would only hold the manager lock — and
/// therefore the whole REST surface — hostage for the privilege, so the bound
/// stays short and the caller gets a retryable 409 instead. The port frees
/// itself as soon as that poll ends, so the next attempt succeeds.
pub(crate) const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Dropping this tells a [`TeardownDone`] waiter that the teardown finished.
/// Move it into the task or thread whose end you want to observe: locals drop
/// before the guard, so anything it owns (a listener, a runtime) is already
/// released when the signal fires.
pub(crate) struct TeardownGuard(Option<Sender<()>>);

impl Drop for TeardownGuard {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}

/// The waiting half of a [`TeardownGuard`]. Kept alive across the two wait
/// stages of a stop, so it is borrowed rather than consumed.
pub(crate) struct TeardownDone(Receiver<()>);

impl TeardownDone {
    /// Block until the guard is dropped. `true` means the teardown completed and
    /// whatever the task owned has been released; `false` means it timed out.
    pub(crate) fn wait(&self, timeout: Duration) -> bool {
        self.0.recv_timeout(timeout).is_ok()
    }
}

/// Create a linked guard/done pair: hand the guard to the work being torn down,
/// keep the receiver to wait on it.
pub(crate) fn teardown_channel() -> (TeardownGuard, TeardownDone) {
    let (sender, receiver) = channel();
    (TeardownGuard(Some(sender)), TeardownDone(receiver))
}

/// Drop a private driver runtime off-thread — its drop joins worker threads,
/// which cannot happen inside an async context — and wait for that to finish.
/// `true` means every socket the runtime owned is closed.
///
/// Only the faces that own a private runtime use it (the two that run on the
/// process runtime do not), so it is gated to exactly those features: a default
/// build would otherwise report it as dead code.
#[cfg(any(
    feature = "s7",
    feature = "pmu",
    feature = "melsec",
    feature = "fins",
    feature = "dlms"
))]
pub(crate) fn drop_runtime_and_wait(runtime: tokio::runtime::Runtime) -> bool {
    let (guard, done) = teardown_channel();
    std::thread::spawn(move || {
        drop(runtime);
        drop(guard);
    });
    done.wait(TEARDOWN_TIMEOUT)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The signal is what callers block on, so it must fire when the guard goes
    /// away and not before — a false "done" would send the caller straight into
    /// the bind race this module exists to prevent.
    #[test]
    fn wait_returns_only_once_the_guard_is_dropped() {
        let (guard, done) = teardown_channel();
        assert!(
            !done.wait(Duration::from_millis(50)),
            "an outstanding guard must not look like a finished teardown"
        );
        drop(guard);
        assert!(
            done.wait(Duration::from_secs(1)),
            "dropping the guard must release the waiter"
        );
    }

    /// The abort path: a task that never completes still has to report its
    /// teardown, because cancelling it is what drops the listener it owns.
    #[test]
    fn a_cancelled_task_still_signals_after_releasing_its_state() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let (guard, done) = teardown_channel();
        let task = runtime.spawn(async move {
            let _resource = vec![0u8; 1024];
            let _guard = guard;
            // Drop-order proof: whatever the task owns goes before the guard.
            let _probe = DropProbe(tx);
            std::future::pending::<()>().await;
        });
        runtime.block_on(async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            task.abort();
            assert!(
                done.wait(Duration::from_secs(5)),
                "a cancelled task must release what it owned"
            );
            rx.recv_timeout(Duration::from_secs(1))
                .expect("the task's own state dropped before the guard fired");
        });
        // Plain `#[test]`, so no async context: dropping the runtime here joins
        // the workers directly instead of going through the off-thread helper.
        drop(runtime);
    }

    /// `drop_runtime_and_wait` is what frees the ports a task-owned listener
    /// holds, so a bind on the same port must succeed only after it.
    #[cfg(any(
        feature = "s7",
        feature = "pmu",
        feature = "melsec",
        feature = "fins",
        feature = "dlms"
    ))]
    #[test]
    fn waiting_for_the_runtime_release_frees_its_port() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let port = runtime
            .block_on(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let port = listener.local_addr().unwrap().port();
                // Hand the socket to a task that outlives the block_on, so only
                // the runtime drop can close it.
                tokio::spawn(async move {
                    let _listener = listener;
                    std::future::pending::<()>().await;
                });
                port
            })
            .to_string();
        assert!(
            std::net::TcpListener::bind(format!("127.0.0.1:{port}")).is_err(),
            "the task still holds {port}, so rebinding must fail before the wait"
        );
        assert!(drop_runtime_and_wait(runtime));
        assert!(
            std::net::TcpListener::bind(format!("127.0.0.1:{port}")).is_ok(),
            "after the waited runtime drop {port} must be free again"
        );
    }

    struct DropProbe(std::sync::mpsc::Sender<()>);

    impl Drop for DropProbe {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
}
