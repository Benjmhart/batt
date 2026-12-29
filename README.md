# batt

A Rust drop-in replacement for [catt](https://github.com/skorokithakis/catt) (Cast All The Things):
the same commands, flags, config file and exit behaviour, so scripts that call `catt` work with `batt`.
Also a library (`batt`) that speaks the Cast v2 protocol.

**Status: 0.1.0, early.** The casting and control commands were run on one real device, a Google TV Streamer, on 2026-12-29
([docs/hardware-checks.md](https://github.com/Benjmhart/batt/blob/main/docs/hardware-checks.md)); other
Cast devices are untested. The API may still change.

```
cargo install batt-cast
```

- Talks to Google's Default Media Receiver over Cast v2 (TLS, port 8009), discovery over mDNS.
- Site URLs are resolved by running the `yt-dlp` binary (`yt-dlp` must be on `PATH`).
- Written fresh in Rust. catt was read for its behaviour and command-line surface only; no code was
  translated from it.

## Usage

```
batt [-d NAME_OR_IP] <command> [arguments]
```

The commands and flags are catt's, spelled the same (`play_toggle`, not `play-toggle`); `-d` goes before
the command. `batt --help` lists them, `batt <command> --help` explains one. Exit codes: `0` success,
`1` the command failed (`Error: <message>.` on stderr), `2` a usage error. Where batt deliberately
differs from catt, and which commands work yet, is in [docs/catt-compat.md](docs/catt-compat.md).

```
batt scan
batt -d "Living Room" cast movie.mkv -t 1:30
batt -d 192.168.1.20 volume 40
batt -d "Living Room" set_default
```

## Library

The package is `batt-cast` (`batt` on crates.io is an unrelated crate), the library crate is `batt`,
MSRV 1.85: `cargo add batt-cast`, then `use batt::castv2`. Its API is `batt::castv2`: connect to a Cast device (TLS,
port 8009), launch or join an app by ID, load media with WebVTT text tracks, pause, play, seek, stop,
read the media status, receive the statuses the device pushes, and talk to any app on its own JSON
namespaces. The crate root adds `batt::launch_within` (a launch under the caller's own deadline,
which can only shorten the client's timeout) and `batt::DEFAULT_MEDIA_RECEIVER`. Every request to
the device is bounded by a timeout and safe to drop; errors are `castv2::CastError`. The other
modules serve the `batt` binary and may change without notice.
`examples/castiron_shape.rs` shows castiron's player backend over it.

```rust
use batt::castv2::{CastClient, LoadRequest};
use std::time::Duration;

let client = CastClient::connect("192.168.1.68", Duration::from_secs(30)).await?;
let dmr = batt::launch_within(&client, batt::DEFAULT_MEDIA_RECEIVER, Duration::from_secs(10)).await?;
let req = LoadRequest {
    content_id: "http://192.168.1.10:8010/movie.mp4".into(),
    content_type: "video/mp4".into(),
    title: "A movie".into(),
    autoplay: true,
    ..LoadRequest::default()
};
if let Some(status) = client.load(&dmr, &req).await? {
    client.pause(&dmr, status.media_session_id).await?;
}
```

## Development

`mise run ci` is the whole gate (fmt, clippy, tests, an MSRV 1.85 check). One branch, `main`.
The plan lives in castiron's `bmad-output/` (Epic 17); stories name `Target repo: ../batt`.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option. Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this work, as defined in the Apache-2.0 license, shall be dual licensed as above, without
any additional terms or conditions.
