//! scan (17.3): list the Chromecasts on the network.

use std::io::Write;

use super::{Global, UserError};
use crate::cli::ScanArgs;
use batt::discovery::{self, BROWSE_WAIT, DiscoveryError, SCAN_BANNER};

pub fn run(_global: &Global, args: &ScanArgs) -> Result<(), UserError> {
    let mut out = std::io::stdout();
    if !args.json_output {
        // Before the wait, so the user sees something happen.
        writeln!(out, "{SCAN_BANNER}")
            .and_then(|()| out.flush())
            .map_err(io)?;
    }
    let devices = discovery::browse(BROWSE_WAIT).map_err(|e| UserError(e.to_string()))?;
    let text = if args.json_output {
        discovery::scan_json(&devices) + "\n"
    } else if devices.is_empty() {
        return Err(UserError(DiscoveryError::NoDevices.to_string()));
    } else {
        discovery::format_scan_text(&devices)
    };
    out.write_all(text.as_bytes()).map_err(io)
}

fn io(e: std::io::Error) -> UserError {
    UserError(e.to_string())
}
