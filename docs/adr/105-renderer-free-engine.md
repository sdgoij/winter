# ADR 105 — A renderer-free engine is the embedding seam

- Status: Accepted
- Date: 2026-12-06
- Related: `crates/winter/src/{embed.rs,embed/engine.rs,embed/surface.rs}`; ADRs 001,
  002, 006, 018, 019, 036, 080, 082, 083

## Context

ADR 082 made `winter::embed::Surface` the one composition for a host with no
window: pump, refresh, hand the palette to the engine, invalidate, paint. That
worked for a host that wanted pixels, but `Surface` always builds a renderer and
its constructor takes a `Setup` with a measured font, atlas settings, a shaper
and a rasteriser. A host that paints cells with its own toolkit — an editor
panel with its own text stack, a wasm canvas, an agent's tool that reads the
screen — needs the same composition without the renderer, and the current
`Surface` hides the state it needs: the `Control`, the `View` and the grid
snapshot.

Two facts make the split natural rather than a new abstraction:

- `Control` and `View` are already toolkit-free and own everything an embedding
  needs to feed bytes, translate input, scroll and select.
- `grid::Screen` is already the toolkit-free snapshot a painter reads. `Surface`
  only existed because the per-frame order is easy to get wrong.

## Decision

1. **`embed::Engine` is `Control` + `View` + the grid size.** It is always
   available and has no font, atlas, shaper or rasteriser. It is also `Send`: a
   host may build a terminal off its UI thread and hand it over, so `Connection`
   requires `Send` rather than leaving the bound to each host. `new`, `pump`,
   `resize`, `size` and `snapshot` are the host's entry points; `snapshot`
   returns `grid::Screen`.
2. **`Surface` owns an `Engine` and the renderer.** `Surface` is
   `Engine + Renderer`; its public API is unchanged, and its methods delegate to
   the engine or compose with the renderer. The shells keep using `Surface`.
3. **`Engine` is the painting contract for a host with its own text stack.**
   A host that draws cells uses `Engine::snapshot`; a host that wants pixels
   uses `Surface`. `Engine` also exposes the scroll, selection, search, link and
   row/history facts a painter needs, the selection gestures themselves (press,
   drag, drag-scroll), and the input path — text, bytes, a paste, a toolkit
   event and the mouse — and none of them names a toolkit.
4. **The renderer is the only renderer-dependent part.** The `render` feature
   gates `Surface` and `terminal_render`, so an embedding build leaves `renderer`
   out. The split is recorded here so the renderer's place is not mistaken for a
   purely internal refactor.
5. **Tests use `Queue`, not a pty or a font.** The engine's tests feed bytes and
   assert the snapshot, which covers the composition without a window.

## Rationale

- **One composition rather than one per host.** The five per-frame steps are
  order-sensitive; `Engine` keeps them in one place, and `Surface` is the same
  composition plus the paint step.
- **Cells, not pixels.** A host that already has a text stack must not adopt a
  second font-discovery path or upload a full frame to draw a cell change.
- **The shells are the compatibility gate.** `Surface`'s API and the `pty`,
  `notifications` and `settings` features stay as they are, so no shell moves.
- **The split is minimal.** `Engine` is a field extraction, not a new
  `Control`/`View` protocol; the tests that prove the refactor are the existing
  `Surface` tests, unchanged.

## Consequences

- `Surface` gains an `Engine` field and loses its `control`, `view` and `size`
  fields; every public method delegates. The shells do not change.
- An embedding can build and test the terminal with no font and no renderer, and
  the wasm build is possible with `render` off.
- `Engine` has no renderer-specific state, so the existing `Surface` tests and
  the new engine tests cover different halves of the composition: pixels versus
  rows, cursor, scroll and selection.
- The editor-only control operations — a default cursor style, alternate-scroll,
  clear-saved and shrink-to-used — are not part of this decision; they are
  follow-ups on `Control`/`Engine` and do not affect the split.
- `Surface` remains the name a shell imports. `Engine` is additive, so a host
  written against ADR 082 keeps working.

## Alternatives considered

| Alternative | Why not |
|---|---|
| Expose `Control` and `View` and let the host compose them | The host re-derives the order-sensitive per-frame steps, which is what ADR 082 created `Surface` to prevent |
| Add a separate `embed-core` crate | A second home for `Control`/`View` (ADR 002); the split is a field extraction in the crate that owns them |
| Return pixels from `Engine` | The pixels are a renderer field; returning them would hold the engine borrowed and put a renderer in the engine's contract (ADR 082) |
| Keep `Surface` only and document the fields | The hidden fields are private and the constructor still demands a font, so a host with its own painter cannot use it without a dummy renderer |
