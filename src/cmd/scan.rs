//! scan (17.3).

use super::{Global, UserError};
use crate::cli::ScanArgs;

pub fn run(_global: &Global, _args: &ScanArgs) -> Result<(), UserError> {
    Err(UserError::not_implemented())
}
