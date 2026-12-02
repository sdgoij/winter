//! Wall-clock probes for the parser's hot paths.
//!
//! Run one with `cargo test -p term --release --test perf -- --ignored --nocapture`
//! (or `just test-long`, which runs every ignored case in release mode).

use std::time::Instant;

use term::Terminal;

/// The APC stream one kitty frame arrives as: a control chunk and 4096-byte
/// continuations, exactly the shape tmplay writes.
fn frame_stream(payload: &[u8]) -> Vec<u8> {
    let encoded = vt::encode(payload);
    let chunks: Vec<&str> = encoded
        .as_bytes()
        .chunks(4096)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    let mut stream = String::new();
    for (index, chunk) in chunks.iter().enumerate() {
        let last = index + 1 == chunks.len();
        stream.push_str("\x1b_G");
        if index == 0 {
            stream.push_str("a=T,f=24,s=960,v=540,o=z,i=1,p=1,c=120,r=34,C=1,N=1,q=2");
        }
        stream.push_str(if last { "m=0;" } else { "m=1;" });
        stream.push_str(chunk);
        stream.push_str("\x1b\\");
    }
    stream.into_bytes()
}

#[test]
#[ignore = "a wall-clock benchmark; run with --ignored --nocapture"]
fn parsing_a_kitty_frame() {
    // An RGB24 960x540 frame, base64-encoded as the player transmits it.
    let stream = frame_stream(&vec![0x5au8; 960 * 540 * 3]);

    let iterations = 20u32;
    let mut terminal = Terminal::new();
    let started = Instant::now();
    for _ in 0..iterations {
        terminal.process_bytes(&stream);
    }
    let per_frame = started.elapsed() / iterations;
    println!("parse {} bytes: {} us/frame", stream.len(), per_frame.as_micros());
}
