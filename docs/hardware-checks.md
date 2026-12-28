# Hardware checks

Runs of `tools/hw-check`: batt's commands on a real TV, one row at a time, with a person watching. The automatic tests
use a pretend device, which cannot show picture, sound or subtitles.

- **The TV:** Den TV 2, a Google TV Streamer, at `192.168.1.68`. No other TV is used. The Master bedroom TV is in use
  and is never a target.
- **Before a run:** `cargo build --release --bin batt --example fake_device`, then
  `OPS_REHEARSE=1 tools/hw-check` (every row but `scan`, against the pretend device on `127.0.0.2`).
- **Local files:** the TV fetches the film of `cast_subtitles`, `subs`, `subs_off` and `subs_list` from the computer
  that runs batt, on a port the system picks. A firewall there has to let the TV in.
- **The run:** `tools/hw-check`; one row again: `tools/hw-check --only ROW`. It prints the results table for this page
  at its end, also after Ctrl-C, and in its log.
- **Result:** `pass`, `fail` or `skip` is the watcher's answer, but a non-zero exit code, a command over its 60 s, or a
  position, volume or state that the TV does not report is always a `fail`. A `skip` has a reason.
- **Verdict:** PASS when every row passed or was skipped for an accepted reason.

A run is recorded under a heading with its date: the `batt` commit, the device and its model, the path of the log, the
results table with the watcher's words, a follow-up for each failed row, and the verdict.

## Runs

None yet.
