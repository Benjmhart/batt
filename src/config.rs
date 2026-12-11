// SPDX-License-Identifier: MIT OR Apache-2.0

//! catt's own `catt.cfg`: the default device (`[options] device`) and the aliases (`[aliases]`).
//!
//! A small INI reader and writer that round-trips with Python's `configparser`, so batt and catt
//! share one file. Everything is pure over a path or text except [`config_dir`].

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::discovery::{Device, DiscoveryError, is_ip_address};

pub const OPTIONS: &str = "options";
pub const ALIASES: &str = "aliases";
const FILE_NAME: &str = "catt.cfg";

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot find the config folder: no home directory")]
    NoHome,
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("config file line {line}: {reason}")]
    Parse { line: usize, reason: &'static str },
    #[error("the config file would not read back the same, so nothing was written")]
    Unwritable,
    #[error("No device specified. Use: batt -d <device> <command>")]
    NoDeviceSpecified,
    #[error("No default device is set, so none deleted")]
    NoDefault,
    #[error("No alias exists for \"{0}\", so none deleted")]
    NoAlias(String),
    #[error("DEPRECATED: Please use \"set_default\"")]
    Deprecated,
    #[error(transparent)]
    Discovery(#[from] DiscoveryError),
}

/// click's app dir for `catt` on Linux and the BSDs: `$XDG_CONFIG_HOME/catt`, else `~/.config/catt`.
/// An empty `XDG_CONFIG_HOME` counts as unset (the XDG spec; click would use the relative `catt`).
pub fn config_dir_linux(xdg: Option<OsString>, home: Option<PathBuf>) -> Option<PathBuf> {
    match xdg.filter(|x| !x.is_empty()) {
        Some(x) => Some(PathBuf::from(x).join("catt")),
        None => Some(home?.join(".config").join("catt")),
    }
}

/// click's app dir for `catt` on macOS.
pub fn config_dir_macos(home: Option<PathBuf>) -> Option<PathBuf> {
    Some(home?.join("Library/Application Support/catt"))
}

/// click's app dir for `catt` on Windows: `%APPDATA%\catt`, else the home folder's `catt`.
pub fn config_dir_windows(appdata: Option<OsString>, home: Option<PathBuf>) -> Option<PathBuf> {
    match appdata.filter(|a| !a.is_empty()) {
        Some(a) => Some(PathBuf::from(a).join("catt")),
        None => Some(home?.join("catt")),
    }
}

/// The folder `catt.cfg` lives in on this OS. The one `#[cfg]` in the crate's config code.
pub fn config_dir() -> Result<PathBuf, ConfigError> {
    // Deprecated before Rust 1.86 (MSRV 1.85) for Windows quirks fixed in 1.85.
    #[allow(deprecated)]
    let home = std::env::home_dir();
    #[cfg(windows)]
    let dir = config_dir_windows(std::env::var_os("APPDATA"), home);
    #[cfg(target_os = "macos")]
    let dir = config_dir_macos(home);
    #[cfg(not(any(windows, target_os = "macos")))]
    let dir = config_dir_linux(std::env::var_os("XDG_CONFIG_HOME"), home);
    dir.ok_or(ConfigError::NoHome)
}

/// `<config_dir>/catt.cfg`.
pub fn config_path() -> Result<PathBuf, ConfigError> {
    Ok(config_dir()?.join(FILE_NAME))
}

/// The file's sections in order, each with its keys in order. Keys are lowercase (configparser
/// folds them); section names and values keep their case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    sections: Vec<(String, Vec<(String, String)>)>,
}

impl Config {
    /// Reads INI text as configparser does, then adds `[options]` and `[aliases]` if absent.
    /// What configparser refuses (a key outside a section, a line with no `=`/`:`, an empty key, a
    /// repeated section or key) is an error, so a write never drops a line.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let mut sections: Vec<(String, Vec<(String, String)>)> = Vec::new();
        // The indent of the key a following, deeper-indented line continues; None after a blank line.
        let mut open_key: Option<usize> = None;
        for (i, line) in text.lines().enumerate() {
            let err = |reason| ConfigError::Parse {
                line: i + 1,
                reason,
            };
            let trimmed = line.trim();
            if trimmed.starts_with('#') || trimmed.starts_with(';') {
                continue;
            }
            if trimmed.is_empty() {
                // ponytail: a blank line ends a value; configparser keeps blank lines inside an
                // indented multi-line value. Add if a real catt.cfg ever has one.
                open_key = None;
                continue;
            }
            let indent = line.len() - line.trim_start().len();
            if let (Some(key_indent), Some((_, keys))) = (open_key, sections.last_mut()) {
                if indent > key_indent {
                    if let Some((_, value)) = keys.last_mut() {
                        value.push('\n');
                        value.push_str(trimmed);
                    }
                    continue;
                }
            }
            if let Some(close) = trimmed.rfind(']').filter(|_| trimmed.starts_with('[')) {
                let name = &trimmed[1..close];
                if name.is_empty() {
                    return Err(err("empty section name"));
                }
                if sections.iter().any(|(n, _)| n == name) {
                    return Err(err("section repeated"));
                }
                sections.push((name.to_owned(), Vec::new()));
                open_key = None;
                continue;
            }
            let Some((_, keys)) = sections.last_mut() else {
                return Err(err("key before any [section]"));
            };
            let Some(sep) = trimmed.find(['=', ':']) else {
                return Err(err("not a [section] or key = value"));
            };
            let key = trimmed[..sep].trim_end().to_lowercase();
            if key.is_empty() {
                return Err(err("empty key"));
            }
            if keys.iter().any(|(k, _)| *k == key) {
                return Err(err("key repeated in its section"));
            }
            // Raw text, as configparser stores it: `%%` is unescaped only by `get`/`alias_of`,
            // so sections catt never reads are written back unchanged.
            keys.push((key, trimmed[sep + 1..].trim().to_owned()));
            open_key = Some(indent);
        }
        let mut config = Self { sections };
        for name in [OPTIONS, ALIASES] {
            config.section_mut(name);
        }
        Ok(config)
    }

    /// Reads `path`; a missing file (or folder) is an empty config.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match std::fs::read_to_string(path) {
            // A parse error names the file, so the user knows which one to fix.
            Ok(text) => Self::parse(&text).map_err(|e| ConfigError::Io {
                path: path.to_owned(),
                source: std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()),
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::parse(""),
            Err(source) => Err(ConfigError::Io {
                path: path.to_owned(),
                source,
            }),
        }
    }

    /// configparser's output: each section as `[name]`, its `key = value` lines, then a blank line.
    /// Comments are not kept (as catt).
    pub fn to_ini(&self) -> String {
        let mut out = String::new();
        for (name, keys) in &self.sections {
            out.push_str(&format!("[{name}]\n"));
            for (key, value) in keys {
                let value = value.replace('\n', "\n\t");
                out.push_str(&format!("{key} = {value}\n"));
            }
            out.push('\n');
        }
        out
    }

    /// Rewrites the whole file, creating its folder tree. Refuses a config that would not read back
    /// the same (an alias name that is empty, has edge spaces, `=`, `:`, a newline or a leading `[`,
    /// `#` or `;`; a value with edge spaces), so a write never leaves a file catt or batt cannot read.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let text = self.to_ini();
        if Self::parse(&text).ok().as_ref() != Some(self) {
            return Err(ConfigError::Unwritable);
        }
        let io = |source| ConfigError::Io {
            path: path.to_owned(),
            source,
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        // A temp file renamed over the old one, so an interrupted write never leaves a truncated
        // file. The link's target is replaced, so a symlinked catt.cfg (a dotfiles repo) stays one.
        let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        // A rename would replace a read-only file that catt's open("w") cannot write: refuse it too.
        if std::fs::metadata(&target).is_ok_and(|m| m.permissions().readonly()) {
            return Err(io(std::io::ErrorKind::PermissionDenied.into()));
        }
        let mut tmp = target.clone().into_os_string();
        tmp.push(format!(".{}.tmp", std::process::id()));
        let tmp = PathBuf::from(tmp);
        let written =
            write_synced(&tmp, &text, &target).and_then(|()| std::fs::rename(&tmp, &target));
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written.map_err(io)
    }

    /// The value as configparser's interpolation reads it: `%%` is `%`.
    /// ponytail: `%(name)s` references are kept as text; catt.cfg never has one.
    pub fn get(&self, section: &str, key: &str) -> Option<String> {
        let key = key.to_lowercase();
        self.sections
            .iter()
            .find(|(n, _)| n == section)?
            .1
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.replace("%%", "%"))
    }

    /// Sets `key` (lowercased) in `section`, in place if it exists, else at the end. A `%` is
    /// stored as configparser's `%%`.
    pub fn set(&mut self, section: &str, key: &str, value: &str) {
        let key = key.to_lowercase();
        let value = value.replace('%', "%%");
        let keys = self.section_mut(section);
        match keys.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => *v = value,
            None => keys.push((key, value)),
        }
    }

    /// Removes `key`; false if it was not there.
    pub fn remove(&mut self, section: &str, key: &str) -> bool {
        let key = key.to_lowercase();
        let keys = self.section_mut(section);
        let before = keys.len();
        keys.retain(|(k, _)| *k != key);
        keys.len() != before
    }

    /// The alias whose value is exactly `device`.
    pub fn alias_of(&self, device: &str) -> Option<String> {
        self.sections
            .iter()
            .find(|(n, _)| n == ALIASES)?
            .1
            .iter()
            .find(|(_, v)| v.replace("%%", "%") == device)
            .map(|(k, _)| k.clone())
    }

    fn section_mut(&mut self, name: &str) -> &mut Vec<(String, String)> {
        let i = match self.sections.iter().position(|(n, _)| n == name) {
            Some(i) => i,
            None => {
                self.sections.push((name.to_owned(), Vec::new()));
                self.sections.len() - 1
            }
        };
        &mut self.sections[i].1
    }
}

/// Writes and flushes `text` to `tmp`, with `like`'s permissions when it exists.
fn write_synced(tmp: &Path, text: &str, like: &Path) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::File::create(tmp)?;
    file.write_all(text.as_bytes())?;
    if let Ok(meta) = std::fs::metadata(like) {
        file.set_permissions(meta.permissions())?;
    }
    file.sync_all()
}

/// catt's `-d` order: the flag, else the config default (an empty one is none); an IP passes
/// through, anything else goes through the aliases (looked up lowercased), else is used as typed.
pub fn resolve(flag: Option<&str>, config: &Config) -> Option<String> {
    let desc = match flag.filter(|d| !d.is_empty()) {
        Some(d) => d.to_owned(),
        None => config.get(OPTIONS, "device").filter(|d| !d.is_empty())?,
    };
    if is_ip_address(&desc) {
        return Some(desc);
    }
    config.get(ALIASES, &desc).or(Some(desc))
}

/// Answers whether an IP given with `-d` is a device (a TCP probe in the binary).
pub type IpCheck<'a> = &'a dyn Fn(&str) -> bool;
/// The browsed devices, asked for only when `-d` names one (an mDNS browse in the binary).
pub type Browse<'a> = &'a dyn Fn() -> Result<Vec<Device>, DiscoveryError>;

/// The device for `set_default`, `set_alias` and `del_alias`: `-d` itself, never the config
/// default, and it must exist.
fn device_from_cli(
    selected: Option<&str>,
    from_cli: bool,
    ip_up: IpCheck,
    browse: Browse,
) -> Result<String, ConfigError> {
    let desc = selected
        .filter(|d| from_cli && !d.is_empty())
        .ok_or(ConfigError::NoDeviceSpecified)?;
    if is_ip_address(desc) {
        if !ip_up(desc) {
            return Err(DiscoveryError::NoDeviceAt(desc.to_owned()).into());
        }
    } else if !browse()?.iter().any(|d| d.friendly_name == desc) {
        return Err(DiscoveryError::NotFound(desc.to_owned()).into());
    }
    Ok(desc.to_owned())
}

/// `set_default`: the `-d` device (after alias resolution) becomes `options.device`.
pub fn set_default_in(
    path: &Path,
    selected: Option<&str>,
    from_cli: bool,
    ip_up: IpCheck,
    browse: Browse,
) -> Result<(), ConfigError> {
    // The device is checked first, so a slow browse does not hold a stale copy of the file.
    let device = device_from_cli(selected, from_cli, ip_up, browse)?;
    let mut config = Config::load(path)?;
    config.set(OPTIONS, "device", &device);
    config.save(path)
}

/// `del_default`.
pub fn del_default_in(path: &Path) -> Result<(), ConfigError> {
    let mut config = Config::load(path)?;
    if !config.remove(OPTIONS, "device") {
        return Err(ConfigError::NoDefault);
    }
    config.save(path)
}

/// `set_alias NAME`: the device's old alias goes, then `name` (lowercased) = the device.
pub fn set_alias_in(
    path: &Path,
    name: &str,
    selected: Option<&str>,
    from_cli: bool,
    ip_up: IpCheck,
    browse: Browse,
) -> Result<(), ConfigError> {
    // The device is checked first, so a slow browse does not hold a stale copy of the file.
    let device = device_from_cli(selected, from_cli, ip_up, browse)?;
    let mut config = Config::load(path)?;
    if let Some(old) = config.alias_of(&device) {
        config.remove(ALIASES, &old);
    }
    config.set(ALIASES, name, &device);
    config.save(path)
}

/// `del_alias`: removes the `-d` device's alias.
pub fn del_alias_in(
    path: &Path,
    selected: Option<&str>,
    from_cli: bool,
    ip_up: IpCheck,
    browse: Browse,
) -> Result<(), ConfigError> {
    // The device is checked first, so a slow browse does not hold a stale copy of the file.
    let device = device_from_cli(selected, from_cli, ip_up, browse)?;
    let mut config = Config::load(path)?;
    let alias = config
        .alias_of(&device)
        .ok_or_else(|| ConfigError::NoAlias(device.clone()))?;
    config.remove(ALIASES, &alias);
    config.save(path)
}
