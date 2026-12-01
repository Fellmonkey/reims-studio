//! Thin Windows entry point; the launcher itself lives in the library crate.
//!
//! Keeping `main` this small lets `cargo test` exercise the launcher without
//! linking a second copy of the GUI and keeps the process entry point free of
//! business logic. The GUI must not open a terminal when started from
//! Explorer; headless modes attach to a console explicitly in `console.rs`.

#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> iced::Result {
    reims_studio::run()
}
