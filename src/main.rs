use std::io::Write;
use std::process::ExitCode;

use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{CommandFactory, Parser};

mod cli;
mod cmd;

use cli::{Cli, Command};

/// Exit codes as catt's: 0 success, 1 a command failed (`Error: <message>.`), 2 a usage error
/// (clap prints it and exits 2 itself).
fn main() -> ExitCode {
    let cli = Cli::try_parse().unwrap_or_else(|err| with_usage(err).exit());
    if cli.version {
        // writeln!, not println!: a closed stdout is an exit 1, not a panic.
        return match writeln!(std::io::stdout(), "{}", cli::version_line()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        };
    }
    let Some(command) = cli.command else {
        Cli::command()
            .error(ErrorKind::MissingSubcommand, "missing command")
            .exit()
    };
    // `-d ""` counts as absent, as in catt (`device or device_from_config`).
    let global = cmd::Global {
        device: cli.device.filter(|d| !d.is_empty()),
    };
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

/// clap leaves the usage line out of some usage errors (a bad value); catt's click prints it with
/// every one (AC3). Adds the usage of the command named on the command line, else batt's own.
fn with_usage(mut err: clap::Error) -> clap::Error {
    if !err.use_stderr() || err.get(ContextKind::Usage).is_some() {
        return err;
    }
    let mut batt = Cli::command();
    batt.build();
    let names: Vec<String> = batt
        .get_subcommands()
        .map(|c| c.get_name().to_owned())
        .collect();
    // The command is the first token that is neither an option nor the value of `-d`/`--device`.
    let mut args = std::env::args_os().skip(1);
    let mut named = None;
    while let Some(a) = args.next() {
        if a == "-d" || a == "--device" {
            args.next();
        } else if !a.to_string_lossy().starts_with('-') {
            named = a
                .to_str()
                .filter(|a| names.iter().any(|n| n == a))
                .map(str::to_owned);
            break;
        }
    }
    let usage = named
        .and_then(|n| batt.find_subcommand_mut(n))
        .map(clap::Command::render_usage)
        .unwrap_or_else(|| batt.render_usage());
    err.insert(ContextKind::Usage, ContextValue::StyledStr(usage));
    err
}
