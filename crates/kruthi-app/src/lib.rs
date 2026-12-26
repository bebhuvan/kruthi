//! The Kruthi desktop reader.
//!
//! Everything on screen is drawn here, from type, covers, colour and thin lines. The app
//! does not depend on a window: it takes [`app::Input`] and draws into a picture, which
//! [`window`] shows. Tests do the same without a window.

use std::path::Path;

use kruthi_core::KruthiError;

pub mod app;
pub mod canvas;
pub mod covers;
pub mod library;
mod library_screens;
pub mod looks;
mod notes_screen;
mod reader;
pub mod settings;
mod settings_screen;
#[cfg(not(target_os = "android"))]
pub mod window;
pub mod worker;

/// What to tell a person whose library could not be opened.
pub fn why_not_open(err: &KruthiError, folder: &Path) -> String {
    let why = match err {
        KruthiError::NewerLibrary => {
            "Your books were last opened with a newer Kruthi. Install the newest one to open them again.".to_string()
        }
        err => format!("Your books could not be opened ({err})."),
    };
    format!("{why}\n\nThey are in this folder, which Kruthi has left as it was:\n{}", folder.display())
}

#[cfg(test)]
mod tests;
