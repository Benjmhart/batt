//! cast_site (17.12): show a web page on the TV through the DashCast app.
//!
//! Argument rules come first (a URL needs `://`; `-` reads stdin), then the device: DashCast
//! does not run on speaker groups. The DashCast flow itself lives in `crate::site`: a forced
//! relaunch, the `Application ready` wait, and the load message on DashCast's namespace.

use super::cast::from_stdin;
use super::{Global, UserError, select_device};
use crate::cli::SiteArgs;
use batt::controller::Controller;
use batt::discovery::{self, Device};
use batt::site::{self, READY_TIMEOUT, SiteError};
use batt::ytdlp;
use std::io::{IsTerminal, Write};
use std::time::Duration;

pub fn run(global: &Global, args: &SiteArgs) -> Result<(), UserError> {
    let fail = |e: &dyn std::fmt::Display| UserError(e.to_string());
    let stdin = std::io::stdin();
    let terminal = stdin.is_terminal();
    let url = url_arg(&args.url, || from_stdin(stdin.lock(), terminal))?;
    let desc = select_device(global)?;
    let find = || discovery::find_device(desc.as_deref()).map_err(|e| fail(&e));
    // main builds no runtime (17.1), so each run has its own.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| fail(&e))?;
    let device = find()?;
    // DashCast supports `cast` and `audio` devices, not speaker groups (catt's `strict=True`).
    if !supports_dashcast(&device) {
        return Err(UserError(SiteError::NotAvailable.to_string()));
    }
    let controller = rt
        .block_on(Controller::connect(&device))
        .map_err(|e| fail(&e))?;
    let client = controller.client();
    let name = &device.friendly_name;
    writeln!(std::io::stdout(), "Casting {url} on \"{name}\"...",)
        .map_err(|e| UserError(e.to_string()))?;
    rt.block_on(site::cast_site(client, &url, ready_wait()))
        .map_err(|e| fail(&e))
}

/// The readiness wait: [`READY_TIMEOUT`] (30 s) by default, overridden by the `BATT_READY_TIMEOUT`
/// environment variable (whole seconds) so tests can cover the never-ready path without waiting 30 s.
fn ready_wait() -> Duration {
    std::env::var("BATT_READY_TIMEOUT")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(READY_TIMEOUT)
}

/// Whether DashCast can run on `device`: `cast` and `audio` yes, a speaker `group` no
/// (catt's controller is selected with `strict=True`).
fn supports_dashcast(device: &Device) -> bool {
    // Test seam: `BATT_CAST_TYPE=group` forces every device to be a speaker group, so the
    // not-available path can be exercised through the binary without mDNS or a real group device.
    match std::env::var("BATT_CAST_TYPE").as_deref() {
        Ok("group") => false,
        _ => ytdlp::cast_type(device.model_name.as_deref()) != "group",
    }
}

/// catt's `process_url` for commands other than `cast` (`catt/cli.py:89-101`): `-` reads the
/// URL from stdin; anything without `://` is a local file, which this command refuses.
fn url_arg(
    arg: &str,
    stdin: impl FnOnce() -> Result<String, UserError>,
) -> Result<String, UserError> {
    let url = match arg == "-" {
        true => stdin()?,
        false => arg.to_owned(),
    };
    if !url.contains("://") {
        return Err(UserError(
            "Local file not allowed as argument to this command".into(),
        ));
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_stdin() -> Result<String, UserError> {
        panic!("stdin read")
    }

    fn device() -> Device {
        Device {
            host: "127.0.0.1".into(),
            port: 8009,
            uuid: None,
            model_name: None,
            friendly_name: "127.0.0.1".into(),
            manufacturer: None,
        }
    }

    // AC5: the argument rules are checked before any device is looked up or contacted.
    #[test]
    fn argument_rules() {
        let local = "Local file not allowed as argument to this command";
        for arg in ["/tmp/a.html", "a.mp4", "C:\\v\\a.html"] {
            assert_eq!(
                url_arg(arg, no_stdin).unwrap_err().to_string(),
                local,
                "{arg:?}"
            );
        }
        let from_terminal = || from_stdin(&b"http://h/a.html"[..], true);
        assert_eq!(
            url_arg("-", from_terminal).unwrap_err().to_string(),
            "No input received from stdin"
        );
        let piped = || from_stdin(&b"  https://h/a.html \n"[..], false);
        assert_eq!(url_arg("-", piped).unwrap(), "https://h/a.html");
        let piped_local = || from_stdin(&b"/tmp/a.html\n"[..], false);
        assert_eq!(url_arg("-", piped_local).unwrap_err().to_string(), local);
        assert_eq!(
            url_arg("https://h/w?v=1", no_stdin).unwrap(),
            "https://h/w?v=1"
        );
    }

    // AC5: a speaker group is refused before any device contact.
    #[test]
    fn group_device_not_available() {
        let mut group = device();
        group.model_name = Some("Google Cast Group".into());
        assert!(!supports_dashcast(&group));
        let mut cast = device();
        cast.model_name = Some("Chromecast".into());
        assert!(supports_dashcast(&cast));
        let mut audio = device();
        audio.model_name = Some("Chromecast Audio".into());
        assert!(supports_dashcast(&audio));
        let mut unknown = device();
        unknown.model_name = None;
        assert!(supports_dashcast(&unknown));
    }
}
