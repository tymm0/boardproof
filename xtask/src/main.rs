//! Maintainer tasks. Nothing in this crate is linked into the CLI or editor.
mod corpus;
mod determinism;
mod docs;
mod fuzz;
mod hygiene;
mod release;
mod util;

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::process::Command;
use util::run;

#[derive(Parser)]
#[command(
    name = "cargo xtask",
    about = "BoardProof development and release tools"
)]
struct Cli {
    #[command(subcommand)]
    task: Task,
}

#[derive(Subcommand)]
enum Task {
    /// Check public files, workspace, generated reference and Action tests.
    Verify,
    /// Check all tracked files for private references and required notices.
    Hygiene,
    /// Generate or verify the public rule catalog.
    Docs(docs::Options),
    /// Generate report hashes or compare digests from CI.
    #[command(subcommand)]
    Determinism(determinism::Task),
    /// Benchmark immutable, license-reviewed board snapshots.
    Corpus(corpus::Options),
    /// Score labeled findings, independent audits and seeded defects.
    Accuracy(corpus::accuracy::Options),
    /// Compare exported KiCad netlists with the independent reader.
    Parity(corpus::parity::Options),
    /// Measure warm-cache latency and peak RSS on Linux.
    Performance(corpus::performance::Options),
    /// Replay regressions and run the specified libFuzzer budget.
    Fuzz(fuzz::Options),
    #[command(flatten)]
    Release(release::Task),
}

fn main() -> Result<()> {
    let task = Cli::parse().task;
    std::env::set_current_dir(env!("CARGO_MANIFEST_DIR"))?;
    std::env::set_current_dir("..")?;
    match task {
        Task::Verify => {
            hygiene::check()?;
            for args in [
                &["fmt", "--all", "--", "--check"][..],
                &[
                    "clippy",
                    "--locked",
                    "--workspace",
                    "--all-targets",
                    "--",
                    "-D",
                    "warnings",
                ],
                &["test", "--workspace", "--locked"],
                &["build", "--locked", "--bin", "boardproof"],
                &[
                    "test",
                    "--locked",
                    "-p",
                    "boardproof-native",
                    "--features",
                    "native",
                ],
                &[
                    "clippy",
                    "--locked",
                    "-p",
                    "boardproof-native",
                    "--features",
                    "native",
                    "--all-targets",
                    "--",
                    "-D",
                    "warnings",
                ],
            ] {
                run(Command::new("cargo").args(args))?;
            }
            docs::Options::verify().run()?;
            run(Command::new("node").args(["--test", "action/tests/action.test.mjs"]))
        }
        Task::Hygiene => hygiene::check(),
        Task::Docs(opts) => opts.run(),
        Task::Determinism(task) => task.run(),
        Task::Corpus(opts) => opts.run(),
        Task::Accuracy(opts) => opts.run(),
        Task::Parity(opts) => opts.run(),
        Task::Performance(opts) => opts.run(),
        Task::Fuzz(opts) => opts.run(),
        Task::Release(task) => task.run(),
    }
}
