//! write_config, set_default, del_default, set_alias, del_alias (17.4).

use super::{Global, UserError, select_device};
use crate::cli::ConfigCommand;
use batt::config::{self, ConfigError};
use batt::discovery;

impl From<ConfigError> for UserError {
    fn from(err: ConfigError) -> Self {
        Self(err.to_string())
    }
}

pub fn run(global: &Global, args: &ConfigCommand) -> Result<(), UserError> {
    // catt reads the config before any command, so a broken file fails every one; a missing home
    // folder reads as an empty config, so write_config still says DEPRECATED.
    let selected = select_device(global)?;
    if let ConfigCommand::WriteConfig = args {
        return Err(ConfigError::Deprecated.into());
    }
    let path = config::config_path()?;
    let selected = selected.as_deref();
    // catt's `bool(device)`: an empty `-d` is no device (main also drops it).
    let from_cli = global.device.as_deref().is_some_and(|d| !d.is_empty());
    let ip_up = |ip: &str| {
        let port = discovery::port_from_env(std::env::var("BATT_CAST_PORT").ok().as_deref());
        discovery::probe_ip(ip, port, discovery::PROBE_TIMEOUT).is_ok()
    };
    let browse = || discovery::browse(discovery::BROWSE_WAIT);
    let result = match args {
        ConfigCommand::WriteConfig => Err(ConfigError::Deprecated), // returned above
        ConfigCommand::SetDefault => {
            config::set_default_in(&path, selected, from_cli, &ip_up, &browse)
        }
        ConfigCommand::DelDefault => config::del_default_in(&path),
        ConfigCommand::SetAlias { name } => {
            config::set_alias_in(&path, name, selected, from_cli, &ip_up, &browse)
        }
        ConfigCommand::DelAlias => config::del_alias_in(&path, selected, from_cli, &ip_up, &browse),
    };
    Ok(result?)
}
