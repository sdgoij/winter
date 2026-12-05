# ADR 094 — Sharing a tab replicates the pty's byte stream, not its pixels

- Status: Accepted
- Date: 2026-11-30
- Related: `docs/tab-sharing-scope.md` (the design and its milestones),
  `crates/term/src/{rehydrate,terminal,output_engine}.rs`,
  `crates/winter/src/{term_connection,term_control}.rs`,
  `crates/settings/src/actions.rs`; ADRs 001, 002, 005, 016, 017, 018, 019, 021,
  036, 080, 082, 083. The sibling `../goats` checkout
  (`crates/{proto,session}` and `crates/server`).

## Context

A tab is a pseudo terminal on this machine and the terminal state derived from
its bytes. Sharing one means another person's Winter — or another host — sees
the same output, and, when the host allows it, types into the same shell.

ADR 036 already names the seam for this:

> A second backend (the remoting row) implements the trait and nothing in the
> control changes.

`docs/plan.md` carries the row `crates/winter/src/remoting.rs — WebSocket
terminal`, and it has never been built. A WebSocket is the smallest part of
the problem. What is missing is the decision about *what* a remote terminal
receives, how a late joiner catches up, and who owns the pty when two windows
disagree about its size.

The sibling `goats` project settled the transport and session shapes for a
peer-to-peer game: iroh QUIC endpoints addressed by tickets, a versioned ALPN,
a host/client handshake, JSON control frames, canonical names, rate limits, one
node serving several protocols, and an optional gossip swarm. Those are worth
borrowing. Its datagram economy, public lobby default and world simulation are
not: a terminal's bytes are an ordered stream and a shell is not a public room.

## Decision

1. **The replication unit is the pty's ordered byte stream.** The host relays
   the bytes its shell wrote; each viewer feeds them to the same `Terminal` the
   host uses. The ordered stream is the shared source; each buffer is a pure
   function of it. Pixels (ADR 083), grid/state snapshots and a host-side
   terminal service were rejected: they need a wire schema for every attribute,
   image and mode, and they turn selection, search, copy and scrollback into
   host RPCs. The byte stream is usually smaller, needs no schema, and keeps
   those local.
2. **`Connection` is the seam on both ends.** The host wraps its `Session` in a
   tee that is a `Connection`; a viewer's tab is a `Control` over a
   `RemoteConnection`. ADR 036's five methods are the whole contract, so
   `Control`, `grid`, `view`, `input`, `find` and every draw path are untouched.
   `Control` does not learn that a network exists.
3. **A late joiner gets a keyframe, then the live tail.** `term::rehydrate`
   serialises the adapter and active page into VT a fresh terminal consumes;
   the tail is the bytes after the boundary. The keyframe is taken only at a
   parser/UTF-8 boundary (`Terminal::is_at_boundary`), because a pty chunk may
   split an escape sequence or a character. v1 reconstructs the visible screen,
   modes, margins, cursor, title, colour table, charsets and line renditions;
   scrollback, images transmitted before the join, macros, soft fonts, DRCS,
   saved cursors, custom tab stops, protected cells and marks are later work,
   named in the scope document rather than silently lost.
4. **The host owns the pty and its size.** A pty has one size; per-viewer
   reflow would fork the stream. A viewer's `Control` is sized to the session,
   not to its pane, and maps that grid into the pane. `Resize` is a request that
   the host accepts only under its policy.
5. **Roles, not a free-for-all.** Host, driver and viewer. A viewer is read-only
   until the host grants the driver role; input is refused at the host, not
   merely greyed out. Only the host answers the program's terminal queries
   (`Control::set_answer_queries(false)` on a viewer), or the program receives
   two replies.
6. **A ticket is an endpoint plus a rotatable per-session token.** The host
   checks the token in `Hello`, so a leaked ticket can be revoked without
   moving the endpoint. Discovery borrows the `goats` gossip topic and LAN
   beacon but is **opt-in and off by default**: an advert that says "this
   machine has a shell" is not a game lobby.
7. **`crates/share` sits above `winter`.** It carries iroh, tokio and the
   `Tee`/`RemoteConnection`; `winter` gains only the keyframe serializer and the
   query switch. No network dependency enters the core or the default build;
   the shell and `app` gate the feature. `term`'s serializer is behind its own
   `rehydrate` feature until `share` consumes it.

The wire borrows `goats`' control plane — JSON frames with a `u32` length
prefix and hard caps — but the output and input planes are binary chunks on
reliable QUIC streams, not datagrams: the parser is not loss-tolerant and input
is low-rate. Frame, chunk and keyframe sizes are capped with compile-time
asserts, as `goats` does for its world budget.

## Rationale

- **The emulator already is the decoder.** Two terminals fed the same ordered
  bytes agree by construction; that is the port's central invariant. Reusing it
  avoids a second, drifting representation of a terminal on the wire.
- **The seam is already chosen.** ADR 036 built `Connection` so a second
  backend could exist without touching the control. Using it is cheaper and
  safer than adding a parallel rendering path.
- **Late join is the only genuinely new emulation work.** It belongs in `term`,
  where the buffer and modes live (ADR 002), and it is testable without a
  network. Splitting it out lets the transport land on a proven foundation.
- **A remote tab is still a terminal.** Local search, selection, copy,
  scrollback and accessibility come for free; a grid-snapshot protocol would
  have to reinvent each.
- **The security boundary is consent.** iroh authenticates the peer and
  encrypts the transport, but a driver's input runs as the host's user. The
  design says so, makes viewers read-only, and gives the host revocation.

## Consequences

- `term` gains a feature-gated serializer and a boundary predicate, with a
  conformance corpus (text, attributes, wide and combining cells, both screens,
  margins, origin, charsets, hyperlinks, line renditions, colours, title) and a
  property test that a keyframe plus tail equals an unsplit parse. It landed
  with M1.
- `winter` gains `Control::{is_at_boundary, rehydration}` with M1 and
  `Control::set_answer_queries` with M3. No other core module changes.
- A new crate, `winter-share`, depends on `winter`, `iroh`, `iroh-tickets`,
  `tokio`, `serde` and `serde_json` behind its `transport` feature (M2 landed);
  the default build is empty. This is a large dependency tree, off for `demo`,
  `napi`, `harness`, `embed` and wasm, and `deny.toml`/`licenses` audit it.
- A remote tab's exit is a *detach*, not a close (ADR 036's local policy is
  overridden), so a dropped connection does not destroy the last screen. v1 has
  no resume.
- A slow viewer is never allowed to apply backpressure to the pty or the local
  UI: the frame loop only ever hands off, and it never awaits a viewer. The
  per-viewer output queues are still unbounded in M3; bounding them and
  disconnecting a stalled viewer is a named follow-up, not a silent gap.
- The inactive screen buffer is not replayed in v1: a program that leaves the
  alternate screen after a join shows the viewer a blank main screen. Images
  drawn before the join are also absent. Both are named follow-ups.
- The feature is not done before the shell integration milestone (M4); M1–M3
  live behind the feature and are tested without a window. M4 landed in `winui`
  and `gtk4`: the `share` feature (off by default) adds `ctrl+shift+s` and
  `ctrl+shift+a`, the ticket/roster panel, the remote tab sized to the welcome,
  and the detach-not-close exit rule. The action starts a host without opening a
  dialog and draws a translucent notice at the shared pane's bottom-right: the
  status, a copy button whose glyph pulses into a check, and a close button that
  ends the session. Invoking the action again opens the roster. `cocoa` landed
  the same milestone with the same notice and its own roster and attach windows.
- Stopping a session closes its host, but the tee keeps the command channel, so
  the share action can start a new session on the same pane. The host's size is
  still fixed at start because `Tee::resize` does not reach the `Host`; the
  resize policy is a later milestone.
- The host's `serve_keyframe` treats the call as the cut: output buffered before
  it is already in the keyframe and is dropped rather than replayed. A shell
  cannot take its keyframe at the join's exact sequence — it must wait for a
  parser boundary — so the frame loop and the tee share one ordered command
  channel, which is what makes the cut exact.

## Alternatives considered

| Alternative | Why not |
|---|---|
| Pixel frames (ADR 083) | Megabits per keystroke, no text for selection or accessibility, no local copy, no scrollback. A frame server is right for an editor that cannot link Rust. |
| Grid/state snapshots (the shape of `goats`' `WorldState`) | Every attribute, hyperlink, wide cell, image, alt-screen and mode needs a wire schema; search, selection, copy and scrollback become host RPCs; the source of truth moves to the host for no gain. |
| A host-side terminal service with a thin renderer | The same as grid snapshots, plus a new rendering contract. `Control` exists on both ends. |
| Raw journal replay from pty spawn | Exact only if sharing began at spawn and the journal is unbounded; it fails on the case the feature is for — sharing a tab that is already open. Kept as a bootstrap if the serializer slips, not as the plan. |
| Depend on `goats`' `session`/`proto` crates | They are a game's vocabulary (`PeerState`, `WorldState`) and a cross-repo dependency is fragile. The patterns were ported; the crates were not. |
| A central relay / account service | The workspace's proven P2P choice needs no server; a terminal share is a consent relationship, not a hosted product. |
| tmux/screen multi-attach over SSH | It shares a session inside a multiplexer, not this app's tab, and imposes tmux; a different feature. |
| A public discovery swarm by default | A game lobby may be public; an advert for a shell may not. Discovery is opt-in. |

## Amendment — 2026-12-05: the tab handshake prefers post-quantum key exchange

A shared tab is exactly the harvest-now-decrypt-later case: an attacker can record
the QUIC packets now and keep the session's contents for a future
cryptographically relevant quantum computer. iroh 1.2 can negotiate TLS 1.3's
hybrid X25519MLKEM768 group through rustls and aws-lc-rs, so v1 opts in, as the
NSA's CNSA 2.0 guidance and iroh's post-quantum write-up recommend.

`winter-share` builds every endpoint with an explicit aws-lc-rs
`CryptoProvider` whose `kx_groups` start with X25519MLKEM768, then X25519, P-256
and P-384. iroh's default `tls-ring` feature is dropped and `tls-aws-lc-rs` is
enabled instead: ring has no ML-KEM, and noq prefers its ring provider when both
backends are linked. The workspace also asks rustls for `prefer-post-quantum`,
which links aws-lc-rs and orders rustls's default provider the same way, so
relay and discovery TLS share the policy.

The hybrid is **preferred, not forced**. The classical groups stay because n0's
relays and discovery do not offer ML-KEM yet, and a PQ-only endpoint would lose
WAN reachability, which iroh's own example states. Both Winter endpoints offer
the same ordered list, so a host and a viewer negotiate the hybrid; a peer or
relay without it falls back to X25519. Signatures remain Ed25519: there is no
harvest-now-decrypt-later analogue for them, and no industry-consensus
post-quantum signature to move to yet.

The cost is `aws-lc-sys`, a C dependency built with cmake, and about 1 KiB more
in each handshake direction, so a handshake may need more than one datagram.
`crates/share/src/node.rs` has a case asserting the offer order, and the host
and client cases exercise a real handshake with that provider.

Release packaging enables the feature: `scripts/package.sh` and `just dist`
build `app --features share`, which turns on `winter-share/transport`, so the
shipped binary includes tab sharing and the handshake above. The gate's
`check-share` compiles that feature set, so a tag is never the first build with
it.
