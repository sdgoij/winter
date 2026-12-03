#!/usr/bin/env python3
"""Measure a terminal's byte-processing rate with the DSR round trip.

The script runs *inside* the terminal under test. For each workload it writes a
payload followed by a cursor-position report request (``CSI 6 n``), then waits
for the terminal's answer. A terminal answers in order, after it has parsed
every byte before the request, so the elapsed time is the terminal's ingest and
parse latency for that payload plus one round trip through the pty.

This is the measurement `vtebench` uses. It is deliberately end to end: the pty
pump, the escape parser, the buffer, the width tables and the frame loop all
contribute, which is what a user waits for.

Usage, from inside a terminal:

    python3 scripts/bench/throughput.py --json /tmp/winter-bench.json

Nothing is printed to the terminal while a payload is in flight; the result is
written to the JSON path (and a one-line summary to stdout at the end).

On Windows the console receives ``CSI 6 n``'s reply as key records unless
virtual-terminal input is enabled, so the probe puts the console into that mode
for the duration of the run and restores it afterwards. ``--progress`` writes
the per-run lines to a file instead of stderr, which is how a driver reads a
probe it cannot see the stderr of.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
import platform
import queue
import shutil
import statistics
import sys
import threading
import time
import traceback

if os.name == "nt":
    import ctypes
    import msvcrt
    from ctypes import wintypes
else:
    import select
    import termios
    import tty

# The reply to ``CSI 6 n`` is ``ESC [ row ; col R``.
DSR_REQUEST = b"\x1b[6n"
RESET = b"\x1b[0m\x1b[2J\x1b[H"

# Payloads are built from these, so no workload can contain XON/XOFF (0x11,
# 0x13), which would pause output on a pty whose IXON flag is set, or a DSR
# request of its own.
WORDS = (
    b"the quick brown fox jumps over the lazy dog "
    b"0123456789 ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghijklmnopqrstuvwxyz"
)
CJK = "終端機效能測試，漢字とかな交じり文。"
EMOJI = "🙂🚀🌍🧪"


def repeat_to(piece: bytes, size: int) -> bytes:
    """Repeats ``piece`` until at least ``size`` bytes, then trims to ``size``."""
    if not piece:
        return b""
    count = size // len(piece) + 1
    return (piece * count)[:size]


def truncate_utf8(piece: bytes, size: int) -> bytes:
    """Trims to ``size`` bytes without splitting a character.

    The Windows console writer takes UTF-8, not arbitrary bytes, so a cut
    through a multi-byte character is an error there rather than a short line.
    """
    trimmed = piece[:size]
    try:
        trimmed.decode("utf-8")
    except UnicodeDecodeError:
        trimmed = trimmed.decode("utf-8", "ignore").encode("utf-8")
    return trimmed


def workload_ascii(size: int) -> bytes:
    """Dense ASCII text at the terminal's natural width, one CRLF per line."""
    line = WORDS[:78] + b"\r\n"
    return repeat_to(line, size)


def workload_sgr(size: int) -> bytes:
    """Text with an 8-colour SGR transition before every word."""
    words = WORDS.split()
    pieces = []
    total = 0
    index = 0
    while total < size:
        colour = 31 + (index % 7)
        piece = b"\x1b[%dm%s " % (colour, words[index % len(words)])
        pieces.append(piece)
        total += len(piece)
        index += 1
        if index % 12 == 0:
            pieces.append(b"\x1b[0m\r\n")
            total += 6
    return b"".join(pieces)[:size]


def workload_truecolor(size: int) -> bytes:
    """Text with a 24-bit foreground colour before every word."""
    words = WORDS.split()
    pieces = []
    total = 0
    index = 0
    while total < size:
        r = (index * 37) % 256
        g = (index * 71) % 256
        b = (index * 113) % 256
        piece = b"\x1b[38;2;%d;%d;%dm%s " % (r, g, b, words[index % len(words)])
        pieces.append(piece)
        total += len(piece)
        index += 1
        if index % 12 == 0:
            pieces.append(b"\x1b[0m\r\n")
            total += 6
    return b"".join(pieces)[:size]


def workload_unicode(size: int) -> bytes:
    """Mixed-width text: narrow ASCII, wide CJK and non-BMP emoji."""
    line = (CJK + " " + EMOJI + " " + WORDS[:40].decode("ascii") + "\r\n").encode("utf-8")
    return truncate_utf8(repeat_to(line, size), size)


def workload_cursor(size: int) -> bytes:
    """Absolute cursor moves: almost all escape bytes, few printable cells."""
    pieces = []
    total = 0
    row = 0
    col = 0
    while total < size:
        row = (row + 7) % 24
        col = (col + 11) % 80
        piece = b"\x1b[%d;%dH*" % (row + 1, col + 1)
        pieces.append(piece)
        total += len(piece)
    return b"".join(pieces)[:size]


def workload_erase(size: int) -> bytes:
    """Line erases and full clears: the erase paths rather than glyph draws."""
    pieces = []
    total = 0
    while total < size:
        piece = b"\x1b[2K\r\x1b[2J\x1b[H" + b"erase me " * 4 + b"\r"
        pieces.append(piece)
        total += len(piece)
    return b"".join(pieces)[:size]


def workload_alt(size: int) -> bytes:
    """Alternate-screen round trips, each redrawing a screenful."""
    screen = repeat_to(WORDS[:78] + b"\r\n", 78 * 24)
    piece = b"\x1b[?1049h" + screen + b"\x1b[?1049l"
    return repeat_to(piece, size)


def workload_scrolling(size: int) -> bytes:
    """Full-width lines with CRLF, so nearly every line scrolls the grid."""
    line = repeat_to(WORDS[:78], 78) + b"\r\n"
    return repeat_to(line, size)


WORKLOADS = {
    "ascii": workload_ascii,
    "scrolling": workload_scrolling,
    "sgr": workload_sgr,
    "truecolor": workload_truecolor,
    "unicode": workload_unicode,
    "cursor": workload_cursor,
    "erase": workload_erase,
    "alt": workload_alt,
}


# The console the Windows probe put into raw virtual-terminal mode.
_CONSOLE: "WindowsConsole | None" = None


class WindowsConsole:
    """The console modes a raw probe needs on Windows, and their restoration.

    A console client only receives ``CSI 6 n``'s reply as a byte sequence when
    virtual-terminal *input* is enabled; otherwise the reply arrives as key
    records. Escape sequences in the payload likewise need virtual-terminal
    *processing* on the output, or they are printed as text.
    """

    STD_INPUT_HANDLE = -10
    STD_OUTPUT_HANDLE = -11
    ENABLE_PROCESSED_OUTPUT = 0x0001
    ENABLE_VIRTUAL_TERMINAL_PROCESSING = 0x0004
    ENABLE_VIRTUAL_TERMINAL_INPUT = 0x0200

    def __init__(self) -> None:
        self.kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        self.kernel32.GetStdHandle.argtypes = [wintypes.DWORD]
        self.kernel32.GetStdHandle.restype = wintypes.HANDLE
        self.kernel32.GetConsoleMode.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
        self.kernel32.GetConsoleMode.restype = wintypes.BOOL
        self.kernel32.SetConsoleMode.argtypes = [wintypes.HANDLE, wintypes.DWORD]
        self.kernel32.SetConsoleMode.restype = wintypes.BOOL
        self.kernel32.ReadConsoleW.argtypes = [
            wintypes.HANDLE,
            wintypes.LPWSTR,
            wintypes.DWORD,
            ctypes.POINTER(wintypes.DWORD),
            ctypes.c_void_p,
        ]
        self.kernel32.ReadConsoleW.restype = wintypes.BOOL
        self.input = self.kernel32.GetStdHandle(self.STD_INPUT_HANDLE)
        self.output = self.kernel32.GetStdHandle(self.STD_OUTPUT_HANDLE)
        self.saved: tuple[int, int] | None = None

    def _mode(self, handle) -> int:
        mode = wintypes.DWORD()
        if not self.kernel32.GetConsoleMode(handle, ctypes.byref(mode)):
            raise OSError(ctypes.get_last_error(), "GetConsoleMode failed; run inside a console")
        return mode.value

    def _set(self, handle, mode: int) -> None:
        if not self.kernel32.SetConsoleMode(handle, mode):
            raise OSError(ctypes.get_last_error(), "SetConsoleMode failed")

    def __enter__(self) -> "WindowsConsole":
        self.saved = (self._mode(self.input), self._mode(self.output))
        self._set(self.input, self.ENABLE_VIRTUAL_TERMINAL_INPUT)
        self._set(
            self.output,
            self.saved[1]
            | self.ENABLE_PROCESSED_OUTPUT
            | self.ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        )
        return self

    def __exit__(self, *_exc) -> None:
        if self.saved is not None:
            self._set(self.input, self.saved[0])
            self._set(self.output, self.saved[1])
            self.saved = None

    def read(self, fd: int, count: int) -> bytes:
        """One console read of whatever is buffered, without waiting for more.

        ``sys.stdin.buffer`` is buffered and would wait for ``count`` bytes, so
        the read goes to ``ReadConsoleW``, which returns as soon as one
        character is available.
        """
        handle = wintypes.HANDLE(msvcrt.get_osfhandle(fd))
        buffer = ctypes.create_unicode_buffer(count)
        read = wintypes.DWORD()
        if not self.kernel32.ReadConsoleW(handle, buffer, count, ctypes.byref(read), None):
            raise OSError(ctypes.get_last_error(), "ReadConsoleW failed")
        return "".join(buffer[: read.value]).encode("utf-8")

    def read_dsr(self, fd: int, timeout: float) -> bytes:
        """Reads until the DSR reply's final ``R``, or the timeout expires.

        The read runs in a thread because a console never signals a timeout;
        the deadline lives in the queue instead. A run that times out leaves
        that thread parked on the console, and the probe exits either way.
        """
        results: queue.Queue = queue.Queue()

        def pump() -> None:
            seen = bytearray()
            try:
                while True:
                    chunk = self.read(fd, 64)
                    if not chunk:
                        results.put(None)
                        return
                    seen.extend(chunk)
                    if seen.endswith(b"R"):
                        results.put(bytes(seen))
                        return
                    start = seen.rfind(b"\x1b[")
                    if start > 0:
                        del seen[:start]
            except OSError:
                results.put(None)

        threading.Thread(target=pump, daemon=True).start()
        try:
            reply = results.get(timeout=timeout)
        except queue.Empty:
            raise TimeoutError(f"no DSR reply within {timeout:.1f}s") from None
        if reply is None:
            raise TimeoutError("the console closed while waiting for the DSR reply")
        return reply


@contextlib.contextmanager
def raw_console():
    """The console mode ``tty.setraw`` gives on a pty, on either host."""
    if os.name == "nt":
        global _CONSOLE
        with WindowsConsole() as console:
            _CONSOLE = console
            try:
                yield
            finally:
                _CONSOLE = None
        return
    saved = termios.tcgetattr(0)
    tty.setraw(0)
    try:
        yield
    finally:
        termios.tcsetattr(0, termios.TCSADRAIN, saved)


def terminal_size(fd: int) -> tuple[int, int]:
    try:
        size = os.get_terminal_size(fd)
        return size.columns, size.lines
    except OSError:
        fallback = shutil.get_terminal_size((80, 24))
        return fallback.columns, fallback.lines


def write_all(fd: int, data: bytes) -> None:
    if os.name == "nt":
        # The console stream decodes UTF-8 and calls WriteConsoleW; the CRT's
        # byte writer would treat the payload as the console code page.
        stream = sys.stdout if fd == 1 else sys.stderr
        stream.buffer.write(data)
        stream.buffer.flush()
        return
    view = memoryview(data)
    while view:
        written = os.write(fd, view)
        view = view[written:]


def read_dsr(fd: int, timeout: float) -> bytes:
    """Reads until the DSR reply's final ``R``, or the timeout expires."""
    if os.name == "nt":
        assert _CONSOLE is not None
        return _CONSOLE.read_dsr(fd, timeout)
    deadline = time.perf_counter() + timeout
    seen = bytearray()
    while True:
        remaining = deadline - time.perf_counter()
        if remaining <= 0:
            raise TimeoutError(f"no DSR reply within {timeout:.1f}s (saw {bytes(seen)!r})")
        ready, _, _ = select.select([fd], [], [], remaining)
        if not ready:
            raise TimeoutError(f"no DSR reply within {timeout:.1f}s (saw {bytes(seen)!r})")
        chunk = os.read(fd, 64)
        if not chunk:
            raise TimeoutError("the pty closed while waiting for the DSR reply")
        seen.extend(chunk)
        if seen.endswith(b"R"):
            return bytes(seen)
        # Drop anything before the start of a reply; keep the buffer bounded so a
        # terminal that echoes the request cannot grow it without limit.
        start = seen.rfind(b"\x1b[")
        if start > 0:
            del seen[:start]


def measure(fd_in: int, fd_out: int, payload: bytes, timeout: float) -> tuple[float, bytes]:
    """Feeds one payload, then the DSR request, and times the answer."""
    write_all(fd_out, RESET)
    # The reset is part of the workload's setup, not of its measurement, but it
    # is ordered before the payload by the pty, so the parser has already seen it
    # when the DSR answer arrives.
    start = time.perf_counter_ns()
    write_all(fd_out, payload)
    write_all(fd_out, DSR_REQUEST)
    reply = read_dsr(fd_in, timeout)
    elapsed = (time.perf_counter_ns() - start) / 1e9
    return elapsed, reply


def progress_writer(path: str | None):
    """Where the per-run lines go: stderr normally, a file for a driver."""
    if not path:
        return lambda line: print(line, file=sys.stderr, flush=True)
    handle = open(path, "a", encoding="utf-8", buffering=1)
    return lambda line: print(line, file=handle, flush=True)


def run(args: argparse.Namespace) -> int:
    if args.start_marker:
        with open(args.start_marker, "w", encoding="utf-8") as handle:
            handle.write(f"{time.time():.6f}\n")

    if not (os.isatty(0) and os.isatty(1)):
        print("throughput.py must run inside a terminal", file=sys.stderr)
        return 2
    if args.bytes < 1 or args.runs < 1:
        print("--bytes and --runs must be positive", file=sys.stderr)
        return 2

    selected = args.workload or ["all"]
    if "all" in selected:
        names = list(WORKLOADS)
    else:
        names = list(dict.fromkeys(selected))

    columns, rows = terminal_size(1)
    # A Windows Terminal inherits the environment of whichever process launched
    # it first, so TERM_PROGRAM and its version can name that launcher. WT_SESSION
    # is its own; the driver fills in the version from the package.
    if os.environ.get("WT_SESSION"):
        program, version = "Windows Terminal", ""
    else:
        program = os.environ.get("TERM_PROGRAM", "")
        version = os.environ.get("TERM_PROGRAM_VERSION", "")
    environment = {
        "program": program,
        "version": version,
        "term": os.environ.get("TERM", ""),
        "columns": columns,
        "rows": rows,
        "platform": platform.platform(),
        "python": platform.python_version(),
    }

    results = {
        "environment": environment,
        "bytes_per_run": args.bytes,
        "runs": args.runs,
        "workloads": {},
    }

    progress = progress_writer(args.progress)
    if args.settle > 0:
        # The window a driver just launched may still be activating; a run
        # started before it settles measures the window manager.
        time.sleep(args.settle)

    with raw_console():
        write_all(1, RESET)
        for name in names:
            payload = WORKLOADS[name](args.bytes)
            # Let the reset reach the parser before the first measurement.
            write_all(1, RESET)

            for _ in range(args.warmup):
                measure(0, 1, payload, args.timeout)

            samples = []
            last_reply = b""
            for index in range(args.runs):
                elapsed, last_reply = measure(0, 1, payload, args.timeout)
                samples.append(elapsed)
                progress(f"{name}: run {index + 1}/{args.runs} {elapsed * 1000:.1f} ms")

            median = statistics.median(samples)
            rate = (len(payload) / (1024 * 1024)) / median
            progress(f"{name}: median {median * 1000:.1f} ms ({rate:.2f} MiB/s, {args.runs} runs)")
            results["workloads"][name] = {
                "payload_bytes": len(payload),
                "samples_s": samples,
                "median_s": median,
                "min_s": min(samples),
                "max_s": max(samples),
                "mb_per_s": (len(payload) / (1024 * 1024)) / median,
                "reply": last_reply.hex(),
            }

    document = json.dumps(results, indent=2)
    if args.json:
        with open(args.json, "w", encoding="utf-8") as handle:
            handle.write(document)
            handle.write("\n")
    else:
        print(document)

    print(
        "throughput: "
        + ", ".join(
            f"{name} {entry['mb_per_s']:.1f} MiB/s"
            for name, entry in results["workloads"].items()
        )
    )
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--json", help="write the results here instead of stdout")
    parser.add_argument(
        "--workload",
        action="append",
        choices=sorted(WORKLOADS) + ["all"],
        default=None,
        help="workload to run; repeatable, defaults to all",
    )
    parser.add_argument("--bytes", type=int, default=1 << 20, help="payload size per run")
    parser.add_argument("--runs", type=int, default=7, help="measured runs per workload")
    parser.add_argument("--warmup", type=int, default=1, help="discarded runs per workload")
    parser.add_argument("--timeout", type=float, default=30.0, help="seconds to wait for a reply")
    parser.add_argument("--start-marker", help="write the wall-clock start time here (for launch latency)")
    parser.add_argument("--progress", help="append the per-run lines to this file instead of stderr")
    parser.add_argument("--status", help="write the exit code here when the probe ends, pass or fail")
    parser.add_argument(
        "--settle",
        type=float,
        default=0.0,
        help="seconds to wait before the first payload, for a window that is still opening",
    )
    args = parser.parse_args()

    code = 1
    try:
        code = run(args)
    except BaseException:
        traceback.print_exc()
        if args.progress:
            with open(args.progress, "a", encoding="utf-8") as handle:
                traceback.print_exc(file=handle)
        raise
    finally:
        if args.status:
            with open(args.status, "w", encoding="utf-8") as handle:
                handle.write(f"{code}\n")
    return code


if __name__ == "__main__":
    sys.exit(main())
