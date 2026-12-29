//! The line proof for the text of a run that passed.
//!
//! A view of a passed run leaves lines out. Each line that it leaves out must have
//! a known form. The parser of a tool names these forms, and this module applies
//! the one bound on the lines that have none.

use super::canonical::ReportsFailure;

/// A view, with what its parser proved about stderr.
#[derive(serde::Serialize)]
#[serde(transparent)]
pub(crate) struct ViewOfStderr<T> {
    pub(crate) view: T,
    /// See [`ReportsFailure::knows_stderr`].
    #[serde(skip)]
    pub(crate) knows_stderr: bool,
}

impl<T: AsRef<str>> AsRef<str> for ViewOfStderr<T> {
    fn as_ref(&self) -> &str {
        self.view.as_ref()
    }
}

impl<T: ReportsFailure> ReportsFailure for ViewOfStderr<T> {
    fn reports_failure(&self) -> bool {
        self.view.reports_failure()
    }

    fn reads_as_failed_run(&self) -> bool {
        self.view.reads_as_failed_run()
    }

    fn is_complete(&self) -> bool {
        self.view.is_complete()
    }

    fn complete_if(mut self, proof: bool) -> Self {
        self.view = self.view.complete_if(proof);
        self
    }

    fn knows_stderr(&self) -> bool {
        self.knows_stderr
    }
}

/// The most lines without a known form that the view of a passed run keeps.
///
/// A usual warning, with its place and its source line, fits in this bound, and the
/// view stays short. With more such lines, the output is not the usual one that the
/// parser knows, and a line that the view leaves out can be the context of a kept
/// line. Then the whole text of the tool stays.
pub(crate) const UNKNOWN_LINES_LIMIT: usize = 10;

/// What one line of a passed run is.
pub(crate) enum Line {
    /// A known form that tells nothing to act on. The view leaves it out.
    Known,
    /// A known form that the view shows as this text, for example a skipped test.
    Shown(String),
    /// No known form. The view shows the line as it is.
    Unknown,
}

/// The lines that the view of a passed run shows below its summary, in the order of
/// the tool. `None` if more than [`UNKNOWN_LINES_LIMIT`] lines have no known form:
/// then there is no view.
///
/// `classify` does not get the blank lines.
pub(crate) fn lines_of_view<'a>(
    lines: impl IntoIterator<Item = &'a str>,
    mut classify: impl FnMut(&str) -> Line,
) -> Option<Vec<String>> {
    let mut shown = Vec::new();
    let mut unknown = 0;
    for line in lines {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        match classify(line) {
            Line::Known => {}
            Line::Shown(text) => shown.push(text),
            Line::Unknown if unknown < UNKNOWN_LINES_LIMIT => {
                unknown += 1;
                shown.push(line.to_string());
            }
            Line::Unknown => return None,
        }
    }
    Some(shown)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps_only(line: &str) -> Line {
        match line.strip_prefix("skip ") {
            Some(name) => Line::Shown(format!(" SKIP: {name}")),
            None if line == "step" => Line::Known,
            None => Line::Unknown,
        }
    }

    #[test]
    fn a_line_without_a_known_form_stays_in_the_view() {
        let lines = lines_of_view(["step", "", "warning: w  ", "skip a"], steps_only);

        assert_eq!(lines.unwrap(), ["warning: w", " SKIP: a"]);
    }

    #[test]
    fn too_many_lines_without_a_known_form_give_no_view() {
        let few = vec!["other"; UNKNOWN_LINES_LIMIT];
        let many = vec!["other"; UNKNOWN_LINES_LIMIT + 1];

        assert_eq!(
            lines_of_view(few, steps_only).map(|l| l.len()),
            Some(UNKNOWN_LINES_LIMIT)
        );
        assert!(lines_of_view(many, steps_only).is_none());
    }

    #[test]
    fn a_known_line_that_shows_is_outside_the_bound() {
        let skips = vec!["skip a"; UNKNOWN_LINES_LIMIT + 1];

        assert_eq!(
            lines_of_view(skips, steps_only).map(|l| l.len()),
            Some(UNKNOWN_LINES_LIMIT + 1)
        );
    }
}
