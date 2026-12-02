# Kitty frame headroom — scope and plan

Status: M1 and M2 landed (2026-12-02); M3 is in progress in `../tmplay`, and
needed the parser fix in ADR 096. It follows the two frame-throughput commits on
`main`: `perf(vt, term, adapter, winter): ingest kitty frames at line rate` and
`perf(buffer, renderer, winui): cut per-frame image repaint cost`.
Related: ADR 054 (kitty over APC), ADR 055 (the headless OpenConsole host), ADR
057 (batched images), ADR 095 (query replies), `crates/adapter/src/kitty_graphics.rs`,
`crates/winter/src/session.rs`, the sibling `../tmplay` checkout.

## Goal

Keep a full-screen kitty video at its frame rate as the window grows. Two levers
belong to the terminal: how fast it can take bytes off the client's pty, and how
many bytes the client has to send. This plan covers both.

## Where the time is now (2026-12-02)

`tmplay --stats` at 1326x746: the picture is about 2.97 MB of RGB, which zlib
level 1 turns into roughly 1.7-2.0 MB and base64 into 2.2-2.7 MB per frame. At
24 fps that is 50-65 MB/s.

- Winter's pump takes 128 KiB per read (`session.rs`, `READ_CHUNK`); in the paced
  probe a 2.9 MB frame leaves the client blocked about 17 ms, and a 1 MB frame
  about 5 ms.
- The terminal parses at roughly 0.5 ms/MB and now copies an unchanged image
  band only when it changes; painting a 1326x746 frame fits inside a 16 ms tick.
- Kitty PNG (`f=100`) decoding is in place and covered by tests, but idle until
  the client sends PNG (M3).
- ConPTY flushes inside a long APC and inserts a cursor sync; ADR 096 makes the
  parser dispatch it and return to the string, without which a PNG payload is
  cut and printed as text.
- The client still spends 15-20 ms encoding per frame and pays the write in the
  same loop. That is the limiter, and `../tmplay` owns it (M3 below).

So the terminal half is about margin: more drain rate (M1) and, with tmplay, a
much smaller payload (M2/M3).

## Milestones

| # | What | Where | Depends on | State |
|---|------|-------|------------|-------|
| M1 | 128 KiB pump reads | `crates/winter/src/session.rs` | — | landed 2026-12-02 |
| M2 | kitty `f=100` (PNG) decode | `crates/adapter/src/kitty_graphics.rs` | — (idle until M3) | landed 2026-12-02 |
| M3 | PNG frame encoder | `../tmplay` | M2 | in progress |

### M1 — larger pump reads

`READ_CHUNK` was 64 KiB. A paced probe wrote one ~1 MB or ~2.9 MB APC frame
every 40 ms for 60 frames and recorded how long the client's `write` blocked,
at five read sizes; each configuration ran twice.

| read | 1 MB sum run 1 / run 2 | 2.9 MB sum run 1 / run 2 | 2.9 MB max run 1 / run 2 |
|---|---|---|---|
| 8 KiB | 474 / 474 ms | 2215 / 2220 ms | 55 / 56 ms |
| 64 KiB | 355 / 359 ms | 1061 / 1067 ms | 23 / 23 ms |
| 128 KiB | 335 / 339 ms | 931 / 962 ms | 20 / 22 ms |
| 256 KiB | 334 / 322 ms | 1044 / 954 ms | 23 / 21 ms |
| 512 KiB | 345 / 350 ms | 1063 / 902 ms | 23 / 20 ms |

`READ_CHUNK` is now 128 KiB: it is the smallest size inside the plateau, and
256/512 KiB were not consistently better across the two runs. One heap buffer
per session thread.

End to end through `Session` and `term::Terminal` at 128 KiB, one frame every
40 ms, 60 frames: 1 MB frames blocked the client 309 ms total (max 10 ms) and
cost 46 ms of pump and parse; 2.9 MB frames blocked 1043 ms (max 24 ms) and cost
130 ms of pump and parse (about 2.2 ms per frame).

Acceptance: met for M1 — no read size regressed the client against 64 KiB, the
workspace tests and `just gate` stay green, and a read still allocates nothing.

### M2 — decode kitty PNG payloads

Landed 2026-12-02. `kitty_graphics::decode` handled `f=24` (RGB) and `f=32`
(RGBA) and refused everything else; kitty's third format is `f=100`, a PNG file.

- The base64 payload becomes a PNG stream; with `o=z` it is zlib-compressed
  first, and `S` is the PNG stream's length, which must match or the frame is
  dropped. `s` and `v` may be absent — the dimensions come from the IHDR.
- The IHDR dimensions are checked against `MAX_IMAGE_PIXELS` before the pixel
  buffer is allocated. A truncated, oversized or malformed stream returns
  `None`, which drops the frame.
- Eight-bit RGBA, RGB, grayscale-alpha and grayscale decode; palettes and `tRNS`
  are expanded by the PNG transformations. Alpha 0 is the module's transparent
  zero.
- `png` is a workspace dependency (with the `zlib-rs` flate2 backend, matching
  `zip`), a regular dependency of `adapter`, and a dev-dependency of `term` for
  the conformance cases. Decoding stays in `flush_graphics`.

Tests: `adapter` unit cases for RGBA, RGB, grayscale, `o=z` with `S`,
`S` mismatch, a truncated stream, a header-only 5000x5000 PNG, and a placement
with no `s`/`v`; `term` conformance cases that paint through the parser (PNG,
compressed PNG, a transparent pixel, malformed, oversized).

Ignored benchmark (`place_a_png_frame`; incompressible noise, PNG `Fastest`):
960x540 encodes to 2.07 MB of base64, full frame 5.7 ms (decode 3.6 ms, place
1.3 ms); 1326x746 to 3.96 MB, full 10.8 ms (decode 6.4 ms, place 2.2 ms). Noise
is the worst case for PNG; a real picture and M3's encoder choice decide whether
it beats RGB24 with zlib.

Acceptance met: each supported color type has expected-pixel tests, malformed
payloads drop the frame, and the header check happens before any pixel
allocation.

### M3 — PNG frames from tmplay

This one is in `../tmplay`, and M2 is idle without it. The player currently
hands RGB24 to the kitty encoder; add a PNG path (`f=100`, `S`, optionally
`o=z`) using a fast encoder, and measure encode milliseconds against bytes saved
at 1326x746. PNG with filters should cut the payload several-fold where zlib on
raw RGB barely decorrelates it.

Capability: the protocol has no dedicated format query, so a client asks with
`a=q,e=T,f=100` and looks for `f=100` in the reply. `query_reply` now reports
the decodable formats (24, 32 and 100) for that action, so a client can
transmit PNG only when the reply names it and fall back to RGB24 otherwise; or
make it an explicit flag until both sides ship. Accept the change only if
`encode + write` at 1326x746 fits the frame interval in `--stats`; a smaller
payload that costs more encode time is not a win.

Acceptance: a real file's `--stats` at 1326x746 shows the per-frame write and the
drop count both below the RGB24 run, with no audio underrun.

### M3 integration — a ConPTY flush inside an APC

Sending PNG exposed a console-host behaviour the RGB24 path had not hit: the
packed `OpenConsole.exe` flushes its output engine inside a long APC and inserts
`CSI 6 n` plus a cursor move, so the terminal saw the payload split by an ESC.
The parser ended the string there and printed the rest of the base64 as text.
ADR 096 records the fix and the evidence: 80 of 13,907 APCs were split in a
three-second capture, and suppressing the injected `CSI 6 n` instead of
answering it stalled the host.

With the fix, the real M3 binary under Winter's `Session`, parser and control
played a 1326x746 file at 24 fps for ten seconds with `frames=233 drops=0`, and
the total time blocked in `write_all` was 32 ms. The status row named
`kitty png 1312x738`, and no payload text reached the screen.

## Verification

- `cargo test -p adapter -p term` and the conformance corpus.
- `cargo test -p term --release --test perf -- --ignored --nocapture` for the
  parser; the adapter's ignored `place_a_tmplay_frame` and `place_a_png_frame`
  cases for the decoders.
- `just gate` before each commit; `../tmplay`'s `just gate` for M3.
- A rebuilt Winter must be relaunched before measuring: the stats from an old
  window describe the old binary. That cost a wrong conclusion once already.

## Open questions

- Does the packed OpenConsole get faster purely because the payload is smaller,
  or is there also a per-APC-string cost? The probe measured per-byte
  throughput with the sequence count held constant, so this is untested.
- Whether a real video PNG decodes faster or slower than the noise benchmark;
  the unfilter path is data-dependent, and M3 is where the real payloads arrive.
- Whether raw RGB24 should stay the default and PNG be used only after a
  successful handshake, or PNG becomes the default once both sides support it.
