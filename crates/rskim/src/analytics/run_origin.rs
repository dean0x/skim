//! Which skim process wrote a row, and which program started that process.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// A program that starts skim and shows its output to an agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Caller {
    ClaudeCode,
}

impl Caller {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
        }
    }

    /// `child_session` is the value of `CLAUDE_CODE_CHILD_SESSION`. Claude Code
    /// sets it to `1` for its shell tools and hooks (2.1.172 or later). Terminals
    /// of an IDE set `CLAUDECODE` too, where a person types, so that is no proof.
    fn from_child_session(child_session: Option<&str>) -> Option<Self> {
        (child_session == Some("1")).then_some(Self::ClaudeCode)
    }
}

/// The run that a row belongs to. One skim process is one run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RunOrigin {
    pub(super) run_id: Option<&'static str>,
    pub(super) caller: Option<Caller>,
}

struct ProcessOrigin {
    run_id: String,
    caller: Option<Caller>,
}

static PROCESS_ORIGIN: OnceLock<ProcessOrigin> = OnceLock::new();

impl ProcessOrigin {
    fn new(caller: Option<Caller>) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        Self {
            run_id: format!("{nanos}-{}", std::process::id()),
            caller,
        }
    }
}

impl RunOrigin {
    /// Set the origin of this process. Only the first call has an effect.
    pub(super) fn start(child_session: Option<&str>) {
        PROCESS_ORIGIN
            .get_or_init(|| ProcessOrigin::new(Caller::from_child_session(child_session)));
    }

    /// The same value for each row of this process.
    pub(crate) fn current() -> Self {
        let process = PROCESS_ORIGIN.get_or_init(|| ProcessOrigin::new(None));
        Self {
            run_id: Some(&process.run_id),
            caller: process.caller,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_value_one_names_claude_code() {
        assert_eq!(
            Caller::from_child_session(Some("1")),
            Some(Caller::ClaudeCode)
        );
        for value in [None, Some(""), Some("0"), Some("true"), Some("1 ")] {
            assert_eq!(Caller::from_child_session(value), None, "{value:?}");
        }
    }

    #[test]
    fn each_row_of_a_process_gets_the_same_run_id() {
        let first = RunOrigin::current();
        assert!(first.run_id.is_some());
        assert_eq!(first.run_id, RunOrigin::current().run_id);
    }
}
