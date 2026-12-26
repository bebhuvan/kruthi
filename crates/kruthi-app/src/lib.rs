//! The Kruthi desktop reader.
//!
//! Everything on screen is drawn here, from type, covers, colour and thin lines. The app
//! does not depend on a window: it takes [`app::Input`] and draws into a picture, which
//! [`window`] shows. Tests do the same without a window.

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

#[cfg(test)]
mod tests;
