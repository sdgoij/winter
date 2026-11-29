# 089 — Links open on ctrl+click, in the core

Status: Accepted.

- Date: 2026-11-28
- Related: `crates/winter/src/links.rs`, `crates/winter/src/term_control.rs`,
  `crates/buffer/src/hyperlinks.rs`, `crates/gtk4/src/lib.rs`,
  `crates/winui/src/app.rs`, `crates/cocoa/src/shell.rs`,
  `crates/cocoa/src/view.rs`; ADRs 014, 086, 087

## Context

The terminal already receives two kinds of link and opens neither:

- OSC 8 hyperlinks. The parser hands `8;params;uri` to the adapter, the adapter
  puts the numeric id on the page attributes, and every cell printed until
  `OSC 8 ;;` carries it (`buffer::HyperlinkMap`, `TextBuffer::get_hyperlink_uri`).
  Nothing reads the id back: `TerminalData::hyperlink_uri` is still the ported
  trait's empty answer.
- URLs a program printed as ordinary text — compiler errors, build logs, a
  `curl` invocation echoed by the shell. No part of the terminal treats them as
  anything but text.

Users expect ctrl+click on either to open the document. The extension surface
cannot supply it: handlers are observations that run after the shell has acted,
they receive no pointer event, and there is no way to decorate a cell or
intercept a press (ADR 086). A link is a property of the view and the input
path, so it belongs to the core.

## Decision

1. **Detection is `winter::links`, over one row of text, in cells.** `links`
   returns every URL with an inclusive `start`/`end` cell column, counted with
   `types::char_width`, so a wide character before a URL shifts it by two. A
   URL is a scheme-bearing `https://`, `http://`, `ftps://`, `ftp://`,
   `file://` or `mailto:` prefix, or a `www.` host that has another dot before
   its path. Trailing sentence punctuation is trimmed; a closing bracket is
   kept only when it is balanced inside the URL.
2. **A bare domain is not detected.** `example.com` is indistinguishable from a
   filename, a package name or a ratio in a terminal, and a wrong guess turns
   an ordinary modified click into a browser tab. A user who wants it can print
   the scheme, or a future setting can opt in.
3. **`Control::link_at(document_row, column)`** answers the link a shell cell
   names. An OSC 8 id wins over text detection, because the program said
   exactly what those cells point at and may use any scheme; the span is
   widened across every contiguous cell that carries the same id. Otherwise the
   row's text is searched. The row is a document row, so a link in the
   scrollback is found the same way as one on the screen.
4. **The shells check the platform's chord at the press** — Ctrl on GTK and
   WinUI, Command on macOS — after the divider and scrollbar have had their
   say and before a mouse-tracking program or a selection sees it. A press that
   names a link opens it and is consumed; no selection starts, and neither the
   press nor its release reaches the program. The opener is the one the shell
   already uses for an extension's `app.openUrl` (`gio::AppInfo` on GTK, the
   permitted `ShellExecuteW` module on WinUI, `NSWorkspace` on macOS).
5. **The pointer says the link is clickable.** GTK shows a hand cursor and the
   tooltip `Ctrl+click to follow the link` whenever a link is under the pointer,
   not only while the chord is held. macOS does the same with the pointing-hand
   cursor and `Command-click to follow the link`. WinUI draws the same tooltip
   as a window-level overlay, placed with the pointer's window coordinates,
   because `ToolTipService` does not surface over the swap chain. It does not
   change the cursor: `windows-reactor-pre` 0.108 exposes no cursor property,
   and WinUI 3's input stack ignores `SetCursor` — a trace showed the call
   succeeding on the XAML thread every tick while the screen kept drawing the
   arrow. The supported override is `UIElement.ProtectedCursor`, which needs a
   binding that projects it or a WinRT shim; that is its own change.
6. **A detected URL is painted as a link.** `TerminalData::refresh` styles the
   frame's copy — never the terminal's buffer — with the palette's bright blue
   and a single underline, before the renderer reads it. The colour is an
   indexed slot, so a scheme moves it with the rest of the palette. A cell that
   carries an OSC 8 id keeps the program's colour and the renderer's own dashed
   hyperlink underline.
7. **A double-click on a link selects the whole link.** The word rules stop at
   the delimiters a URL is made of, so the click asks `Control::link_at` first
   and selects its `start`..`end` span; only a cell outside a link falls back to
   the word beneath it. `embed::Surface::press` does the same, so a host that
   embeds the terminal gets it from the shared code.

## Rationale

- **Ctrl on GTK and WinUI, Command on macOS.** Ctrl is the Windows Terminal and
  GNOME Terminal chord, and both shells also bind Ctrl combinations for their
  own actions, which the press path does not consult. macOS reserves
  Control+click for the system's secondary click, and Winter already spends
  Option+click on block selection, so Command+click is the chord that follows a
  link without taking a platform gesture; it is also what Terminal.app, iTerm2
  and the common editors use. The core API takes a decision from the shell, not
  a key.
- **Ctrl+click wins over a mouse-tracking program.** A program that tracks the
  mouse already loses Shift+press to the shell's own forwarding rule (ADR 048);
  a chord the terminal reserves for itself is the same trade. The alternative —
  only opening links when the program is not tracking — would leave a
  full-screen program's URLs unreachable.
- **Document coordinates.** A link is text, and the buffer already resolves
  document rows for selection and find; adding the view's scroll at the shell is
  one call and makes the scrollback work without a second code path.
- **Core, not extension.** An extension could open a URL it finds, but it cannot
  see the pointer or paint the cell, so the feature would be a palette command
  that guesses which URL the user meant.

## Consequences

- A chord+click that opens a link is not delivered to a tracking program, and
  its release is withheld too, and it does not start a selection. A chord+click
  that misses a link behaves exactly as before.
- A URL that wraps onto the next row is found on neither row. Joining rows needs
  the buffer's wrap flags, which a row of text does not carry.
- The detected span is the units the pointer compares against, so a wide
  character inside a URL (technically invalid, but printable) occupies two
  columns and the click target matches what is drawn.
- All three shells open a link on their chord: Ctrl+click on GTK and WinUI,
  Command+click on macOS. macOS draws the pointing-hand cursor and the native
  tooltip over a link, and leaves Control+click (the secondary click) and
  Option+click (block selection) alone.
- WinUI has the tooltip but not the hand pointer. A trace of the window, XAML
  content and input-site windows showed them all on the shell's thread, with
  `SetCursor` reporting the hand and the screen still showing the arrow: WinUI
  3's `Microsoft.UI.Input` stack owns the displayed cursor. `ProtectedCursor`
  is the only supported override and the pinned binding does not project it, so
  the shell keeps the arrow and the card names the chord. Adding the hand is a
  binding or WinRT-shim change, not a shell one.
- Styling happens on the copy the renderer paints, so a copy, a search and the
  program still see the attributes the program wrote. A painted link cell loses
  an underline or foreground the program chose for it; that is the look the
  feature asks for.
- Detection runs once per painted frame over the visible rows. It is a row scan
  and a small allocation per row, not a per-cell search.
- No test sleeps and no new dependency: detection is one row scan, and the
  control tests drive it from a `Queue` connection.

## Alternatives considered

| Alternative | Why not |
|---|---|
| An extension that opens URLs from the palette | No pointer event and no cell decoration in the extension API (ADR 086); it would guess at the link |
| A regex crate for URL shapes | One more dependency for a scan that fits in a page, and the shapes a terminal should accept are deliberately narrower than RFC 3986 |
| Detect bare domains (`example.com`, `1.2.3.4`) | False positives in logs, filenames and ratios; the cost of a wrong modified click is a browser tab |
| Underline the link under the pointer in this slice | Needs a renderer field and a member on the Direct2D, OpenGL, Metal and software backends; a permanent link style and the hand pointer say "clickable" without one |
| Show the hand only while Ctrl is held | A link would look like ordinary text until the chord is pressed, and the tooltip could not teach the chord |
| Control+click on macOS | It is the system's secondary click; spending it on links would take that gesture from the platform and from any future context menu |
| Option+click on macOS | Winter already spends Option at the press on block selection |
| Set the link attributes on the terminal's buffer | A copy or a search would carry a colour the program never wrote, and the program's own re-rendering would fight it |
| Reuse the renderer's `HyperlinkUnderline` for a detected URL | That dash means "the program declared an OSC 8 link"; a detected URL is the terminal's guess and should not look identical |
| Open on release instead of press | A press that starts a drag would still have to reserve the release, and every shell's press path is where the other chords are decided |
| Only open links when the program is not tracking the mouse | Leaves links in a full-screen program unreachable, and the tracking check already sits below the shell's own chords |
