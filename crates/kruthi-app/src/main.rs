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
    let result = Folders::new(root.clone())
        .map_err(Into::into)
        .and_then(|folders| kruthi_app::window::run(folders, files));
    if let Err(err) = result {
        eprintln!("kruthi: {err}");
        // Most people start it by its icon, and never see what is printed.
        let why = match err.downcast_ref() {
            Some(err) => kruthi_app::why_not_open(err, &root),
            None => format!("Kruthi could not start ({err})."),
        };
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Kruthi")
            .set_description(why)
            .show();
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
