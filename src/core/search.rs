//! Search bounded ranges between PTY reads. Ghostty owns scrollback and
//! reflow. Only a temporary text buffer and the last match live here.
use super::{Size, Snapshot, Vt};
use std::io;

#[derive(Default)]
pub(super) struct Search {
    query: String,
    // Absolute screen row and UTF-8 byte offset in the lowercased row.
    found: Option<(usize, usize)>,
    // Exclusive upper bound for the next search step.
    end: usize,
    buffer: Vec<u8>,
}

impl Search {
    pub fn start(&mut self, query: String, vt: &Vt) -> io::Result<()> {
        let query = query.to_lowercase();
        if query.is_empty() {
            self.clear();
            return Ok(());
        }
        if self.query != query {
            self.found = None;
            self.query = query;
        }
        let (total, _) = vt.position()?;
        self.end = self.found.map_or(total, |(row, _)| total.min(row + 1));
        Ok(())
    }

    pub fn clear(&mut self) {
        self.found = None;
        self.end = 0;
        self.query.clear();
    }

    pub fn active(&self) -> bool {
        self.end > 0
    }

    pub fn step(&mut self, vt: &mut Vt, size: Size) -> io::Result<()> {
        let (total, top) = vt.position()?;
        self.end = self.end.min(total);
        let first = self.end.saturating_sub(32768 / size.cols as usize);
        let chunk = vt.history(first, self.end - 1, &mut self.buffer)?;
        let last = first + chunk.split('\n').count() - 1;
        for (relative, line) in chunk.rsplit('\n').enumerate() {
            let row = last - relative;
            let folded = line.to_lowercase();
            let before = self
                .found
                .filter(|(r, _)| *r == row)
                .map_or(folded.len(), |(_, byte)| byte);
            if let Some(offset) = folded.get(..before).and_then(|s| s.rfind(&self.query)) {
                self.found = Some((row, offset));
                self.end = 0;
                break;
            }
        }
        if self.end == 0 {
            if let Some((row, _)) = self.found
                && !(top..top + size.rows as usize).contains(&row)
            {
                vt.reveal(row);
            }
        } else {
            self.end = first;
            // A repeat wraps exactly once when there is no older hit.
            if first == 0 && self.found.take().is_some() {
                self.end = total;
            }
        }
        Ok(())
    }

    pub fn annotate(&self, vt: &Vt, frame: &mut Snapshot) -> io::Result<()> {
        frame.hit = None;
        let Some((absolute, offset)) = self.found else {
            return Ok(());
        };
        let (_, top) = vt.position()?;
        let Some(row) = absolute.checked_sub(top) else {
            return Ok(());
        };
        let Some(line) = frame.lines.get(row) else {
            return Ok(());
        };
        let mut text = String::new();
        let mut columns = Vec::new();
        for (col, cell) in line.iter().enumerate() {
            text.extend(cell.text.chars().flat_map(char::to_lowercase));
            columns.resize(text.len(), col);
        }
        let end = offset + self.query.len();
        if text.get(offset..end) == Some(&self.query) {
            let mut last = columns[end - 1];
            if line.get(last + 1).is_some_and(|cell| cell.text.is_empty()) {
                last += 1;
            }
            frame.hit = Some((row, columns[offset], last));
        }
        Ok(())
    }
}
