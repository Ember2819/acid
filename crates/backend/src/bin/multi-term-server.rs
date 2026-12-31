//! Multi Term for a computer without a display. It keeps sessions, connects
//! windows on other computers to them, and has every command that programs in
//! a session use. `multi-term` does all of that too, and can open a window.
use std::{io::Write, process::ExitCode};

fn main() -> ExitCode {
    let done = backend::remote::command::run().or_else(backend::control::client::run);
    done.unwrap_or_else(|| {
        let version = std::env::args()
            .nth(1)
            .is_some_and(|a| a == "--version" || a == "-V");
        let text = match version {
            true => format!("multi-term-server {}", env!("CARGO_PKG_VERSION")),
            false => format!(
                "{}\n\n{}",
                backend::remote::command::HELP,
                backend::control::client::HELP
            ),
        };
        let _ = writeln!(std::io::stdout(), "{text}");
        ExitCode::SUCCESS
    })
}
