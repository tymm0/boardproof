//! Binary entrypoint for `boardproof`.

use std::io::{self, IsTerminal};
use std::process::ExitCode;

fn main() -> ExitCode {
    let is_tty = io::stdout().is_terminal();
    boardproof_cli::run_from_with_tty(std::env::args_os(), io::stdout(), io::stderr(), is_tty)
}
