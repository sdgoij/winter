//! Proves a client that waits on its stdin console handle wakes when input
//! arrives, even though it never queues a read.
//!
//! Windows OpenSSH's stdin thread waits this way while a session winds down: it
//! calls `WaitForSingleObject` on `GetStdHandle(STD_INPUT_HANDLE)` instead of
//! blocking in `ReadConsole`. A host that only completes queued reads never
//! signals that handle, so `ssh git@github.com` hangs at
//! `PTY allocation request failed on channel 0` even after the user presses
//! Enter.
//!
//! The client here is a PowerShell probe that waits on the handle and reports
//! the wait result. The in-process host must signal the input-available event
//! the client registered, which this asserts by sending a keystroke and
//! requiring `RESULT 0` (`WAIT_OBJECT_0`).
//!
//! Environment-dependent: it spawns PowerShell and a real ConPTY, so it is
//! ignored and runs with
//! `cargo test -p server --features conhost --test input_handle -- --ignored`.

#![cfg(all(windows, feature = "conhost"))]

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use server::pty::{Pty, PtyCommand, PtySize};

/// How long the probe waits on the handle. It must outlast PowerShell startup
/// plus the test's keystroke, and it bounds the failure case.
const PROBE_WAIT_MS: u32 = 6000;

/// How long to wait for PowerShell to reach `WAITING`, then for the probe to
/// finish. Generous, because process startup dominates an ignored test.
const STARTUP_LIMIT: Duration = Duration::from_secs(30);
const RESULT_LIMIT: Duration = Duration::from_secs(8);

/// A probe that waits on the stdin console handle and prints the wait result.
fn probe_script() -> String {
    format!(
        r#"
Add-Type -Name K -Namespace W -MemberDefinition '[DllImport("kernel32.dll")] public static extern System.IntPtr GetStdHandle(int n); [DllImport("kernel32.dll")] public static extern uint WaitForSingleObject(System.IntPtr h, uint ms); [DllImport("kernel32.dll")] public static extern bool FlushConsoleInputBuffer(System.IntPtr h);'
$h = [W.K]::GetStdHandle(-10)
# Clear buffered input and a signal a startup query may have left, so the wait
# below can only complete when the test types.
[void][W.K]::WaitForSingleObject($h, 0)
[void][W.K]::FlushConsoleInputBuffer($h)
[void][W.K]::WaitForSingleObject($h, 0)
[Console]::Error.WriteLine('WAITING')
$result = [W.K]::WaitForSingleObject($h, {PROBE_WAIT_MS})
[Console]::Error.WriteLine("RESULT $result")
"#
    )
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
            `cargo test -p server --features conhost --test input_handle -- --ignored`"]
fn a_client_waiting_on_its_input_handle_wakes_when_input_arrives() {
    let path = std::env::temp_dir().join("winter-wait-handle.ps1");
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

    let waited = wait_for(&buffer, "WAITING", STARTUP_LIMIT);
    if waited.is_some() {
        // The probe is blocked on the handle. With input pumped every pass, the
        // keystroke reaches the console and the host signals the handle.
        let _ = pty.write_all(b"\r");
    }
    let result = wait_for(&buffer, "RESULT 0", RESULT_LIMIT);

    let _ = pty.kill();

    let reached = waited.is_some();
    let text = match waited {
        Some(text) => text,
        None => String::from_utf8_lossy(&buffer.lock().unwrap()).into_owned(),
    };
    assert!(reached, "the probe never reached WAITING; output:\n{text}");
    assert!(
        result.is_some(),
        "a client waiting on its input handle was not woken by a keystroke; output:\n{}",
        String::from_utf8_lossy(&buffer.lock().unwrap())
    );
}
