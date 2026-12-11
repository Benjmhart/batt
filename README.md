# batt

A Rust drop-in replacement for [catt](https://github.com/skorokithakis/catt) (Cast All The Things):
the same commands, flags, config file and exit behaviour, so scripts that call `catt` work with `batt`.
Also a library (`batt`), used by [castiron](https://github.com/Benjmhart/castiron) as its Cast layer.

**Status: pre-alpha, private.** Nothing works yet. The repository stays private until it reaches catt
parity on real hardware; it is not published to crates.io (the package name is not final: `batt` is
taken there).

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

## Development

`mise run ci` is the whole gate (fmt, clippy, tests, an MSRV 1.85 check). One branch, `main`.
The plan lives in castiron's `bmad-output/` (Epic 17); stories name `Target repo: ../batt`.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option. Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this work, as defined in the Apache-2.0 license, shall be dual licensed as above, without
any additional terms or conditions.
