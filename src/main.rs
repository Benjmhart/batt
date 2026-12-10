use std::process::ExitCode;

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("--version") => {
            println!("batt v{}", batt::VERSION);
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("Error: batt is not implemented yet.");
            ExitCode::FAILURE
        }
    }
}
