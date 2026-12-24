//! The JSON report that a test runner writes to a file for skim.
//!
//! vitest 5 writes its report to a file in the project and prints only the path.
//! So skim gives it a path in a private folder, reads the report there and removes
//! the folder. If skim itself is killed, the folder stays in the temporary folder
//! of the system.

use std::ffi::OsStr;
use std::path::Path;

use tempfile::TempDir;

use crate::cmd::safe_fs::{BoundedFile, read_regular_bounded};
use crate::output::canonical::TestResult;
use crate::runner::MAX_OUTPUT_BYTES;

/// How a tool writes its JSON report to a file, and how skim reads that report.
#[derive(Clone, Copy)]
pub(super) struct ReportToFile {
    /// The arguments that make the tool write the report to this path.
    pub flags: fn(&str) -> Vec<String>,
    /// The result of the report, or `None` if the text is no report.
    pub parse: fn(&str) -> Option<TestResult>,
}

/// The start of the line that vitest prints about a report in a file.
const WRITTEN: &str = "JSON report written to ";

/// A private folder for one report. The folder goes away with the value.
pub(super) struct ReportFile {
    folder: TempDir,
    path: String,
    how: ReportToFile,
}

/// What a run left for skim.
pub(super) struct ReportRead {
    /// The stdout of the tool, without the line about the file of skim.
    pub stdout: String,
    /// The report and its result.
    pub report: Option<(String, TestResult)>,
    /// Whether the tool says that it wrote a report to a file.
    pub written: bool,
}

impl ReportFile {
    /// `None` if there is no place for the report. The tool then runs as typed.
    pub(super) fn create(how: ReportToFile) -> Option<Self> {
        let mut builder = tempfile::Builder::new();
        builder.prefix("skim-report-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let folder = builder
            .tempdir()
            .map_err(|e| crate::debug_log!("skim: no folder for the report: {e}"))
            .ok()?;
        let path = folder.path().join("report.json").to_str()?.to_string();
        Some(Self { folder, path, how })
    }

    /// The arguments to add for the tool.
    pub(super) fn flags(&self) -> Vec<String> {
        (self.how.flags)(&self.path)
    }

    /// Read what the tool left, and remove the folder.
    pub(super) fn take(self, stdout: &str) -> ReportRead {
        let folder = self.folder.path().file_name().and_then(OsStr::to_str);
        let is_own =
            |line: &str| line.starts_with(WRITTEN) && folder.is_some_and(|f| line.contains(f));
        ReportRead {
            stdout: stdout
                .split_inclusive('\n')
                .filter(|line| !is_own(line))
                .collect(),
            report: self
                .read(MAX_OUTPUT_BYTES as u64)
                .and_then(|text| (self.how.parse)(&text).map(|result| (text, result))),
            written: stdout.lines().any(|line| line.starts_with(WRITTEN)),
        }
    }

    /// The text of the report: a regular file of at most `max` bytes, no link.
    fn read(&self, max: u64) -> Option<String> {
        read_regular_bounded(Path::new(&self.path), max)
            .and_then(BoundedFile::into_text)
            .map(|(text, _)| text)
            .map_err(|e| crate::debug_log!("skim: the report is not readable: {e:?}"))
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report_file() -> ReportFile {
        ReportFile::create(ReportToFile {
            flags: |path| vec![path.to_string()],
            parse: |_| None,
        })
        .expect("a folder")
    }

    #[test]
    fn a_report_above_the_limit_is_not_read() {
        let file = report_file();
        std::fs::write(&file.path, "12345").unwrap();

        assert_eq!(file.read(5).as_deref(), Some("12345"));
        assert_eq!(file.read(4), None);
    }

    #[test]
    fn only_the_line_about_the_file_of_skim_goes_away() {
        let file = report_file();
        let other = "JSON report written to /w/x.json\n";
        let stdout = format!("a\r\n{WRITTEN}{}\n{other}b", file.path);

        let read = file.take(&stdout);

        assert_eq!(read.stdout, format!("a\r\n{other}b"));
        assert!(read.written);
        assert!(!report_file().take("a\nb\n").written);
    }
}
