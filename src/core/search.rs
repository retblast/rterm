//! Logical-line search over the retained terminal history.
//!
//! Ghostty owns the scrollback, pruning and reflow. Search reads bounded
//! physical-row chunks, joins soft-wrapped rows, and maps a match back to
//! the cells that contain it. The `regex` engine bounds matching time and
//! memory, and a new request replaces the previous one before the next
//! chunk runs. A tracked origin row detects pruning, because pruning moves
//! every stored row index.
use super::{Cell, Snapshot, Vt, vt::Tracked};
use regex::{Regex, RegexBuilder};
use std::io;

/// Search behavior selected by the user.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchOptions {
    /// Match uppercase and lowercase text as different.
    pub case_sensitive: bool,
    /// Treat the query as a regular expression.
    pub regex: bool,
}

/// The direction used to select the next search result.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchDirection {
    /// Toward older output.
    #[default]
    Previous,
    /// Toward newer output.
    Next,
}

const ROWS_PER_STEP: usize = 64;
const MAX_QUERY_BYTES: usize = 4096;
const MAX_MATCHES: usize = 100_000;
const MAX_REGEX_SIZE: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug)]
struct Segment {
    row: usize,
    start: usize,
    end: usize,
}

#[derive(Debug, Default)]
struct LogicalLine {
    text: String,
    segments: Vec<Segment>,
}

impl LogicalLine {
    fn push(&mut self, row: usize, text: &str) {
        let start = self.text.len();
        self.text.push_str(text);
        self.segments.push(Segment {
            row,
            start,
            end: self.text.len(),
        });
    }

    fn segment_start(&self, offset: usize) -> usize {
        self.segments
            .iter()
            .position(|segment| offset >= segment.start && offset < segment.end)
            .or_else(|| (offset == self.text.len()).then(|| self.segments.len().saturating_sub(1)))
            .unwrap_or(0)
    }

    fn segment_end(&self, offset: usize, start: usize) -> usize {
        if offset <= start {
            return self.segment_start(start);
        }
        self.segments
            .iter()
            .position(|segment| offset > segment.start && offset <= segment.end)
            .unwrap_or_else(|| self.segments.len().saturating_sub(1))
    }
}

/// One match as a byte range inside each physical row.
#[derive(Clone, Copy, Debug)]
struct MatchRow {
    row: usize,
    start: usize,
    end: usize,
}

#[derive(Clone, Debug)]
struct Match {
    rows: Vec<MatchRow>,
}

#[derive(Default)]
pub(super) struct Search {
    query: String,
    options: SearchOptions,
    regex: Option<Regex>,
    error: Option<String>,
    /// Incremented by every request. A running step stops early when the
    /// generation changes.
    generation: u64,
    direction: SearchDirection,
    /// Row used to pick the first result.
    reference_row: usize,
    /// Row that should stay selected when the grid changes.
    anchor_row: Option<usize>,
    next_row: usize,
    end_row: usize,
    pending: Option<LogicalLine>,
    /// True when the user asked for another result while a scan was still
    /// running. The scan applies the step when it finishes.
    pending_advance: bool,
    /// True while a rebuild must not move the viewport. A resize rebuilds
    /// the results, but the viewport stays where the resize left it.
    suppress_reveal: bool,
    matches: Vec<Match>,
    current: Option<usize>,
    selected: Option<Match>,
    scanning: bool,
    /// Tracked first row. Pruning releases it, which invalidates every
    /// stored row index.
    origin: Option<Tracked>,
    buffer: Vec<u8>,
}

impl Search {
    /// Starts or continues a search.
    ///
    /// A changed query or mode starts a new scan. The same query walks to
    /// the next result. New output after the last scan extends the scan
    /// before the walk continues.
    pub fn start(
        &mut self,
        query: String,
        options: SearchOptions,
        direction: SearchDirection,
        vt: &mut Vt,
    ) -> io::Result<()> {
        if query.is_empty() {
            self.clear(vt);
            return Ok(());
        }
        if query.len() > MAX_QUERY_BYTES {
            self.release(vt);
            self.query = query;
            self.options = options;
            self.regex = None;
            self.error = Some("The search query is too long.".into());
            return Ok(());
        }
        let changed = self.query != query || self.options != options;
        self.query = query;
        self.options = options;
        self.direction = direction;
        if changed {
            self.suppress_reveal = false;
            return self.begin(vt, None);
        }
        if self.error.is_some() {
            return Ok(());
        }
        if self.scanning {
            self.reference_row = Self::reference(direction, vt);
            // The running scan cannot stop early for this request. Queue
            // the step so the request is not lost.
            self.pending_advance = true;
            return Ok(());
        }
        if self.pruned(vt) {
            let anchor = self.viewport_row(vt);
            return self.begin(vt, Some(anchor));
        }
        let (total, top) = vt.position()?;
        if total > self.end_row {
            // Output arrived after the previous scan. Cover it before the
            // walk, so "next" can reach a newer result.
            self.end_row = total;
            self.reference_row = match direction {
                SearchDirection::Previous => total,
                SearchDirection::Next => top,
            };
            self.scanning = true;
            return Ok(());
        }
        self.select(vt);
        Ok(())
    }

    /// Rebuilds the result set after a resize. Reflow changes both row
    /// indices and byte offsets, so the previous matches cannot be reused.
    /// The rebuild keeps the viewport where the resize left it.
    pub fn after_resize(&mut self, vt: &mut Vt) -> io::Result<()> {
        if self.query.is_empty() {
            return Ok(());
        }
        let anchor = self.selected_row();
        self.suppress_reveal = true;
        self.begin(vt, anchor)
    }

    /// Row of the first selected result, if any.
    pub fn selected_row(&self) -> Option<usize> {
        self.selected
            .as_ref()
            .and_then(|found| found.rows.first())
            .map(|row| row.row)
    }

    fn begin(&mut self, vt: &mut Vt, anchor: Option<usize>) -> io::Result<()> {
        self.generation = self.generation.wrapping_add(1);
        self.release(vt);
        self.error = None;
        let pattern = if self.options.regex {
            self.query.clone()
        } else {
            regex::escape(&self.query)
        };
        self.regex = match RegexBuilder::new(&pattern)
            .case_insensitive(!self.options.case_sensitive)
            .size_limit(MAX_REGEX_SIZE)
            .dfa_size_limit(MAX_REGEX_SIZE)
            .build()
        {
            Ok(regex) => Some(regex),
            Err(error) => {
                self.regex = None;
                self.error = Some(error.to_string());
                return Ok(());
            }
        };
        let (total, top) = vt.position()?;
        self.reference_row = match self.direction {
            SearchDirection::Previous => total,
            SearchDirection::Next => top,
        };
        self.anchor_row = anchor;
        self.next_row = 0;
        self.end_row = total;
        self.scanning = true;
        self.origin = vt.track(0, 0);
        Ok(())
    }

    /// Drops results, scanning state and the tracked origin row.
    fn release(&mut self, vt: &mut Vt) {
        if let Some(origin) = self.origin.take() {
            vt.forget(origin);
        }
        self.matches.clear();
        self.current = None;
        self.selected = None;
        self.pending = None;
        self.pending_advance = false;
        self.scanning = false;
    }

    /// Stops the scan and reports why no result can be produced.
    pub fn fail(&mut self, vt: &mut Vt, message: impl Into<String>) {
        self.generation = self.generation.wrapping_add(1);
        self.scanning = false;
        self.matches.clear();
        self.current = None;
        self.selected = None;
        self.pending = None;
        self.pending_advance = false;
        self.suppress_reveal = false;
        if let Some(origin) = self.origin.take() {
            vt.forget(origin);
        }
        self.error = Some(message.into());
    }

    /// Drops the query, results and the tracked origin row.
    pub fn clear(&mut self, vt: &mut Vt) {
        self.generation = self.generation.wrapping_add(1);
        self.query.clear();
        self.options = SearchOptions::default();
        self.regex = None;
        self.error = None;
        self.direction = SearchDirection::Previous;
        self.reference_row = 0;
        self.anchor_row = None;
        self.next_row = 0;
        self.end_row = 0;
        self.suppress_reveal = false;
        self.release(vt);
    }

    pub fn active(&self) -> bool {
        self.scanning
    }

    pub fn has_query(&self) -> bool {
        !self.query.is_empty()
    }

    /// Scans one bounded chunk of physical history.
    pub fn step(&mut self, vt: &mut Vt) -> io::Result<()> {
        if !self.scanning {
            return Ok(());
        }
        if self.pruned(vt) {
            let anchor = self.viewport_row(vt);
            return self.begin(vt, Some(anchor));
        }
        let generation = self.generation;
        let (total, _) = vt.position()?;
        self.end_row = self.end_row.min(total);
        if self.next_row >= self.end_row {
            if let Some(line) = self.pending.take() {
                self.collect(&line);
            }
            self.scanning = false;
            self.select(vt);
            if self.pending_advance {
                self.pending_advance = false;
                self.select(vt);
            }
            // The rebuild is done. Later requests may move the viewport.
            self.suppress_reveal = false;
            return Ok(());
        }
        let last = self
            .next_row
            .saturating_add(ROWS_PER_STEP)
            .saturating_sub(1)
            .min(self.end_row.saturating_sub(1));
        let rows = vt.history_rows(self.next_row, last, &mut self.buffer)?;
        for (offset, row) in rows.iter().enumerate() {
            if generation != self.generation {
                return Ok(());
            }
            let absolute = self.next_row + offset;
            let mut line = self.pending.take().unwrap_or_default();
            line.push(absolute, &row.text);
            if row.wrapped {
                self.pending = Some(line);
            } else {
                self.collect(&line);
            }
        }
        self.next_row = last.saturating_add(1);
        Ok(())
    }

    /// True when pruning released the tracked first row.
    fn pruned(&self, vt: &Vt) -> bool {
        self.origin
            .is_some_and(|origin| vt.tracked_row(origin).is_none())
    }

    fn viewport_row(&self, vt: &Vt) -> usize {
        vt.position().map_or(0, |(_, top)| top)
    }

    fn reference(direction: SearchDirection, vt: &Vt) -> usize {
        let (total, top) = vt.position().unwrap_or((0, 0));
        match direction {
            SearchDirection::Previous => total,
            SearchDirection::Next => top,
        }
    }

    fn collect(&mut self, line: &LogicalLine) {
        if self.matches.len() >= MAX_MATCHES {
            return;
        }
        let Some(regex) = self.regex.as_ref() else {
            return;
        };
        for found in regex.find_iter(&line.text) {
            if self.matches.len() >= MAX_MATCHES {
                break;
            }
            if found.start() == found.end() {
                continue;
            }
            let start = line.segment_start(found.start());
            let end = line.segment_end(found.end(), found.start());
            if line.segments.get(end).is_none() {
                continue;
            }
            let mut rows = Vec::new();
            for (index, segment) in line.segments.iter().enumerate().take(end + 1).skip(start) {
                rows.push(MatchRow {
                    row: segment.row,
                    start: if index == start {
                        found.start().saturating_sub(segment.start)
                    } else {
                        0
                    },
                    end: if index == end {
                        found.end().saturating_sub(segment.start)
                    } else {
                        segment.end.saturating_sub(segment.start)
                    },
                });
            }
            self.matches.push(Match { rows });
        }
    }

    fn select(&mut self, vt: &mut Vt) {
        if self.matches.is_empty() {
            self.current = None;
            self.selected = None;
            return;
        }
        let index = if let Some(current) = self.current {
            match self.direction {
                SearchDirection::Previous => {
                    if current == 0 {
                        self.matches.len() - 1
                    } else {
                        current - 1
                    }
                }
                SearchDirection::Next => (current + 1) % self.matches.len(),
            }
        } else {
            let reference = self.anchor_row.unwrap_or(self.reference_row);
            match self.direction {
                SearchDirection::Previous => self
                    .matches
                    .iter()
                    .rposition(|found| found.rows.first().is_some_and(|row| row.row <= reference))
                    .unwrap_or(self.matches.len() - 1),
                SearchDirection::Next => self
                    .matches
                    .iter()
                    .position(|found| found.rows.first().is_some_and(|row| row.row >= reference))
                    .unwrap_or(0),
            }
        };
        self.anchor_row = None;
        self.current = Some(index);
        self.selected = self.matches.get(index).cloned();
        if !self.suppress_reveal
            && let Some(found) = self.selected.as_ref()
            && let Some(row) = found.rows.first()
        {
            vt.reveal(row.row);
        }
    }

    /// Adds the current logical match to a frame.
    ///
    /// The selected match is mapped back to viewport cells. Pruning moves
    /// every row, so a released origin row rebuilds the result set instead
    /// of highlighting the wrong cells.
    pub fn annotate(&mut self, vt: &mut Vt, frame: &mut Snapshot) -> io::Result<()> {
        frame.hit = None;
        frame.hits.clear();
        if self.pruned(vt) && self.has_query() {
            let anchor = self.viewport_row(vt);
            self.begin(vt, Some(anchor))?;
        }
        frame.search_error = self.error.clone();
        frame.searching = self.scanning;
        let Some(found) = self.selected.as_ref() else {
            return Ok(());
        };
        let (_, top) = vt.position()?;
        let mut hits = Vec::new();
        for row in &found.rows {
            let Some(relative) = row.row.checked_sub(top) else {
                continue;
            };
            let Some(line) = frame.lines.get(relative) else {
                continue;
            };
            let Some((start, end)) = cell_range(line, row.start, row.end) else {
                continue;
            };
            hits.push((relative, start, end));
        }
        if let Some(first) = hits.first().copied() {
            frame.hit = Some(first);
        }
        frame.hits = hits;
        Ok(())
    }
}

/// Maps a byte range in one physical row to visible cell columns.
///
/// Empty strings mark the second column of a wide character, so the range
/// covers the whole character. Combining marks belong to the preceding
/// cell and stay inside the range.
fn cell_range(line: &[Cell], start: usize, end: usize) -> Option<(usize, usize)> {
    if end <= start {
        return None;
    }
    let mut cursor = 0;
    let mut start_column = None;
    let mut end_column = None;
    for (column, cell) in line.iter().enumerate() {
        let cell_end = cursor + cell.text.len();
        if start_column.is_none() && cell_end > start {
            start_column = Some(column);
        }
        if cell_end >= end {
            end_column = Some(column);
            break;
        }
        cursor = cell_end;
    }
    let mut end_column = end_column?;
    // A wide character occupies one text cell plus one empty continuation
    // cell. Extend the highlight so it covers the glyph.
    while line
        .get(end_column + 1)
        .is_some_and(|cell| cell.text.is_empty())
    {
        end_column += 1;
    }
    Some((start_column?, end_column))
}

#[cfg(test)]
mod tests {
    use super::{LogicalLine, Search, SearchDirection, SearchOptions, cell_range};
    use crate::core::Cell;

    #[test]
    fn cell_ranges_include_wide_and_combining_cells() {
        let line = vec![
            Cell {
                text: "a".into(),
                ..Default::default()
            },
            Cell {
                text: "界".into(),
                ..Default::default()
            },
            Cell {
                text: String::new(),
                ..Default::default()
            },
            Cell {
                text: "e\u{301}".into(),
                ..Default::default()
            },
        ];
        assert_eq!(cell_range(&line, 1, 4), Some((1, 2)));
        assert_eq!(cell_range(&line, 4, 4), None);
        assert_eq!(cell_range(&line, 4, 7), Some((3, 3)));
        assert_eq!(cell_range(&line, 0, 1), Some((0, 0)));
    }

    #[test]
    fn a_wrapped_match_maps_to_every_physical_row() {
        let mut line = LogicalLine::default();
        line.push(4, "0123456789");
        line.push(5, "abcdefghij");
        line.push(6, "klmnopqrst");
        let search = |found_start, found_end| {
            let start = line.segment_start(found_start);
            let end = line.segment_end(found_end, found_start);
            (start..=end)
                .map(|index| {
                    let segment = line.segments[index];
                    (
                        segment.row,
                        if index == start {
                            found_start - segment.start
                        } else {
                            0
                        },
                        if index == end {
                            found_end - segment.start
                        } else {
                            segment.end - segment.start
                        },
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(search(18, 25), vec![(5, 8, 10), (6, 0, 5)]);
        assert_eq!(search(4, 6), vec![(4, 4, 6)]);
    }

    #[test]
    fn a_failed_pattern_does_not_start_a_scan() {
        let mut search = Search::default();
        let mut vt = crate::core::Vt::new(crate::core::Size::new(24, 4, 1, 1)).unwrap();
        search
            .start(
                "[".into(),
                SearchOptions {
                    case_sensitive: false,
                    regex: true,
                },
                SearchDirection::Previous,
                &mut vt,
            )
            .unwrap();
        assert!(search.error.is_some());
        assert!(!search.active());
    }
}
