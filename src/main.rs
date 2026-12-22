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
            init_language(None, &[]);
            return fail(&e.message());
        }
    };
    init_language(lang, args);
    if args.is_empty() {
        return gui::run();
    }
    match cli::run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(&format!("{e:#}")),
    }
}

/// Set the UI language and report an unreadable setting, unless the `lang` command will do so.
fn init_language(lang: Option<Language>, args: &[String]) {
    if let Err(e) = i18n::init(lang)
        && args.first().is_none_or(|command| command != "lang")
    {
        report(&format!("{e:#}"));
    }
}

fn report(error: &str) {
    eprintln!("{}", i18n::tf("Error: {error}", &[("error", error)]));
}

fn fail(error: &str) -> ExitCode {
    report(error);
    ExitCode::FAILURE
}
