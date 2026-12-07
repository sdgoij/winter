//! A pane resized through the in-process host must keep its document readable.
//!
//! The host paints the console's screen to the pty; the terminal parses those
//! frames. A resize reflows both sides independently, and a row that leaves the
//! console's screen has to reach the terminal's history rather than be
//! overwritten by the repaint. A stepped resize down to a very narrow pane and
//! back exercises exactly that: every row must still read as an original line,
//! in order.

#[cfg(windows)]
mod windows {
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    use winter::session::{PtyCommand, PtySize, Session};
    use winter::term_control::Control;

    /// Pumps until the document height stops changing, so each resize settles
    /// before the next one is asked for.
    fn pump_settled(control: &mut Control) {
        let mut last = usize::MAX;
        let mut still = 0;
        let start = Instant::now();
        loop {
            control.pump();
            let rows = control.document_height() as usize;
            if rows == last {
                still += 1;
                if still >= 8 {
                    break;
                }
            } else {
                still = 0;
                last = rows;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "the terminal never settled");
            sleep(Duration::from_millis(25));
        }
    }

    #[test]
    fn a_stepped_resize_keeps_the_document() {
        let originals: Vec<String> = (0..40)
            .map(|index| {
                let name = format!("file-{index:02}-{}", "n".repeat(index % 24));
                format!("-a----        11/22/2026      0:29     {:>8} {name}", 300 + index)
            })
            .collect();
        let script: String = originals
            .iter()
            .map(|line| format!("@echo {line}"))
            .collect::<Vec<_>>()
            .join(" & ");
        let command = PtyCommand::new("cmd.exe").args(["/d", "/c", &format!("({script}) & set /p x=")]);

        let session = Session::spawn(&command, PtySize::new(120, 30)).expect("spawn");
        let mut control = Control::new(Box::new(session), (120, 30));
        pump_settled(&mut control);

        // Step down to a narrow pane and back up, one row and column at a time,
        // so each width reflows the long file lines differently.
        for step in 1..=12 {
            let width = (120 - step * 9).max(5);
            let height = (30 - step * 2).max(5);
            control.resize(width, height);
            pump_settled(&mut control);
        }
        for step in (0..=12).rev() {
            let width = (120 - step * 9).max(5);
            let height = (30 - step * 2).max(5);
            control.resize(width, height);
            pump_settled(&mut control);
        }
        control.resize(120, 30);
        pump_settled(&mut control);

        // Every non-empty document row must still be a tail of an original line,
        // in increasing order; a row that wrapped and was then overwritten shows
        // up as a merged row that matches nothing.
        let height = control.document_height();
        let rows: Vec<String> = (0..height)
            .map(|row| control.row_text(row).trim_end().to_string())
            .filter(|row| !row.is_empty())
            .collect();

        let mut start = 0usize;
        let mut bad = Vec::new();
        for row in &rows {
            match (start..originals.len()).find(|&index| originals[index].ends_with(row.as_str())) {
                Some(found) => start = found,
                None => bad.push(row.clone()),
            }
        }
        assert!(bad.is_empty(), "rows interleaved: {bad:#?}");
    }
}
