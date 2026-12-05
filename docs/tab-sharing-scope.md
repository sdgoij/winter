# Sharing a tab — scope and shape

- Status: Accepted as ADR 094. M1, M2 and M3 have landed (2026-11-30): the
  keyframe serializer and its conformance tests, the boundary predicate, the
  `winter::Control` wrappers and the query switch, and the `crates/share`
  transport (node, ticket, handshake, read-only attach, keyframe-plus-tail,
  roster, disconnect, tee, remote input, driver role and input budget) behind
  the `rehydrate` and `transport` features. Shell integration and the rest are
  milestones below.
- Date: 2026-11-30
- Related: `crates/winter/src/{term_connection,term_control,session,embed}.rs`,
  `crates/server/src/pty.rs`, `crates/settings/src/actions.rs`, the three shells;
  ADRs 001, 002, 005, 016, 017, 018, 019, 021, 036, 080, 082, 083. The sibling
  `../goats` checkout, principally `crates/proto/src/lib.rs`,
  `crates/session/src/{lib,node,swarm}.rs` and `crates/server/src/main.rs`.

## Summary

A tab is a pseudo terminal on this machine and the terminal state derived from
its bytes. Sharing one means another person's Winter — or another host — sees
the same output, and, when the host allows it, types into the same shell. This
proposal borrows the transport, session and discovery shapes the `goats`
multiplayer milestone already settled, but it replicates the **pty's byte
stream**, not pixels and not grid snapshots. That keeps ADR 036's seam, keeps
the terminal data a byte stream (the emulation invariant), and keeps selection,
search, copy and scrollback local and responsive.

The unit that is shared is one pane's terminal (`Control` over a `Connection`).
A tab with one pane — the common case — is what the action shares. Panes are a
shell feature (ADR 087); replicating a pane tree is a later milestone, and v1
says so in the UI rather than pretending a split tab is one terminal.

## The gap this closes

`Connection` is deliberately a seam for a second backend (ADR 036):

> A second backend (the remoting row) implements the trait and nothing in the
> control changes.

`docs/plan.md` already carries the row `crates/winter/src/remoting.rs` — WebSocket
terminal. It has never been built, and a WebSocket terminal as a *transport* is
the smallest part of the problem. What is missing is the decision about what a
remote terminal receives, how a late joiner catches up, and who owns the pty
when two windows disagree about its size.

## Research: what `goats` already solved

`goats` is peer-to-peer over [iroh][iroh]: one host, everyone else joins by a
ticket, no account and no central server. The parts worth borrowing are the
ones that are not about goats.

[iroh]: https://github.com/n0-computer/iroh

| `goats` | Where | What it settles | What Winter uses |
|---|---|---|---|
| QUIC endpoint + ticket | `session/src/lib.rs` (`bind_endpoint`, `EndpointTicket`), `session/src/node.rs` | Encrypted, key-addressed peers; a ticket is the whole interface | Same. A viewer dials a ticket; iroh authenticates the endpoint key. |
| Versioned ALPN | `session::alpn()` = `goats/{PROTOCOL_VERSION}` | A peer built for another wire version fails the QUIC handshake | `winter-tab/{PROTOCOL_VERSION}`; `Hello` carries the version too, for a readable refusal |
| Host / client | `Host`, `Client`, `Server` in `session/src/lib.rs` | One end accepts, the other dials; both hand the app a stream of `Event`s | The host owns the pty; a viewer's tab is a client |
| Handshake | `ClientMessage::Hello{version,name,mods}`, `ServerMessage::{Welcome,Error}` | Name is a request, the host assigns; a refused join carries the reason | `Hello{version,token,name}`, `Welcome{version,name,roster,role,cols,rows}`, `Error{message}` |
| Control frames | JSON, `u32` length prefix, `MAX_FRAME_BYTES = 64 KiB` | Small, infrequent, human-readable messages | The same shape for handshake, roster, roles and notices |
| Datagrams | Binary/quantized, `MAX_DATAGRAM_BYTES = 1200`, split world parts | High-rate, loss-tolerant, latest-wins | **Not** used for output or input. Terminal bytes are an ordered, lossless stream. |
| Authority split | Host owns the world; a client owns its own goat and *reports* (`Consume`, `Blast`) | The host simulates what must agree; a client may only affect its own | Host owns the pty; a viewer may only send input when the host grants the role |
| Names | `sanitize_name`, `unique_name`, `MAX_NAME_BYTES = 24` | First come, first served; a duplicate becomes `bob #2` | The same for display names. Identity is still the endpoint key. |
| Rate limits | `within_burst` for chat, consume, blast, voice | A peer gets a burst, then waits | Input bytes, attach attempts, keyframe requests |
| One endpoint, many protocols | `Node`, `NodeConfig`, `SessionPort` | The router's ALPNs are fixed at bind, so build one node and claim a session port | One `share::Node` per process; each shared pane is a session token on it |
| Discovery | `swarm.rs`: an iroh-gossip topic, an `Advert { ticket, name, clients, protocol }` restated every 30 s and expired after 90 s, plus a LAN beacon on `239.255.42.99:42378` | Finding a host without pasting a ticket | **Opt-in only.** The mechanism is borrowed; the default is not (see Security). |
| Headless host | `crates/server` (`goatsd`) | Runs the world and prints a ticket | A `winter-share` binary is the same idea for CI and headless use (M5) |
| The bridge | `crates/goats/src/net.rs`, `session/src/bridge.rs` | The transport runs on a tokio thread; the frame loop drains typed events | The same split: channels between the share task and the shell's frame loop |
| Verify before trust | `crates/pull` | A fetched archive is checked against the host's identity before it is installed | The principle: a viewer checks the host key it dialled; a host checks the session token before attaching |

What is deliberately **not** borrowed: goats' public swarm default, its datagram
economy, its mod catalogue and its seed/world simulation. A game lobby may be
public and loss-tolerant; a shell is neither.

## The decision

### 1. Replicate bytes, not pixels and not grid snapshots

A terminal is already a pure function of its input bytes (the emulation
invariant). Two Winter instances fed the same ordered byte stream derive the
same buffer, cursor, modes and images. So the wire carries the pty's output
verbatim and the viewer parses it with the same `Terminal` the host uses.

| Alternative | Why not |
|---|---|
| Pixel frames (ADR 083's model) | Megabits per keystroke, no text for selection or accessibility, no local copy, no scrollback. A frame server is right for an editor that cannot link Rust; it is wrong for another Winter. |
| Grid/state snapshots (the shape of goats' `WorldState`) | Every attribute, hyperlink, wide cell, image, alt-screen and mode needs a wire schema; search, selection, copy and scrollback become host RPCs; the source of truth moves to the host for no gain. The byte stream is usually smaller and needs no schema. |
| A host-side "terminal service" with a thin renderer | The same as grid snapshots, plus a new rendering contract. `Control` already exists on both ends; use it. |

The invariant this preserves is worth naming: **the ordered stream is the
shared source; each buffer is a pure function of it.** The host's buffer is
authoritative for what the program wrote, but it is not shipped; it is
re-derived. A lost or reordered byte would fork the states, which is why the
transport is a reliable QUIC stream and not a datagram.

### 2. A `Connection` on both ends; `Control` does not learn about the network

The host wraps its real `Session` in a tee that is a `Connection`; a viewer's
tab is a `Control` over a `RemoteConnection` that is also a `Connection`. ADR
036's five methods are the whole contract, so `Control`, `grid`, `view`,
`input`, `find` and every shell draw path are untouched.

```text
host:    Control -> Tee -> Session (pty)
                    \-> output chunks -> share task

viewer:  Control -> RemoteConnection -> share task -> host
```

The tee is created when the pane's `Session` is created, and is inert until the
user shares. That is one wrapper at the four pane-creation sites
(`winui/src/app.rs`, `cocoa/src/shell.rs`, `gtk4/src/lib.rs`,
`harness/src/lib.rs`) rather than a new `Control` API, and a `Queue` inside a
test tee gives the whole host path without a pty.

**All pty access stays on the frame-loop thread.** The share task never calls
`Session::write` or `Session::resize`. Remote input and resize requests are
queued in the tee and flushed by the tee's `drain_into`, which `Control::pump`
already calls once a frame. That is the same rule the pty pump follows today,
and it keeps `Session` single-owner.

### 3. The host owns the pty; a viewer owns only its viewport

The host's terminal may answer the program's queries (DA, DSR, colour probes),
because it is the one actually attached to the pty. A viewer must not answer
them too, or the program receives two replies. `Control::pump` currently writes
every response it takes; the remote tab needs a switch:

- `Control::set_answer_queries(false)` on a viewer, so its parse is silent.
- The host keeps the default (true) and remains the single answering terminal.

The viewer still encodes **its own keys** with its own `Terminal` (the modes
arrive through the byte stream), and sends the resulting bytes. That is exactly
`Control::send_key` -> `Connection::write` -> `RemoteConnection` -> host pty.
The viewer's `Control` therefore stays fully engaged and no separate input
grammar is invented.

Local viewport, selection, search, scrollback and copy are the viewer's own.
Nothing about them travels.

### 4. A late joiner needs a keyframe, then the live tail

A viewer that joins an existing shell has missed the bytes that built the
current screen. Replaying raw history is not enough (there is no reset point,
and the history may be truncated). The host must serialise its current terminal
into a byte sequence a fresh `Terminal` can consume, then continue with bytes
produced after that point. This is the "keyframe + tail" problem.

This capability does not exist today and is the riskiest part of the feature.
It belongs in `term` (the terminal's home, ADR 002), not in the network crate:

- A serializer, `term::rehydrate`, reads `Terminal`'s modes, page manager,
  buffer, colour table, title and cursor and emits a sequence that reconstructs
  them. It is a *producer* of VT, not a port of an upstream file.
- `Control::rehydration(&mut self, options) -> Vec<u8>` exposes it to the shell.

What the keyframe must carry, in order:

1. A reset (`RIS` or `DECSTR` at minimum) to a known state.
2. The colour table and default colours (`OSC 4`, `OSC 10/11/12`) so the viewer
   renders the host's scheme, and a later program OSC still wins.
3. The character sets, GL/GR selection and parser modes (ANSI, C1) so the tail
   decodes as it would have.
4. Every mode that changes future output: autowrap, origin, insert, margins,
   cursor-keys, keypad, bracketed paste, focus reporting, each mouse tracking
   mode, synchronized output, kitty keyboard flags, modifyOtherKeys.
5. The main or alternate screen (`?1049h` and its contents), with each row's
   attribute runs, wide characters, underline styles and `OSC 8` hyperlinks.
6. The cursor position, shape and visibility.
7. The title (`OSC 2`).

Deliberately not in v1:

- **Scrollback.** The visible screen is reconstructed exactly; history starts
  at the join. Replaying history means printing rows before the screen and
  relying on the scrollback limit, which is a policy question and a size risk.
- **Images before the join.** Kitty and sixel payloads in the buffer are not
  re-transmitted; a joiner is told, and live images after the join work
  normally. Re-emitting them from the buffer is M6.
- **Marks.** Prompt ticks are host UI state, not screen state.

**The boundary must be safe.** A pty chunk may split an escape sequence or a
UTF-8 character. A keyframe taken then would leave the viewer's parser in
`Ground` while the tail resumes mid-sequence. The tap therefore takes a
keyframe only at a boundary where:

- `Terminal::state()` is `VtState::Ground` (it already exposes this "for
  diagnostics"),
- the UTF-8 decoder holds no incomplete sequence, and
- no single shift is waiting for its character.

The second needs one new accessor (`OutputStateMachineEngine` already owns the
decoder); `Terminal::is_at_boundary()` is the pair. If a program holds a long
DCS/APC (an image), the keyframe waits for the next boundary; the protocol's
`Notice` says "preparing" and a timeout abandons the join rather than emitting
a broken keyframe.

**Ordering at the boundary.** The tee stamps every output chunk with a
monotonic sequence. On a join it pauses the viewer's feed, the frame loop
serialises the terminal as of that sequence, the share task sends the keyframe,
then flushes the chunks after it. The host's local `Control` is never paused,
so the shell does not stall for a joiner.

**Optimisation, not a requirement.** A short ring of recent chunks after a
cached keyframe lets a second joiner skip re-serialising. It is invisible to
the protocol.

**A cheaper fallback, and why it is not the plan.** If sharing starts at tab
creation, the host can journal every byte from spawn and replay it to a joiner.
That is exact and needs no serializer, but it fails on exactly the case the
user asked for — sharing a tab that is already open — and the journal is
unbounded. Keep it as a bootstrap if `term::rehydrate` slips, but do not ship
the feature on it.

### 5. One size, owned by the host

A pty has one size. Two viewers with different windows cannot each get their
own reflow without forking the byte stream. So:

- The shared session's size is a property of the session, not of a viewer's
  pane. The host sets it (its local pane's cells).
- A viewer's `Control` is sized to the session, not to its own pane. The shell
  maps the session grid into the pane: it may scroll, letterbox or (later) scale
  the cell so the grid fits. It must not call `Control::resize` with the pane's
  size.
- `Resize` is a *request* in the wire. v1 accepts it only from the driver and
  only if the host's policy is "driver may resize"; the default is that the
  host's size wins and the request is a `Notice`.
- When the host resizes, the transport announces the new cells; every viewer
  resizes its `Control` to match. The byte stream from the pty stays valid for
  the new size because the pty was resized first.

### 6. Roles, not a free-for-all

A shared shell is remote code execution by consent. v1 has three roles:

| Role | May see output | May send input, paste or mouse | Granted by |
|---|---|---|---|
| Host | yes | yes | is the host |
| Driver | yes | yes | the host, explicitly, for one viewer at a time |
| Viewer | yes | no | the default for every joiner |

Echo comes from the pty, so a driver never locally echoes. Mouse reporting is
forwarded only from the driver (its `MouseEvent`s are encoded by its own
`Terminal`); a viewer's pointer drives only its local selection. A viewer that
sends input anyway is refused by the host and gets a `Notice`; it also does not
elicit an error that can be used to probe the session.

The host may revoke the driver at any time, promote another viewer, or stop
sharing. The roster carries names and roles so every pane can show who is
watching and who is typing.

### 7. Tickets are the interface; discovery is opt-in

A ticket carries the endpoint address and a random, per-session **token**. The
host checks the token in `Hello`, so:

- a leaked ticket can be revoked by rotating the token, without moving the
  endpoint;
- stopping sharing invalidates the ticket without touching the shell;
- the ticket is a capability, and the UI treats it as a secret (copy is
  explicit, no logging, no clipboard history where avoidable).

Unlike `goatsd`, sharing does **not** join a public swarm by default. The
mechanism in `swarm.rs` — a gossip topic, an advert restated on a timer, a LAN
beacon — is the right design, but a terminal advert is a beacon saying "this
machine has a shell". Discovery is therefore a later, opt-in milestone: a
setting names a topic (or the LAN beacon is enabled explicitly), the advert
carries only `{ ticket, name, clients, protocol }`, and the UI says what is
being announced. The default is paste a ticket.

### 8. A slow viewer never stalls the shell

Output is a reliable stream, so a viewer that stops reading applies
backpressure. The tee must not let that reach the pty or the local UI:

- the tee's channel to the share task is bounded (per viewer);
- when it is full, that viewer is disconnected with a `Notice`, not buffered
  without bound;
- the local `Control` and the pty pump are unaffected.

The same rule applies to input: the host reads at most a bounded number of
bytes per viewer per frame, and rate-limits beyond that.

M3 implements the input budget. The per-viewer output bound and the disconnect
for a stalled viewer are still open; the M3 channels are unbounded, so the
memory, not the shell, is what a stalled viewer can grow.

## The wire

The control plane borrows goats' JSON frames; the output and input planes are
binary chunks on reliable streams, because they are byte streams, not messages.

```rust
pub const PROTOCOL_VERSION: u16 = 1;
pub const MAX_CONTROL_FRAME: usize = 16 * 1024;   // a JSON message
pub const MAX_OUTPUT_CHUNK: usize = 16 * 1024;    // one chunk of pty output
pub const MAX_INPUT_CHUNK: usize = 16 * 1024;     // one chunk of encoded input
pub const MAX_KEYFRAME: usize = 2 * 1024 * 1024;  // the whole rehydration
pub const MAX_NAME_BYTES: usize = 24;             // as goats
pub const MAX_VIEWERS: usize = 8;
pub const MAX_INPUT_BYTES_PER_SEC: usize = 16 * 1024;

// Compile-time, like goats' world budget: a change that outgrows a path MTU or
// a read buffer fails the build rather than shipping.
const _: () = {
    assert!(MAX_CONTROL_FRAME < 64 * 1024);
    assert!(MAX_OUTPUT_CHUNK < MAX_KEYFRAME);
    assert!(MAX_NAME_BYTES <= 24);
};
```

Messages (serde, `snake_case`) over one bidirectional control stream:

```rust
enum ClientMessage {
    Hello { version: u16, token: [u8; 16], name: String },
    Resize { cols: u16, rows: u16 },
    ClaimDriver,                    // ignored unless the policy allows it
    ReleaseDriver,
    Bye,
}

enum ServerMessage {
    Welcome {
        version: u16,
        name: String,               // the canonical, sanitized name
        roster: Vec<Person>,        // name, role, endpoint id (short)
        role: Role,
        cols: u16, rows: u16,
    },
    Roster { people: Vec<Person> },
    Role { name: String, role: Role, by: String },
    Notice { text: String },
    Error { message: String },
    Bye { reason: String },
}
```

Streams:

- **Output** (host -> viewer, one unidirectional stream, reliable and ordered):
  `u32` big-endian length then bytes, repeated. The first chunks are the
  keyframe; the rest are live output. A chunk is never larger than
  `MAX_OUTPUT_CHUNK`; the keyframe is split across chunks and its total is
  capped by `MAX_KEYFRAME`.
- **Input** (viewer -> host, one unidirectional stream, reliable and ordered):
  the same framing. Only a driver's stream carries bytes; the host refuses a
  viewer's.
- No datagrams in v1. The terminal parser is not loss-tolerant, and input is
  low-rate. Presence, typing indicators or cursor sharing may use datagrams
  later; they are UI sugar, not the screen.

`Hello` is the first message; a peer that sends anything else, or a version it
does not know, is refused with `Error` and the connection closed. The ALPN also
carries the major version, so an incompatible peer fails the handshake before
this.

## Where the code lives

The dependency ring (ADR 001) decides this. `winter` must not learn about iroh,
tokio or sockets; the network crate must not be depended on by it.

| Path | Change |
|---|---|
| `crates/term/src/rehydrate.rs` | New. The VT serializer: terminal state -> bytes. Tests compare a re-parsed `Screen` and modes. |
| `crates/term/src/{lib,output_engine}.rs` | Module export; the UTF-8-decoder accessor the boundary check needs. |
| `crates/winter/src/term_control.rs` | `Control::rehydration`, `Control::set_answer_queries`. |
| `crates/share/` (package `winter-share`) | Above `winter`: `node` (the endpoint), `ticket` (address plus token), `protocol` (frames, messages, names), `host` (accept, roster, keyframe plus tail), `client` (handshake and `RemoteConnection`), `error`. The `transport` feature carries iroh, `iroh-tickets`, `rustls` (for the post-quantum provider), `tokio`, `serde` and `serde_json`; the default build is empty. |
| `Cargo.toml` | Workspace member and dependency declarations. |
| `crates/settings/src/actions.rs` | `Action::SharePane` and `Action::AttachSession`; `ctrl+shift+s` and `ctrl+shift+a` default to them (both free; `ctrl+shift+t/w/d/e/p/f` are taken). |
| `crates/settings/src/keybindings.rs` | The default bindings and their test. |
| `crates/winui/src/app.rs`, `crates/cocoa/src/shell.rs`, `crates/gtk4/src/lib.rs` | A share handle on `Pane`; the action; the ticket/roster panel; the remote tab; the disconnect policy. |
| `crates/app` | A `share` feature that turns on the shells' `share` features; off by default. |
| `deny.toml`, `licenses/` | iroh's dependency tree is new; audit it before the first commit. |
| `docs/adr/094-...` | This proposal's decisions, once accepted. |
| `docs/plan.md` | Replace the `remoting.rs — WebSocket terminal` row with this plan's milestones. |

`share` is a feature of the shells and `app`, off by default so the workspace
build and `demo`, `napi`, `harness`, `embed` and wasm never pay iroh's build
time; `cargo build -p app --features share` is the desktop build that has it, and
`just package`/`just dist` pass it, so a release binary includes sharing. The
`rehydrate` feature's corpus is `just test-rehydrate`, the transport's is
`just test-share`, and now that the WinUI shell consumes it, `just clippy` and
`just test-share` build `winter-winui` with its `share` feature too. `just
gate` also compiles `app --features share` (the `check-share` recipe), so a tag
is never the first build with the feature.

The `Action` lives in `settings` because it is just a name; the *behaviour* is
in each shell, which is how every other action works (ADR 023).

## Lifecycle

- **Start.** The user runs Share on a pane. The tee was already in the
  `Control`; it gets a sink, the share task starts a session with a fresh
  token, and the UI shows the ticket. The shell keeps running.
- **Attach.** A viewer pastes a ticket, gets a `Welcome` with the canonical
  name, roster, role and size, then the output stream's keyframe and tail.
- **Drive.** The host promotes a viewer; its input stream begins to carry
  bytes; the roster says who drives. Revocation is immediate.
- **Stop.** The host ends sharing: viewer streams end, their remote tabs show
  "sharing ended", the pty is untouched. Rotating the token is equivalent.
- **Host closes the pane.** The pty ends; viewers get `Bye`, then disconnect.
  Their tabs keep the last screen and offer to close (or reconnect, M6).
- **Viewer closes its tab.** It sends `Bye` and detaches; the host's roster
  updates; nothing else changes.
- **Host crashes.** Viewers' QUIC connections fail; `RemoteConnection::exited`
  becomes true. v1 has no resume.

A remote tab's exit is a *detach*, not a close. ADR 036's "an exit closes the
tab" is the local policy; a remote tab overrides it so a dropped connection
does not destroy the last screen.

## Security

Sharing a shell is stronger than screen sharing: a driver's input runs as the
host's user. The design must say that plainly, in the UI and here.

| Threat | Mitigation |
|---|---|
| A leaked ticket | A random per-session token checked in `Hello`; rotate or stop to revoke; no logging; explicit copy |
| A viewer typing | Viewer is read-only by default; input is refused at the host, not merely greyed out in the UI |
| The host being malicious to a viewer | The viewer chose to attach to a key it dialled; the UI shows the endpoint id; the parser never panics on hostile bytes, and the keyframe is size-capped |
| Flooding | Input bytes/s and attach attempts are rate-limited; `MAX_VIEWERS`; bounded channels |
| A slow or stalled viewer | Disconnected, never buffered without bound, never blocking the shell |
| Name spoofing | Names are sanitized and uniquified, and the roster shows the authenticated endpoint id; a name is a label, not an identity |
| Tampering / eavesdropping | QUIC/TLS with iroh's endpoint authentication; the tab session prefers the hybrid X25519MLKEM768 key exchange (ML-KEM-768 and X25519), so a recorded session is not decryptable by a later quantum computer; a peer or relay without ML-KEM falls back to X25519; relays see ciphertext |
| Metadata leakage | n0's relays and DNS see endpoints, not content — the same trade `goats` documents. A LAN-only (`Reach::Direct`) mode is available |
| Discovery leaking a shell | Off by default; opt-in topic/beacon; the advert names a ticket, not a program or a directory |
| Remote `OSC 52` writing the local clipboard | A viewer's shell must not apply a remote clipboard write automatically; the terminal's `Terminal::take_clipboard_content` is left untouched on a remote tab unless the host is trusted for it |
| Program queries answered twice | Only the host answers (`set_answer_queries(false)` on viewers) |

A shared session is not a security boundary between the host and a driver; it
is a consent boundary. The host must be able to see who is attached and stop.

## Testing

Nothing here claims a green gate until it runs (see the `winter-testing`
skill). The shape:

- **`term::rehydrate` conformance.** Build states by feeding sequences: SGR
  runs, all four underlines, reverse/intense/faint/italic, 256 and truecolour,
  wide and combining cells, `OSC 8`, both screens, margins, origin, insert,
  autowrap off, cursor shape/visibility, title, colour-table overrides,
  charsets, kitty flags, mouse modes. Emit, feed a fresh `Terminal`, compare
  `grid::snapshot` and the mode accessors. This is the test that decides whether
  the feature is real.
- **Boundary property test.** For random byte streams, split at a random
  boundary; if `is_at_boundary()`, emit + tail and compare with an unsplit
  parse; if not, assert the tap refused to keyframe there.
- **Loopback transport.** Two in-process iroh endpoints on `Reach::Direct`
  (the pattern `goats` uses): host over a `Queue`, viewer over
  `RemoteConnection`. Assert handshake, name assignment, roster, welcome,
  keyframe-then-tail equality, read-only refusal, driver input reaching the
  queue, rate limits, oversize frames, version mismatch, token rotation,
  disconnect. Sixteen transport cases have landed: the five attach, tail, name
  a second viewer, refuse a wrong token, and notice a leave; two more drive the
  tee, one granting the driver role and typing into the host pty, one proving a
  viewer without it stays silent; and one proving a keyframe taken after the
  join does not replay the output it already covers.
- **Host tee.** With a `Queue` inside: output is stamped and teed; remote input
  and resize are flushed on `drain_into`; a full viewer channel disconnects
  that viewer without disturbing the local drain.
- **Headless live check.** A `winter-share` host over a real pty and a CLI
  viewer that prints the screen, driven by the same harness the shells use.
- **Gate.** `just gate`, whose `test-rehydrate` and `test-share` recipes run the
  keyframe and transport corpora with their features on; the Windows host is
  native (`windows-native-first`). Every shell's `share` feature is in the gate
  now that M4 has landed: `just clippy` and `just test-share` build
  `winter-winui`, `winter-gtk4` and `winter-cocoa` with `--features share`.

## Milestones

Each lands working; a milestone is not a `todo!()` (CONTRIBUTING).

| # | Deliverable | Decides |
|---|---|---|
| M1 | `term::rehydrate` + `Control::rehydration` + conformance tests | Whether a late joiner can be exact; no network yet |
| M2 | `crates/share`: node, ticket/token, handshake, read-only attach, keyframe+tail, roster, disconnect; loopback tests | The wire and the transport |
| M3 | Tee, remote input queue, driver role, arbitration, rate limits, `set_answer_queries` | Input authority and the host thread rule |
| M4 | Shell integration in `winui`, then `cocoa` and `gtk4`: action, share panel, ticket copy, roster/role UI, remote tab sized to the session, detach policy | The user-facing feature |
| M5 | `winter-share` headless host, printing a ticket (the `goatsd` shape) | CI, headless and serverless use |
| M6 | Opt-in discovery (gossip topic + LAN beacon), resume/reconnect, history replay, multi-pane tab, images in the keyframe, clipboard policy | The deferred questions, each with its own ADR |

The feature is not called done before M4; M1–M3 live behind the `share`
feature and are tested without a window.

M1 landed on 2026-11-30: the serializer, its conformance and property tests,
the boundary predicate, and `Control::{is_at_boundary, rehydration}`, all behind
`term`/`winter`'s `rehydrate` feature.

M2 landed on 2026-11-30: the `winter-share` transport, the ticket and rotatable
token, the handshake, read-only attach, the keyframe-plus-tail stream, the roster
and disconnect, with five loopback tests on `Reach::Direct`.

M3 landed on 2026-11-30: the `Tee` that flushes remote input and publishes
output on the frame-loop thread, the driver role with one holder and host
grant/revocation, the per-driver input budget, and `Control::set_answer_queries`
so only the host answers the program. The tee tests drive a driver's typing into
the host pty and prove a viewer without the role stays silent. Per-viewer output
backpressure (bounded channels and disconnect) is still open.

M4 landed in `winui` on 2026-11-30: `ctrl+shift+s` shares the focused pane and
`ctrl+shift+a` opens the attach dialog, the share panel shows the ticket, the
roster and each viewer's role, a remote tab is a `Control` over
`RemoteConnection` sized to the host's welcome, and a remote tab's exit detaches
instead of closing the window. The shell's sharing runtime lives on a
background tokio thread and the UI polls it in `tick`; keyframes are taken at a
parser boundary. Stopping closes the host but the tee keeps its command
channel, so the action can start a new session on the same pane; the host's size
is fixed at start because `Tee::resize` does not reach the `Host`. `gtk4` then
landed the same milestone on the same day: a share window bound to its pane, an
attach window, the same ordered keyframe cut, and the same two limits. `cocoa`
then landed it with the in-pane notice the later shell UI settled on, plus a
roster window and an attach window.

## Open questions

1. **Keyframe fidelity for images.** Re-emitting kitty/sixel from the buffer is
   the largest remaining emitter work. Is "no images before the join" enough
   for v1?
2. **Scrollback on join.** Visible screen only, or a bounded history replay? The
   latter changes the document height and the size budget.
3. **Alt-screen fidelity.** A full-screen program's state is more than the
   screen; the emitter's mode list is the contract. Which modes must be exact
   (kitty keyboard, synchronized output) and which may reset?
4. **Resize policy.** Host wins (proposed), smallest viewer wins (tmux's
   default), or driver wins. The wire supports a request; the policy is a
   setting at most.
5. **Mouse forwarding.** Only the driver, or any viewer whose program tracks the
   mouse? Forwarding from several viewers would interleave coordinates.
6. **Reconnect and resume.** A resume token plus a journal after the keyframe
   would survive a dropped connection. Does v1 need it, or is "detached, press
   Enter" enough?
7. **A wasm viewer.** The pty must be outside the browser, so a wasm Winter
   would still need a host process; pixels via ADR 083's frame server is the
   only path, and it is a different feature.
8. **Audit.** A local log of who attached, drove and when. Useful, and a privacy
   decision of its own.

## Decisions to ratify

1. The replication unit is the pty's ordered byte stream; each side derives its
   own buffer with the existing parser.
2. The seam is `Connection` on both ends; `Control` does not learn about the
   network.
3. A late joiner gets a `term::rehydrate` keyframe taken only at a parser/UTF-8
   boundary, followed by the live tail; v1 does not replay history or images.
4. The host owns the pty and its size; a viewer's `Control` is sized to the
   session, not its pane.
5. Roles are host, driver and viewer; a viewer is read-only until the host
   grants the driver.
6. A ticket is an endpoint plus a rotatable per-session token; discovery is
   opt-in and off by default.
7. `crates/share` sits above `winter`; `winter` gains only the emitter and the
   query switch. No network dependency enters the core or the default build.
