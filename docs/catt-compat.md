# catt compatibility

batt aims to be a drop-in replacement for catt 0.13.3 (`skorokithakis/catt` at `73529dd`). One row per catt command
and per flag. Line numbers are `catt/cli.py` at that commit.

- **Exit codes:** `0` success; `1` the command failed (`Error: <message>.` on stderr); `2` a usage error (unknown
  command or flag, a bad or missing argument; usage text and `error: ...` on stderr). batt's usage text is clap's,
  not click's: scripts should test the exit code, not the text.
- **Non-UTF-8 arguments:** only file names (`cast VIDEO_URL`, `-s`) may be non-UTF-8. Anywhere else (`-d`, `-l`,
  the `cast_site`/`add`/`remove` URL, `set_alias NAME`) one is a usage error, exit 2, where catt (Python) fails the
  command, exit 1. Deviation (planned): device names, titles and URLs are text.
- **Test:** filled in by 17.13 (`tests/compat.rs`). Until then `tests/cli.rs` proves that every row parses.
- **Status:** `parses` (17.1: accepted with catt's arguments, the command is a stub that fails `not implemented
  yet`), `deviation (planned)` (batt will deliberately differ, reason given), and later `same` or `deviation`.

## Global options and argument types

| Option | catt | batt (planned) | Exit | Story | Test | Status |
|---|---|---|---|---|---|---|
| `-d/--device NAME_OR_IP` | device by name, alias or IP; before the command only; else the config default (`:161`, `:168-173`) | same; `-d` after the command is a usage error | 2 if misplaced | 17.4 | | parses |
| `-h/--help` | help, exit 0, global or per command (`:157`) | same | 0 | 17.1 | | parses |
| `--version` | `catt v<version>, <codename>.` (`:162-166`); no `-V`; eager: printed even when other arguments follow | `batt v<version>, <codename>.`; `-V` is a usage error; not eager: with a bad argument after it (`--version nosuch`) the usage error wins, exit 2 | 0 | 17.1 | | parses |
| (no command) | bare `catt`: help on stderr, exit 2 (click 8.2); `catt -d X`: `Missing command.` usage error, exit 2 | same: bare `batt` lists the commands on stderr; `batt -d X` prints a usage line and `error: missing command` | 2 | 17.1 | | parses |
| TIME | `S`, `M:S`, `H:M:S` of integers, no part above 59 when more than one (`:49-60`); parts read by Python `int()` (sign, whitespace, `_`), so `1:-5` is 55 s | same, including signed parts, ASCII digits only (seconds as `i64`; beyond `i64` is a usage error) | 2 if bad | 17.1 | | parses |
| LVL | integer 0-100 (`:234`, `:520`), read by Python `int()` | same, ASCII digits only | 2 if out of range | 17.1 | | parses |
| DELTA | integer 1-100, default 10 (`:529`, `:539`), read by Python `int()` | same, ASCII digits only | 2 if out of range | 17.1 | | parses |
| MUTED | click BOOL (`true/false 1/0 yes/no y/n t/f on/off`), default true (`:548`) | same, case-insensitive | 2 if bad | 17.1 | | parses |

## Commands

| Command / flag | catt | batt (planned) | Exit | Story | Test | Status |
|---|---|---|---|---|---|---|
| `cast VIDEO_URL` | play a URL (site URLs via yt-dlp, YouTube in the YouTube app) or a local file served over HTTP; `-` reads the URL from stdin (`:176-357`, `:89-101`) | direct media URLs and local files in the Default Media Receiver (DMR) | 0, 1 | 17.7 | | parses |
| `cast` site and YouTube URLs | YouTube in the YouTube app; other sites through yt-dlp (`:267-277`) | every site URL, YouTube included, resolved by the `yt-dlp` binary and played in the DMR | 0, 1 | 17.9 | | deviation (planned): one receiver for everything; no YouTube app controller |
| `cast -s/--subtitles SUB` | srt/vtt/ttml file or URL; missing file is an error (`:178-184`, `:111-122`) | same; SRT converted to WebVTT and served | 1 if bad | 17.8 | | parses |
| `cast -f/--force-default` | use the DMR instead of a site's own app (`:185-190`) | accepted, does nothing (batt always uses the DMR) | 0 | 17.7 | | deviation (planned): always the DMR, so nothing to force |
| `cast -r/--random-play` | random playlist entry (`:191-196`) | same, through yt-dlp | 0, 1 | 17.9 | | parses |
| `cast --no-subs` | do not look for subtitles next to a local file (`:197-202`) | same | 0 | 17.8 | | parses |
| `cast -n/--no-playlist` | only the video when a URL names video and playlist (`:203-208`) | same, through yt-dlp | 0, 1 | 17.9 | | parses |
| `cast -y/--ytdl-option OPT` | repeatable `key=value` passed to yt-dlp's Python API; `[a, b]` lists, `true`/`false`; implies `-f` (`:209-217`, `:66-81`) | parsed the same; keys map to `yt-dlp` command-line flags through a fixed table; an unknown key is an error | 2 if not `key=value`; 1 unknown key | 17.9 | | deviation (planned): batt runs the yt-dlp binary, which takes flags, not Python option names |
| `cast -t/--seek-to TIME` | start position (`:218-224`) | same | 2 if bad | 17.7 | | parses |
| `cast -l/--title TITLE` | title on the device (`:225-230`) | same | 0 | 17.7 | | parses |
| `cast -v/--volume LVL` | volume before playing (`:231-237`) | same | 2 if out of range | 17.7 | | parses |
| `cast -b/--block` | wait until playback ends (`:238-245`) | same | 0, 1 | 17.7 | | parses |
| `cast --stream-type NONE\|BUFFERED\|LIVE` | case-insensitive stream type (`:246-250`, `:86`) | same | 2 if bad | 17.7 | | parses |
| `cast_site URL` | show a web page through the DashCast app (`:388-399`); `-` reads the URL from stdin, a local file is an error (`:89-101`) | same, DashCast (`84912283`), the one non-DMR app; owner-gated | 0, 1 | 17.12 | | deviation (planned): owner-gated, may be cancelled |
| `add VIDEO_URL` | add to the YouTube app's queue, YouTube only (`:402-423`); `-` reads the URL from stdin, a local file is an error (`:89-101`) | add any URL to the DMR queue (`QUEUE_INSERT`) | 0, 1 | 17.10 | | deviation (planned): DMR queue, any URL |
| `add -n/--play-next` | insert after the current video (`:404-409`) | same, on the DMR queue | 0, 1 | 17.10 | | deviation (planned): DMR queue |
| `remove VIDEO_URL` | remove from the YouTube queue (`:426-439`); `-` reads the URL from stdin, a local file is an error (`:89-101`) | remove from the DMR queue (`QUEUE_REMOVE`) | 0, 1 | 17.10 | | deviation (planned): DMR queue, any URL |
| `clear` | empty the YouTube queue (`:442-446`) | empty the DMR queue | 0, 1 | 17.10 | | deviation (planned): DMR queue |
| `pause` | pause (`:449-453`) | same | 0, 1 | 17.5 | | parses |
| `play` | resume (`:456-460`) | same | 0, 1 | 17.5 | | parses |
| `play_toggle` | toggle play and pause (`:463-467`) | same | 0, 1 | 17.5 | | parses |
| `stop` | stop and close the app (`:470-481`) | same | 0, 1 | 17.5 | | parses |
| `stop -f/--force` | launch a dummy app before stopping (`:471-477`) | same | 0, 1 | 17.5 | | parses |
| `rewind [TIME]` | back by TIME, default 30 s (`:484-491`) | same | 0, 1, 2 | 17.5 | | parses |
| `ffwd [TIME]` | forward by TIME, default 30 s (`:494-501`) | same | 0, 1, 2 | 17.5 | | parses |
| `seek TIME` | jump to TIME (`:504-509`) | same | 0, 1, 2 | 17.5 | | parses |
| `skip` | skip to the end (`:512-516`) | same | 0, 1 | 17.5 | | parses |
| `volume LVL` | set volume (`:519-524`) | same | 0, 1, 2 | 17.5 | | parses |
| `volumeup [DELTA]` | volume up by DELTA (`:527-534`) | same | 0, 1, 2 | 17.5 | | parses |
| `volumedown [DELTA]` | volume down by DELTA (`:537-544`) | same | 0, 1, 2 | 17.5 | | parses |
| `volumemute [MUTED]` | mute or unmute (`:547-552`) | same | 0, 1, 2 | 17.5 | | parses |
| `status` | short status of what plays (`:555-559`) | same format | 0, 1 | 17.6 | | parses |
| `info` | every status field as `key: value` (`:562-580`) | same format | 0, 1 | 17.6 | | parses |
| `info -j/--json-output` | status as JSON; `{}` when nothing plays (`:563`, `:566-577`) | same | 0 | 17.6 | | parses |
| `scan` | `host - name - manufacturer model` per device; none found is an error (`:583-612`) | same | 0, 1 | 17.3 | | parses |
| `scan -j/--json-output` | devices as JSON keyed by name (`:586`, `:592-605`) | same | 0 | 17.3 | | parses |
| `save [PATH]` | save playback state to PATH or the config dir; confirm overwrite (`:615-637`); an existing unwritable PATH is a click usage error, exit 2 (`click.Path(writable=True)`, `:617`) | same, but PATH checks are user errors (17.1 Dev Notes): exit 1 where catt exits 2 | 0, 1 | 17.11 | | parses |
| `restore [PATH]` | restore saved state (`:640-662`); a missing PATH is a click usage error, exit 2 (`click.Path(exists=True)`, `:642`) | same, but PATH checks are user errors (17.1 Dev Notes): exit 1 where catt exits 2 | 0, 1 | 17.11 | | parses |
| `subs [TRACK_ID]` | enable a subtitle track; no arguments prints a hint; `-n`, `-l` and TRACK_ID may be combined and run in that order (`:360-385`) | same | 0, 1, 2 | 17.8 | | parses |
| `subs -n/--off` | hide subtitles (`:362`) | same | 0, 1 | 17.8 | | parses |
| `subs -l/--list` | list text tracks, `id<TAB>name` (`:363`) | same | 0, 1 | 17.8 | | parses |
| `write_config` | deprecated: always fails pointing to `set_default` (`:665-667`) | same | 1 | 17.4 | | parses |
| `set_default` | make the `-d` device the default in `catt.cfg` (`:670-683`) | same, in catt's own `catt.cfg` | 0, 1 | 17.4 | | parses |
| `del_default` | delete the default; error if none (`:686-693`) | same | 0, 1 | 17.4 | | parses |
| `set_alias NAME` | alias for the `-d` device (`:696-716`) | same | 0, 1, 2 | 17.4 | | parses |
| `del_alias` | delete the `-d` device's alias; error if none (`:719-735`) | same | 0, 1 | 17.4 | | parses |
