mod automation;
mod cli;
mod config;
mod controls;
mod daemon;
mod ddc;
mod gui;
mod i18n;
mod monitor;
mod panel;
mod profiles;
mod windows;
mod worker;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return gui::run();
    }
    match cli::run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!(
                "{}",
                i18n::tf("Error: {error}", &[("error", &format!("{e:#}"))])
            );
            ExitCode::FAILURE
        }
    }
}
