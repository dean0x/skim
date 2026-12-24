//! Bound the wait for the first byte on stdin.
//!
//! A read-only query waits this long on a pipe or a socket. Every other route
//! that reads stdin waits this long on a socket only: some hosts start skim with
//! an open socket that never sends data or closes. A shell pipe is not a socket,
//! and its first byte can come minutes later (`cargo test | skim cargo test`).

use std::process::Stdio;

/// Select the filter policy only when the existing argument and terminal rules allow it.
#[derive(Clone, Copy)]
pub(crate) enum StdinRead {
    No,
    ToEof,
    IfReady,
}

impl StdinRead {
    pub(crate) fn for_args(self, args: &[String]) -> Self {
        if super::should_read_stdin(args) {
            self
        } else {
            Self::No
        }
    }
}

/// A resolved filter decision.
#[derive(Clone, Copy)]
pub(crate) enum ResolvedStdin {
    ToEof,
    Spawn,
}

impl ResolvedStdin {
    pub(crate) fn reads_stdin(self) -> bool {
        matches!(self, Self::ToEof)
    }
}

impl From<StdinRead> for ResolvedStdin {
    fn from(policy: StdinRead) -> Self {
        match policy {
            StdinRead::ToEof => Self::ToEof,
            StdinRead::IfReady if ready() => Self::ToEof,
            StdinRead::No | StdinRead::IfReady => Self::Spawn,
        }
    }
}

/// The stdin for a tool that skim starts.
///
/// After a silent window the tool must not get the open stdin, because it could
/// wait on it, or read data that comes late. Without a window, stdin is inherited.
pub(crate) fn child_stdin() -> Stdio {
    if window_was_silent() {
        Stdio::null()
    } else {
        Stdio::inherit()
    }
}

#[cfg(not(unix))]
fn ready() -> bool {
    true
}

#[cfg(not(unix))]
fn window_was_silent() -> bool {
    false
}

#[cfg(not(unix))]
pub(super) fn is_silent_socket() -> bool {
    false
}

#[cfg(unix)]
pub(super) use unix::is_silent_socket;
#[cfg(unix)]
use unix::{ready, window_was_silent};

#[cfg(unix)]
mod unix {
    use std::fs::{File, FileType};
    use std::io;
    use std::os::fd::{AsFd as _, AsRawFd as _};
    use std::os::unix::fs::FileTypeExt as _;
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    /// Default window, not a measured threshold. Data or EOF inside it keeps the filter role.
    const WINDOW_MS: i32 = 300;
    const WINDOW: Duration = Duration::from_millis(WINDOW_MS as u64);
    const MAX_POLLS: usize = 3;
    static READINESS: OnceLock<bool> = OnceLock::new();

    /// Cache the decision and issue the notice once, even if another sink checks it later.
    pub(super) fn ready() -> bool {
        cached_readiness(&READINESS, || {
            let ready = probe_stdin();
            if !ready {
                let _ = crate::cmd::execution::write_line_to_stderr(&format!(
                    "[skim] no stdin data within {WINDOW_MS} ms; ran the tool with stdin set to null."
                ));
            }
            ready
        })
    }

    fn cached_readiness(cache: &OnceLock<bool>, probe: impl FnOnce() -> bool) -> bool {
        *cache.get_or_init(probe)
    }

    /// Whether stdin is a socket that sent nothing in the window.
    pub(in crate::cmd) fn is_silent_socket() -> bool {
        stdin_file().is_some_and(|(_, kind)| kind.is_socket()) && !ready()
    }

    /// Whether a window ran and nothing came. This never waits.
    pub(super) fn window_was_silent() -> bool {
        READINESS.get() == Some(&false)
    }

    fn stdin_file() -> Option<(File, FileType)> {
        let stdin = File::from(io::stdin().as_fd().try_clone_to_owned().ok()?);
        let kind = stdin.metadata().ok()?.file_type();
        Some((stdin, kind))
    }

    fn probe_stdin() -> bool {
        let Some((stdin, kind)) = stdin_file() else {
            return true;
        };
        if !(kind.is_fifo() || kind.is_socket()) {
            return true;
        }

        let deadline = Instant::now() + WINDOW;
        wait_until(
            || deadline.saturating_duration_since(Instant::now()),
            |timeout| {
                let mut pfd = libc::pollfd {
                    fd: stdin.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: pfd is one initialized pollfd. stdin owns the fd for the call.
                let rc = unsafe { libc::poll(&mut pfd, 1, timeout) };
                let errno = if rc < 0 {
                    io::Error::last_os_error().raw_os_error()
                } else {
                    None
                };
                verdict(rc, errno, pfd.revents)
            },
        )
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Verdict {
        Ready,
        Silent,
        Retry,
    }

    fn verdict(rc: i32, errno: Option<i32>, revents: libc::c_short) -> Verdict {
        if revents & libc::POLLNVAL != 0 {
            return Verdict::Ready;
        }
        match rc {
            0 => Verdict::Silent,
            n if n < 0 && errno == Some(libc::EINTR) => Verdict::Retry,
            _ => Verdict::Ready,
        }
    }

    fn wait_until(
        mut remaining: impl FnMut() -> Duration,
        mut poll: impl FnMut(i32) -> Verdict,
    ) -> bool {
        for _ in 0..MAX_POLLS {
            let time_left = remaining();
            if time_left.is_zero() {
                return false;
            }
            let timeout =
                i32::try_from(time_left.as_nanos().div_ceil(1_000_000)).unwrap_or(i32::MAX);
            match poll(timeout) {
                Verdict::Ready => return true,
                Verdict::Silent => return false,
                Verdict::Retry => {}
            }
        }
        false
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn poll_verdict_table() {
            for (rc, errno, revents, expected) in [
                (0, None, 0, Verdict::Silent),
                (1, None, libc::POLLIN, Verdict::Ready),
                (1, None, libc::POLLHUP, Verdict::Ready),
                (1, None, libc::POLLNVAL, Verdict::Ready),
                (-1, Some(libc::EIO), 0, Verdict::Ready),
                (-1, Some(libc::EINTR), 0, Verdict::Retry),
            ] {
                assert_eq!(verdict(rc, errno, revents), expected);
            }
        }

        #[test]
        fn interrupted_wait_uses_time_left_and_stops_at_the_deadline() {
            let mut times = [WINDOW, Duration::from_micros(99_100), Duration::ZERO].into_iter();
            let mut polls = Vec::new();
            assert!(!wait_until(
                || times.next().unwrap(),
                |timeout| {
                    polls.push(timeout);
                    verdict(-1, Some(libc::EINTR), 0)
                },
            ));
            assert_eq!(polls, [300, 100]);
        }

        #[test]
        fn interrupted_wait_stops_after_three_polls() {
            let mut polls = 0;
            assert!(!wait_until(
                || WINDOW,
                |_| {
                    polls += 1;
                    verdict(-1, Some(libc::EINTR), 0)
                }
            ));
            assert_eq!(polls, 3);
        }

        #[test]
        fn second_call_uses_the_cached_verdict() {
            let cache = OnceLock::new();
            assert!(!cached_readiness(&cache, || false));
            assert!(!cached_readiness(&cache, || panic!("must not probe again")));
        }
    }
}
