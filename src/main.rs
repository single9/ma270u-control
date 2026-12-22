mod automation;
mod backdrop;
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
mod widgets;
mod windows;
mod worker;

use std::process::ExitCode;

use i18n::Language;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (lang, args) = match cli::split_lang(&args) {
        Ok(split) => split,
        Err(e) => {
            i18n::init(Language::Auto);
            return fail(&e.message());
        }
    };
    i18n::init(lang);
    if args.is_empty() {
        return gui::run();
    }
    match cli::run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(&format!("{e:#}")),
    }
}

fn fail(error: &str) -> ExitCode {
    eprintln!("{}", i18n::tf("Error: {error}", &[("error", error)]));
    ExitCode::FAILURE
}
