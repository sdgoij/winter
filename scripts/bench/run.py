#!/usr/bin/env python3
"""Run the terminal throughput probe in Winter and in the platform terminal.

The two halves are deliberately as identical as the hosts allow:

* both run the same ``throughput.py``, the same Python, the same payloads;
* both are 100x28 (Winter's opening grid, and the size a Terminal.app window
  is resized to before the probe starts);
* both are frontmost windows on the same machine, measured in the same run.

On macOS the comparison terminal is Terminal.app. Apple Events from this
process are blocked by TCC, so a command launched through ``open`` sends the
window-size and close events to Terminal from *inside* Terminal, which is
allowed. Every window the harness opens is closed again, by id, even when the
probe fails.

Usage:

    python3 scripts/bench/run.py
    python3 scripts/bench/run.py --bytes 1048576 --runs 7 --workload ascii
    python3 scripts/bench/run.py --no-terminal --out /tmp/bench

Results land in ``--out`` (a temporary directory by default) as ``results.json``
and ``report.md``.
"""

from __future__ import annotations

import argparse
import json
import os
import shlex
import statistics
import subprocess
import sys
import tempfile
import threading
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
BENCH = os.path.join(ROOT, "scripts", "bench", "throughput.py")
DEFAULT_WINTER = os.path.join(ROOT, "target", "release", "winter")
WINTER_PROGRAM = "/usr/bin/python3"
GRID = (100, 28)

DEVNULL = subprocess.DEVNULL


class Sampler:
    """Polls a process's resident set size while a run is in flight."""

    def __init__(self, pid: int) -> None:
        self.pid = pid
        self.peak_kib = 0
        self.samples = 0
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._run, daemon=True)

    def start(self) -> "Sampler":
        self._thread.start()
        return self

    def stop(self) -> int:
        self._stop.set()
        self._thread.join(timeout=2)
        return self.peak_kib

    def _run(self) -> None:
        while not self._stop.is_set():
            try:
                result = subprocess.run(
                    ["ps", "-o", "rss=", "-p", str(self.pid)],
                    capture_output=True,
                    text=True,
                    timeout=1,
                )
                value = int(result.stdout.strip() or 0)
                if value:
                    self.peak_kib = max(self.peak_kib, value)
                    self.samples += 1
            except (ValueError, subprocess.SubprocessError):
                pass
            self._stop.wait(0.05)


class Tail:
    """Prints lines as a log file grows, so a long probe is not silent."""

    def __init__(self, path: str, prefix: str) -> None:
        self.path = path
        self.prefix = prefix
        self._position = 0
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._run, daemon=True)

    def start(self) -> "Tail":
        self._thread.start()
        return self

    def stop(self) -> None:
        self._stop.set()
        self._thread.join(timeout=2)
        # The last workload can finish between a poll and the stop signal.
        self._drain()

    def _lines(self) -> list[str]:
        try:
            with open(self.path, encoding="utf-8", errors="replace") as handle:
                handle.seek(self._position)
                lines = []
                while True:
                    line = handle.readline()
                    if not line or not line.endswith("\n"):
                        break
                    self._position = handle.tell()
                    lines.append(line.rstrip())
                return lines
        except OSError:
            return []

    def _drain(self) -> None:
        for line in self._lines():
            print(self.prefix + line, flush=True)

    def _run(self) -> None:
        while not self._stop.is_set():
            self._drain()
            self._stop.wait(0.15)


def kill_probe(output: str) -> None:
    """Kills a probe whose command line names `output`.

    The pty client is in its own session, so it survives the application being
    killed. The command line carries the unique result path, which is enough to
    find it without touching any other process.
    """
    subprocess.run(["pkill", "-f", output], stdout=DEVNULL, stderr=DEVNULL)


def throughput_arguments(args: argparse.Namespace) -> list[str]:
    arguments = [
        "--bytes",
        str(args.bytes),
        "--runs",
        str(args.runs),
        "--warmup",
        str(args.warmup),
        "--timeout",
        str(args.timeout),
    ]
    for workload in args.workload or []:
        arguments += ["--workload", workload]
    return arguments


def wait_for_file(path: str, process: subprocess.Popen, timeout: float) -> None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if os.path.exists(path):
            return
        if process.poll() is not None:
            # The app can exit a moment before its last write is visible.
            if os.path.exists(path):
                return
            break
        time.sleep(0.02)
    message = f"{os.path.basename(path)} did not appear within {timeout:.0f}s"
    if process.poll() is not None:
        message += f" (the process exited with {process.returncode})"
    raise RuntimeError(message)


def winter_settings(arguments: list[str], output: str, marker: str, log: str) -> str:
    argv = [WINTER_PROGRAM, BENCH] + arguments + ["--json", output, "--start-marker", marker]
    command = " ".join(shlex.quote(part) for part in argv) + f" 2>>{shlex.quote(log)}"
    return (
        "version = 1\n"
        'default_profile = "bench"\n\n'
        "[[profiles]]\n"
        'name = "bench"\n'
        'command = "/bin/sh"\n'
        f"args = {json.dumps(['-c', command])}\n\n"
        "[extensions]\n"
        "enabled = false\n"
    )


def run_winter(args: argparse.Namespace, work: str) -> dict:
    binary = os.path.abspath(args.winter)
    if not os.access(binary, os.X_OK):
        raise RuntimeError(f"{binary} is missing or not executable; build it with `just build` or `cargo build --release -p app`")
    config = os.path.join(work, "winter-config")
    host = os.path.join(config, "winter")
    os.makedirs(host, exist_ok=True)
    output = os.path.join(work, "winter.json")
    marker = os.path.join(work, "winter.started")
    stderr_path = os.path.join(work, "winter.log")
    settings = os.path.join(host, "settings.toml")
    with open(settings, "w", encoding="utf-8") as handle:
        handle.write(winter_settings(throughput_arguments(args), output, marker, stderr_path))

    environment = os.environ.copy()
    environment["XDG_CONFIG_HOME"] = config
    start = time.time()
    with open(stderr_path, "w", encoding="utf-8") as errors:
        process = subprocess.Popen([binary], cwd=ROOT, env=environment, stdout=DEVNULL, stderr=errors)
        sampler = Sampler(process.pid).start()
        tail = Tail(stderr_path, "  winter | ").start()
        try:
            wait_for_file(output, process, args.timeout)
        finally:
            peak = sampler.stop()
            try:
                process.wait(timeout=15)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
            tail.stop()
            kill_probe(output)
    if not os.path.exists(output):
        with open(stderr_path, encoding="utf-8", errors="replace") as errors:
            raise RuntimeError("Winter wrote no result:\n" + errors.read()[-4000:])
    launched = read_marker(marker, start)
    return {
        "result": load_result(output),
        "wall_s": time.time() - start,
        "launch_s": launched,
        "peak_rss_kib": peak,
        "exit": process.returncode,
        "log": stderr_path,
    }


def read_marker(path: str, fallback: float) -> float | None:
    try:
        with open(path, encoding="utf-8") as handle:
            return float(handle.read().strip()) - fallback
    except (OSError, ValueError):
        return None


def terminal_script(args: argparse.Namespace, work: str, shell_marker: str, marker: str, output: str, log: str, status: str, window: str, front: str) -> str:
    probe = " ".join([shlex.quote(WINTER_PROGRAM), shlex.quote(BENCH)] + [shlex.quote(a) for a in throughput_arguments(args)])
    probe += " " + " ".join(
        [
            "--json",
            shlex.quote(output),
            "--start-marker",
            shlex.quote(marker),
        ]
    )
    closer = (
        "import os, subprocess, time\n"
        "if os.fork() > 0:\n"
        "    os._exit(0)\n"
        "os.setsid()\n"
        "if os.fork() > 0:\n"
        "    os._exit(0)\n"
        "time.sleep(2)\n"
        'subprocess.run(["osascript", "-e", "tell application \\"Terminal\\" to close window id " + os.environ["WINTER_BENCH_WINDOW"]])\n'
    )
    marker_code = f'import time; open({shell_marker!r}, "w").write("%.6f" % time.time())'
    return f"""#!/bin/sh
# Written by scripts/bench/run.py. The window closes itself when this exits,
# including when the probe fails.
{shlex.quote(WINTER_PROGRAM)} -c {shlex.quote(marker_code)}
MINE=$(osascript -e 'tell application "Terminal" to get id of front window' 2>>{shlex.quote(log)})
echo "$MINE" > {shlex.quote(window)}
osascript -e "tell application \\"Terminal\\" to set number of columns of window id $MINE to {GRID[0]}" 2>>{shlex.quote(log)}
osascript -e "tell application \\"Terminal\\" to set number of rows of window id $MINE to {GRID[1]}" 2>>{shlex.quote(log)}
# An occluded or non-frontmost Terminal window is throttled, which would make
# the probe measure AppKit's timer rather than the terminal. Bring the window
# forward before the first byte is written.
osascript -e "tell application \\"Terminal\\" to activate" 2>>{shlex.quote(log)}
osascript -e "tell application \\"Terminal\\" to set frontmost of window id $MINE to true" 2>>{shlex.quote(log)}
sleep 0.5
lsappinfo front > {shlex.quote(front)} 2>/dev/null
{probe} 2>>{shlex.quote(log)}
echo $? > {shlex.quote(status)}
WINTER_BENCH_WINDOW="$MINE" {shlex.quote(WINTER_PROGRAM)} -c {shlex.quote(closer)}
"""


def terminal_pid() -> int | None:
    result = subprocess.run(["pgrep", "-x", "Terminal"], capture_output=True, text=True)
    for line in result.stdout.split():
        try:
            return int(line)
        except ValueError:
            continue
    return None


def run_terminal(args: argparse.Namespace, work: str) -> dict:
    if sys.platform != "darwin":
        raise RuntimeError("the comparison terminal is implemented for macOS Terminal.app only")
    output = os.path.join(work, "terminal.json")
    shell_marker = os.path.join(work, "terminal-shell.started")
    marker = os.path.join(work, "terminal.started")
    log = os.path.join(work, "terminal.log")
    status = os.path.join(work, "terminal.status")
    window = os.path.join(work, "terminal.window")
    front = os.path.join(work, "terminal.front")
    script = os.path.join(work, "terminal.command")
    with open(script, "w", encoding="utf-8") as handle:
        handle.write(terminal_script(args, work, shell_marker, marker, output, log, status, window, front))
    os.chmod(script, 0o755)

    start = time.time()
    subprocess.run(["open", "-a", "Terminal", script], check=True)
    tail = Tail(log, "  terminal | ").start()
    pid = terminal_pid()
    sampler = Sampler(pid).start() if pid else None
    # `open` returns before the window exists, so the process is not a useful
    # liveness witness here; the JSON and the status file are.
    deadline = time.time() + args.timeout
    while time.time() < deadline and not os.path.exists(status):
        time.sleep(0.05)
        if os.path.exists(output) and os.path.exists(status):
            break
    tail.stop()
    peak = sampler.stop() if sampler else 0
    if not os.path.exists(output):
        # The wrapper writes its status and closes the window once the probe
        # returns, so killing the probe lets a timed-out run clean itself up.
        kill_probe(output)
        detail = ""
        if os.path.exists(log):
            with open(log, encoding="utf-8", errors="replace") as handle:
                detail = handle.read()[-4000:]
        raise RuntimeError("Terminal.app wrote no result:\n" + detail)
    launched = read_marker(shell_marker, start)
    return {
        "result": load_result(output),
        "wall_s": time.time() - start,
        "launch_s": launched,
        "peak_rss_kib": peak,
        "status": read_int(status),
        "log": log,
        "window": read_text(window),
        "front": resolve_asn(read_text(front)),
    }


def read_text(path: str) -> str:
    try:
        with open(path, encoding="utf-8") as handle:
            return handle.read().strip()
    except OSError:
        return ""


def resolve_asn(asn: str) -> str:
    """The display name behind an `lsappinfo` ASN, or the input when unknown."""
    if not asn:
        return ""
    try:
        info = subprocess.run(
            ["lsappinfo", "info", "-only", "name", asn], capture_output=True, text=True, timeout=5
        ).stdout
    except (OSError, subprocess.SubprocessError):
        return asn
    for line in info.splitlines():
        if "LSDisplayName" in line:
            return line.split("=", 1)[-1].strip().strip('"')
    return asn


def read_int(path: str) -> int | None:
    text = read_text(path)
    try:
        return int(text)
    except ValueError:
        return None


def load_result(path: str) -> dict:
    with open(path, encoding="utf-8") as handle:
        return json.load(handle)


def build(args: argparse.Namespace) -> None:
    if not args.build:
        return
    print("building Winter (release)…", flush=True)
    subprocess.run(["cargo", "build", "--release", "-p", "app"], cwd=ROOT, check=True)


def find_median(result: dict, workload: str) -> float | None:
    entry = result["workloads"].get(workload)
    return entry["median_s"] if entry else None


def compare(winter: dict, terminal: dict | None) -> list[dict]:
    names = list(winter["workloads"])
    if terminal:
        names = list(dict.fromkeys(names + list(terminal["workloads"])))
    rows = []
    for name in names:
        entry = winter["workloads"].get(name, {})
        other = terminal["workloads"].get(name, {}) if terminal else {}
        row = {
            "workload": name,
            "bytes": entry.get("payload_bytes", other.get("payload_bytes")),
            "winter_ms": entry.get("median_s", 0.0) * 1000.0 if entry else None,
            "winter_mib_s": entry.get("mb_per_s"),
            "terminal_ms": other.get("median_s", 0.0) * 1000.0 if other else None,
            "terminal_mib_s": other.get("mb_per_s"),
        }
        if row["winter_mib_s"] and row["terminal_mib_s"]:
            row["terminal_over_winter"] = row["terminal_mib_s"] / row["winter_mib_s"]
        rows.append(row)
    return rows


def markdown(args: argparse.Namespace, winter: dict, terminal: dict | None, rows: list[dict], environment: dict) -> str:
    lines = [
        "# Winter terminal benchmark",
        "",
        "The probe writes a payload followed by a cursor-position request (`CSI 6 n`)",
        "and times the terminal's answer. The answer is ordered after every payload",
        "byte, so the time covers pty transfer, escape parsing, buffer writes and the",
        "frame loop. See `scripts/bench/throughput.py` for the workloads.",
        "",
        "## Environment",
        "",
        "| | |",
        "|---|---|",
        f"| Machine | {environment.get('machine', '')} |",
        f"| OS | {environment.get('os', '')} |",
        f"| Winter | `{os.path.relpath(os.path.abspath(args.winter), ROOT)}` |",
        f"| Probe grid | {GRID[0]} columns x {GRID[1]} rows |",
        f"| Payload | {args.bytes} bytes per run |",
        f"| Runs | {args.runs} measured, {args.warmup} warmup |",
        "",
    ]
    if terminal:
        lines += [
            "| | Winter | Terminal.app |",
            "|---|---|---|",
            f"| Program | Winter | Apple Terminal |",
            f"| Version | — | {terminal['result']['environment'].get('version', '?')} |",
            f"| Grid | {winter['result']['environment'].get('columns')}x{winter['result']['environment'].get('rows')} "
            f"| {terminal['result']['environment'].get('columns')}x{terminal['result']['environment'].get('rows')} |",
            f"| Launch to probe start | {format_ms(winter.get('launch_s'))} | {format_ms(terminal.get('launch_s'))} (warm) |",
            f"| Peak RSS while running | {format_kib(winter.get('peak_rss_kib'))} | {format_kib(terminal.get('peak_rss_kib'))} (whole app) |",
            f"| Frontmost while measuring | Winter | {terminal.get('front') or '?'} |",
            "",
        ]
    else:
        lines += [
            f"| Grid | {winter['result']['environment'].get('columns')}x{winter['result']['environment'].get('rows')} |",
            f"| Launch to probe start | {format_ms(winter.get('launch_s'))} |",
            f"| Peak RSS while running | {format_kib(winter.get('peak_rss_kib'))} |",
            "",
        ]
    lines += ["## Throughput", ""]
    if terminal:
        lines += [
            "| Workload | Winter | Winter MiB/s | Terminal.app | Terminal MiB/s | Terminal / Winter |",
            "|---|---:|---:|---:|---:|---:|",
        ]
        for row in rows:
            lines.append(
                f"| {row['workload']} | {format_ms(row['winter_ms'] and row['winter_ms'] / 1000)} "
                f"| {format_rate(row['winter_mib_s'])} "
                f"| {format_ms(row['terminal_ms'] and row['terminal_ms'] / 1000)} "
                f"| {format_rate(row['terminal_mib_s'])} "
                f"| {format_ratio(row.get('terminal_over_winter'))} |"
            )
        totals = [row for row in rows if row.get("winter_mib_s") and row.get("terminal_mib_s")]
        if totals:
            winter_geo = statistics.geometric_mean([row["winter_mib_s"] for row in totals])
            terminal_geo = statistics.geometric_mean([row["terminal_mib_s"] for row in totals])
            lines += [
                "",
                f"Geometric mean across {len(totals)} comparable workloads: "
                f"Winter **{winter_geo:.2f} MiB/s**, Terminal.app **{terminal_geo:.2f} MiB/s** "
                f"(**{terminal_geo / winter_geo:.1f}x**).",
            ]
    else:
        lines += ["| Workload | Median | MiB/s |", "|---|---:|---:|"]
        for row in rows:
            lines.append(
                f"| {row['workload']} | {format_ms(row['winter_ms'] and row['winter_ms'] / 1000)} | {format_rate(row['winter_mib_s'])} |"
            )
    lines += [
        "",
        "## Method notes",
        "",
        "- A DSR round trip measures ingest, not paint-to-pixels. It is the same",
        "  measurement `vtebench` uses and it is what backpressures a program that",
        "  writes to the pty.",
        "- The probe clears the screen before each run; scrollback still accumulates",
        "  across runs, as it does in use.",
        "- Terminal.app was already running, so its launch figure is a warm launch.",
        "  Winter's is a cold process spawn. Both figures include one Python",
        "  interpreter startup and are not a first-frame measurement.",
        "- Terminal.app's RSS is the whole application, including any other windows;",
        "  Winter's is the whole process. Treat the memory column as indicative.",
        "",
        f"Raw results: `results.json` in `{args.out}`.",
        "",
    ]
    return "\n".join(lines)


def format_ms(seconds: float | None) -> str:
    if seconds is None:
        return "—"
    if seconds < 0.001:
        return f"{seconds * 1e6:.0f} µs"
    if seconds < 1.0:
        return f"{seconds * 1000:.2f} ms"
    return f"{seconds:.3f} s"


def format_rate(value: float | None) -> str:
    return "—" if value is None else f"{value:.2f}"


def format_ratio(value: float | None) -> str:
    return "—" if value is None else f"{value:.1f}x"


def format_kib(value: int | None) -> str:
    if not value:
        return "—"
    return f"{value / 1024:.1f} MiB"


def frontmost_name() -> str:
    """The frontmost application's display name, as Launch Services sees it.

    `loginwindow` means the session is locked. AppKit throttles windows that
    are not visible, so a GUI comparison taken in that state measures the
    throttle, not the terminal.
    """
    if sys.platform != "darwin":
        return "?"
    try:
        front = subprocess.run(["lsappinfo", "front"], capture_output=True, text=True, timeout=5).stdout.strip()
        if not front:
            return "?"
        info = subprocess.run(
            ["lsappinfo", "info", "-only", "name", front], capture_output=True, text=True, timeout=5
        ).stdout
        for line in info.splitlines():
            if "LSDisplayName" in line:
                return line.split("=", 1)[-1].strip().strip('"')
    except (OSError, subprocess.SubprocessError):
        pass
    return "?"


def machine_environment() -> dict:
    def run(command: list[str]) -> str:
        try:
            return subprocess.run(command, capture_output=True, text=True, timeout=5).stdout.strip() or "?"
        except subprocess.SubprocessError:
            return "?"

    if sys.platform == "darwin":
        hardware = run(["sysctl", "-n", "machdep.cpu.brand_string"])
        memory = run(["sysctl", "-n", "hw.memsize"])
        os_version = run(["sw_vers", "-productVersion"])
        try:
            memory_text = f"{int(memory) / (1024 ** 3):.0f} GiB"
        except ValueError:
            memory_text = memory
        return {"machine": hardware, "os": f"macOS {os_version}", "memory": memory_text}
    return {"machine": run(["uname", "-m"]), "os": run(["uname", "-sr"]), "memory": ""}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--winter", default=DEFAULT_WINTER, help="Winter binary to run")
    parser.add_argument("--out", help="directory for results and the report")
    parser.add_argument("--bytes", type=int, default=1 << 20, help="payload bytes per run (default 1 MiB)")
    parser.add_argument("--runs", type=int, default=7)
    parser.add_argument("--warmup", type=int, default=1)
    parser.add_argument("--timeout", type=float, default=300.0, help="seconds to allow one whole probe")
    parser.add_argument("--workload", action="append", choices=["ascii", "scrolling", "sgr", "truecolor", "unicode", "cursor", "erase", "alt", "all"], help="repeatable; defaults to all")
    parser.add_argument("--no-terminal", action="store_true", help="skip the comparison terminal")
    parser.add_argument("--no-winter", action="store_true", help="skip Winter")
    parser.add_argument(
        "--allow-locked",
        action="store_true",
        help="suppress the warning when the login window owns the screen",
    )
    parser.add_argument("--build", dest="build", action="store_true", default=True, help="build Winter first (default)")
    parser.add_argument("--no-build", dest="build", action="store_false")
    args = parser.parse_args()

    if args.no_winter and args.no_terminal:
        parser.error("nothing to run")
    if args.bytes < 1 or args.runs < 1 or args.warmup < 0:
        parser.error("--bytes and --runs must be positive and --warmup non-negative")

    build(args)
    args.out = os.path.abspath(args.out or tempfile.mkdtemp(prefix="winter-bench-"))
    os.makedirs(args.out, exist_ok=True)
    environment = machine_environment()
    front = frontmost_name()
    environment["frontmost"] = front
    if front == "loginwindow" and not args.no_terminal and not args.allow_locked:
        print(
            "note: the login window is frontmost (the session is locked). The harness asks "
            "Terminal to activate before measuring and records the frontmost app; treat the "
            "GUI numbers with care and rerun unlocked to confirm.",
            file=sys.stderr,
        )

    winter = None
    terminal = None
    if not args.no_winter:
        print("running Winter…", flush=True)
        winter = run_winter(args, args.out)
    if not args.no_terminal:
        if sys.platform != "darwin":
            print("note: the comparison terminal is only implemented for macOS; skipping it", file=sys.stderr)
        else:
            print("running Terminal.app…", flush=True)
            terminal = run_terminal(args, args.out)
            if terminal.get("front") and terminal["front"] != "Terminal":
                print(
                    f"warning: {terminal['front']} was frontmost while Terminal.app measured; "
                    "its numbers may include AppKit throttling",
                    file=sys.stderr,
                )
    if winter is None:
        parser.error("the report needs Winter's results")

    rows = compare(winter["result"], terminal["result"] if terminal else None)
    document = {
        "environment": environment,
        "arguments": {
            "bytes": args.bytes,
            "runs": args.runs,
            "warmup": args.warmup,
            "workloads": args.workload or ["all"],
            "grid": GRID,
        },
        "winter": winter,
        "terminal": terminal,
        "rows": rows,
    }
    with open(os.path.join(args.out, "results.json"), "w", encoding="utf-8") as handle:
        json.dump(document, handle, indent=2, sort_keys=True)
        handle.write("\n")
    report = markdown(args, winter, terminal, rows, environment)
    with open(os.path.join(args.out, "report.md"), "w", encoding="utf-8") as handle:
        handle.write(report)
    print()
    print(report)
    print(f"results: {args.out}")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except RuntimeError as error:
        print(f"benchmark failed: {error}", file=sys.stderr)
        sys.exit(1)
