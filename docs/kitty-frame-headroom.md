# Kitty frame headroom — scope and plan

Status: M1 landed (2026-12-02); M2 and M3 remain proposed. It follows the two
frame-throughput commits on `main`: `perf(vt, term, adapter, winter): ingest kitty
frames at line rate` and `perf(buffer, renderer, winui): cut per-frame image
repaint cost`.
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
- The client still spends 15-20 ms encoding per frame and pays the write in the
  same loop. That is the limiter, and `../tmplay` owns it (M3 below).

So the terminal half is about margin: more drain rate (M1) and, with tmplay, a
much smaller payload (M2/M3).

## Milestones

| # | What | Where | Depends on | State |
|---|------|-------|------------|-------|
| M1 | 128 KiB pump reads | `crates/winter/src/session.rs` | — | landed 2026-12-02 |
| M2 | kitty `f=100` (PNG) decode | `crates/adapter/src/kitty_graphics.rs` | — (dark until M3) | proposed |
| M3 | PNG frame encoder | `../tmplay` | M2 | proposed |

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

The decoder in `kitty_graphics::decode` handles `f=24` (RGB) and `f=32` (RGBA)
and refuses everything else. kitty's third format is `f=100`, a PNG file:

- The base64 payload decodes to the PNG stream; with `o=z` it is zlib-compressed
  first, and `S` is the PNG stream's length after that inflation. `s` and `v`
  may be absent for PNG — the dimensions come from the IHDR.
- Decode to RGBA8, convert to the module's `0xAARRGGBB` (alpha 0 stays
  transparent), and enforce `MAX_IMAGE_PIXELS` on the header's dimensions before
  allocating. A truncated or oversized PNG is refused, not panicked on.
- `png` is already a workspace dev-dependency (winter's `write-icon` example).
  Promote it to `[workspace.dependencies]` and add it to `adapter`, then let
  `deny` check the licence. Decoding stays in `flush_graphics` for now.

Conformance cases in `crates/term/tests/conformance/kitty_graphics.rs`: an
opaque 2x2 PNG, a transparent pixel, the same payload with `o=z`, a truncated
stream, an IHDR past the pixel cap, and a placement with no `s`/`v`. An ignored
wall-clock case in `adapter` measures decode + place for a full-screen PNG.

Open question: PNG decode is inflate plus unfilter, which may cost more on the
UI thread than the raw-zlib path even though the wire bytes are far smaller. If
the benchmark says it does, move `flush_graphics`'s decode to a worker thread as
part of M3's integration rather than shipping a slower UI tick.

Acceptance: the pixel-equality cases pass with raw and PNG frames of the same
picture; the ignored benchmark reports decode + place; a malformed payload
returns `None` (which drops the frame) rather than growing or panicking.

### M3 — PNG frames from tmplay

This one is in `../tmplay`, and M2 is dormant without it. The player currently
hands RGB24 to the kitty encoder; add a PNG path (`f=100`, `S`, optionally
`o=z`) using a fast encoder, and measure encode milliseconds against bytes saved
at 1326x746. PNG with filters should cut the payload several-fold where zlib on
raw RGB barely decorrelates it.

Capability is the trap: kitty's support query cannot ask about formats, and ADR
095 only answers `a=q` and `e=T`. Negotiate by sending a 1x1 PNG
transmit-and-display with a normal reply requested and treating `OK` as support,
falling back to RGB24 otherwise; or make it an explicit flag until both sides
ship. Accept the change only if `encode + write` at 1326x746 fits the frame
interval in `--stats`; a smaller payload that costs more encode time is not a
win.

Acceptance: a real file's `--stats` at 1326x746 shows the per-frame write and the
drop count both below the RGB24 run, with no audio underrun.

## Verification

- `cargo test -p adapter -p term` and the conformance corpus.
- `cargo test -p term --release --test perf -- --ignored --nocapture` for the
  parser, and the adapter's ignored `place_a_tmplay_frame` case.
- `just gate` before each commit; `../tmplay`'s `just gate` for M3.
- A rebuilt Winter must be relaunched before measuring: the stats from an old
  window describe the old binary. That cost a wrong conclusion once already.

## Open questions

- Does the packed OpenConsole get faster purely because the payload is smaller,
  or is there also a per-APC-string cost? The probe measured per-byte
  throughput with the sequence count held constant, so this is untested.
- 256 versus 512 KiB reads under a bursty client; the pipe returns partial
  buffers, so the worst case matters more than the average.
- Whether raw RGB24 should stay the default and PNG be used only after a
  successful handshake, or PNG becomes the default once both sides support it.
