use super::*;
use crate::core::Cell;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Position {
    pub row: usize,
    pub col: usize,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Selection {
    start: Position,
    end: Position,
}
impl Selection {
    pub fn new(a: Position, b: Position) -> Self {
        Self {
            start: a.min(b),
            end: a.max(b),
        }
    }
    fn contains(self, p: Position) -> bool {
        (self.start..=self.end).contains(&p)
    }
    pub fn text(self, frame: &Snapshot) -> String {
        let mut lines = Vec::new();
        for (row, line) in frame
            .lines
            .iter()
            .enumerate()
            .take(self.end.row + 1)
            .skip(self.start.row)
        {
            let text: String = line
                .iter()
                .enumerate()
                .filter(|(col, _)| self.contains(Position { row, col: *col }))
                .map(|(_, cell)| cell.text.as_str())
                .collect();
            lines.push(text.trim_end().to_owned());
        }
        lines.join("\n")
    }
    pub fn expand(frame: &Snapshot, p: Position, line: bool) -> Option<Self> {
        let cells = frame.lines.get(p.row)?;
        let word = |c: &Cell| c.text.chars().all(|ch| ch.is_alphanumeric() || ch == '_');
        let kind = word(cells.get(p.col)?);
        let mut start = p;
        let mut end = p;
        while start.col > 0 && (line || word(&cells[start.col - 1]) == kind) {
            start.col -= 1
        }
        while end.col + 1 < cells.len() && (line || word(&cells[end.col + 1]) == kind) {
            end.col += 1
        }
        Some(Self { start, end })
    }
}

#[derive(Default)]
pub(super) struct Geometry {
    origin: Point<Pixels>,
    width: f32,
    pub height: f32,
    cols: u16,
    pub rows: u16,
    physical: (u16, u16),
    pub anchor: Position,
}

impl Geometry {
    pub fn resize(&self, session: &Session) {
        if self.rows > 0 {
            session.resize_pixels(self.cols, self.rows, self.physical.0, self.physical.1)
        }
    }
    pub fn position(&self, p: Point<Pixels>) -> Position {
        Position {
            row: ((f32::from(p.y - self.origin.y) / self.height) as usize)
                .min(self.rows.saturating_sub(1) as usize),
            col: ((f32::from(p.x - self.origin.x) / self.width) as usize)
                .min(self.cols.saturating_sub(1) as usize),
        }
    }
    pub fn bounds(&self, x: usize, y: usize) -> Bounds<Pixels> {
        Bounds::new(
            self.origin + point(px(self.width * x as f32), px(self.height * y as f32)),
            size(px(self.width), px(self.height)),
        )
    }
}

impl Pane {
    pub(super) fn paint(&mut self, b: Bounds<Pixels>, w: &mut Window, cx: &mut App) {
        self.measure(b, w);
        self.paint_cells(w, cx, b);
    }

    /// Measure the grid for the given bounds. The measured size drives the
    /// terminal resize and the cell geometry.
    fn measure(&mut self, b: Bounds<Pixels>, w: &mut Window) {
        let scale = w.scale_factor();
        let font_size = px(self.font_size as f32);
        let system = w.text_system();
        let advance = system
            .advance(system.resolve_font(&self.font), font_size, 'M')
            .map_or(self.font_size as f32 * 0.6, |s| f32::from(s.width));
        let physical = (
            (advance * scale).round().max(1.) as u16,
            (self.font_size as f32 * 1.4 * scale).round() as u16,
        );
        let width = physical.0 as f32 / scale;
        let height = physical.1 as f32 / scale;
        let pad = if b.size.width > px(400.) { 10. } else { 6. };
        let cols = (((f32::from(b.size.width) - 2. * pad) / width) as u16).clamp(2, 1024);
        let rows = (((f32::from(b.size.height) - 16.) / height) as u16).clamp(1, 512);
        let g = &self.geometry;
        let changed = (cols, rows, physical) != (g.cols, g.rows, g.physical);
        self.geometry = Geometry {
            origin: b.origin + point(px(pad), px(8.)),
            width,
            height,
            cols,
            rows,
            physical,
            anchor: g.anchor,
        };
        if changed && let Some(session) = &self.session {
            self.geometry.resize(session);
            if !self.retain_selection_on_resize {
                self.selection = None;
            }
            self.retain_selection_on_resize = false;
        }
        self.bounds = Some(b);
    }

    /// Bounds of the grid as it was last painted, in window coordinates.
    pub(crate) fn grid_bounds(&self) -> Option<Bounds<Pixels>> {
        self.bounds
    }

    /// Paint the grid again with the measured geometry. A backdrop pass uses
    /// this to copy the terminal into an offscreen surface, so the copy
    /// matches the pixels already on screen. Only the intersection of the
    /// pane with `visible` is painted; rows, columns and runs outside it
    /// are skipped before any text shaping.
    pub(crate) fn paint_backdrop(&self, w: &mut Window, cx: &mut App, visible: Bounds<Pixels>) {
        self.paint_cells(w, cx, visible);
    }

    fn paint_cells(&self, w: &mut Window, cx: &mut App, visible: Bounds<Pixels>) {
        let Some(b) = self.bounds else { return };
        let clip = b.intersect(&visible);
        if clip.is_empty() {
            return;
        }
        let Some(frame) = &self.snapshot else { return };
        let rows = self.geometry.rows;
        let cols = self.geometry.cols;
        let width = self.geometry.width;
        let height = self.geometry.height;
        let font_size = px(self.font_size as f32);
        // A search result can span several physical rows. The first and
        // last rows are partial; a user selection takes precedence.
        let hits: &[(usize, usize, usize)] = if self.selection.is_some() {
            &[]
        } else {
            &frame.hits
        };
        let highlighted = |row: usize, col: usize| {
            self.selection
                .is_some_and(|selection| selection.contains(Position { row, col }))
                || hits
                    .iter()
                    .any(|&(hit_row, start, end)| hit_row == row && col >= start && col <= end)
        };
        let focused = self.focus.is_focused(w);
        let foreground = frame.theme_foreground;
        let background = frame.theme_background;
        let cursor_color = frame.theme_cursor;
        w.with_content_mask(Some(ContentMask { bounds: b }), |w| {
            for (y, row) in frame.lines.iter().take(rows as usize).enumerate() {
                let strip = self.geometry.bounds(0, y);
                if strip.bottom() <= clip.top() || strip.top() >= clip.bottom() {
                    continue;
                }
                let mut x = 0;
                while x < row.len().min(cols as usize) {
                    let cell = &row[x];
                    let caret = frame.cursor == Some((x, y)) && !frame.exited;
                    let selected = highlighted(y, x);
                    let (fg, bg) = if caret && focused && frame.cursor_style == 1 {
                        (background, cursor_color)
                    } else if selected {
                        (0xffffff, 0x435774)
                    } else {
                        (cell.fg, cell.bg)
                    };
                    let bounds = self.geometry.bounds(x, y);
                    let mut end = x + 1;
                    if !caret && !selected && cell.text.len() == 1 {
                        while end < row.len().min(cols as usize)
                            && frame.cursor != Some((end, y))
                            && !highlighted(y, end)
                            && same_run(cell, &row[end])
                        {
                            end += 1
                        }
                    }
                    let mut area = bounds;
                    area.size.width = px(width * (end - x) as f32);
                    if area.right() <= clip.left() || area.origin.x >= clip.right() {
                        x = end;
                        continue;
                    }
                    w.paint_quad(fill(area, rgb(bg)));
                    if caret {
                        let mut shape = bounds;
                        match if focused { frame.cursor_style } else { 3 } {
                            0 => {
                                shape.size.width = px(2.);
                                w.paint_quad(fill(shape, rgb(cursor_color)))
                            }
                            2 => {
                                shape.origin.y += px(height - 2.);
                                shape.size.height = px(2.);
                                w.paint_quad(fill(shape, rgb(cursor_color)))
                            }
                            3 => {
                                w.paint_quad(outline(shape, rgb(cursor_color), BorderStyle::Solid))
                            }
                            _ => (),
                        }
                    }
                    let text = row[x..end]
                        .iter()
                        .map(|c| c.text.as_str())
                        .collect::<String>();
                    if !text.trim().is_empty()
                        || cell.underline
                        || cell.strike
                        || cell.link.is_some()
                    {
                        let mut font = self.font.clone();
                        if cell.bold {
                            font.weight = FontWeight::BOLD
                        }
                        if cell.italic {
                            font.style = FontStyle::Italic
                        }
                        let run = TextRun {
                            len: text.len(),
                            font,
                            color: rgb(fg).into(),
                            background_color: None,
                            // A link keeps the colour of the cell. The
                            // underline marks the destination without
                            // changing the terminal output.
                            underline: (cell.underline || cell.link.is_some()).then(|| {
                                UnderlineStyle {
                                    thickness: px(1.),
                                    ..Default::default()
                                }
                            }),
                            strikethrough: cell.strike.then(|| StrikethroughStyle {
                                thickness: px(1.),
                                ..Default::default()
                            }),
                        };
                        let fixed = text.is_ascii().then_some(px(width));
                        let line =
                            w.text_system()
                                .shape_line(text.into(), font_size, &[run], fixed);
                        let _ = line.paint(bounds.origin, px(height), TextAlign::Left, None, w, cx);
                    }
                    x = end;
                }
            }
            // Paint composition last so cell backgrounds cannot cover it.
            if let Some((x, y)) = frame.cursor
                && focused
                && !frame.exited
                && !self.preedit.is_empty()
            {
                let cell = self.geometry.bounds(x, y);
                let outside = cell.right() <= clip.left()
                    || cell.origin.x >= clip.right()
                    || cell.bottom() <= clip.top()
                    || cell.top() >= clip.bottom();
                if !outside {
                    let run = TextRun {
                        len: self.preedit.len(),
                        font: self.font.clone(),
                        color: rgb(foreground).into(),
                        background_color: None,
                        underline: Some(UnderlineStyle {
                            thickness: px(1.),
                            ..Default::default()
                        }),
                        strikethrough: None,
                    };
                    let line = w.text_system().shape_line(
                        self.preedit.clone().into(),
                        font_size,
                        &[run],
                        None,
                    );
                    let mut area = self.geometry.bounds(x, y);
                    area.size.width = line.width;
                    area.origin.x = area.origin.x.min(b.right() - line.width).max(b.left());
                    w.paint_quad(fill(area, rgb(background)));
                    let _ = line.paint(area.origin, px(height), TextAlign::Left, None, w, cx);
                }
            }
        })
    }
}

fn same_run(a: &Cell, b: &Cell) -> bool {
    b.text.len() == 1
        && (a.fg, a.bg, a.bold, a.italic, a.underline, a.strike)
            == (b.fg, b.bg, b.bold, b.italic, b.underline, b.strike)
        && same_link(a, b)
}

/// Returns true when two cells belong to the same link.
///
/// The cells of one link share one value, so the comparison only reads
/// the pointer.
fn same_link(a: &Cell, b: &Cell) -> bool {
    match (&a.link, &b.link) {
        (None, None) => true,
        (Some(left), Some(right)) => Arc::ptr_eq(left, right),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Cell, Geometry, Position, Selection, Snapshot, point, px};
    #[test]
    fn select_wide_and_combining_in_reverse() {
        let row = |cells: &[&str]| {
            Arc::new(
                cells
                    .iter()
                    .map(|text| Cell {
                        text: text.to_string(),
                        ..Default::default()
                    })
                    .collect(),
            )
        };
        let frame = Snapshot {
            lines: vec![
                row(&["a", "界", "", "e\u{301}", " "]),
                row(&["1", "2", "3"]),
            ],
            ..Default::default()
        };
        let selection = Selection::new(Position { row: 1, col: 1 }, Position { row: 0, col: 1 });
        assert_eq!(selection.text(&frame), "界e\u{301}\n12");
        let word = Selection::expand(&frame, Position { row: 1, col: 1 }, false).unwrap();
        assert_eq!(word.text(&frame), "123");
    }
    #[test]
    fn moving_a_selection_keeps_its_range() {
        let selection = Selection::new(Position { row: 2, col: 4 }, Position { row: 5, col: 9 });
        let moved = Box::new(selection);
        assert_eq!(moved.start, Position { row: 2, col: 4 });
        assert_eq!(moved.end, Position { row: 5, col: 9 });
    }

    #[test]
    fn fractional_pointer_maps_to_physical_cells() {
        for scale in [1., 4. / 3., 5. / 3., 2.] {
            let g = Geometry {
                origin: point(px(15.), px(9.)),
                width: 12. / scale,
                height: 24. / scale,
                cols: 80,
                rows: 24,
                ..Default::default()
            };
            for (x, y) in [(0, 0), (3, 7), (79, 23)] {
                let pos = g.position(g.bounds(x, y).center());
                assert_eq!((pos.col, pos.row), (x, y))
            }
        }
    }
}
