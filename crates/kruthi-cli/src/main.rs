//! Kruthi CLI inspector, paginator, search tool, and benchmark runner.

/// Like the ones of the standard library, for text that can come from a book.
macro_rules! print {
    ($($text:tt)*) => { $crate::show(&format!($($text)*)) };
}
macro_rules! println {
    () => { $crate::show("\n") };
    ($($text:tt)*) => { $crate::show(&(format!($($text)*) + "\n")) };
}

mod args;
mod commands;
mod metrics;

use std::io::Write;
use std::process::ExitCode;

use args::{help_text, parse_args, Command};
use commands::{run_bench, run_inspect, run_links, run_paginate, run_search, CmdOutcome};

/// Print without the characters that change what a terminal does.
fn show(text: &str) {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() && !matches!(c, '\n' | '\t') { '\u{FFFD}' } else { c })
        .collect();
    if let Err(err) = std::io::stdout().write_all(text.as_bytes()) {
        // The other program has read enough, as in `kruthi-cli … | head`.
        std::process::exit(if err.kind() == std::io::ErrorKind::BrokenPipe { 0 } else { 1 });
    }
}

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
