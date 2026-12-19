#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> eframe::Result<ExitCode> {
    boardproof_native::run_app(boardproof_native::NativeAppConfig::default())
}
