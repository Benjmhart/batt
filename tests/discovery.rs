// SPDX-License-Identifier: MIT OR Apache-2.0

//! Discovery and `scan` output over injected devices; never the LAN (no `browse` here).

use std::net::{IpAddr, TcpListener};
use std::time::Duration;

use batt::discovery::{
    Device, DiscoveryError, Json, SCAN_BANNER, collect, device_from_service, format_scan_text,
    is_ip_address, json_pretty, pick, port_from_env, probe_ip, scan_json,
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

    let global_v6 = device_from_service(&[ip("fe80::1"), ip("2001:db8::1")], 8009, &txt).unwrap();
    assert_eq!(global_v6.host, "2001:db8::1");

    let other = device_from_service(
        &[ip("10.0.0.2")],
        8009,
        &[("id", ID), ("fn", "X"), ("md", "Shield")],
    )
    .unwrap();
    assert_eq!(other.manufacturer.as_deref(), Some("Unknown manufacturer"));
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
        dev("Bedroom", "10.0.0.1", UUID),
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

    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let err = probe_ip("127.0.0.1", closed, Duration::from_secs(5)).unwrap_err();
    assert_eq!(err.to_string(), "No device found at 127.0.0.1");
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
}
