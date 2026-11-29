use std::sync::Arc;
use std::time::{Duration, Instant};

use shared_child::SharedChild;

const STOP_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone)]
pub(crate) struct ProcessExit {
    pub(crate) token: u64,
    pub(crate) result: ExitResult,
}

#[derive(Debug, Clone)]
pub(crate) enum ExitResult {
    Success,
    Failure(String),
    Error(String),
}

#[derive(Debug, Clone)]
pub(crate) struct StopOutcome {
    pub(crate) token: u64,
    pub(crate) note: String,
}

pub(crate) async fn wait_for_exit(child: Arc<SharedChild>, token: u64) -> ProcessExit {
    let result = tokio::task::spawn_blocking(move || child.wait()).await;

    let result = match result {
        Ok(Ok(exit_status)) if exit_status.success() => ExitResult::Success,
        Ok(Ok(exit_status)) => ExitResult::Failure(exit_status.to_string()),
        Ok(Err(error)) => ExitResult::Error(error.to_string()),
        Err(error) => ExitResult::Error(format!("wait task failed: {error}")),
    };

    ProcessExit { token, result }
}

pub(crate) async fn attempt_stop(child: Arc<SharedChild>, token: u64) -> StopOutcome {
    let graceful_note = match request_graceful_stop(&child) {
        Ok(()) => "Sent graceful stop signal".to_string(),
        Err(error) => format!("Graceful stop unavailable ({error})"),
    };

    let deadline = Instant::now() + STOP_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                return StopOutcome {
                    token,
                    note: format!("{graceful_note}; backend stopped."),
                };
            }
            Ok(None) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Ok(None) => break,
            Err(error) => {
                return StopOutcome {
                    token,
                    note: format!("Failed while checking backend status during stop: {error}"),
                };
            }
        }
    }

    match child.kill() {
        Ok(()) => StopOutcome {
            token,
            note: format!("{graceful_note}; backend did not stop in time, sent force stop signal."),
        },
        Err(error) => StopOutcome {
            token,
            note: format!(
                "{graceful_note}; backend did not stop in time and force stop failed: {error}"
            ),
        },
    }
}

#[cfg(unix)]
fn request_graceful_stop(child: &SharedChild) -> Result<(), String> {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;

    let pid = Pid::from_raw(child.id() as i32);
    kill(pid, Signal::SIGTERM).map_err(|error| error.to_string())
}

#[cfg(not(unix))]
fn request_graceful_stop(_child: &SharedChild) -> Result<(), String> {
    Err("not supported on this platform".to_string())
}
