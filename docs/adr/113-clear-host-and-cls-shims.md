# ADR 113 — Clear-Host and cls are shimmed to a full clear

- Status: Accepted
- Date: 2026-12-13
- Related: `crates/server/src/host_routines.rs`,
  `crates/server/src/console_shim_policy.rs`, `crates/server/src/paint_loop.rs`,
  ADR 112

## Context

Under ConPTY the console buffer is viewport-sized, so the console cannot know
the terminal's scrollback. Upstream handles the two common "clear" commands with
client-specific shims (GH#3126): it recognises the exact API calls PowerShell
and cmd make and answers with `ESC[H ESC[2J ESC[3J`, so the terminal's history
empties as well.

- PowerShell's `Clear-Host` fills the whole buffer with spaces at `(0, 0)`
  (`FillConsoleOutputCharacterW`), then sets the attributes with
  `FillConsoleOutputAttribute` over the same area. It never sends `ED 3`.
- cmd's `cls` calls `ScrollConsoleScreenBufferW` with the whole buffer as the
  source, a fill of spaces with the current attributes, and a target far above
  the buffer.

Our port already carried the detection (`ConsoleShimPolicy`,
`enablePowershellShim`) into the dispatchers, but the routines ignored the
flags. PowerShell's `clear` therefore only blanked the screen, and scrolling up
still showed the previous output — while Windows Terminal clears it.

## Decision

- `FillConsoleOutputCharacterW`, when the PowerShell shim is on and the call is
  a whole-buffer fill of spaces at the origin, clears the screen and the
  scrollback, homes the cursor, and notes the clear for the painter — upstream's
  `WriteClearScreen`.
- `FillConsoleOutputAttribute` with the same whole-buffer pattern and the
  default attributes (`0x0007`) is a no-op that reports the whole run, because
  the character fill above already cleared.
- `ScrollConsoleScreenBufferW`, when the cmd shim is on and the call matches
  upstream's `cls` pattern exactly (whole-buffer source, space fill, current
  attributes, no clip, target at `(0, -height)`), clears the same way instead of
  scrolling.
- The terminal's history clears through the same flag `ED 3` sets, so the
  painter forwards one `CSI 3 J` (ADR 112).

## Rationale

The client cannot clear a history it does not own, and these are the only calls
that mean "clear everything" in the console API. Matching the exact arguments
keeps the shim from changing ordinary fills and scrolls, and reusing the
`ED 3` path keeps one mechanism for the terminal clear.

## Consequences

- PowerShell's `clear` and cmd's `cls` empty the screen and the scrollback, as
  Windows Terminal does; the visible screen is repainted blank by the row diff.
- A whole-buffer fill or scroll from any other program is unchanged, because
  the shim is gated on the client image name and the exact arguments.
- ADR 112's statement that PowerShell's `Clear-Host` keeps its history was
  wrong and is superseded by this record.

## Alternatives considered

- **Treat any whole-buffer fill or scroll as a clear.** Changes other clients'
  behavior; upstream gates it on the client on purpose.
- **Have each shell map the clear command.** Misses cmd and any PowerShell
  version that changes its implementation; the shims exist precisely because
  the calls, not the commands, are stable.
- **Give the console a scrollback sized to the terminal's.** Changes the console
  API's buffer height and the client's coordinates (ADR 111's alternative).
