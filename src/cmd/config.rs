//! write_config, set_default, del_default, set_alias, del_alias (17.4).

use super::{Global, UserError};
use crate::cli::ConfigCommand;

pub fn run(_global: &Global, _args: &ConfigCommand) -> Result<(), UserError> {
    Err(UserError::not_implemented())
}
