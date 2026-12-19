//! Logical history ranges for one PTY session.
//!
//! Prompt and command markers give boundaries that no glyph can fake.
//! Each boundary is stored as a tracked grid reference, so the range
//! follows the cell through scrolling, pruning and reflow. A reference
//! that leaves the retained history reports no value, and the range is
//! then missing rather than empty.
use super::{Vt, command::MarkerKind, vt::Tracked};
use std::io;

/// A prompt position in logical history coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Prompt {
    /// Tracked reference to the prompt cell.
    pub tracked: Tracked,
}

/// The output of the last command, without prompt text or input echo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Output {
    /// Tracked reference to the first output cell. The column sits after
    /// the prompt and the echoed input, so a shared row stays clean.
    pub start: Tracked,
    /// Tracked reference to the last output row.
    pub end: Tracked,
    /// True when the command printed nothing. The range still exists, so
    /// empty output stays distinct from missing history.
    pub empty: bool,
}

/// How far the viewport should move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Previous,
    Next,
}

/// The maximum number of remembered prompts.
const MAX_PROMPTS: usize = 64;

#[derive(Default)]
pub(super) struct History {
    prompts: Vec<Prompt>,
    /// First echoed input cell, from the prompt-end marker. The input
    /// range ends at the output start, so the pair stays implicit.
    input: Option<Tracked>,
    output: Option<Output>,
}

struct Range {
    left: u16,
    first: u32,
    right: u16,
    last: u32,
}

impl History {
    // The cursor marks the exclusive end. Ghostty selections include
    // both endpoints, so move back one cell before reading the grid.
    fn range(vt: &mut Vt, output: &Output) -> io::Result<Option<Range>> {
        let Some((mut left, mut first)) = vt.tracked_point(output.start) else {
            return Ok(None);
        };
        let Some((end_col, end)) = vt.tracked_point(output.end) else {
            return Ok(None);
        };
        if output.empty {
            return Ok(Some(Range {
                left,
                first,
                right: left,
                last: first,
            }));
        }
        let (right, last) = if end_col == 0 {
            (vt.last_column(), end.saturating_sub(1))
        } else {
            (end_col - 1, end)
        };
        if (last, right) < (first, left) {
            return Ok(None);
        }
        if left > 0 && first < last {
            let mut buf = Vec::new();
            if vt
                .history_from(
                    left,
                    first as usize,
                    vt.last_column(),
                    first as usize,
                    &mut buf,
                )?
                .trim()
                .is_empty()
            {
                left = 0;
                first += 1;
            }
        }
        Ok(Some(Range {
            left,
            first,
            right,
            last,
        }))
    }

    /// Record a marker. The cursor position is the one the terminal had
    /// after the marker bytes reached it.
    pub fn on_marker(&mut self, kind: MarkerKind, cursor: Option<(u16, u32)>, vt: &mut Vt) {
        let Some((col, row)) = cursor else { return };
        match kind {
            MarkerKind::PromptStart => {
                let Some(tracked) = vt.track(0, row) else {
                    return;
                };
                self.prompts.push(Prompt { tracked });
                if self.prompts.len() > MAX_PROMPTS {
                    let stale = self.prompts.remove(0);
                    vt.forget(stale.tracked);
                }
            }
            MarkerKind::PromptEnd => {
                // The input echo begins at the prompt-end cursor. A redraw
                // replaces the previous start instead of adding a range.
                let Some(tracked) = vt.track(col, row) else {
                    return;
                };
                if let Some(stale) = self.input.replace(tracked) {
                    vt.forget(stale);
                }
            }
            MarkerKind::CommandStart => {
                let Some(tracked) = vt.track(col, row) else {
                    return;
                };
                self.clear_output(vt);
                self.output = Some(Output {
                    start: tracked,
                    end: tracked,
                    empty: true,
                });
            }
            MarkerKind::CommandFinish(_) => {
                let Some(mut output) = self.output else {
                    return;
                };
                let Some((start_col, start_row)) = vt.tracked_point(output.start) else {
                    self.clear_output(vt);
                    return;
                };
                // A cursor that never left the start cell means the
                // command printed nothing. The finish cursor itself is
                // tracked: a cursor at column 0 on the next row marks a
                // trailing newline that later reflow must survive.
                let empty = row == start_row && col <= start_col;
                if empty {
                    output.empty = true;
                } else if let Some(tracked) = vt.track(col, row) {
                    if output.end != output.start {
                        vt.forget(output.end);
                    }
                    output.end = tracked;
                    output.empty = false;
                }
                self.output = Some(output);
            }
        }
    }

    /// Drop the remembered output range and release its references.
    fn clear_output(&mut self, vt: &mut Vt) {
        if let Some(output) = self.output.take() {
            vt.forget(output.start);
            if output.end != output.start {
                vt.forget(output.end);
            }
        }
    }

    /// Text of the last command output. None means the tracked range left
    /// the terminal, either pruned from the scrollback or because the
    /// command never produced one. An empty string means the command
    /// printed nothing.
    pub fn last_output(&self, vt: &mut Vt) -> io::Result<Option<String>> {
        let Some(output) = self.output else {
            return Ok(None);
        };
        let Some(Range {
            left: start_col,
            first: start,
            right,
            last,
        }) = Self::range(vt, &output)?
        else {
            return Ok(None);
        };
        if output.empty || last < start {
            return Ok(Some(String::new()));
        }
        let mut buffer = Vec::new();
        let text = vt.history_from(start_col, start as usize, right, last as usize, &mut buffer)?;
        Ok(Some(text.trim_end().to_owned()))
    }

    /// Rows and first column of the last command output in viewport
    /// coordinates, inclusive. The viewport moves to the first output row
    /// first. None means there is no output to select.
    pub fn select_output(&mut self, vt: &mut Vt) -> io::Result<Option<super::OutputSelection>> {
        let Some(output) = self.output else {
            return Ok(None);
        };
        let Some(Range {
            left: start_col,
            first: start,
            right,
            last,
        }) = Self::range(vt, &output)?
        else {
            return Ok(None);
        };
        if output.empty || last < start {
            return Ok(None);
        }
        vt.show_row(start as usize);
        // The viewport clamps at the bottom of history, so the output may
        // not reach the first row. Report its real viewport position.
        let (_, offset) = vt.position()?;
        let offset = offset as u32;
        Ok(Some((
            start.saturating_sub(offset) as usize,
            start_col as usize,
            last.saturating_sub(offset) as usize,
            right as usize,
        )))
    }

    /// Move the viewport to the previous or next prompt. False means no
    /// prompt is available in that direction.
    pub fn jump(&self, vt: &mut Vt, direction: Direction) -> io::Result<bool> {
        let (_, top) = vt.position()?;
        let top = top as u32;
        let target = match direction {
            // The closest prompt above the viewport.
            Direction::Previous => self
                .prompts
                .iter()
                .filter_map(|prompt| vt.tracked_row(prompt.tracked))
                .filter(|row| *row < top)
                .max(),
            // The closest prompt below the viewport.
            Direction::Next => self
                .prompts
                .iter()
                .filter_map(|prompt| vt.tracked_row(prompt.tracked))
                .filter(|row| *row > top)
                .min(),
        };
        let Some(target) = target else {
            return Ok(false);
        };
        vt.show_row(target as usize);
        Ok(true)
    }
}
