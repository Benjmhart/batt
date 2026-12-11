//! scan (17.3): list the Chromecasts on the network.

use super::{Global, UserError};
use crate::cli::ScanArgs;
use batt::discovery::{self, BROWSE_WAIT};

pub fn run(_global: &Global, args: &ScanArgs) -> Result<(), UserError> {
    let browse = || discovery::browse(BROWSE_WAIT);
    discovery::scan_to(args.json_output, browse, &mut std::io::stdout())
        .map_err(|e| UserError(e.to_string()))
}
