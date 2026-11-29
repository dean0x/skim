//! Bound only the first-byte wait on stdin for read-only query routes.

use crate::runner::ChildStdin;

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

/// A resolved filter decision. A silent query must not pass its stdin to the child.
#[derive(Clone, Copy)]
pub(crate) enum ResolvedStdin {
    ToEof,
    Spawn(ChildStdin),
}

impl ResolvedStdin {
    pub(crate) fn reads_stdin(self) -> bool {
        matches!(self, Self::ToEof)
    }

    pub(crate) fn child_stdin(self) -> ChildStdin {
        match self {
            Self::ToEof => ChildStdin::Inherit,
            Self::Spawn(stdin) => stdin,
        }
    }
}

impl From<StdinRead> for ResolvedStdin {
    fn from(policy: StdinRead) -> Self {
        match policy {
            StdinRead::No => Self::Spawn(ChildStdin::Inherit),
            StdinRead::ToEof => Self::ToEof,
            StdinRead::IfReady if ready() => Self::ToEof,
            StdinRead::IfReady => Self::Spawn(ChildStdin::Null),
        }
    }
}

#[cfg(not(unix))]
fn ready() -> bool {
    true
}

#[cfg(unix)]
use unix::ready;

#[cfg(unix)]
mod unix {
    use std::fs::File;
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

    fn probe_stdin() -> bool {
        let Ok(fd) = io::stdin().as_fd().try_clone_to_owned() else {
            return true;
        };
        let stdin = File::from(fd);
        let Ok(metadata) = stdin.metadata() else {
            return true;
        };
        let kind = metadata.file_type();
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
