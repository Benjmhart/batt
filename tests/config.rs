// SPDX-License-Identifier: MIT OR Apache-2.0

//! catt.cfg: paths, read, write, `-d` resolution and the config commands. Never the LAN: device
//! lookups are injected, and the binary runs only take paths that never browse.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::Command;

use batt::config::{
    Config, ConfigError, config_dir_linux, config_dir_macos, config_dir_windows, del_alias_in,
    del_default_in, resolve, set_alias_in, set_default_in,
};
use batt::discovery::{Device, DiscoveryError};

/// What catt (configparser) writes after `set_default` and two `set_alias`.
const CATT_WRITTEN: &str =
    "[options]\ndevice = Den TV 2\n\n[aliases]\nden = Den TV 2\nkitchen = 192.168.1.50\n\n";

fn dev(name: &str) -> Device {
    Device {
        host: "192.168.1.68".into(),
        port: 8009,
        uuid: None,
        model_name: None,
        friendly_name: name.into(),
        manufacturer: None,
    }
}

fn cfg_file(text: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catt").join("catt.cfg");
    if !text.is_empty() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
    }
    (dir, path)
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn ip_up(ip: &str) -> bool {
    ip == "192.168.1.68"
}

fn browse() -> Result<Vec<Device>, DiscoveryError> {
    Ok(vec![dev("Den TV 2"), dev("Kitchen")])
}

fn no_browse() -> Result<Vec<Device>, DiscoveryError> {
    panic!("browsed")
}

#[test]
fn ac1_paths() {
    let home = || Some(PathBuf::from("/h"));
    assert_eq!(
        config_dir_linux(Some("/x".into()), home()),
        Some(PathBuf::from("/x/catt"))
    );
    assert_eq!(
        config_dir_linux(None, home()),
        Some(PathBuf::from("/h/.config/catt"))
    );
    assert_eq!(
        config_dir_linux(Some("".into()), home()),
        Some(PathBuf::from("/h/.config/catt"))
    );
    assert_eq!(config_dir_linux(None, None), None);
    assert_eq!(
        config_dir_linux(Some("/x".into()), None),
        Some(PathBuf::from("/x/catt"))
    );
    assert_eq!(
        config_dir_macos(home()),
        Some(PathBuf::from("/h/Library/Application Support/catt"))
    );
    assert_eq!(config_dir_macos(None), None);
    assert_eq!(
        config_dir_windows(Some(r"C:\A".into()), home()),
        Some(Path::new(r"C:\A").join("catt"))
    );
    assert_eq!(
        config_dir_windows(None, home()),
        Some(PathBuf::from("/h/catt"))
    );
    assert_eq!(config_dir_windows(None, None), None);
    assert_eq!(
        config_dir_windows(Some("".into()), home()),
        Some(PathBuf::from("/h/catt"))
    );
}

#[test]
fn ac1_missing_reads_empty_and_save_creates_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a/b/catt.cfg");
    let config = Config::load(&path).unwrap();
    assert_eq!(config.to_ini(), "[options]\n\n[aliases]\n\n");
    config.save(&path).unwrap();
    assert_eq!(read(&path), "[options]\n\n[aliases]\n\n");
}

#[test]
fn ac2_read() {
    let text = "# top comment\n\n[options]\nDevice = Den TV 2\n; c\n\n[aliases]\nDen = Den TV 2\nx: y\n  # indented comment\n[other]\nKeep=Me Too\n";
    let config = Config::parse(text).unwrap();
    assert_eq!(config.get("options", "device").as_deref(), Some("Den TV 2"));
    assert_eq!(config.get("aliases", "den").as_deref(), Some("Den TV 2"));
    assert_eq!(config.get("aliases", "DEN").as_deref(), Some("Den TV 2"));
    assert_eq!(config.get("aliases", "x").as_deref(), Some("y"));
    assert_eq!(
        config.to_ini(),
        "[options]\ndevice = Den TV 2\n\n[aliases]\nden = Den TV 2\nx = y\n\n[other]\nkeep = Me Too\n\n"
    );
    // Neither section: both added, after what is there.
    assert_eq!(
        Config::parse("[other]\na = b\n").unwrap().to_ini(),
        "[other]\na = b\n\n[options]\n\n[aliases]\n\n"
    );
    // A multi-line value round-trips.
    let multi = "[other]\nk = a\n\tb\n\n[options]\n\n[aliases]\n\n";
    let config = Config::parse(multi).unwrap();
    assert_eq!(config.get("other", "k").as_deref(), Some("a\nb"));
    assert_eq!(config.to_ini(), multi);
    // What configparser refuses is an error, never a dropped line.
    for bad in [
        "a = b\n",
        "[options]\njunk\n",
        "[options]\n= x\n",
        "[a]\n[a]\n",
        "[a]\nk = 1\nK = 2\n",
        "[]\n",
    ] {
        assert!(
            matches!(Config::parse(bad), Err(ConfigError::Parse { .. })),
            "{bad:?}"
        );
    }
}

#[test]
fn ac2_other_section_survives_load_save() {
    // `%` text in a section catt never reads (configparser stores it raw) is written back as is,
    // on a key's first line and on a continuation line.
    let (_dir, path) =
        cfg_file("[aliases]\nDen = Den TV 2\n[other]\nk = V\np = 50% %(x)s a%%%b\n\t1%% 2%\n");
    set_default_in(&path, Some("Den TV 2"), true, &ip_up, &browse).unwrap();
    assert_eq!(
        read(&path),
        "[aliases]\nden = Den TV 2\n\n[other]\nk = V\np = 50% %(x)s a%%%b\n\t1%% 2%\n\n[options]\ndevice = Den TV 2\n\n"
    );
    assert_eq!(
        Config::load(&path).unwrap().get("other", "p").as_deref(),
        Some("50% %(x)s a%%b\n1% 2%")
    );
}

#[test]
fn ac3_write_text_and_round_trip() {
    let (_dir, path) = cfg_file(CATT_WRITTEN);
    let config = Config::load(&path).unwrap();
    assert_eq!(config.to_ini(), CATT_WRITTEN);
    config.save(&path).unwrap();
    assert_eq!(read(&path), CATT_WRITTEN);

    del_default_in(&path).unwrap();
    assert_eq!(
        read(&path),
        "[options]\n\n[aliases]\nden = Den TV 2\nkitchen = 192.168.1.50\n\n"
    );
    del_alias_in(&path, Some("Den TV 2"), true, &ip_up, &browse).unwrap();
    assert_eq!(
        read(&path),
        "[options]\n\n[aliases]\nkitchen = 192.168.1.50\n\n"
    );
    // `%` is written as configparser's `%%` and read back as `%`; the temp file is gone.
    set_alias_in(&path, "tv", Some("Den TV 2"), true, &ip_up, &|| {
        Ok(vec![dev("Den TV 2"), dev("TV 100%")])
    })
    .unwrap();
    set_default_in(&path, Some("TV 100%"), true, &ip_up, &|| {
        Ok(vec![dev("TV 100%")])
    })
    .unwrap();
    assert_eq!(
        read(&path),
        "[options]\ndevice = TV 100%%\n\n[aliases]\nkitchen = 192.168.1.50\ntv = Den TV 2\n\n"
    );
    assert_eq!(
        Config::load(&path)
            .unwrap()
            .get("options", "device")
            .as_deref(),
        Some("TV 100%")
    );
    // A read-only catt.cfg is refused and left as it was (catt's open("w") fails too).
    let locked = read(&path);
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&path, perms.clone()).unwrap();
    assert!(matches!(del_default_in(&path), Err(ConfigError::Io { .. })));
    assert_eq!(read(&path), locked);
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(&path, perms).unwrap();
    // alias_of compares the read (unescaped) value, so the `%` device's alias is found.
    let percent = || -> Result<Vec<Device>, DiscoveryError> { Ok(vec![dev("TV 100%")]) };
    set_alias_in(&path, "pc", Some("TV 100%"), true, &ip_up, &percent).unwrap();
    assert!(read(&path).contains("pc = TV 100%%\n"));
    del_alias_in(&path, Some("TV 100%"), true, &ip_up, &percent).unwrap();
    assert!(!read(&path).contains("pc ="));
    assert_eq!(
        std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
        1
    );
    // Comments are not kept, as catt.
    let (_dir, path) = cfg_file("# mine\n[options]\ndevice = X\n");
    del_default_in(&path).unwrap();
    assert_eq!(read(&path), "[options]\n\n[aliases]\n\n");
}

#[test]
fn save_refuses_what_would_not_read_back() {
    let (_dir, path) = cfg_file(CATT_WRITTEN);
    for name in ["a=b", "a:b", "[x]", "#x", " x", "a\nb", ""] {
        let err = set_alias_in(&path, name, Some("Den TV 2"), true, &ip_up, &browse);
        assert!(matches!(err, Err(ConfigError::Unwritable)), "{name:?}");
    }
    assert_eq!(read(&path), CATT_WRITTEN);
}

#[test]
fn ac4_resolve() {
    let config = Config::parse("[aliases]\nden = Den TV 2\nhome = den\n").unwrap();
    let with_default = |d: &str| {
        Config::parse(&format!(
            "[options]\ndevice = {d}\n[aliases]\nden = Den TV 2\n"
        ))
        .unwrap()
    };
    let cases: &[(Option<&str>, &Config, Option<&str>)] = &[
        (Some("192.168.1.68"), &config, Some("192.168.1.68")),
        (Some("::1"), &config, Some("::1")),
        (Some("DEN"), &config, Some("Den TV 2")),
        (Some("den"), &config, Some("Den TV 2")),
        (Some("Kitchen"), &config, Some("Kitchen")),
        // One step only: an alias's value is not looked up again.
        (Some("home"), &config, Some("den")),
        (None, &config, None),
        (Some(""), &config, None),
        (None, &with_default("Kitchen"), Some("Kitchen")),
        (None, &with_default("Den"), Some("Den TV 2")),
        (Some(""), &with_default("Den"), Some("Den TV 2")),
        (Some("Office"), &with_default("Den"), Some("Office")),
        (None, &with_default(""), None),
    ];
    for (flag, config, want) in cases {
        assert_eq!(resolve(*flag, config).as_deref(), *want, "{flag:?}");
    }
}

#[test]
fn ac5_set_default_and_alias() {
    let (_dir, path) = cfg_file("");
    set_default_in(&path, Some("Den TV 2"), true, &ip_up, &browse).unwrap();
    assert_eq!(read(&path), "[options]\ndevice = Den TV 2\n\n[aliases]\n\n");
    set_default_in(&path, Some("192.168.1.68"), true, &ip_up, &no_browse).unwrap();
    assert_eq!(
        Config::load(&path)
            .unwrap()
            .get("options", "device")
            .as_deref(),
        Some("192.168.1.68")
    );

    set_alias_in(&path, "Den", Some("Den TV 2"), true, &ip_up, &browse).unwrap();
    assert_eq!(
        read(&path),
        "[options]\ndevice = 192.168.1.68\n\n[aliases]\nden = Den TV 2\n\n"
    );
    // Re-aliasing the device replaces its alias.
    set_alias_in(&path, "a", Some("Den TV 2"), true, &ip_up, &browse).unwrap();
    set_alias_in(&path, "b", Some("Den TV 2"), true, &ip_up, &browse).unwrap();
    assert_eq!(
        read(&path),
        "[options]\ndevice = 192.168.1.68\n\n[aliases]\nb = Den TV 2\n\n"
    );
}

#[test]
fn ac5_device_must_be_from_cli_and_exist() {
    let (_dir, path) = cfg_file("[options]\ndevice = Den TV 2\n");
    let before = read(&path);
    let msg = |r: Result<(), ConfigError>| r.unwrap_err().to_string();
    let none = "No device specified. Use: batt -d <device> <command>";
    // A config default (selected, but not from the command line) does not count.
    assert_eq!(
        msg(set_default_in(
            &path,
            Some("Den TV 2"),
            false,
            &ip_up,
            &no_browse
        )),
        none
    );
    assert_eq!(
        msg(set_alias_in(
            &path,
            "x",
            Some("Den TV 2"),
            false,
            &ip_up,
            &no_browse
        )),
        none
    );
    assert_eq!(
        msg(del_alias_in(
            &path,
            Some("Den TV 2"),
            false,
            &ip_up,
            &no_browse
        )),
        none
    );
    assert_eq!(
        msg(set_default_in(&path, None, false, &ip_up, &no_browse)),
        none
    );
    assert_eq!(
        msg(set_default_in(&path, Some("Den TV"), true, &ip_up, &browse)),
        "Specified device \"Den TV\" not found"
    );
    // Exact match: case counts, and an empty LAN finds nothing.
    assert_eq!(
        msg(set_default_in(
            &path,
            Some("den tv 2"),
            true,
            &ip_up,
            &browse
        )),
        "Specified device \"den tv 2\" not found"
    );
    assert_eq!(
        msg(set_default_in(
            &path,
            Some("Den TV 2"),
            true,
            &ip_up,
            &|| Ok(vec![])
        )),
        "Specified device \"Den TV 2\" not found"
    );
    assert_eq!(
        msg(set_alias_in(
            &path,
            "x",
            Some("10.0.0.9"),
            true,
            &ip_up,
            &no_browse
        )),
        "No device found at 10.0.0.9"
    );
    let browse_fails = || -> Result<Vec<Device>, DiscoveryError> { Err(DiscoveryError::NoDevices) };
    assert!(set_default_in(&path, Some("Den TV 2"), true, &ip_up, &browse_fails).is_err());
    assert_eq!(read(&path), before);

    // The IP check is asked only for an IP.
    let asked = Cell::new(false);
    let ip_spy = |_: &str| {
        asked.set(true);
        true
    };
    set_alias_in(&path, "k", Some("Kitchen"), true, &ip_spy, &browse).unwrap();
    assert!(!asked.get());
}

#[test]
fn ac6_deletes() {
    let (_dir, path) = cfg_file("[options]\n[aliases]\nden = Den TV 2\n");
    let msg = |r: Result<(), ConfigError>| r.unwrap_err().to_string();
    assert_eq!(
        msg(del_default_in(&path)),
        "No default device is set, so none deleted"
    );
    assert_eq!(
        msg(del_alias_in(&path, Some("Kitchen"), true, &ip_up, &browse)),
        "No alias exists for \"Kitchen\", so none deleted"
    );
    // The device must exist, as for set_alias.
    assert_eq!(
        msg(del_alias_in(&path, Some("Attic"), true, &ip_up, &browse)),
        "Specified device \"Attic\" not found"
    );
    assert_eq!(
        msg(del_alias_in(
            &path,
            Some("192.168.1.9"),
            true,
            &ip_up,
            &browse
        )),
        "No device found at 192.168.1.9"
    );
    // The alias value is matched exactly.
    assert_eq!(
        msg(del_alias_in(
            &path,
            Some("192.168.1.68"),
            true,
            &ip_up,
            &browse
        )),
        "No alias exists for \"192.168.1.68\", so none deleted"
    );
    del_alias_in(&path, Some("Den TV 2"), true, &ip_up, &browse).unwrap();
    assert_eq!(
        Config::load(&path)
            .unwrap()
            .get("aliases", "den")
            .as_deref(),
        None
    );
    assert_eq!(
        ConfigError::Deprecated.to_string(),
        "DEPRECATED: Please use \"set_default\""
    );
}

/// The binary, on paths that never browse, with every OS's config folder in a temp dir.
fn batt(home: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_batt"))
        .args(args)
        .env("XDG_CONFIG_HOME", home)
        .env("HOME", home)
        .env("APPDATA", home)
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn ac6_binary_errors() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    for (args, err) in [
        (
            &["write_config"][..],
            "Error: DEPRECATED: Please use \"set_default\".\n",
        ),
        (
            &["del_default"],
            "Error: No default device is set, so none deleted.\n",
        ),
        (
            &["del_alias"],
            "Error: No device specified. Use: batt -d <device> <command>.\n",
        ),
        (
            &["-d", "", "set_default"],
            "Error: No device specified. Use: batt -d <device> <command>.\n",
        ),
    ] {
        assert_eq!(
            batt(home, args),
            (1, String::new(), err.to_owned()),
            "{args:?}"
        );
    }
    // Nothing was written by a failed command.
    assert!(std::fs::read_dir(home).unwrap().next().is_none());

    // The config default is found through XDG_CONFIG_HOME, and does not count as -d, empty or not.
    std::fs::create_dir_all(home.join("catt")).unwrap();
    std::fs::write(home.join("catt/catt.cfg"), "[options]\ndevice = Den TV 2\n").unwrap();
    for args in [&["set_alias", "den"][..], &["-d", "", "set_alias", "den"]] {
        let (code, _, err) = batt(home, args);
        assert_eq!(code, 1, "{args:?}");
        assert_eq!(
            err,
            "Error: No device specified. Use: batt -d <device> <command>.\n"
        );
    }
    // A config file batt cannot read fails the command; it is left as it was.
    std::fs::write(home.join("catt/catt.cfg"), "junk\n").unwrap();
    let (code, _, err) = batt(home, &["del_default"]);
    assert_eq!(code, 1);
    assert!(err.contains("catt.cfg: config file line 1:"), "{err}");
    assert_eq!(read(&home.join("catt/catt.cfg")), "junk\n");
}

/// `-d ALIAS` reaches the config commands resolved: an alias to an IP, probed on a local listener.
#[test]
fn ac5_binary_alias_resolves() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    std::fs::create_dir_all(home.join("catt")).unwrap();
    let cfg = home.join("catt/catt.cfg");
    std::fs::write(&cfg, "[aliases]\nden = 127.0.0.1\n").unwrap();
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_batt"))
            .args(args)
            .env("XDG_CONFIG_HOME", home)
            .env("HOME", home)
            .env("APPDATA", home)
            .env("BATT_CAST_PORT", &port)
            .output()
            .unwrap();
        (out.status.code().unwrap(), out.stdout, out.stderr)
    };
    assert_eq!(run(&["-d", "DEN", "set_default"]), (0, vec![], vec![]));
    assert_eq!(
        read(&cfg),
        "[aliases]\nden = 127.0.0.1\n\n[options]\ndevice = 127.0.0.1\n\n"
    );
    assert_eq!(run(&["-d", "den", "del_alias"]), (0, vec![], vec![]));
    assert_eq!(read(&cfg), "[aliases]\n\n[options]\ndevice = 127.0.0.1\n\n");
}
