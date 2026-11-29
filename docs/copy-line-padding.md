# Note: a copied line selection kept its padding

Status: fixed in the working tree; the regression cases are
`a_line_selection_drops_each_rows_padding` and
`a_line_selection_joins_wrapped_rows` in `crates/winter/src/view.rs`.
Date: 2026-11-29.
Related: `Selection::text` in `crates/winter` and `CopyRequest::from_config` in
`crates/buffer`.

## Symptom

Copying a selection that spanned rows produced every row padded to the pane
width:

```text
Windows PowerShell 5.1
Copyright (C) Microsoft Corporation. All rights reserved.

PS C:\Users\T\src\github.com\sdgoij\winterm>
```

was on the clipboard as the same lines, each followed by enough spaces to reach
the last column, with the blank row a run of spaces and the prompt line keeping
the trailing cells. The selected cells were right; the padding between a row's
last character and the end of the pane was part of the text.

## Reproduction

Open a pane wide enough that the prompt leaves empty columns, print a short
line, then drag from the first row to just past the last row's text and copy.
A triple click on a row did the same. A word selection or a drag that stayed on
one row did not.

## Root cause

`crates/winter/src/view.rs`, `Selection::text`, builds a `CopyRequest` by hand.
It has to — `CopyRequest::new` clamps the end to the last column, which would
drop a selection that reaches it — but it also fixed the two flags that decide
how rows are read:

```rust
trim_trailing_whitespace: false,
format_wrapped_rows: true,
```

`CopyRequest::from_config`, the ported rule, derives them from the selection
instead: a multi-line copy trims every formatted row unless it is a block
selection, and only a block selection formats wrapped rows.

`TextBuffer::row_copy_helper` copies each row before the last to
`get_readable_column_count()`, which is the full row width. Trimming is the only
step that removes that padding, so with the flag off the padding was part of the
copied text. `format_wrapped_rows: true` also made `should_format_row` true for a
soft-wrapped row, so a wrapped line gained a `\r\n` at the pane edge and was
trimmed there as well.

## Why it survived

- A single-row selection cannot show it: a word selection or a mid-row drag ends
  before the padding begins.
- The block path was right by accident. A block selection stops at the
  rectangle's columns, so there was nothing to trim.
- `a_selection_in_the_history_copies_the_history` was the one line-wise case
  that spanned rows, and it asserted the padded text (`"one   \r\n      \r\ntwo"`).
  The suite locked the defect in instead of catching it.
- The console host's own path, `SelectionState::plain_text`, goes through
  `CopyRequest::from_config` and trimmed correctly. Only the application-level
  selection built the request by hand, so the two copy paths disagreed.

## Evidence before the fix

With the old flags the new cases fail as:

```text
a_line_selection_drops_each_rows_padding
  left: "hi        \r\n          \r\nthere     "
 right: "hi\r\n\r\nthere"

a_line_selection_joins_wrapped_rows
  left: "abcde\r\nfgh"
 right: "abcdefgh"
```

## Correction

`Selection::text` derives both flags from the selection form:
`trim_trailing_whitespace: !self.block` and `format_wrapped_rows: self.block`.
A line-wise copy trims each formatted row and joins wrapped rows; a block copy
keeps its columns and copies each row on its own. `cargo test -p winter`,
`just fast` and `just deny` pass after the change.
