use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let _diagnostic = writeln!(io::stderr().lock(), "rivals: no command available");
    ExitCode::from(2)
}
