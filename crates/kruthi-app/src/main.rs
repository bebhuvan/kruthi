//! `kruthi [FILE]...`

// No console window beside the app on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use kruthi_app::library::Folders;

fn main() -> ExitCode {
    let mut files = Vec::new();
    for argument in std::env::args_os().skip(1) {
        match argument.to_str() {
            Some("--version" | "-V") => {
                println!("kruthi {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            Some("--help" | "-h") => {
                println!("Usage: kruthi [FILE OR FOLDER]...\n\nOpen the reader, and add any books given.");
                return ExitCode::SUCCESS;
            }
            _ => files.push(argument.into()),
        }
    }
    let Some(root) = Folders::usual() else {
        eprintln!("kruthi: there is no home folder to keep the library in. Set KRUTHI_HOME.");
        return ExitCode::FAILURE;
    };
    let result = Folders::new(root)
        .map_err(Into::into)
        .and_then(|folders| kruthi_app::window::run(folders, files));
    if let Err(err) = result {
        eprintln!("kruthi: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
