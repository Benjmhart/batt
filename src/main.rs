use std::process::ExitCode;

use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};

mod cli;
mod cmd;

use cli::{Cli, Command};

/// Exit codes as catt's: 0 success, 1 a command failed (`Error: <message>.`), 2 a usage error
/// (clap prints it and exits 2 itself).
fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.version {
        println!("{}", cli::version_line());
        return ExitCode::SUCCESS;
    }
    let Some(command) = cli.command else {
        Cli::command()
            .error(ErrorKind::MissingSubcommand, "missing command")
            .exit()
    };
    let global = cmd::Global { device: cli.device };
    let result = match &command {
        Command::Cast(args) => cmd::cast::run(&global, args),
        Command::CastSite(args) => cmd::site::run(&global, args),
        Command::Queue(args) => cmd::queue::run(&global, args),
        Command::Control(args) => cmd::control::run(&global, args),
        Command::Info(args) => cmd::info::run(&global, args),
        Command::Scan(args) => cmd::scan::run(&global, args),
        Command::State(args) => cmd::state::run(&global, args),
        Command::Subs(args) => cmd::subs::run(&global, args),
        Command::Config(args) => cmd::config::run(&global, args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => cmd::fail(&err),
    }
}
