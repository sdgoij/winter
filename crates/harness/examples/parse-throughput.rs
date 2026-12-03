//! Parse throughput of the terminal engine, without the pty.
//!
//! `scripts/bench` measures a whole terminal. On Windows most of a multi-byte
//! payload's time is spent around the parser: the console client hands ConPTY
//! UTF-16, ConPTY converts it back to UTF-8, and only then does the engine see
//! bytes. This feeds a `Control` directly, so the number covers the parser and
//! the buffer alone — what a change to either should move. Compare it with
//! `scripts/bench` to decide which half a throughput change came from.
//!
//! Run it with a payload size in bytes (default 1 MiB):
//!
//!     cargo run --release -p harness --example parse-throughput -- 4194304

use std::time::Instant;

use winter::term_connection::Queue;
use winter::term_control::Control;

fn repeat_to(piece: &[u8], size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(size + piece.len());
    while out.len() < size {
        out.extend_from_slice(piece);
    }
    out.truncate(size);
    out
}

fn main() {
    let cjk = "終端機效能測試，漢字とかな交じり文。";
    let emoji = "🙂🚀🌍🧪";
    let words =
        b"the quick brown fox jumps over the lazy dog 0123456789 ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghijklmnopqrstuvwxyz";
    let size = std::env::args()
        .nth(1)
        .and_then(|arg| arg.parse().ok())
        .unwrap_or(1 << 20);

    let ascii = repeat_to(&[&words[..78], b"\r\n"].concat(), size);
    let latin = repeat_to(
        "déjà vu naïve café crème brûlée à l'orange déjà vu naïve café crème brûlée à l'orange \r\n".as_bytes(),
        size,
    );
    let cjk_only = repeat_to(format!("{}\r\n", cjk.repeat(3)).as_bytes(), size);
    let emoji_only = repeat_to(format!("{}\r\n", emoji.repeat(8)).as_bytes(), size);
    let mixed = repeat_to(
        format!("{cjk} {emoji} {}\r\n", String::from_utf8_lossy(&words[..40])).as_bytes(),
        size,
    );

    let payloads = [
        ("ascii", ascii),
        ("latin", latin),
        ("cjk", cjk_only),
        ("emoji", emoji_only),
        ("mixed", mixed),
    ];

    for (name, payload) in &payloads {
        let feed = Queue::default();
        let mut control = Control::new(Box::new(feed.clone()), (120, 30));
        feed.feed(payload);
        control.pump();

        let runs = 5;
        let mut best = f64::MAX;
        for _ in 0..runs {
            feed.feed(payload);
            let start = Instant::now();
            control.pump();
            best = best.min(start.elapsed().as_secs_f64());
        }
        let mib = payload.len() as f64 / (1024.0 * 1024.0);
        println!(
            "{name:8} {:>8.1} ms   {:>7.1} MiB/s (best of {runs})",
            best * 1000.0,
            mib / best
        );
    }
}
