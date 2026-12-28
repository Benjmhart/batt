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

A run is recorded under a heading with its date: the `batt` commit, the device and its model, the path of the log, the
results table with the watcher's words, a follow-up for each failed row, and the verdict.

## Runs

None yet.
