//! Binary entrypoint for `boardproof`.

use std::io;
use std::process::ExitCode;

fn main() -> ExitCode {
    boardproof_cli::run_from(std::env::args_os(), io::stdout(), io::stderr())
}
