# Hardware checks

Runs of `tools/hw-check`: batt's commands on a real TV, one row at a time, with a person watching. The automatic tests
use a pretend device, which cannot show picture, sound or subtitles.

- **The TV:** Den TV 2, a Google TV Streamer, at `192.168.1.68`. No other TV is used. The Master bedroom TV is in use
  and is never a target: the script refuses its address (`192.168.1.69`), and any TV with "Master" in its name.
  Another TV (`--device ADDR`) is refused too when it does not tell its name.
- **Before a run:** `cargo build --release --bin batt --example fake_device`, then
  `OPS_REHEARSE=1 tools/hw-check` (every row but `scan`, against the pretend device on `127.0.0.2`). That device's
  films do not end, so what follows a film (`add`, `add_play_next`, `remove`, `clear`) is measured on the TV only.
- **Local files:** the TV fetches the film of `cast_subtitles`, `subs`, `subs_off` and `subs_list` from the computer
  that runs batt, on a port the system picks. For these rows on Den TV 2 the script asks for sudo at its start and adds
  one rule to the running firewall (nftables, table `inet hostfw`, chain `input`): TCP from `192.168.1.68` only, to every
  port, with the comment `batt-hw-check`. A root helper (`systemctl status 'batt-hw-check-*'`) adds it, and removes it when
  the script ends, also after Ctrl-C, a closed window or `kill -9`, or when the helper is stopped (`systemctl stop`). A
  reboot clears it too. If it could not be removed, the script says so with the command to do it. On another TV
  (`--device`) the firewall is left alone.
- **The films** come from archive.org and blender.org: without them no row is run.
- **The run:** `tools/hw-check`; one row again: `tools/hw-check --only ROW`. It prints the results table for this page
  at its end, also after Ctrl-C, and in its log.
- **Result:** `pass`, `fail` or `skip` is the watcher's answer, but a non-zero exit code, a command over its 60 s, or a
  position, volume or state that the TV does not report is always a `fail`, also when the watcher skips the row (his
  answer is then in the words). A `skip` has a reason; a row whose command had no fair start (the film did not come,
  YouTube was not open) can be skipped. A row run again counts as its last try; its words name the problem of the
  earlier one. The local film's `batt cast` runs until the film ends: it has no exit code, unless it stops early.
- **Verdict:** PASS when every row passed or was skipped for an accepted reason. A run with `--only` or on another TV
  has none, but the recorded verdict may take the rows that failed in the full run from a later `--only` run.
  The owner may also accept a failed row whose follow-up shows the fault was the script's, not batt's.

A run is recorded under a heading with its date: the `batt` commit, the device and its model, the path of the log, the
results table with the watcher's words, a follow-up for each failed row, and the verdict.

## Runs

### 2026-12-29, Den TV 2

- **batt:** v0.1.0, built 2026-12-28, repository at `f0e4f14`. **Device:** `192.168.1.68`, a Google TV Streamer ("Den TV 2").
- **Watcher:** Ben, for all 34 rows. **Log:** `beast-arch-batt-hw-check-20261229.log` in `$OPS` on beast-arch.
- **The script's verdict:** FAIL, 32 passed and 2 failed. Neither failed row shows a fault in batt; see the follow-ups.

| Row | Result | Exit code | Words, measurements |
|---|---|---|---|
| `cast` | pass | 0 |  |
| `cast_seek_to` | pass | 0 |  |
| `cast_title` | pass | 0 |  |
| `cast_volume` | pass | 0 |  |
| `pause` | pass | 0 |  |
| `play` | pass | 0 |  |
| `play_toggle` | pass | 0, 0 |  |
| `seek` | pass | 0 |  |
| `rewind` | pass | 0 |  |
| `ffwd` | pass | 0 |  |
| `skip` | pass | 0 |  |
| `volume` | pass | 0 |  |
| `volumeup` | pass | 0 |  |
| `volumedown` | pass | 0 |  |
| `volumemute` | pass | 0, 0 |  |
| `status` | pass | 0 |  |
| `info` | pass | 0 |  |
| `info_json` | pass | 0 |  |
| `save` | pass | 0 |  |
| `restore` | pass | 0 |  |
| `cast_subtitles` | pass | none, it serves the film until its end |  |
| `subs_off` | pass | 0 |  |
| `subs_list` | pass | 0 |  |
| `subs` | pass | 0 |  |
| `cast_ytdlp_urls` | pass | 0 |  |
| `add` | pass | 0 |  |
| `add_play_next` | pass | 0 |  |
| `remove` | fail | 0 | "only the chromecast logo." |
| `clear` | pass | 0 |  |
| `cast_site` | pass | 0 |  |
| `stop` | pass | 0 |  |
| `stop_force` | pass | 0 |  |
| `cast_from_youtube` | fail | - | you: pass; getting ready: YouTube was not open: nothing was cast |
| `scan` | pass | 0 |  |

**Follow-ups**

- `remove`: only the Cast logo is what an emptied queue should show. The script also measured it: after the film ended, the
  TV reported no media and no second film for 15 s. The row did not say that the logo is a pass; it does now.
- `cast_from_youtube`: batt was never run. The script took any key but `y` for "YouTube is not open"; now only `y` or `n`
  answers. The row was then run by the agent, over adb and with nobody watching, the same day: YouTube opened on the TV, then
  `batt cast` of the film exited 0. The first look, 4.0 s after the start of the command, found it PLAYING in the Default
  Media Receiver (so not over 10 s); at 11.9 s it was at 7 s, and a screenshot of the TV showed the film's picture. Sound was
  not heard by anyone in this row.

**Verdict:** PASS. Ben accepted the two follow-ups in place of a second run of those rows (2026-12-29).
