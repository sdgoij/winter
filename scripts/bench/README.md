# Terminal benchmark

Two scripts measure how fast a terminal ingests output and how that compares
with the platform terminal.

| File | Role |
|---|---|
| `throughput.py` | Runs *inside* the terminal under test and times a payload followed by a cursor-position report (`CSI 6 n`). |
| `run.py` | Runs `throughput.py` in Winter and in the platform terminal (Terminal.app on macOS, Windows Terminal on Windows) with the same payloads, grid, Python and run count, then writes `results.json` and `report.md`. |

## Why the DSR round trip

A terminal answers `CSI 6 n` in order. Every byte written before the request
has been parsed, and the reply's round trip adds the pty and the frame poll.
That makes the elapsed time the terminal's ingest latency for the payload, the
same measurement `vtebench` uses. It is end to end — pty pump, escape parser,
buffer writes, width tables and the frame loop — rather than a parser
microbenchmark.

The workloads are `ascii`, `scrolling`, `sgr`, `truecolor`, `unicode`, `cursor`,
`erase` and `alt`. Each run is preceded by a screen clear and followed by the
position request. The clear is outside the timed region; the payload and the
request are inside it.

## Run it

```sh
python3 scripts/bench/run.py
python3 scripts/bench/run.py --bytes 1048576 --runs 7 --workload ascii
python3 scripts/bench/run.py --no-terminal --out /tmp/bench
python3 scripts/bench/run.py --no-build
```

`run.py` builds Winter in release mode first unless `--no-build` is given. The
defaults are 1 MiB per run, one warmup and seven measured runs for each
workload. Results go to a fresh temporary directory unless `--out` names one.
The same command works on Windows (`python scripts/bench/run.py`), where the
comparison terminal is Windows Terminal.

Use `--bytes 4194304` for sustained throughput. On a fast machine a 1 MiB
payload is dominated by the shell's poll interval (16 ms in the AppKit shell),
so the numbers move with tick alignment; a 4 MiB payload amortizes that and
measures the parse and draw path.

On macOS the comparison terminal is Terminal.app. Both halves run at 100x28:
Winter's opening grid, and the size a new Terminal.app window is set to before
the probe starts. On Windows the comparison terminal is Windows Terminal, and
the window is opened at whatever grid Winter's pane reported, so the two probes
measure the same number of cells.

## How Terminal.app is driven

This process is not allowed to send Terminal.app Apple Events (TCC blocks the
request), so `run.py` writes an executable `.command` file and passes it to
`open -a Terminal`. A command already running inside Terminal *is* allowed to
send Terminal Apple Events, so that script sets its own window's columns and
rows, runs the probe, and closes its own window by id. The close is detached
from the shell so Terminal does not treat it as a running job. A probe that
fails still closes its window.

Nothing here quits Terminal.app or closes a window it did not open.

## How Windows Terminal is driven

`wt.exe` is a launcher: it hands the command line to the Windows Terminal
process and exits, so the launcher is not a liveness witness. The probe's
`--status`, `--json` and `--progress` files are. The window is opened with
`wt.exe -w -1 --size <cols>,<rows> new-tab --title winter-bench -- …`.

- Every argument is passed separately. Windows Terminal quotes each argument
  it joins, so a pre-joined command line arrives as one quoted program name.
- `--size` is a window option and must precede `new-tab`; after the subcommand
  it is read as the command line.
- Winter's window is brought forward before its first payload. An occluded
  WinUI window has its rendering — and with it the pty drain — throttled, which
  would measure the throttle instead of the terminal.

Windows Terminal has no scripting interface, so the harness cannot close the
window itself. A clean probe exit closes its tab, and with it the window; a
probe that fails leaves its window open for inspection. Nothing here quits
Windows Terminal or closes a window it did not open.

## Limitations

- The measurement covers ingest and the frame poll, not paint-to-photons.
- The probe clears the screen but lets scrollback accumulate across runs, as
  normal use does.
- Terminal.app is normally already running, so its launch number is a warm
  launch. Winter's is a cold process spawn. Neither is a first-frame number.
- Terminal.app's RSS is the whole application and includes its other windows.
  Winter's RSS is its whole process. Treat memory as indicative.
- The two terminals use their own fonts, colour schemes and renderers. That is
  part of each terminal's cost, but it means the numbers compare applications,
  not identical rendering pipelines.
- Terminal.app's window size is set after it is created; the 0.25 s settle is
  outside the timed region.
- AppKit throttles a Terminal.app window that is not visible. The wrapper
  activates the window before the first byte and records the frontmost
  application in `results.json`. A locked session (`loginwindow` frontmost)
  prints a warning; rerun unlocked for the most faithful numbers.
- Windows Terminal's RSS is the whole process, so any other window it hosts is
  included. Winter's is its own process. Treat memory as indicative.
- A Windows Terminal inherits the environment of whichever process launched it,
  so `TERM_PROGRAM` and `TERM_PROGRAM_VERSION` there can name that launcher. The
  probe reports `Windows Terminal` whenever `WT_SESSION` is set, and `run.py`
  fills in the package version.
- On Windows the probe enables virtual-terminal input on the console so the
  cursor-position reply arrives as a sequence rather than as key records, and
  restores the mode afterwards.
- Multi-byte text is limited by the console host, not by either parser:
  Winter and Windows Terminal land within 1.1x on `unicode` while differing
  1.6x on `ascii`. `cargo run --release -p harness --example parse-throughput`
  measures the engine without the pty, which is the other half of the number.
- On Windows the console host is the ingest ceiling for every workload: under a
  4 MiB burst the app's reader thread is blocked in `read` roughly 99% of the
  time. Once the host is saturated, parser and paint changes stop moving the
  number; `alt` is host-bound while `ascii` reaches the engine's parse rate.
- Progress is printed after every measured run, so the slow workloads are not
  silent.

## Reading a result

`report.md` holds the environment, the medians in milliseconds and MiB/s, the
ratio, launch latency and peak RSS. `results.json` holds every sample, the
payload sizes, the terminal-reported environment and the raw reply bytes, so a
number in the report can be traced back to the run that produced it.
