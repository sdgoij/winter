//! Proves a client that enabled `ENABLE_VIRTUAL_TERMINAL_INPUT` reads the VT
//! sequence a key was encoded as.
//!
//! Windows OpenSSH and WSL read their console input this way: they ask the
//! console to translate key input into the bytes a terminal sends and forward
//! those bytes to the remote. The in-process host is that console (ADR 103), so
//! the input parser must pass a sequence it declines through to the client
//! instead of dropping it (ADR 106). A dropped arrow key is the visible bug:
//! typing works, but nothing moves.
//!
//! The client here is a PowerShell probe that switches its stdin to raw VT
//! input and reads three characters. The test writes `ESC [ A`, the encoding of
//! Arrow Up, into the pty and requires the probe to report exactly those bytes.
//!
//! Environment-dependent: it spawns PowerShell and a real ConPTY, so it is
//! ignored and runs with
//! `cargo test -p server --features conhost --test vt_input -- --ignored`.

#![cfg(all(windows, feature = "conhost"))]

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use server::pty::{Pty, PtyCommand, PtySize};

/// How long to wait for PowerShell to reach `READY`, then for the read result.
const STARTUP_LIMIT: Duration = Duration::from_secs(30);
const RESULT_LIMIT: Duration = Duration::from_secs(10);

/// A probe that switches stdin to raw VT input and reads three characters.
fn probe_script() -> String {
    r#"
Add-Type -Name K -Namespace W -MemberDefinition '[DllImport("kernel32.dll")] public static extern System.IntPtr GetStdHandle(int n); [DllImport("kernel32.dll")] public static extern bool GetConsoleMode(System.IntPtr h, out uint m); [DllImport("kernel32.dll")] public static extern bool SetConsoleMode(System.IntPtr h, uint m); [DllImport("kernel32.dll")] public static extern bool FlushConsoleInputBuffer(System.IntPtr h);'
$h = [W.K]::GetStdHandle(-10)
$m = [uint32]0
$got = [W.K]::GetConsoleMode($h, [ref]$m)
# Raw, VT input on: LINE (2), ECHO (4) and PROCESSED (1) off, VIRTUAL_TERMINAL (0x200) on.
$vt = [uint32]((($m -band (-bnot 7)) -bor 0x200))
$set = [W.K]::SetConsoleMode($h, $vt)
[void][W.K]::FlushConsoleInputBuffer($h)
[Console]::Error.WriteLine("READY got=$got set=$set was=$m now=$vt")
for ($i = 0; $i -lt 3; $i++) {
    $value = [Console]::In.Read()
    if ($value -lt 0) { break }
    [Console]::Error.WriteLine(("GOT {0:X2}" -f $value))
}
[Console]::Error.WriteLine("DONE")
"#
        .to_owned()
}

/// Reads the pty's output into a shared buffer on its own thread.
fn collect(pty: &Pty) -> Arc<Mutex<Vec<u8>>> {
    let mut reader = pty.try_clone_reader().expect("clone reader");
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&buffer);
    thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(count) => sink.lock().unwrap().extend_from_slice(&chunk[..count]),
            }
        }
    });
    buffer
}

/// Waits until the output contains `needle`, returning the text seen so far
/// when it does (or `None` on timeout).
fn wait_for(buffer: &Arc<Mutex<Vec<u8>>>, needle: &str, limit: Duration) -> Option<String> {
    let deadline = Instant::now() + limit;
    loop {
        let text = String::from_utf8_lossy(&buffer.lock().unwrap()).into_owned();
        if text.contains(needle) {
            return Some(text);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "spawns PowerShell and a real ConPTY; run with \
            `cargo test -p server --features conhost --test vt_input -- --ignored`"]
fn a_vt_input_client_reads_the_sequence_an_arrow_key_encodes() {
    let path = std::env::temp_dir().join("winter-vt-input.ps1");
    std::fs::write(&path, probe_script()).expect("write probe script");
    let script = path.to_string_lossy().into_owned();

    let mut pty = Pty::spawn(
        &PtyCommand::new("powershell.exe").args([
            "-NoLogo",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &script,
        ]),
        PtySize::new(100, 30),
    )
    .expect("spawn probe");
    let buffer = collect(&pty);

    let ready = wait_for(&buffer, "READY", STARTUP_LIMIT);
    if ready.is_some() {
        let _ = pty.write_all(b"\x1b[A");
    }
    let result = wait_for(&buffer, "DONE", RESULT_LIMIT);

    let _ = pty.kill();

    let text = String::from_utf8_lossy(&buffer.lock().unwrap()).into_owned();
    assert!(ready.is_some(), "the probe never reached READY; output:\n{text}");
    assert!(result.is_some(), "the probe never finished reading; output:\n{text}");
    for expected in ["GOT 1B", "GOT 5B", "GOT 41"] {
        assert!(
            text.contains(expected),
            "the client did not read {expected}; output:\n{text}"
        );
    }
}
