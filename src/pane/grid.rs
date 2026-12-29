use super::*;
use crate::core::{Cell, graphics};
use ::image::{Frame, RgbaImage};
use meniscus_ui::smooth_resize::SmoothResize;
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Position {
    pub row: usize,
    pub col: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct SelectionPoint {
    row: isize,
    col: usize,
}

impl From<Position> for SelectionPoint {
    fn from(p: Position) -> Self {
        Self {
            row: p.row as isize,
            col: p.col,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Selection {
    start: SelectionPoint,
    end: SelectionPoint,
}
impl Selection {
    pub fn new(a: Position, b: Position) -> Self {
        let a = SelectionPoint::from(a);
        let b = SelectionPoint::from(b);
        Self {
            start: a.min(b),
            end: a.max(b),
        }
    }
    pub fn shift(self, delta: isize) -> Self {
        Self {
            start: SelectionPoint {
                row: self.start.row.saturating_add(delta),
                col: self.start.col,
            },
            end: SelectionPoint {
                row: self.end.row.saturating_add(delta),
                col: self.end.col,
            },
        }
    }
    fn contains(self, p: Position) -> bool {
        (self.start..=self.end).contains(&SelectionPoint::from(p))
    }
    pub fn text(self, frame: &Snapshot) -> String {
        if self.end.row < 0 {
            return String::new();
        }
        let start_row = self.start.row.max(0) as usize;
        let end_row = self.end.row as usize;
        let mut lines = Vec::new();
        for (row, line) in frame
            .lines
            .iter()
            .enumerate()
            .take(end_row.saturating_add(1))
            .skip(start_row)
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
        Some(Self {
            start: SelectionPoint::from(start),
            end: SelectionPoint::from(end),
        })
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
    /// Tracks the eased transition toward the latest target bounds.
    smooth_resize: SmoothResize,
    /// The last settled size returned by `update_resize`, so a settled size is
    /// only reported once.
    last_settled_size: Option<Size<Pixels>>,
    /// The last grid dimensions committed to the PTY.
    last_committed: Option<(u16, u16, (u16, u16))>,
}

impl Geometry {
    pub fn resize(&self, session: &Session) {
        if self.rows > 0 {
            session.resize_pixels(self.cols, self.rows, self.physical.0, self.physical.1)
        }
    }

    /// Retarget the smooth resize toward `bounds` and return the size to
    /// commit to the PTY once the transition settles, or `None` while
    /// animating. Under reduced motion the transition snaps immediately.
    ///
    /// The returned size differs from the last committed size, so a
    /// settled size is committed exactly once.
    fn update_resize(
        &mut self,
        bounds: Bounds<Pixels>,
        now: Instant,
        reduced_motion: bool,
    ) -> Option<Size<Pixels>> {
        self.smooth_resize.resize_to(bounds, now, reduced_motion);
        self.smooth_resize.tick(now);
        let settled = self.smooth_resize.settled_size();
        if settled.is_some() && settled != self.last_settled_size {
            self.last_settled_size = settled;
            return settled;
        }
        None
    }

    /// The current eased bounds of the in-flight transition, or the
    /// target bounds once settled.
    fn current_bounds(&self) -> Bounds<Pixels> {
        self.smooth_resize.current()
    }

    /// The smooth-resize tracker for this pane.
    fn smooth_resize(&self) -> &SmoothResize {
        &self.smooth_resize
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
    /// The area of an image placement, in window coordinates.
    ///
    /// The column and the row can be negative when the placement is
    /// partly outside of the viewport.
    pub fn placement(&self, col: i32, row: i32, cols: u32, rows: u32) -> graphics::Rect {
        graphics::Rect {
            x: f32::from(self.origin.x) + self.width * col as f32,
            y: f32::from(self.origin.y) + self.height * row as f32,
            width: self.width * cols as f32,
            height: self.height * rows as f32,
        }
    }
}

/// The texture of one stored image.
pub(super) struct ImageTexture {
    /// The generation of the stored pixels.
    pub generation: u64,
    /// The texture of the image.
    pub image: Arc<RenderImage>,
}

/// The layer of an image placement.
///
/// The layers follow the rule of the terminal library. A placement with
/// a very negative z-index sits below the cell backgrounds. A placement
/// with a negative z-index sits above the backgrounds and below the
/// text. A placement with a z-index of zero or more sits above the text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Layer {
    /// Below the cell backgrounds.
    BelowBackground,
    /// Above the cell backgrounds and below the text.
    BelowText,
    /// Above the text.
    AboveText,
}

impl Layer {
    /// The layer of a placement with the given z-index.
    fn of(z: i32) -> Self {
        if z < i32::MIN / 2 {
            Self::BelowBackground
        } else if z < 0 {
            Self::BelowText
        } else {
            Self::AboveText
        }
    }
}

impl Pane {
    pub(super) fn paint(&mut self, b: Bounds<Pixels>, w: &mut Window, cx: &mut App) {
        let now = Instant::now();
        // Never ease the grid while a selection is held: snap to the target
        // so the cells stay put for the duration of the gesture.
        let reduced = self.reduce_motion || self.selection.is_some();
        let settled = self.geometry.update_resize(b, now, reduced);
        let _ = self.measure(self.geometry.current_bounds(), w);
        if settled.is_some() {
            // Commit the PTY resize only once the transition settles, even if
            // intermediate animation frames already stepped cols/rows.
            let grid = (
                self.geometry.cols,
                self.geometry.rows,
                self.geometry.physical,
            );
            if Some(grid) != self.geometry.last_committed {
                if let Some(session) = &self.session {
                    self.geometry.resize(session);
                }
                self.geometry.last_committed = Some(grid);
                if !self.retain_selection_on_resize {
                    self.selection = None;
                }
            }
        }
        self.retain_selection_on_resize = false;
        self.bounds = Some(b);
        if self.geometry.smooth_resize().is_animating() {
            w.request_animation_frame();
        }
        self.paint_cells(w, cx, b);
    }

    /// Measure the grid for the given bounds. The measured size drives the
    /// cell geometry.
    ///
    /// Returns true when the cell grid (columns, rows, physical cell size)
    /// changed. The PTY resize is deliberately not committed here: the
    /// caller commits it only once a smooth resize transition has settled,
    /// and never while a selection is held.
    fn measure(&mut self, b: Bounds<Pixels>, w: &mut Window) -> bool {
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
            smooth_resize: g.smooth_resize,
            last_settled_size: g.last_settled_size,
            last_committed: g.last_committed,
        };
        changed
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
        let focused = self.focus.is_focused(w);
        // The runs of a row. The list is reused for every row.
        let mut runs: Vec<(usize, usize)> = Vec::with_capacity(cols as usize);
        w.with_content_mask(Some(ContentMask { bounds: b }), |w| {
            // The images below the cell backgrounds.
            self.paint_images(w, cx, frame, Layer::BelowBackground);
            // The background of every cell.
            self.paint_backgrounds(
                w,
                frame,
                clip,
                rows as usize,
                cols as usize,
                focused,
                &mut runs,
            );
            // The images between the cell backgrounds and the text.
            self.paint_images(w, cx, frame, Layer::BelowText);
            // The text of every cell.
            self.paint_text(
                w,
                cx,
                frame,
                clip,
                rows as usize,
                cols as usize,
                focused,
                &mut runs,
            );
            // The images above the text.
            self.paint_images(w, cx, frame, Layer::AboveText);
            // The cursor stays above the images.
            self.paint_cursor(w, frame, focused);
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
                        color: rgb(frame.theme_foreground).into(),
                        background_color: None,
                        underline: Some(UnderlineStyle {
                            thickness: px(1.),
                            ..Default::default()
                        }),
                        strikethrough: None,
                    };
                    let line = w.text_system().shape_line(
                        self.preedit.clone().into(),
                        px(self.font_size as f32),
                        &[run],
                        None,
                    );
                    let mut area = self.geometry.bounds(x, y);
                    area.size.width = line.width;
                    area.origin.x = area.origin.x.min(b.right() - line.width).max(b.left());
                    w.paint_quad(fill(area, rgb(frame.theme_background)));
                    let _ = line.paint(
                        area.origin,
                        px(self.geometry.height),
                        TextAlign::Left,
                        None,
                        w,
                        cx,
                    );
                }
            }
        });
    }

    /// The colours of a cell.
    ///
    /// The cursor uses the cursor colour when the pane has the focus and
    /// the cursor style asks for it. A selection uses the colours of the
    /// selection.
    fn cell_colors(
        &self,
        cell: &Cell,
        caret: bool,
        selected: bool,
        frame: &Snapshot,
        focused: bool,
    ) -> (u32, u32) {
        if caret && focused && frame.cursor_style == 1 {
            (frame.theme_background, frame.theme_cursor)
        } else if selected {
            (0xffffff, 0x435774)
        } else {
            (cell.fg, cell.bg)
        }
    }

    /// True when the cell is part of the selection or of a search result.
    ///
    /// A selection takes precedence over the search results.
    fn highlighted(&self, row: usize, col: usize, frame: &Snapshot) -> bool {
        if let Some(selection) = self.selection {
            return selection.contains(Position { row, col });
        }
        frame
            .hits
            .iter()
            .any(|&(hit_row, start, end)| hit_row == row && col >= start && col <= end)
    }

    /// The runs of one row.
    ///
    /// A run holds the cells that share one style. The cursor and a
    /// selection end a run. The list is reused for every row.
    fn runs(
        &self,
        row: &[Cell],
        y: usize,
        cols: usize,
        frame: &Snapshot,
        out: &mut Vec<(usize, usize)>,
    ) {
        out.clear();
        let limit = row.len().min(cols);
        let mut x = 0;
        while x < limit {
            let cell = &row[x];
            let caret = frame.cursor == Some((x, y)) && !frame.exited;
            let selected = self.highlighted(y, x, frame);
            let mut end = x + 1;
            if !caret && !selected && cell.text.len() == 1 {
                while end < limit
                    && frame.cursor != Some((end, y))
                    && !self.highlighted(y, end, frame)
                    && same_run(cell, &row[end])
                {
                    end += 1
                }
            }
            out.push((x, end));
            x = end;
        }
    }

    /// Paint the background of every cell.
    #[allow(clippy::too_many_arguments)]
    fn paint_backgrounds(
        &self,
        w: &mut Window,
        frame: &Snapshot,
        clip: Bounds<Pixels>,
        rows: usize,
        cols: usize,
        focused: bool,
        runs: &mut Vec<(usize, usize)>,
    ) {
        let width = self.geometry.width;
        for (y, row) in frame.lines.iter().take(rows).enumerate() {
            let strip = self.geometry.bounds(0, y);
            if strip.bottom() <= clip.top() || strip.top() >= clip.bottom() {
                continue;
            }
            self.runs(row, y, cols, frame, runs);
            for &(x, end) in runs.iter() {
                let cell = &row[x];
                let caret = frame.cursor == Some((x, y)) && !frame.exited;
                let selected = self.highlighted(y, x, frame);
                let (_, bg) = self.cell_colors(cell, caret, selected, frame, focused);
                let mut area = self.geometry.bounds(x, y);
                area.size.width = px(width * (end - x) as f32);
                if area.right() <= clip.left() || area.origin.x >= clip.right() {
                    continue;
                }
                if !caret && !selected && bg == frame.theme_background {
                    continue;
                }
                w.paint_quad(fill(area, rgb(bg)));
            }
        }
    }

    /// Paint the text of every cell.
    #[allow(clippy::too_many_arguments)]
    fn paint_text(
        &self,
        w: &mut Window,
        cx: &mut App,
        frame: &Snapshot,
        clip: Bounds<Pixels>,
        rows: usize,
        cols: usize,
        focused: bool,
        runs: &mut Vec<(usize, usize)>,
    ) {
        let width = self.geometry.width;
        let height = self.geometry.height;
        let font_size = px(self.font_size as f32);
        for (y, row) in frame.lines.iter().take(rows).enumerate() {
            let strip = self.geometry.bounds(0, y);
            if strip.bottom() <= clip.top() || strip.top() >= clip.bottom() {
                continue;
            }
            self.runs(row, y, cols, frame, runs);
            for &(x, end) in runs.iter() {
                let cell = &row[x];
                let caret = frame.cursor == Some((x, y)) && !frame.exited;
                let selected = self.highlighted(y, x, frame);
                let (fg, _) = self.cell_colors(cell, caret, selected, frame, focused);
                let bounds = self.geometry.bounds(x, y);
                if bounds.right() <= clip.left() || bounds.origin.x >= clip.right() {
                    continue;
                }
                let text = row[x..end]
                    .iter()
                    .map(|c| c.text.as_str())
                    .collect::<String>();
                if !text.trim().is_empty() || cell.underline || cell.strike || cell.link.is_some() {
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
                    // A cell with multi-byte text is always its own run (the
                    // merger only joins one-byte cells), so forcing the cell
                    // width on every run never splits a double-width glyph.
                    // The grid, not the font, owns the x positions, which keeps
                    // spinner glyphs and block art from drifting per frame.
                    let fixed = Some(px(width));
                    let line = w
                        .text_system()
                        .shape_line(text.into(), font_size, &[run], fixed);
                    let _ = line.paint(bounds.origin, px(height), TextAlign::Left, None, w, cx);
                }
            }
        }
    }

    /// Paint the cursor.
    ///
    /// The cursor is painted after the images, so an image never hides
    /// it. A pane without the focus shows the outline of the cell.
    fn paint_cursor(&self, w: &mut Window, frame: &Snapshot, focused: bool) {
        let Some((x, y)) = frame.cursor else { return };
        if frame.exited {
            return;
        }
        let height = self.geometry.height;
        let mut shape = self.geometry.bounds(x, y);
        match if focused { frame.cursor_style } else { 3 } {
            0 => {
                shape.size.width = px(2.);
                w.paint_quad(fill(shape, rgb(frame.theme_cursor)))
            }
            2 => {
                shape.origin.y += px(height - 2.);
                shape.size.height = px(2.);
                w.paint_quad(fill(shape, rgb(frame.theme_cursor)))
            }
            3 => w.paint_quad(outline(shape, rgb(frame.theme_cursor), BorderStyle::Solid)),
            _ => (),
        }
    }

    /// Paint the images of one layer of the frame.
    ///
    /// The layers are painted in the order of the terminal library. The
    /// images of a layer are painted from the lowest z-index to the
    /// highest, so a later placement covers an earlier one. The textures
    /// of the images that the frame no longer uses are released.
    fn paint_images(&self, w: &mut Window, cx: &mut App, frame: &Snapshot, layer: Layer) {
        let screen = &frame.graphics;
        let mut cache = self.images.borrow_mut();
        // The textures of the images that the frame no longer uses are
        // released. This runs before the early return, so an image that
        // left the screen releases its texture at once.
        let stale: Vec<u32> = cache
            .keys()
            .filter(|id| !screen.has_image(**id))
            .copied()
            .collect();
        for id in stale {
            if let Some(texture) = cache.remove(&id) {
                release(w, cx, texture.image);
            }
        }
        if screen.placements.is_empty() {
            return;
        }
        // The placements of the layer, in the order of the painter.
        let mut ordered: Vec<&graphics::Placement> = screen
            .placements
            .iter()
            .filter(|placement| Layer::of(placement.z) == layer)
            .collect();
        ordered.sort_by_key(|placement| (placement.z, placement.image_id, placement.placement_id));
        for placement in ordered {
            if !placement.visible {
                continue;
            }
            let Some(image) = screen.image(placement) else {
                continue;
            };
            // The texture of the image. A new generation means that the
            // program sent new pixels for the image.
            let texture = match cache.get(&image.id) {
                Some(texture) if texture.generation == image.generation => texture.image.clone(),
                Some(texture) => {
                    let old = texture.image.clone();
                    let Some(new) = texture_for(image) else {
                        continue;
                    };
                    cache.insert(
                        image.id,
                        ImageTexture {
                            generation: image.generation,
                            image: new.clone(),
                        },
                    );
                    release(w, cx, old);
                    new
                }
                None => {
                    let Some(new) = texture_for(image) else {
                        continue;
                    };
                    cache.insert(
                        image.id,
                        ImageTexture {
                            generation: image.generation,
                            image: new.clone(),
                        },
                    );
                    new
                }
            };
            // The area of the placement.
            let area = self.geometry.placement(
                placement.col,
                placement.row,
                placement.cols,
                placement.rows,
            );
            let Some((crop, full)) = graphics::destination(image, placement, area) else {
                continue;
            };
            let _ = w.paint_image(
                Bounds::new(
                    point(px(crop.x), px(crop.y)),
                    size(px(crop.width), px(crop.height)),
                ),
                Bounds::new(
                    point(px(full.x), px(full.y)),
                    size(px(full.width), px(full.height)),
                ),
                Corners::default(),
                texture,
                0,
                false,
            );
        }
    }
}

/// The texture of one image.
///
/// The renderer expects blue, green, red and alpha bytes. The stored
/// pixels are red, green, blue and alpha.
fn texture_for(image: &graphics::Image) -> Option<Arc<RenderImage>> {
    let mut pixels = image.pixels.to_vec();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let buffer = RgbaImage::from_raw(image.width, image.height, pixels)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
}

/// Release the texture of an image.
///
/// The texture is removed from every window, so a pane that moves
/// between windows does not keep a texture alive.
fn release(w: &mut Window, cx: &mut App, image: Arc<RenderImage>) {
    cx.drop_image(image, Some(w));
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
        assert_eq!(moved.start, Position { row: 2, col: 4 }.into());
        assert_eq!(moved.end, Position { row: 5, col: 9 }.into());
    }

    #[test]
    fn shifting_selection_tracks_viewport_and_clips_safely() {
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
            lines: vec![row(&["a", "b", "c"]), row(&["d", "e", "f"])],
            ..Default::default()
        };
        let selection = Selection::new(Position { row: 0, col: 1 }, Position { row: 1, col: 1 });
        let down = selection.shift(1);
        assert_eq!(down.text(&frame), "ef");
        assert!(!down.contains(Position { row: 0, col: 1 }));
        assert!(down.contains(Position { row: 1, col: 1 }));

        let up_partial = selection.shift(-1);
        assert_eq!(up_partial.text(&frame), "ab");
        assert!(up_partial.contains(Position { row: 0, col: 0 }));
        assert!(!up_partial.contains(Position { row: 1, col: 0 }));

        let up_gone = selection.shift(-2);
        assert_eq!(up_gone.text(&frame), "");
        assert!(!up_gone.contains(Position { row: 0, col: 0 }));

        let down_gone = selection.shift(2);
        assert_eq!(down_gone.text(&frame), "");
        assert!(!down_gone.contains(Position { row: 1, col: 2 }));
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

    #[test]
    fn update_resize_defers_until_settled_and_respects_reduced_motion() {
        use gpui::{Bounds, size};
        use std::time::{Duration, Instant};

        let start = Bounds::new(point(px(0.), px(0.)), size(px(400.), px(300.)));
        let end = Bounds::new(point(px(0.), px(0.)), size(px(640.), px(480.)));
        let t0 = Instant::now();

        let mut g = Geometry::default();
        assert_eq!(g.update_resize(start, t0, false), Some(start.size));
        assert!(!g.smooth_resize().is_animating());

        // Retargeting starts an animation and suppresses PTY commit.
        let t1 = t0 + Duration::from_millis(10);
        assert_eq!(g.update_resize(end, t1, false), None);
        assert!(g.smooth_resize().is_animating());

        // Once settled, commit size is returned exactly once.
        let t_settled = t1 + Duration::from_secs(1);
        assert_eq!(g.update_resize(end, t_settled, false), Some(end.size));
        assert!(!g.smooth_resize().is_animating());
        assert_eq!(
            g.update_resize(end, t_settled + Duration::from_millis(16), false),
            None
        );

        // Under reduced motion, retargeting snaps and reports immediately.
        let reduced_end = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
        let t_reduced = t_settled + Duration::from_millis(32);
        assert_eq!(
            g.update_resize(reduced_end, t_reduced, true),
            Some(reduced_end.size)
        );
        assert!(!g.smooth_resize().is_animating());
    }
}
