//! Termination-signal handling (`SIGTERM`, `SIGINT`, `SIGHUP`) mirroring
//! `src/core/shutdown-signals.ts` (`#523`).

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::mpsc;
use tokio::task::AbortHandle;

/// Exit status reported when a bridge owning its process shuts down in answer to a signal.
pub const CLEAN_EXIT_CODE: i32 = 0;

/// What a bridge does once its orderly shutdown has completed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutdownDisposition {
    /// Ends the process cleanly with status `0` (for standalone bridges/TUIs).
    Exit,
    /// Terminates with signal disposition (for embedded/hosted callers).
    Reraise,
}

/// Operating system termination signals handled by every bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminationSignal {
    Sigterm,
    Sigint,
    Sighup,
}

impl TerminationSignal {
    /// Returns the conventional POSIX signal number (`SIGTERM=15`, `SIGINT=2`, `SIGHUP=1`).
    #[must_use]
    pub const fn unix_signum(self) -> i32 {
        match self {
            Self::Sigterm => 15,
            Self::Sigint => 2,
            Self::Sighup => 1,
        }
    }

    /// Returns `128 + signum` for signal-equivalent exit termination without unsafe signal reset.
    #[must_use]
    pub const fn exit_code_on_reraise(self) -> i32 {
        128 + self.unix_signum()
    }
}

/// Boundary trait controlling how process termination executes once shutdown finishes.
pub trait ProcessEnder: Send + Sync {
    fn exit(&self, code: i32);
    fn reraise(&self, signal: TerminationSignal);
}

/// Production [`ProcessEnder`] calling `std::process::exit`.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealProcessEnder;

impl ProcessEnder for RealProcessEnder {
    fn exit(&self, code: i32) {
        std::process::exit(code);
    }

    fn reraise(&self, signal: TerminationSignal) {
        std::process::exit(signal.exit_code_on_reraise());
    }
}

/// Future returned by a bridge's orderly shutdown callback.
pub type ShutdownFuture = Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;

/// Orderly shutdown callback (typically stopping fronts, announcing offline, closing sockets,
/// and releasing the slot identity lock).
pub type ShutdownFn = Arc<dyn Fn() -> ShutdownFuture + Send + Sync>;

/// Error reporter invoked if `shutdown` returns `Err(...)`.
pub type ShutdownErrorCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Options for [`install_shutdown_signal_handlers`].
#[derive(Clone)]
pub struct ShutdownSignalOptions {
    pub shutdown: ShutdownFn,
    pub disposition: ShutdownDisposition,
    pub on_error: Option<ShutdownErrorCallback>,
}

impl fmt::Debug for ShutdownSignalOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShutdownSignalOptions")
            .field("disposition", &self.disposition)
            .field("has_on_error", &self.on_error.is_some())
            .finish_non_exhaustive()
    }
}

/// Guard owning the signal-listener task; dropping or calling [`Self::disarm`] cancels it.
pub struct ShutdownSignalGuard {
    disarmed: Arc<AtomicBool>,
    task: Option<AbortHandle>,
}

impl fmt::Debug for ShutdownSignalGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShutdownSignalGuard")
            .field("disarmed", &self.disarmed.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

impl ShutdownSignalGuard {
    /// Cancels signal handling so subsequent signals do not invoke shutdown or exit.
    pub fn disarm(&mut self) {
        self.disarmed.store(true, Ordering::Release);
        if let Some(handle) = self.task.take() {
            handle.abort();
        }
    }
}

impl Drop for ShutdownSignalGuard {
    fn drop(&mut self) {
        self.disarm();
    }
}

async fn run_shutdown_once(
    signal: TerminationSignal,
    options: &ShutdownSignalOptions,
    ender: &dyn ProcessEnder,
    disarmed: &AtomicBool,
) {
    if disarmed.load(Ordering::Acquire) {
        return;
    }
    if let Err(err) = (options.shutdown)().await
        && let Some(on_error) = &options.on_error
    {
        on_error(&err);
    }
    if disarmed.load(Ordering::Acquire) {
        return;
    }
    match options.disposition {
        ShutdownDisposition::Exit => ender.exit(CLEAN_EXIT_CODE),
        ShutdownDisposition::Reraise => ender.reraise(signal),
    }
}

/// Installs OS termination-signal handlers (`SIGTERM`, `SIGINT`, `SIGHUP` on Unix; `Ctrl-C` on
/// non-Unix) using [`RealProcessEnder`]. Must be called inside a Tokio runtime.
///
/// # Errors
///
/// Returns an error if registering OS signal listeners fails.
pub fn install_shutdown_signal_handlers(
    options: ShutdownSignalOptions,
) -> Result<ShutdownSignalGuard, String> {
    install_shutdown_signal_handlers_with_ender(options, Arc::new(RealProcessEnder))
}

/// Installs OS termination-signal handlers with a custom [`ProcessEnder`] (for tests).
///
/// # Errors
///
/// Returns an error if registering OS signal listeners fails.
pub fn install_shutdown_signal_handlers_with_ender(
    options: ShutdownSignalOptions,
    ender: Arc<dyn ProcessEnder>,
) -> Result<ShutdownSignalGuard, String> {
    let disarmed = Arc::new(AtomicBool::new(false));
    let disarmed_task = Arc::clone(&disarmed);

    #[cfg(unix)]
    let handle = {
        use tokio::signal::unix::{SignalKind, signal};

        let mut sigterm = signal(SignalKind::terminate())
            .map_err(|e| format!("failed to install SIGTERM handler: {e}"))?;
        let mut sigint = signal(SignalKind::interrupt())
            .map_err(|e| format!("failed to install SIGINT handler: {e}"))?;
        let mut sighup = signal(SignalKind::hangup())
            .map_err(|e| format!("failed to install SIGHUP handler: {e}"))?;

        tokio::spawn(async move {
            let received = tokio::select! {
                res = sigterm.recv() => res.map(|()| TerminationSignal::Sigterm),
                res = sigint.recv() => res.map(|()| TerminationSignal::Sigint),
                res = sighup.recv() => res.map(|()| TerminationSignal::Sighup),
            };
            if let Some(sig) = received {
                run_shutdown_once(sig, &options, ender.as_ref(), &disarmed_task).await;
            }
        })
        .abort_handle()
    };

    #[cfg(not(unix))]
    let handle = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            run_shutdown_once(
                TerminationSignal::Sigint,
                &options,
                ender.as_ref(),
                &disarmed_task,
            )
            .await;
        }
    })
    .abort_handle();

    Ok(ShutdownSignalGuard {
        disarmed,
        task: Some(handle),
    })
}

/// Test-friendly variant driven by an injected `mpsc::Receiver<TerminationSignal>`.
#[must_use]
pub fn install_shutdown_signal_handlers_with_trigger(
    options: ShutdownSignalOptions,
    ender: Arc<dyn ProcessEnder>,
    mut rx: mpsc::Receiver<TerminationSignal>,
) -> ShutdownSignalGuard {
    let disarmed = Arc::new(AtomicBool::new(false));
    let disarmed_task = Arc::clone(&disarmed);
    let handle = tokio::spawn(async move {
        if let Some(sig) = rx.recv().await {
            run_shutdown_once(sig, &options, ender.as_ref(), &disarmed_task).await;
        }
    })
    .abort_handle();

    ShutdownSignalGuard {
        disarmed,
        task: Some(handle),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;
    use std::sync::atomic::AtomicUsize;

    use tokio::sync::Notify;

    use super::*;

    #[derive(Default)]
    struct MockEnder {
        exits: StdMutex<Vec<i32>>,
        reraises: StdMutex<Vec<TerminationSignal>>,
        done: Notify,
    }

    impl ProcessEnder for MockEnder {
        fn exit(&self, code: i32) {
            self.exits.lock().unwrap().push(code);
            self.done.notify_one();
        }

        fn reraise(&self, signal: TerminationSignal) {
            self.reraises.lock().unwrap().push(signal);
            self.done.notify_one();
        }
    }

    #[tokio::test]
    async fn every_signal_runs_shutdown_once_and_exits_cleanly() {
        for sig in [
            TerminationSignal::Sigterm,
            TerminationSignal::Sigint,
            TerminationSignal::Sighup,
        ] {
            let ender = Arc::new(MockEnder::default());
            let calls = Arc::new(AtomicUsize::new(0));
            let calls_cb = Arc::clone(&calls);
            let (tx, rx) = mpsc::channel(4);

            let _guard = install_shutdown_signal_handlers_with_trigger(
                ShutdownSignalOptions {
                    shutdown: Arc::new(move || {
                        let calls = Arc::clone(&calls_cb);
                        Box::pin(async move {
                            calls.fetch_add(1, Ordering::SeqCst);
                            Ok(())
                        })
                    }),
                    disposition: ShutdownDisposition::Exit,
                    on_error: None,
                },
                ender.clone(),
                rx,
            );

            tx.send(sig).await.unwrap();
            // Second signal while or after handling must not trigger shutdown twice.
            tx.send(sig).await.unwrap();
            ender.done.notified().await;

            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert_eq!(*ender.exits.lock().unwrap(), vec![0]);
            assert!(ender.reraises.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn reraise_disposition_awaits_shutdown_then_reraises() {
        let ender = Arc::new(MockEnder::default());
        let events = Arc::new(StdMutex::new(Vec::new()));
        let events_cb = Arc::clone(&events);
        let (tx, rx) = mpsc::channel(2);

        let _guard = install_shutdown_signal_handlers_with_trigger(
            ShutdownSignalOptions {
                shutdown: Arc::new(move || {
                    let events = Arc::clone(&events_cb);
                    Box::pin(async move {
                        tokio::task::yield_now().await;
                        events.lock().unwrap().push("shutdown");
                        Ok(())
                    })
                }),
                disposition: ShutdownDisposition::Reraise,
                on_error: None,
            },
            ender.clone(),
            rx,
        );

        tx.send(TerminationSignal::Sigint).await.unwrap();
        ender.done.notified().await;

        assert_eq!(*events.lock().unwrap(), vec!["shutdown"]);
        assert!(ender.exits.lock().unwrap().is_empty());
        assert_eq!(
            *ender.reraises.lock().unwrap(),
            vec![TerminationSignal::Sigint]
        );
    }

    #[tokio::test]
    async fn failing_shutdown_reports_to_on_error_and_still_exits() {
        let ender = Arc::new(MockEnder::default());
        let errors = Arc::new(StdMutex::new(Vec::new()));
        let errors_cb = Arc::clone(&errors);
        let (tx, rx) = mpsc::channel(2);

        let _guard = install_shutdown_signal_handlers_with_trigger(
            ShutdownSignalOptions {
                shutdown: Arc::new(|| {
                    Box::pin(async { Err("the mesh was already gone".to_owned()) })
                }),
                disposition: ShutdownDisposition::Exit,
                on_error: Some(Arc::new(move |msg| {
                    errors_cb.lock().unwrap().push(msg.to_owned());
                })),
            },
            ender.clone(),
            rx,
        );

        tx.send(TerminationSignal::Sighup).await.unwrap();
        ender.done.notified().await;

        assert_eq!(*errors.lock().unwrap(), vec!["the mesh was already gone"]);
        assert_eq!(*ender.exits.lock().unwrap(), vec![0]);
    }

    #[tokio::test]
    async fn failing_shutdown_without_on_error_still_completes() {
        let ender = Arc::new(MockEnder::default());
        let (tx, rx) = mpsc::channel(2);

        let _guard = install_shutdown_signal_handlers_with_trigger(
            ShutdownSignalOptions {
                shutdown: Arc::new(|| Box::pin(async { Err("silent failure".to_owned()) })),
                disposition: ShutdownDisposition::Reraise,
                on_error: None,
            },
            ender.clone(),
            rx,
        );

        tx.send(TerminationSignal::Sigterm).await.unwrap();
        ender.done.notified().await;

        assert!(ender.exits.lock().unwrap().is_empty());
        assert_eq!(
            *ender.reraises.lock().unwrap(),
            vec![TerminationSignal::Sigterm]
        );
    }

    #[tokio::test]
    async fn disarm_prevents_signal_from_running_shutdown() {
        let ender = Arc::new(MockEnder::default());
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_cb = Arc::clone(&calls);
        let (tx, rx) = mpsc::channel(2);

        let mut guard = install_shutdown_signal_handlers_with_trigger(
            ShutdownSignalOptions {
                shutdown: Arc::new(move || {
                    let calls = Arc::clone(&calls_cb);
                    Box::pin(async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    })
                }),
                disposition: ShutdownDisposition::Exit,
                on_error: None,
            },
            ender.clone(),
            rx,
        );

        guard.disarm();
        let _ = tx.send(TerminationSignal::Sigterm).await;
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(ender.exits.lock().unwrap().is_empty());
        assert!(ender.reraises.lock().unwrap().is_empty());
    }
}
