//! Rugix Bakery executable.

use clap::Parser;

use reportify::Report;

pub mod build;
pub mod cli;
mod compliance;
pub mod components;
pub mod config;
pub mod envs;
pub mod inputs;
pub mod oven;
pub mod paths;
pub mod project;
pub mod rules;
pub mod tester;
pub mod utils;

reportify::new_whatever_type! {
    /// Error running Rugix Bakery.
    pub BakeryError
}

/// [`Result`] with [`Report<BakeryError>`] as error type.
pub type BakeryResult<T> = Result<T, Report<BakeryError>>;

/// Entrypoint of the executable.
pub fn main() {
    let program = std::path::PathBuf::from(std::env::args_os().next().unwrap_or_default());
    if program.ends_with("http") || program.ends_with("https") {
        if let Err(error) = inputs::apt::run(&program) {
            eprintln!("{error:?}");
            std::process::exit(1);
        }
        return;
    }
    if program.ends_with("rugix-build") {
        if let Err(error) = inputs::helper::run() {
            eprintln!("{error:?}");
            std::process::exit(1);
        }
        return;
    }
    let args = cli::args::Args::parse();
    if matches!(args.cmd, cli::args::Command::Completions { .. }) {
        if let Err(error) = cli::run(args) {
            eprintln!("{error:?}");
            std::process::exit(1);
        }
        return;
    }

    if let Err(error) = rugix_isolator::Isolator::new().isolate() {
        eprintln!("warning: unable to isolate process: {error}");
        eprintln!("continuing without isolation...");
    } else {
        utils::emulation::mark_isolated();
    }
    let _logging = si_observability::Initializer::new("RUGIX")
        .stderr_writer(rugix_cli::StderrWriter::new)
        .init();
    rugix_cli::init();
    // Commands spawn subprocesses with Tokio outside of asynchronous code.
    let _runtime = utils::cancel::enter_runtime();
    let result = utils::cancel::install_handler().and_then(|()| cli::run(args));
    rugix_cli::hide_status();
    rugix_cli::force_redraw();
    if let Err(error) = result {
        if !utils::cancel::is_canceled() {
            rugix_cli::cli_msg!("Error: {error:?}");
        }
        std::process::exit(1);
    }
}
