# catt compatibility

batt aims to be a drop-in replacement for catt 0.13.3 (`skorokithakis/catt` at `73529dd`). One row per catt command
and per flag. Line numbers are `catt/cli.py` at that commit.

- **Exit codes:** `0` success; `1` the command failed (`Error: <message>.` on stderr); `2` a usage error (unknown
  command or flag, a bad or missing argument; usage text and `error: ...` on stderr). batt's usage text is clap's,
  not click's: scripts should test the exit code, not the text.
- **Test:** the row's test in `tests/compat.rs`, which runs `batt` against a pretend device. A test there fails when
  a row has no test, a test has no row, or a catt command or flag has no row. It covers the row's subject; some of the
  finer points are tested only by the story's own tests (`tests/cast.rs`, `tests/subs.rs`, `tests/ytdlp.rs`, the unit
  tests of `src/`).
- **Status:** `same`, or `deviation: <reason>`. `same` is about the row's own subject: the differences that belong
  to no one flag have their rows at the end.
- **Side by side:** `tools/catt-diff` runs catt and batt with the same arguments against `examples/fake_device.rs` on
  127.0.0.2 and fails on any difference that `tools/catt-diff.expected` does not list with its row (named by its test).
  What has no case in `tools/catt-diff.cases` has its catt side from reading the source of catt and pychromecast, not
  from a run: `-h`, `--version`, no command, usage errors and the values each argument type refuses, `-d` with a name,
  an alias or the default, no `-d`, `scan`, the YouTube app, `restore_other_app`, arguments that are not UTF-8,
  `image_never_fetched`, and what the fake device never sends (`extendedStatus`, a whole-number volume, an app without
  its ids). `cast -r` and `cast -n` have cases, but none that shows which entry `-r` takes or what `-n` changes.

## Global options and argument types

| Option | catt | batt | Exit | Story | Test | Status |
|---|---|---|---|---|---|---|
| `-d/--device NAME_OR_IP` | device by name, alias or IP; before the command only; else the config default (`:161`, `:168-173`) | same; `-d` after the command is a usage error; a scoped IPv6 address (`fe80::1%eth0`) is read as a name | 0; 1 no such device; 2 if misplaced | 17.4 | `opt_device` | deviation: a scoped IPv6 address is a name to batt (catt takes it as an address, which its Cast client then refuses) |
| `-h/--help` | help, exit 0, global or per command (`:157`) | same flags, batt's own wording | 0 | 17.1 | `opt_help` | deviation: the text is clap's, not click's; the exit code is catt's |
| `--version` | `catt v<version>, <codename>.` (`:162-166`); no `-V`; eager: printed even when other arguments follow | `batt v<version>, <codename>.`; `-V` is a usage error; not eager: with a bad argument after it (`--version nosuch`) the usage error wins, exit 2 | 0; 2 with a bad argument | 17.1 | `opt_version` | deviation: it says `batt` and batt's version, and a usage error after it wins: clap reads the whole line first |
| (no command) | bare `catt`: help on stderr, exit 2 (click 8.2); `catt -d X`: `Missing command.` usage error, exit 2 | same: bare `batt` lists the commands on stderr; `batt -d X` prints a usage line and `error: missing command` | 2 | 17.1 | `no_command` | deviation: the text is clap's, not click's; the exit code is catt's |
| TIME | `S`, `M:S`, `H:M:S` of integers, no part above 59 when more than one (`:49-60`); parts read by Python `int()` (sign, whitespace, `_`), so `1:-5` is 55 s | same, including signed parts, ASCII digits only (seconds as `i64`; beyond `i64` is a usage error) | 2 if bad | 17.1 | `type_time` | deviation: only ASCII digits are read (Python's `int()` also takes other scripts' digits): a Rust parser, and no script writes those |
| LVL | integer 0-100 (`:234`, `:520`), read by Python `int()` | same, ASCII digits only | 2 if out of range | 17.1 | `type_lvl` | deviation: only ASCII digits are read (Python's `int()` also takes other scripts' digits): a Rust parser, and no script writes those |
| DELTA | integer 1-100, default 10 (`:529`, `:539`), read by Python `int()` | same, ASCII digits only | 2 if out of range | 17.1 | `type_delta` | deviation: only ASCII digits are read (Python's `int()` also takes other scripts' digits): a Rust parser, and no script writes those |
| MUTED | click BOOL (`true/false 1/0 yes/no y/n t/f on/off`), default true (`:548`) | same, case-insensitive | 2 if bad | 17.1 | `type_muted` | same |

## Commands

| Command / flag | catt | batt | Exit | Story | Test | Status |
|---|---|---|---|---|---|---|
| `cast VIDEO_URL` | play a URL (site URLs via yt-dlp, YouTube in the YouTube app) or a local file served over HTTP; `-` reads the URL from stdin (`:176-357`, `:89-101`) | same, in the Default Media Receiver (DMR); site URLs in the next row | 0, 1, 2 | 17.7 | `cast` | same |
| `cast` site and YouTube URLs | YouTube in the YouTube app; other sites through yt-dlp (`:267-277`) | every site URL, YouTube included, resolved by the `yt-dlp` binary on `PATH` and played in the DMR; yt-dlp reads the user's own config; a playlist plays its first entry with catt's warning, titled as the entry's own page says; no thumbnail is sent; of a site's own subtitles only WebVTT ones are offered (catt: TTML and SRT too); yt-dlp's own `ERROR:` line is not shown; a URL whose first run finds no format says `Remote resource not found`; merged `-y format=a+b`, nested playlists and entries that are a bare id say `yt-dlp extractor failed`; an IP device always gets the standard format choice, and a device found by name the audio one only for some of Google's own speakers and groups; a yt-dlp of the one-file kind that batt stops after a time-out can leave its inner process running until that writes again | 0, 1 | 17.9 | `cast_ytdlp_urls` | deviation: one receiver for everything, no YouTube app controller; yt-dlp is a program, not a Python library, so its config, its messages, its errors and a playlist entry's title come from its runs; batt's `LoadRequest` has no image field; the receiver gets WebVTT only; the device's model is matched against a short table |
| `cast -s/--subtitles SUB` | srt/vtt/ttml file or URL; missing file is an error (`:178-184`, `:111-122`) | same; SRT converted to WebVTT and served (`text/vtt;charset=utf-8`); the track is named after the file (catt: `en-US - 1 Subtitle`), and no `textTrackStyle` is sent (catt: outlined, no background), so the receiver's own style applies; catt serves them as plain `text/vtt` | 0, 1 | 17.8 | `cast_subtitles` | deviation: the track's name says which file it is; batt's `LoadRequest` has no text style; the type names the text's encoding |
| `cast -f/--force-default` | use the DMR instead of a site's own app (`:185-190`) | accepted, does nothing (batt always uses the DMR) | 0 | 17.7 | `cast_force_default` | deviation: always the DMR, so nothing to force |
| `cast -r/--random-play` | random playlist entry (`:191-196`) | same, through yt-dlp | 0, 1 | 17.9 | `cast_random_play` | same |
| `cast --no-subs` | do not look for subtitles next to a local file (`:197-202`) | same | 0 | 17.8 | `cast_no_subs` | same |
| `cast -n/--no-playlist` | only the video when a URL names video and playlist (`:203-208`) | same, through yt-dlp | 0, 1 | 17.9 | `cast_no_playlist` | same |
| `cast -y/--ytdl-option OPT` | repeatable `key=value` passed to yt-dlp's Python API; `[a, b]` lists, `true`/`false`; implies `-f` (`:209-217`, `:66-81`) | parsed the same; keys map to `yt-dlp` command-line flags through a fixed table; an unknown key is an error; ignored for a local file or a direct media URL; `password=true` is refused (a boolean); yt-dlp stays quiet (catt loses its quiet default with any `-y` and prints yt-dlp's progress and warnings); `playlist_items`, `playliststart` and `playlistend` choose the entry (catt ignores them and plays the first) | 2 if not `key=value`; 1 unknown key | 17.9 | `cast_ytdl_option` | deviation: batt runs the yt-dlp binary, which takes flags, not Python option names, and applies all of them |
| `cast -t/--seek-to TIME` | start position (`:218-224`) | same | 0; 2 if bad | 17.7 | `cast_seek_to` | same |
| `cast -l/--title TITLE` | title on the device (`:225-230`) | same | 0 | 17.7 | `cast_title` | same |
| `cast -v/--volume LVL` | volume before playing (`:231-237`) | same | 0; 2 if out of range | 17.7 | `cast_volume` | same |
| `cast -b/--block` | wait until playback ends (`:238-245`) | same | 0, 1 | 17.7 | `cast_block` | same |
| `cast --stream-type NONE\|BUFFERED\|LIVE` | case-insensitive stream type (`:246-250`, `:86`) | same | 0; 2 if bad | 17.7 | `cast_stream_type` | same |
| `cast_site URL` | show a web page through the DashCast app (`:388-399`); `-` reads the URL from stdin, a local file is an error (`:89-101`) | same app, DashCast (`84912283`), the one non-DMR app; a running DashCast is stopped, then launched (catt: launched over itself); the page is sent on `urn:x-cast:com.madmod.dashcast`, as catt does, but without `requestId` and `sessionId` | 0, 1, 2 | 17.12 | `cast_site` | deviation: batt's client re-joins a running app instead of launching it, so it stops it first; pychromecast adds the two ids to an app's own messages too, batt only to the Cast protocol's |
| `add VIDEO_URL` | add to the YouTube app's queue, YouTube only (`:402-423`); `-` reads the URL from stdin, a local file is an error (`:89-101`) | add any URL to the DMR queue (`QUEUE_INSERT`) | 0, 1, 2 | 17.10 | `add` | deviation: the DMR's queue, any URL, instead of the YouTube app's |
| `add -n/--play-next` | insert after the current video (`:404-409`) | same, on the DMR queue | 0, 1 | 17.10 | `add_play_next` | deviation: the DMR's queue, any URL, instead of the YouTube app's |
| `remove VIDEO_URL` | remove from the YouTube queue (`:426-439`); `-` reads the URL from stdin, a local file is an error (`:89-101`) | remove what `batt add` put there from that URL (`QUEUE_REMOVE`); not in the queue is an error | 0, 1, 2 | 17.10 | `remove` | deviation: the DMR's queue, any URL, instead of the YouTube app's |
| `clear` | empty the YouTube queue (`:442-446`) | empty the DMR queue | 0, 1 | 17.10 | `clear` | deviation: the DMR's queue, any URL, instead of the YouTube app's |
| `pause` | pause (`:449-453`) | same | 0, 1 | 17.5 | `pause` | same |
| `play` | resume (`:456-460`) | same | 0, 1 | 17.5 | `play` | same |
| `play_toggle` | toggle play and pause (`:463-467`) | same | 0, 1 | 17.5 | `play_toggle` | same |
| `stop` | stop and close the app (`:470-481`) | same | 0, 1 | 17.5 | `stop` | same |
| `stop -f/--force` | launch a dummy app before stopping (`:471-477`) | same | 0, 1 | 17.5 | `stop_force` | same |
| `rewind [TIME]` | back by TIME, default 30 s (`:484-491`) | same, never before 0 (catt sends the negative position) | 0, 1, 2 | 17.5 | `rewind` | deviation: a negative position means nothing to a device, so batt sends 0 |
| `ffwd [TIME]` | forward by TIME, default 30 s (`:494-501`) | same, never before 0 for a negative TIME | 0, 1, 2 | 17.5 | `ffwd` | deviation: a negative position means nothing to a device, so batt sends 0 |
| `seek TIME` | jump to TIME (`:504-509`) | same | 0, 1, 2 | 17.5 | `seek` | same |
| `skip` | skip to the end (`:512-516`) | same | 0, 1 | 17.5 | `skip` | same |
| `volume LVL` | set volume (`:519-524`) | same | 0, 1, 2 | 17.5 | `volume` | same |
| `volumeup [DELTA]` | volume up by DELTA (`:527-534`) | same | 0, 1, 2 | 17.5 | `volumeup` | same |
| `volumedown [DELTA]` | volume down by DELTA (`:537-544`) | same | 0, 1, 2 | 17.5 | `volumedown` | same |
| `volumemute [MUTED]` | mute or unmute (`:547-552`) | same | 0, 1, 2 | 17.5 | `volumemute` | same |
| `status` | short status of what plays (`:555-559`) | same format; the `Track:` line is the media's `trackNumber`, the Cast media field (catt reads `track`, which receivers do not send, so it never prints one); media that a device describes only in `extendedStatus` is not read (`info` reads it) | 0, 1 | 17.6 | `status` | deviation: `trackNumber` is the field devices really send; the short status reads the plain media status only |
| `info` | every status field as `key: value` (`:562-580`) | same keys and order, without `volume_control_type`; lists and dicts are printed as JSON (catt: as Python prints them); `is_stand_by` is `None` when the device leaves it out (catt: `True`); `volume_level` always has a decimal point (`1.0` where catt prints a device's `1`); an app that comes without its session or transport id is left out (catt prints what it has) | 0, 1 | 17.6 | `info` | deviation: batt's receiver status does not read `volume.controlType`, keeps the volume as a fraction and takes an app only with the ids needed to talk to it; `None` says that the device did not say; Python's own notation is not reproduced |
| `info -j/--json-output` | status as JSON; `{}` when no device answers (`:563`, `:566-577`) | same without `volume_control_type`; the keys inside `media_metadata` and the tracks are sorted; `is_stand_by`, `volume_level` and an app without its ids as in `info` | 0 | 17.6 | `info_json` | deviation: as `info`; batt's JSON objects are sorted maps, and their order means nothing |
| `scan` | `host - name - manufacturer model` per device; none found is an error (`:583-612`) | same; tested on an injected device list (`batt::discovery::scan_to`), the binary only for help and usage errors: `scan` always searches the real network, which no test may do; a device that announces no name is left out; the maker of a model that is not Google's is `Unknown manufacturer` (catt knows some, as `JBL`) | 0, 1, 2 | 17.3 | `scan` | deviation: a device without a name cannot be chosen with `-d`; batt's table of makers holds Google's models only |
| `scan -j/--json-output` | devices as JSON keyed by name (`:586`, `:592-605`) | same, `{}` when none is found; the devices, the makers and the test as in `scan` | 0, 2 | 17.3 | `scan_json` | deviation: as `scan` |
| `save [PATH]` | save playback state to PATH or the config dir; confirm overwrite (`:615-637`); an existing unwritable PATH is a click usage error, exit 2 (`click.Path(writable=True)`, `:617`) | same; an existing PATH that cannot be written is a user error, exit 1; the file has the same keys, sorted, with `track` from `trackNumber`; a file batt serves is known by its address (catt: by `?loaded_from_catt`) | 0, 1 | 17.11 | `save` | deviation: PATH is checked when it is written (exit 1, where catt exits 2); a batt URL carries no marker; `trackNumber` as in `status`; the order of JSON keys means nothing |
| `restore [PATH]` | restore saved state (`:640-662`); a missing PATH is a click usage error, exit 2 (`click.Path(exists=True)`, `:642`) | same, a missing PATH too (exit 2); the saved image is not sent; a refused `LOAD` says at once what catt says after 30 s | 0, 1, 2 | 17.11 | `restore` | deviation: batt's `LoadRequest` has no image field; a refusal is an answer, so there is nothing to wait for |
| `subs [TRACK_ID]` | enable a subtitle track; no arguments prints a hint; `-n`, `-l` and TRACK_ID may be combined and run in that order (`:360-385`) | same; the hint names `batt` | 0, 1, 2 | 17.8 | `subs` | deviation: the hint has to name the program to run |
| `subs -n/--off` | hide subtitles (`:362`) | same | 0, 1 | 17.8 | `subs_off` | same |
| `subs -l/--list` | list text tracks, `id<TAB>name` (`:363`) | same | 0, 1 | 17.8 | `subs_list` | same |
| `write_config` | deprecated: always fails pointing to `set_default` (`:665-667`) | same | 1 | 17.4 | `write_config` | same |
| `set_default` | make the `-d` device the default in `catt.cfg` (`:670-683`) | same, in catt's own `catt.cfg`; without `-d` the hint ends `batt -d <device> <command>` (catt names the command) | 0, 1 | 17.4 | `set_default` | deviation: one fixed hint for the three commands |
| `del_default` | delete the default; error if none (`:686-693`) | same | 0, 1 | 17.4 | `del_default` | same |
| `set_alias NAME` | alias for the `-d` device (`:696-716`) | same; without `-d` the hint ends `<command>`, as `set_default` | 0, 1, 2 | 17.4 | `set_alias` | deviation: one fixed hint for the three commands |
| `del_alias` | delete the `-d` device's alias; error if none (`:719-735`) | same; without `-d` the hint ends `<command>`, as `set_default` | 0, 1 | 17.4 | `del_alias` | deviation: one fixed hint for the three commands |

## Everywhere else

| What | catt | batt | Exit | Story | Test | Status |
|---|---|---|---|---|---|---|
| Arguments that are not UTF-8 | the command fails | file names (`cast VIDEO_URL`, `-s`) are taken as they are; anywhere else (`-d`, `-l`, the `cast_site`/`add`/`remove` URL, `set_alias NAME`) a usage error | 2 (catt: 1) | 17.1 | `non_utf8_arguments` | deviation: device names, titles and URLs are text |
| The device's name with `-d <ip>` | asks the device's setup API (port 8008) for its name, prints it (`Playing "x" on "Den TV"`) and keys `state.json` with it | prints the address and keys `state.json` with it, so one tool's `save` without PATH is not found by the other's `restore` for an IP device | as the command | 17.3 | `ip_device_name` | deviation: batt asks an IP device nothing but Cast |
| Media requests as sent | each carries the app's `sessionId`; `LOAD` also `customData: {}`, and `streamType: null` when neither yt-dlp nor `--stream-type` says | no `sessionId` but in `LOAD`, no `customData`, `streamType: BUFFERED` | as the command | 17.5, 17.7 | `media_messages` | deviation: the media session id already names the target, and `null` is no stream type |
| The local file server | a random port from 45000 to 46999, path `/?loaded_from_catt`; subtitles on the next port at their temporary file's path; each request logged on stderr; `Last-Modified` is local time labelled GMT | a port the OS picks (a firewall rule for catt's range does not cover it), a random path `/<16 hex digits>`, subtitles on the same server; no log; a real HTTP date | as the command | 17.7, 17.8 | `local_file_server` | deviation: a file on the LAN is served only to who knows its path, and stderr is for errors |
| A local image the device never fetches | waits for ever | fails with `Playback of local file has failed` when the device has not read all of it after 30 s | 1 | 17.7 | `image_never_fetched` | deviation: a script must not hang |
| `LOAD_FAILED` from the device | reported only when it comes while catt waits for playback; else, with nothing played before, `Waiting for the media session to become active timed out after 30 seconds`; the text ends in two full stops | reported, with one full stop, whenever it comes before the command ends | 1 | 17.7 | `load_failed` | deviation: a refused cast is not a success |
| The type of a `.webp` file | `image/web` | `image/webp` | 0 | 17.7 | `webp_type` | deviation: catt's is a typing mistake |
| The title of a direct media URL | the file name as in the URL (`my%20clip`) | same | 0 | 17.7 | `direct_url_title` | same |
| Media commands while DashCast (an app without media) runs | `This action is not supported by the dashcast controller` | `Nothing is currently playing` | 1 | 17.5 | `app_without_media` | deviation: batt has one controller, not one per app |
| `restore` of a file saved from the YouTube app | plays it in the YouTube app | refused: `This save file was made by the youtube app, which batt does not use` | 1 (catt: 0) | 17.11 | `restore_other_app` | deviation: batt has no YouTube app controller |
