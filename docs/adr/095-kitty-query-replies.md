# ADR 095 — Kitty queries are answered, and ConPTY carries the answer

- Status: Accepted
- Date: 2026-11-30
- Related: `crates/adapter/src/kitty_graphics.rs`, `crates/adapter/src/adapt_dispatch.rs`, `crates/server/src/conpty.rs`, ADR 054, ADR 055

## Context

`../tmplay` refuses to play unless the terminal confirms the graphics protocol.
It writes kitty's `a=q` support query and feature queries, then `CSI 14 t`,
`CSI 16 t`, `CSI 18 t` and `CSI c`, and treats a graphics reply before the
device-attributes reply as confirmation. ADR 054 parsed `a=q` and ignored it, so
the player fell back even though the terminal could already paint an image.

Answering was only half the problem. On Windows, ConPTY's input parser ignores
every SOS/PM/APC string (`StateMachine::_EventSosPmApcString`), so an APC written
to the pty input never reaches the child, while CSI and OSC responses do.

## Decision

- `KittyGraphics::apply` returns the reply an `a=q` owes, and
  `AdaptDispatch::apc` appends it to the response queue wrapped as an APC. The
  queue is written in order, so the reply precedes the device-attributes reply
  that normally follows it in the same batch.
- The support query (`a=q` without `e`) answers `i=<id>;OK`.
- A feature query answers `e=T,C=1` — transmit-and-display and cursor anchoring
  are implemented — and omits `U`, because Unicode placeholders are not. Any
  other `e` answers `ENOTSUP:unsupported extension`.
- `q=1` suppresses an OK but still reports an error; `q=2` suppresses both.
- On Windows, `conpty::Pty::write_all` recognises one complete kitty APC and
  writes it as one Win32 input-mode key-down record per byte
  (`CSI 0;0;<byte>;1;0;1 _`). ConPTY turns those records into key events, and a
  client reading its input receives the bytes. Every other write is unchanged;
  a Unix pty passes the APC through untouched.
- A host that cannot paint the images turns the protocol off with
  `AdaptDispatch::set_graphics_supported`. A renderer-free `Engine` has no way
  to deliver an image band to its painter, so it starts with the protocol off
  and drops every kitty APC, including the support query; `Surface` turns it on
  because its renderer paints the bands. A client then falls back to characters
  instead of painting into a terminal that would never show it.
- The paint path, chunking, zlib, RGB/RGBA and deletion are unchanged from ADR
  054 and ADR 057.

## Consequences

- `../tmplay --probe` reports `protocol: kitty` on Windows through the packed
  `OpenConsole.exe` as well as on Unix, and its demo paints into the buffer.
- The Win32-record encoding is a transport workaround, not a protocol feature.
  It relies on ConPTY accepting Win32 input-mode records, which the packed host
  requests at startup. The console converts each record back into the character
  the client reads, including the ESC that opens the reply.
- A connection that is not a ConPTY — the `Queue` an embedding or a test owns —
  is unchanged and still receives the APC bytes inside the process.
- Animation, Unicode placeholders, `a=t`, `a=p`, PNG payloads and z-index remain
  unimplemented; a feature query names them unsupported instead of claiming
  them.
- An embedding that can paint images must say so; until the grid snapshot can
  carry a band, an `Engine` host cannot, so the protocol stays off there.

## Alternatives considered

- **Write the APC raw and accept that Windows cannot answer.** That is the state
  ADR 054 left, and it makes the player unusable here.
- **Answer with an OSC or an unknown CSI.** ConPTY passes those through, but a
  kitty client only looks for an APC `G` reply.
- **Build a console host that forwards input APCs.** The long-term answer, and a
  project of its own; the record encoding needs neither a new process nor a new
  `unsafe` exemption.
