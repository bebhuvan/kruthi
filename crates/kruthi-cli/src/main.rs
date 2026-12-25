//! Kruthi CLI inspector, paginator, search tool, and benchmark runner.

mod args;
mod commands;
mod metrics;

use std::process::ExitCode;

use args::{help_text, parse_args, Command};
use commands::{run_bench, run_inspect, run_links, run_paginate, run_search, CmdOutcome};

fn main() -> ExitCode {
    let cli_args = std::env::args().skip(1);
    let command = match parse_args(cli_args) {
        Ok(cmd) => cmd,
        Err(err) => {
            eprintln!("error: {err}");
            eprintln!("Run 'kruthi-cli --help' for usage.");
            return ExitCode::from(2);
        }
    };

    let result = match command {
        Command::Help { topic } => {
            print!("{}", help_text(topic.as_deref()));
            return ExitCode::SUCCESS;
        }
        Command::Version => {
            println!("kruthi-cli {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Command::Inspect(ref a) => run_inspect(a),
        Command::Paginate(ref a) => run_paginate(a),
        Command::Links(ref a) => run_links(a),
        Command::Search(ref a) => run_search(a),
        Command::Bench(ref a) => run_bench(a),
    };

    match result {
        Ok(CmdOutcome::Ok) => ExitCode::SUCCESS,
        Ok(CmdOutcome::BudgetViolation(failures)) => {
            for f in failures {
                eprintln!("budget violation: {f}");
            }
            ExitCode::from(3)
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(1)
        }
    }
}
