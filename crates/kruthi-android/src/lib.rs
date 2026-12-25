//! Kruthi for Android.
//!
//! The Java side (`android/`) owns the screen, the keyboard and the system's file picker.
//! One Java thread makes every call in here, so the app needs no locks. `Native.java` lists
//! the calls.

#[cfg(target_os = "android")]
mod bridge;
