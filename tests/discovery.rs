// SPDX-License-Identifier: MIT OR Apache-2.0

//! Discovery and `scan` output over injected devices; never the LAN (no `browse` here).

use std::net::{IpAddr, TcpListener};
use std::time::Duration;

use batt::discovery::{
    Answer, Device, DiscoveryError, Json, SCAN_BANNER, collect, device_from_service,
    format_scan_text, gather, is_ip_address, json_pretty, pick, port_from_env, probe_ip, scan_json,
    scan_output, scan_to,
};

const ID: &str = "0123456789abcdef0123456789ABCDEF";
const UUID: &str = "01234567-89ab-cdef-0123-456789abcdef";

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

fn dev(name: &str, host: &str, uuid: &str) -> Device {
    Device {
        host: host.into(),
        port: 8009,
        uuid: Some(uuid.into()),
        model_name: Some("Chromecast".into()),
        friendly_name: name.into(),
        manufacturer: Some("Google Inc.".into()),
    }
}

#[test]
fn device_from_service_reads_the_txt_record() {
    let txt = [("id", ID), ("fn", "Den TV 2"), ("md", "Chromecast")];
    let d = device_from_service(&[ip("fe80::1"), ip("192.168.1.68")], 8009, &txt).unwrap();
    assert_eq!(d, dev("Den TV 2", "192.168.1.68", UUID));

    let host = |addrs: &[&str]| {
        let addrs: Vec<IpAddr> = addrs.iter().map(|a| ip(a)).collect();
        device_from_service(&addrs, 8009, &txt).unwrap().host
    };
    assert_eq!(host(&["fe80::1", "2001:db8::1"]), "2001:db8::1");
    assert_eq!(host(&["2001:db8::1", "10.0.0.2"]), "10.0.0.2");
    assert_eq!(host(&["169.254.3.4", "2001:db8::1"]), "2001:db8::1");
    assert_eq!(host(&["fe80::1", "169.254.3.4"]), "169.254.3.4");
    assert_eq!(host(&["fe80::1"]), "fe80::1");

    let other = device_from_service(
        &[ip("10.0.0.2")],
        8009,
        &[("id", ID), ("fn", "X"), ("md", "Shield")],
    )
    .unwrap();
    assert_eq!(other.manufacturer.as_deref(), Some("Unknown manufacturer"));

    let no_md = device_from_service(&[ip("10.0.0.2")], 8009, &[("id", ID), ("fn", "X")]).unwrap();
    assert_eq!(no_md.model_name, None);
    assert_eq!(
        format_scan_text(std::slice::from_ref(&no_md)),
        "10.0.0.2 - X - Unknown manufacturer None\n"
    );
    assert!(scan_json(&[no_md]).contains("\"model_name\": null,"));
}

#[test]
fn device_from_service_needs_a_valid_id() {
    let one = |id: Option<&str>| {
        let mut txt = vec![("fn", "Den")];
        txt.extend(id.map(|id| ("id", id)));
        device_from_service(&[ip("10.0.0.2")], 8009, &txt).and_then(|d| d.uuid)
    };
    assert_eq!(one(None), None);
    assert_eq!(one(Some("0123456789abcdef")), None);
    assert_eq!(one(Some("0123456789abcdef0123456789abcdeg")), None);
    assert_eq!(one(Some(UUID)).as_deref(), Some(UUID));
}

#[test]
fn device_from_service_needs_a_name_and_an_address() {
    let addrs = [ip("10.0.0.2")];
    assert_eq!(
        device_from_service(&addrs, 8009, &[("id", ID), ("md", "Chromecast")]),
        None
    );
    assert_eq!(
        device_from_service(&[], 8009, &[("id", ID), ("fn", "Den")]),
        None
    );
    // mdns-sd reads a valueless or non-UTF-8 `fn` as "".
    assert_eq!(
        device_from_service(&addrs, 8009, &[("id", ID), ("fn", "")]),
        None
    );
}

#[test]
fn collect_dedupes_by_uuid_and_sorts_by_name_bytes() {
    let a = "aaaaaaaa-0000-0000-0000-000000000000";
    let b = "bbbbbbbb-0000-0000-0000-000000000000";
    let events = vec![
        dev("alpha", "10.0.0.1", b),
        dev("Zeta", "10.0.0.8", a),
        dev("Zeta", "10.0.0.9", a),
    ];
    // Python sorts by code point: "Zeta" before "alpha".
    assert_eq!(
        collect(events),
        vec![dev("Zeta", "10.0.0.9", a), dev("alpha", "10.0.0.1", b)]
    );
}

#[test]
fn collect_keeps_arrival_order_for_equal_names() {
    let a = "aaaaaaaa-0000-0000-0000-000000000000";
    let b = "bbbbbbbb-0000-0000-0000-000000000000";
    let got = collect(vec![
        dev("Same", "10.0.0.2", b),
        dev("Same", "10.0.0.1", a),
        dev("Same", "10.0.0.3", b),
    ]);
    assert_eq!(
        got,
        vec![dev("Same", "10.0.0.3", b), dev("Same", "10.0.0.1", a)]
    );
}

fn answer(addrs: &[&str], name: &str, id: &str) -> Answer {
    let txt = [("id", id), ("fn", name), ("md", "Chromecast")];
    (
        addrs.iter().map(|a| ip(a)).collect(),
        8009,
        txt.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    )
}

#[test]
fn gather_builds_dedupes_and_stops_early() {
    let a = "aaaaaaaa000000000000000000000000";
    let b = "bbbbbbbb000000000000000000000000";
    let script = vec![
        answer(&["10.0.0.9"], "Zeta", a),
        (vec![ip("10.0.0.5")], 8009, vec![("id".into(), b.into())]), // no fn: skipped
        answer(&["10.0.0.1"], "alpha", b),
        answer(&["10.0.0.8"], "Zeta", a),
    ];
    let all = gather(script.clone(), |_| false);
    let hosts: Vec<&str> = all.iter().map(|d| d.host.as_str()).collect();
    assert_eq!(hosts, ["10.0.0.8", "10.0.0.1"]);

    // Stops at the first match: the later answers are never read.
    let mut read = 0;
    let found = gather(script.into_iter().inspect(|_| read += 1), |d| {
        d.friendly_name == "alpha"
    });
    assert_eq!(read, 3);
    assert_eq!(found.len(), 2);

    // Only a routable IPv4 match stops the wait (not link-local IPv6, global IPv6 or APIPA): a
    // later answer may bring the IPv4 address.
    let mut read = 0;
    let script = vec![
        answer(&["fe80::1"], "Den", a),
        answer(&["fe80::1", "2001:db8::1"], "Den", a),
        answer(&["169.254.1.1"], "Den", a),
        answer(&["fe80::1", "2001:db8::1", "10.0.0.4"], "Den", a),
        answer(&["10.0.0.6"], "Other", b),
    ];
    let found = gather(script.into_iter().inspect(|_| read += 1), |d| {
        d.friendly_name == "Den"
    });
    assert_eq!(read, 4);
    assert_eq!(pick(Some("Den"), &found).unwrap().host, "10.0.0.4");
}

#[test]
fn scan_output_text_json_and_empty() {
    let devs = [dev("Den TV 2", "192.168.1.68", UUID)];
    assert_eq!(
        scan_output(false, &devs).unwrap(),
        "192.168.1.68 - Den TV 2 - Google Inc. Chromecast\n"
    );
    assert!(matches!(
        scan_output(false, &[]),
        Err(DiscoveryError::NoDevices)
    ));
    assert_eq!(scan_output(true, &[]).unwrap(), "{}\n");
    let json = scan_output(true, &devs).unwrap();
    assert_eq!(json, scan_json(&devs) + "\n");
    assert!(!json.contains(SCAN_BANNER));
}

#[test]
fn scan_to_banner_then_devices() {
    let devs = vec![dev("Den TV 2", "192.168.1.68", UUID)];
    let run = |json: bool, found: Vec<Device>| {
        let mut out = Vec::new();
        let result = scan_to(json, || Ok(found), &mut out);
        (result, String::from_utf8(out).unwrap())
    };

    let (result, out) = run(false, devs.clone());
    assert!(result.is_ok());
    assert_eq!(
        out,
        "Scanning Chromecasts...\n192.168.1.68 - Den TV 2 - Google Inc. Chromecast\n"
    );

    // No devices: the banner, then the error (printed on stderr by the binary).
    let (result, out) = run(false, vec![]);
    assert!(matches!(result, Err(DiscoveryError::NoDevices)));
    assert_eq!(out, "Scanning Chromecasts...\n");

    // -j: no banner, so stdout is only the JSON.
    let (result, out) = run(true, devs.clone());
    assert!(result.is_ok());
    assert_eq!(out, scan_json(&devs) + "\n");
    let (result, out) = run(true, vec![]);
    assert!(result.is_ok());
    assert_eq!(out, "{}\n");

    // The banner is written before the browse, which can fail.
    let mut out = Vec::new();
    let failed = scan_to(false, || Err(DiscoveryError::NoDevices), &mut out);
    assert!(failed.is_err());
    assert_eq!(out, b"Scanning Chromecasts...\n");
}

#[test]
fn scan_text_lines() {
    assert_eq!(SCAN_BANNER, "Scanning Chromecasts...");
    let devs = [
        dev("Den TV 2", "192.168.1.68", UUID),
        dev("Kitchen", "192.168.1.70", UUID),
    ];
    assert_eq!(
        format_scan_text(&devs),
        "192.168.1.68 - Den TV 2 - Google Inc. Chromecast\n\
         192.168.1.70 - Kitchen - Google Inc. Chromecast\n"
    );
    assert_eq!(format_scan_text(&[]), "");
}

#[test]
fn no_devices_error_text() {
    assert_eq!(DiscoveryError::NoDevices.to_string(), "No devices found");
}

#[test]
fn scan_json_is_pythons_dumps_indent_4() {
    assert_eq!(scan_json(&[]), "{}");
    let devs = [
        dev("Den TV 2", "192.168.1.68", UUID),
        dev("Caf\u{e9} \u{1f600}", "10.0.0.5", UUID),
    ];
    let expected = r#"{
    "Den TV 2": {
        "host": "192.168.1.68",
        "port": 8009,
        "uuid": "01234567-89ab-cdef-0123-456789abcdef",
        "model_name": "Chromecast",
        "friendly_name": "Den TV 2",
        "manufacturer": "Google Inc."
    },
    "Caf\u00e9 \ud83d\ude00": {
        "host": "10.0.0.5",
        "port": 8009,
        "uuid": "01234567-89ab-cdef-0123-456789abcdef",
        "model_name": "Chromecast",
        "friendly_name": "Caf\u00e9 \ud83d\ude00",
        "manufacturer": "Google Inc."
    }
}"#;
    assert_eq!(scan_json(&devs), expected);
}

#[test]
fn scan_json_duplicate_name_keeps_first_position_last_values() {
    let devs = [
        dev("A", "1.1.1.1", UUID),
        dev("B", "2.2.2.2", UUID),
        dev("A", "3.3.3.3", UUID),
    ];
    let out = scan_json(&devs);
    assert!(out.find("\"A\"").unwrap() < out.find("\"B\"").unwrap());
    assert!(out.contains("\"host\": \"3.3.3.3\""));
    assert!(!out.contains("1.1.1.1"));
}

#[test]
fn json_pretty_other_values() {
    let v = Json::Obj(vec![
        (
            "l".into(),
            Json::List(vec![Json::Float(3.0), Json::Bool(true), Json::Null]),
        ),
        ("e".into(), Json::List(vec![])),
        ("s".into(), Json::Str("a\"b\\\n\u{7f}".into())),
    ]);
    assert_eq!(
        json_pretty(&v),
        "{\n    \"l\": [\n        3.0,\n        true,\n        null\n    ],\n    \"e\": [],\n    \"s\": \"a\\\"b\\\\\\n\\u007f\"\n}"
    );
}

#[test]
fn pick_by_name_or_first() {
    let devs = [
        dev("Den TV 2", "10.0.0.2", UUID),
        dev("Bedroom", "10.0.0.9", UUID), // first by name, last by host
    ];
    assert_eq!(pick(None, &devs).unwrap().friendly_name, "Bedroom");
    assert_eq!(pick(Some("Den TV 2"), &devs).unwrap().host, "10.0.0.2");
    let miss = pick(Some("den tv 2"), &devs).unwrap_err();
    assert_eq!(miss.to_string(), "Specified device \"den tv 2\" not found");
    assert!(matches!(pick(None, &[]), Err(DiscoveryError::NoDevices)));
}

#[test]
fn probe_ip_connects_or_fails() {
    let open = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = open.local_addr().unwrap().port();
    let d = probe_ip("127.0.0.1", port, Duration::from_secs(5)).unwrap();
    assert_eq!(
        (d.host.as_str(), d.port, d.friendly_name.as_str()),
        ("127.0.0.1", port, "127.0.0.1")
    );
    assert_eq!((d.uuid, d.model_name, d.manufacturer), (None, None, None));

    // Port 0 never accepts a connection, so no other test can make this one pass.
    let err = probe_ip("127.0.0.1", 0, Duration::from_secs(5)).unwrap_err();
    assert_eq!(err.to_string(), "No device found at 127.0.0.1");
    let err = probe_ip("den", port, Duration::from_secs(5)).unwrap_err();
    assert_eq!(err.to_string(), "No device found at den");
}

#[test]
fn ip_addresses() {
    for s in ["10.0.0.1", "::1", "fe80::1"] {
        assert!(is_ip_address(s), "{s}");
    }
    for s in ["den", "1.2.3", ""] {
        assert!(!is_ip_address(s), "{s}");
    }
}

#[test]
fn cast_port_from_env() {
    assert_eq!(port_from_env(None), 8009);
    assert_eq!(port_from_env(Some("9000")), 9000);
    assert_eq!(port_from_env(Some("junk")), 8009);
    assert_eq!(port_from_env(Some("0")), 8009);
    assert_eq!(port_from_env(Some("70000")), 8009);
}

#[test]
fn mdns_error_text() {
    let e = DiscoveryError::from(mdns_sd::Error::Msg("bind failed".into()));
    assert_eq!(e.to_string(), "mDNS browse failed: bind failed");
}

#[test]
fn json_floats_and_escapes_as_python() {
    let f = |x: f64| json_pretty(&Json::Float(x));
    assert_eq!(f(1e16), "1e+16");
    assert_eq!(f(1.5e300), "1.5e+300");
    assert_eq!(f(1e-7), "1e-07");
    assert_eq!(f(0.0001), "0.0001");
    assert_eq!(f(1e15), "1000000000000000.0");
    assert_eq!(f(-2.5), "-2.5");
    assert_eq!(f(f64::NAN), "NaN");
    assert_eq!(f(f64::NEG_INFINITY), "-Infinity");
    assert_eq!(
        json_pretty(&Json::Str("\r\t\u{8}\u{c}\u{1}".into())),
        "\"\\r\\t\\b\\f\\u0001\""
    );
}
