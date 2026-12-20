//! This adapter never crosses the worker thread boundary. Each C call
//! borrows its arguments synchronously. No Ghostty pointer enters a snapshot.
use super::{Cell, SessionOptions, Size, Snapshot, graphics, rgb_bytes};
use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::{CString, c_void},
    io,
    ptr::NonNull,
    slice,
    sync::Arc,
};

type Handle = *mut c_void;

#[derive(Default)]
#[repr(C)]
struct Bytes {
    ptr: *const u8,
    len: usize,
}

impl Bytes {
    // SAFETY: Only call before the next operation on the owning terminal.
    unsafe fn copy(&self) -> String {
        if self.len == 0 {
            return String::new();
        }
        String::from_utf8_lossy(unsafe { slice::from_raw_parts(self.ptr, self.len) }).into_owned()
    }
}

#[derive(Default)]
#[repr(C)]
struct Frame {
    title: Bytes,
    x: u16,
    y: u16,
    style: u8,
    foreground: u32,
    background: u32,
    cursor: u32,
    visible: bool,
    mouse: bool,
    full: bool,
    alternate: bool,
}

#[derive(Default)]
#[repr(C)]
struct RawCell {
    text: Bytes,
    link: Bytes,
    fg: u32,
    bg: u32,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

/// One placement of an image, as read from the terminal.
#[derive(Default, Clone, Copy)]
#[repr(C)]
struct RawPlacement {
    image_id: u32,
    placement_id: u32,
    z: i32,
    source_x: u32,
    source_y: u32,
    source_width: u32,
    source_height: u32,
    cols: u32,
    rows: u32,
    col: i32,
    row: i32,
    visible: bool,
}

unsafe extern "C" {
    fn rt_new(cols: u16, rows: u16, storage_limit: u64, chunk_limit: usize) -> Handle;
    fn rt_free(vt: Handle);
    fn rt_configure(
        vt: Handle,
        foreground: *const u8,
        background: *const u8,
        cursor: *const u8,
        palette: *const u8,
        lines: usize,
        bytes: usize,
    ) -> bool;
    fn rt_resize(
        vt: Handle,
        cols: u16,
        rows: u16,
        width: u16,
        height: u16,
        out: *mut u8,
        cap: usize,
        written: *mut usize,
    ) -> bool;
    fn rt_scroll(vt: Handle, delta: i32);
    fn rt_scroll_to(vt: Handle, row: usize);
    fn rt_position(vt: Handle, total: *mut usize, offset: *mut usize) -> bool;
    fn rt_wrap_flags(vt: Handle, first: u32, last: u32, out: *mut u8) -> bool;
    fn rt_history_from(
        vt: Handle,
        first_x: u16,
        first: u32,
        last_x: u16,
        last: u32,
        buf: *mut u8,
        cap: usize,
        trim: bool,
        unwrap: bool,
    ) -> usize;
    fn rt_write(vt: Handle, data: *const u8, len: usize, out: *mut u8, cap: usize) -> usize;
    fn rt_update(vt: Handle, frame: *mut Frame) -> bool;
    fn rt_row(vt: Handle, dirty: *mut bool) -> bool;
    fn rt_cell(vt: Handle, cell: *mut RawCell) -> bool;
    fn rt_paste(vt: Handle, data: *mut u8, len: usize, out: *mut u8, cap: usize) -> usize;
    fn rt_key(
        vt: Handle,
        name: *const libc::c_char,
        text: *const u8,
        len: usize,
        mods: u8,
        base: u32,
        out: *mut u8,
        cap: usize,
    ) -> usize;
    fn rt_focus(vt: Handle, focused: bool, out: *mut u8, cap: usize) -> usize;
    fn rt_mouse(
        vt: Handle,
        x: u16,
        y: u16,
        button: u8,
        action: u8,
        out: *mut u8,
        cap: usize,
    ) -> usize;
    fn rt_cursor(vt: Handle, col: *mut u16, row: *mut u32) -> bool;
    fn rt_track(vt: Handle, x: u16, y: u32, out: *mut *mut c_void) -> bool;
    fn rt_tracked_point(reference: *mut c_void, x: *mut u16, row: *mut u32) -> bool;
    fn rt_tracked_free(reference: *mut c_void);
    fn rt_placements(vt: Handle, out: *mut RawPlacement, cap: usize) -> usize;
    fn rt_image_info(
        vt: Handle,
        image_id: u32,
        width: *mut u32,
        height: *mut u32,
        format: *mut u8,
        generation: *mut u64,
    ) -> bool;
    fn rt_image_pixels(vt: Handle, image_id: u32, buf: *mut u8, cap: usize) -> usize;
}

/// A tracked cell reference. The index points into the owning terminal's
/// reference list. References follow their cell through reflow and report
/// no value once the cell leaves the retained history.
pub(super) type Tracked = usize;

/// Largest text buffer for one search chunk or output range.
const MAX_HISTORY_TEXT: usize = 8 * 1024 * 1024;
/// Largest text buffer for an explicit scrollback export.
const MAX_EXPORT_TEXT: usize = 64 * 1024 * 1024;

/// One physical history row and its soft-wrap state.
pub(super) struct HistoryRow {
    pub text: String,
    /// True when the next physical row continues this row.
    pub wrapped: bool,
}

pub(super) struct Vt {
    handle: NonNull<c_void>,
    size: Size,
    replies: Vec<u8>,
    /// Tracked references by slot. A null slot is free for reuse.
    tracked: Vec<*mut c_void>,
    /// Free slot indices.
    free: Vec<usize>,
    /// The decoded images of the terminal, by image number. The value
    /// holds the generation of the stored pixels.
    images: HashMap<u32, (u64, Arc<graphics::Image>)>,
    /// The buffer for the pixels of one image.
    pixels: Vec<u8>,
    /// The buffer for the placements of one frame.
    placements: Vec<RawPlacement>,
}

fn check(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::other("Ghostty operation failed"))
    }
}

impl Vt {
    #[cfg(test)]
    pub fn new(size: Size) -> io::Result<Self> {
        Self::with_options(size, &SessionOptions::default())
    }

    pub fn with_options(size: Size, options: &SessionOptions) -> io::Result<Self> {
        let handle = NonNull::new(unsafe {
            rt_new(
                size.cols,
                size.rows,
                graphics::STORAGE_LIMIT,
                graphics::CHUNK_LIMIT,
            )
        })
        .ok_or_else(|| io::Error::other("could not allocate terminal"))?;
        let terminal = Self {
            handle,
            size,
            replies: vec![0; 256 * 1024],
            tracked: Vec::new(),
            free: Vec::new(),
            images: HashMap::new(),
            pixels: Vec::new(),
            placements: Vec::new(),
        };
        // The colours and the scrollback budgets belong to the session.
        // They are set before any terminal output arrives.
        if let Err(error) = terminal.configure(options) {
            unsafe { rt_free(terminal.handle.as_ptr()) };
            return Err(error);
        }
        Ok(terminal)
    }

    /// Applies the session colours and scrollback budgets.
    fn configure(&self, options: &SessionOptions) -> io::Result<()> {
        let palette = options.palette.to_256();
        let mut foreground = [0u8; 3];
        let mut background = [0u8; 3];
        let mut cursor = [0u8; 3];
        foreground.copy_from_slice(&rgb_bytes(options.palette.foreground));
        background.copy_from_slice(&rgb_bytes(options.palette.background));
        cursor.copy_from_slice(&rgb_bytes(options.palette.cursor));
        let flat: Vec<u8> = palette.iter().flatten().copied().collect();
        check(unsafe {
            rt_configure(
                self.handle.as_ptr(),
                foreground.as_ptr(),
                background.as_ptr(),
                cursor.as_ptr(),
                flat.as_ptr(),
                options.scrollback_lines,
                options.scrollback_bytes,
            )
        })
    }

    /// Cursor column and absolute screen row.
    pub fn cursor(&self) -> io::Result<(u16, u32)> {
        let (mut col, mut row) = (0u16, 0u32);
        if !unsafe { rt_cursor(self.handle.as_ptr(), &mut col, &mut row) } {
            return Err(io::Error::other("cursor position unavailable"));
        }
        Ok((col, row))
    }

    /// Track a cell in screen coordinates.
    pub fn track(&mut self, x: u16, y: u32) -> Option<Tracked> {
        let mut reference: *mut c_void = std::ptr::null_mut();
        if !unsafe { rt_track(self.handle.as_ptr(), x, y, &mut reference) } {
            return None;
        }
        // Free slots are reused so the slot index stays valid for every
        // reference the caller still holds.
        match self.free.pop() {
            Some(slot) => {
                self.tracked[slot] = reference;
                Some(slot)
            }
            None => {
                self.tracked.push(reference);
                Some(self.tracked.len() - 1)
            }
        }
    }

    /// Current screen row of a tracked reference. None means the range
    /// expired and its text is gone.
    pub fn tracked_row(&self, tracked: Tracked) -> Option<u32> {
        self.tracked_point(tracked).map(|(_, row)| row)
    }

    /// Current screen position of a tracked reference.
    pub fn tracked_point(&self, tracked: Tracked) -> Option<(u16, u32)> {
        let reference = *self.tracked.get(tracked)?;
        if reference.is_null() {
            return None;
        }
        let (mut x, mut row) = (0u16, 0u32);
        if !unsafe { rt_tracked_point(reference, &mut x, &mut row) } {
            return None;
        }
        Some((x, row))
    }

    /// Forget a tracked reference. The slot is reused later. Forgetting the
    /// same slot twice is safe.
    pub fn forget(&mut self, tracked: Tracked) {
        let Some(slot) = self.tracked.get_mut(tracked) else {
            return;
        };
        if slot.is_null() {
            return;
        }
        unsafe { rt_tracked_free(*slot) };
        *slot = std::ptr::null_mut();
        self.free.push(tracked);
    }

    pub fn resize(&mut self, size: Size) -> io::Result<&[u8]> {
        let mut written = 0;
        check(unsafe {
            rt_resize(
                self.handle.as_ptr(),
                size.cols,
                size.rows,
                size.width,
                size.height,
                self.replies.as_mut_ptr(),
                self.replies.len(),
                &mut written,
            )
        })?;
        self.size = size;
        self.replies
            .get(..written)
            .ok_or_else(|| io::Error::other("terminal reply limit exceeded"))
    }

    pub fn scroll(&mut self, delta: i32) {
        unsafe { rt_scroll(self.handle.as_ptr(), delta) }
    }

    pub fn reveal(&mut self, row: usize) {
        let top = row.saturating_sub(self.size.rows as usize / 2);
        unsafe { rt_scroll_to(self.handle.as_ptr(), top) }
    }

    /// Scroll so that the given absolute row becomes the first visible row.
    /// The terminal clamps the request to the retained history.
    pub fn show_row(&mut self, row: usize) {
        unsafe { rt_scroll_to(self.handle.as_ptr(), row) }
    }

    pub fn position(&self) -> io::Result<(usize, usize)> {
        let (mut total, mut offset) = (0, 0);
        check(unsafe { rt_position(self.handle.as_ptr(), &mut total, &mut offset) })?;
        Ok((total, offset))
    }

    /// Reads physical history rows and their soft-wrap flags.
    ///
    /// The formatter returns one row per newline. It may omit empty rows
    /// at the end of the range, so missing rows are restored as blank
    /// physical rows.
    pub fn history_rows(
        &mut self,
        first: usize,
        last: usize,
        buf: &mut Vec<u8>,
    ) -> io::Result<Vec<HistoryRow>> {
        let text = self
            .history_range(
                0,
                first,
                self.last_column(),
                last,
                false,
                false,
                MAX_HISTORY_TEXT,
                buf,
            )?
            .to_owned();
        let mut rows = text.split('\n');
        let count = last.saturating_sub(first).saturating_add(1);
        let mut wrapped = vec![0u8; count];
        check(unsafe {
            rt_wrap_flags(
                self.handle.as_ptr(),
                first as u32,
                last as u32,
                wrapped.as_mut_ptr(),
            )
        })?;
        Ok((0..count)
            .map(|index| HistoryRow {
                text: rows.next().unwrap_or_default().to_owned(),
                wrapped: wrapped[index] != 0,
            })
            .collect())
    }

    /// Formats the complete scrollback as logical plain-text lines.
    /// Soft wraps are joined and one line ends at each explicit newline.
    pub fn scrollback<'a>(&mut self, buf: &'a mut Vec<u8>) -> io::Result<&'a str> {
        let (total, _) = self.position()?;
        if total == 0 {
            return Ok("");
        }
        self.history_range(
            0,
            0,
            self.last_column(),
            total - 1,
            true,
            true,
            MAX_EXPORT_TEXT,
            buf,
        )
    }

    pub fn last_column(&self) -> u16 {
        self.size.cols - 1
    }

    /// Plain text of a screen rectangle. The start column skips a prompt
    /// or echoed input on the first row.
    pub fn history_from<'a>(
        &mut self,
        first_x: u16,
        first: usize,
        last_x: u16,
        last: usize,
        buf: &'a mut Vec<u8>,
    ) -> io::Result<&'a str> {
        self.history_range(
            first_x,
            first,
            last_x,
            last,
            true,
            false,
            MAX_HISTORY_TEXT,
            buf,
        )
    }

    /// Plain text of a screen rectangle. The trim flag keeps physical rows
    /// for search; unwrap joins soft wraps for export. `limit` bounds the
    /// text allocation; a larger result is an error.
    #[allow(clippy::too_many_arguments)]
    fn history_range<'a>(
        &mut self,
        first_x: u16,
        first: usize,
        last_x: u16,
        last: usize,
        trim: bool,
        unwrap: bool,
        limit: usize,
        buf: &'a mut Vec<u8>,
    ) -> io::Result<&'a str> {
        loop {
            let len = unsafe {
                rt_history_from(
                    self.handle.as_ptr(),
                    first_x,
                    first as u32,
                    last_x,
                    last as u32,
                    buf.as_mut_ptr(),
                    buf.len(),
                    trim,
                    unwrap,
                )
            };
            if len <= buf.len() {
                return str::from_utf8(&buf[..len]).map_err(io::Error::other);
            }
            check(len <= limit)?;
            buf.resize(len, 0);
        }
    }

    pub fn write(&mut self, bytes: &[u8]) -> io::Result<&[u8]> {
        let n = unsafe {
            rt_write(
                self.handle.as_ptr(),
                bytes.as_ptr(),
                bytes.len(),
                self.replies.as_mut_ptr(),
                self.replies.len(),
            )
        };
        self.replies
            .get(..n)
            .ok_or_else(|| io::Error::other("terminal reply limit exceeded"))
    }

    pub fn paste(&mut self, mut bytes: Vec<u8>) -> io::Result<Vec<u8>> {
        let mut out = vec![0; bytes.len() + 12];
        let n = unsafe {
            rt_paste(
                self.handle.as_ptr(),
                bytes.as_mut_ptr(),
                bytes.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        check(n <= out.len())?;
        out.truncate(n);
        Ok(out)
    }

    pub fn key(&mut self, name: &str, text: &str, mods: u8) -> io::Result<Vec<u8>> {
        let base = if name == "space" {
            ' ' as u32
        } else if name.chars().count() == 1 {
            name.chars().next().unwrap_or_default() as u32
        } else {
            0
        };
        // Linux GPUI omits the text of control keystrokes. These three keys
        // are ambiguous in legacy terminals. Let Ghostty encode negotiated
        // keyboard protocols first, then supply the missing legacy byte.
        const CTRL: u8 = 1 << 1;
        let legacy = match (mods, name) {
            (CTRL, "i") => Some(b'\t'),
            (CTRL, "m") => Some(b'\r'),
            (CTRL, "[") => Some(0x1b),
            _ => None,
        };
        let text = if legacy.is_some() {
            ""
        } else if text.is_empty() && mods & CTRL != 0 && name.len() == 1 {
            name
        } else {
            text
        };
        let name = CString::new(name)?;
        let mut out = vec![0; 128 + text.len() * 12];
        let n = unsafe {
            rt_key(
                self.handle.as_ptr(),
                name.as_ptr(),
                text.as_ptr(),
                text.len(),
                mods,
                base,
                out.as_mut_ptr(),
                out.len(),
            )
        };
        check(n <= out.len())?;
        out.truncate(n);
        if out.is_empty() {
            out.extend(legacy);
        }
        Ok(out)
    }

    pub fn focus(&mut self, focused: bool) -> io::Result<Vec<u8>> {
        let mut out = vec![0; 8];
        let n = unsafe { rt_focus(self.handle.as_ptr(), focused, out.as_mut_ptr(), out.len()) };
        check(n <= out.len())?;
        out.truncate(n);
        Ok(out)
    }

    pub fn mouse(&mut self, x: u16, y: u16, button: u8, action: u8) -> io::Result<Vec<u8>> {
        let mut out = vec![0; 128];
        let n = unsafe {
            rt_mouse(
                self.handle.as_ptr(),
                x,
                y,
                button,
                action,
                out.as_mut_ptr(),
                out.len(),
            )
        };
        check(n <= out.len())?;
        out.truncate(n);
        Ok(out)
    }

    /// Read the Kitty graphics of the active screen.
    ///
    /// The terminal owns the images. The pixels are copied into the
    /// snapshot, so the snapshot never borrows a terminal pointer.
    pub fn graphics(&mut self) -> io::Result<graphics::Graphics> {
        if self.placements.len() < graphics::MAX_PLACEMENTS {
            self.placements
                .resize(graphics::MAX_PLACEMENTS, RawPlacement::default());
        }
        // The buffer is moved out of the terminal, so the loop can read
        // the placements while the images are read from the terminal.
        let mut raw = std::mem::take(&mut self.placements);
        let count = unsafe { rt_placements(self.handle.as_ptr(), raw.as_mut_ptr(), raw.len()) };
        let mut images: Vec<Arc<graphics::Image>> = Vec::new();
        let mut placements = Vec::with_capacity(count);
        let mut live: Vec<u32> = Vec::with_capacity(count);
        for placement in &raw[..count] {
            let Some(image) = self.image(placement.image_id)? else {
                continue;
            };
            let index = match images.iter().position(|known| known.id == image.id) {
                Some(index) => index,
                None => {
                    images.push(image.clone());
                    images.len() - 1
                }
            };
            live.push(image.id);
            placements.push(graphics::Placement {
                image_id: image.id,
                image: index,
                placement_id: placement.placement_id,
                z: placement.z,
                source_x: placement.source_x,
                source_y: placement.source_y,
                source_width: placement.source_width,
                source_height: placement.source_height,
                cols: placement.cols,
                rows: placement.rows,
                col: placement.col,
                row: placement.row,
                visible: placement.visible,
            });
        }
        // The images that the screen no longer shows are dropped, so
        // their pixels do not stay in memory.
        self.images.retain(|id, _| live.contains(id));
        self.placements = raw;
        Ok(graphics::Graphics {
            images: images.into(),
            placements: placements.into(),
        })
    }

    /// The pixels of one stored image.
    ///
    /// The pixels are copied once per generation. A later frame reuses
    /// the copy while the generation stays the same.
    fn image(&mut self, id: u32) -> io::Result<Option<Arc<graphics::Image>>> {
        let (mut width, mut height, mut format, mut generation) = (0u32, 0u32, 0u8, 0u64);
        if !unsafe {
            rt_image_info(
                self.handle.as_ptr(),
                id,
                &mut width,
                &mut height,
                &mut format,
                &mut generation,
            )
        } {
            return Ok(None);
        }
        if let Some((known, image)) = self.images.get(&id)
            && *known == generation
        {
            return Ok(Some(image.clone()));
        }
        // The image must fit the limits of the protocol.
        if !graphics::within_limits(width, height) {
            return Ok(None);
        }
        let Some(format) = graphics::Format::from_library(format) else {
            return Ok(None);
        };
        // Copy the pixels of the image.
        let mut len = unsafe {
            rt_image_pixels(
                self.handle.as_ptr(),
                id,
                self.pixels.as_mut_ptr(),
                self.pixels.len(),
            )
        };
        if len == 0 {
            return Ok(None);
        }
        if len > self.pixels.len() {
            self.pixels.resize(len, 0);
            len = unsafe {
                rt_image_pixels(
                    self.handle.as_ptr(),
                    id,
                    self.pixels.as_mut_ptr(),
                    self.pixels.len(),
                )
            };
            if len == 0 || len > self.pixels.len() {
                return Ok(None);
            }
        }
        let Some(pixels) = graphics::to_rgba(format, &self.pixels[..len], width, height) else {
            return Ok(None);
        };
        let image = Arc::new(graphics::Image {
            id,
            generation,
            width,
            height,
            pixels: pixels.into(),
        });
        self.images.insert(id, (generation, image.clone()));
        // The buffer is reused for the next image. A large buffer is
        // released, so a session does not hold the memory of a large
        // image for the rest of its life.
        if self.pixels.capacity() > 8 * 1024 * 1024 {
            self.pixels = Vec::new();
        }
        Ok(Some(image))
    }

    pub fn update(&mut self, snapshot: &mut Snapshot) -> io::Result<()> {
        let vt = self.handle.as_ptr();
        let mut frame = Frame::default();
        check(unsafe { rt_update(vt, &mut frame) })?;
        snapshot.title = unsafe { frame.title.copy() }
            .chars()
            .filter(|c| !c.is_control())
            .take(256)
            .collect();
        snapshot.mouse_tracking = frame.mouse;
        snapshot.alternate = frame.alternate;
        snapshot.scroll_offset = self.position()?.1;
        snapshot.cursor_style = frame.style;
        snapshot.theme_foreground = frame.foreground;
        snapshot.theme_background = frame.background;
        snapshot.theme_cursor = frame.cursor;
        snapshot.cursor = frame
            .visible
            .then_some((frame.x as usize, frame.y as usize));
        snapshot
            .lines
            .resize_with(self.size.rows as usize, Default::default);
        for line in &mut snapshot.lines {
            let mut dirty = false;
            check(unsafe { rt_row(vt, &mut dirty) })?;
            if !dirty && !frame.full && line.len() == self.size.cols as usize {
                continue;
            }
            let mut cells = Vec::with_capacity(self.size.cols as usize);
            // The destination of the previous cell. A run of cells shares
            // one value, so the grid can compare the runs by pointer.
            let mut link_text = String::new();
            let mut link: Option<Arc<str>> = None;
            for _ in 0..self.size.cols {
                let mut cell = RawCell::default();
                check(unsafe { rt_cell(vt, &mut cell) })?;
                let uri = unsafe { cell.link.copy() };
                if uri != link_text {
                    link_text = uri;
                    link = crate::links::destination(&link_text).map(Arc::<str>::from);
                }
                cells.push(Cell {
                    text: unsafe { cell.text.copy() },
                    fg: cell.fg,
                    bg: cell.bg,
                    bold: cell.bold,
                    italic: cell.italic,
                    underline: cell.underline,
                    strike: cell.strike,
                    link: link.clone(),
                });
            }
            detect_links(&mut cells);
            *line = Arc::new(cells);
        }
        snapshot.graphics = self.graphics()?;
        Ok(())
    }
}

/// Assigns the detected text links to the cells of one row.
///
/// A cell with an OSC 8 destination keeps that destination. The text of
/// one row is scanned once, and only the rows with a link pay for the
/// column map.
fn detect_links(cells: &mut [Cell]) {
    let text: String = cells.iter().map(|cell| cell.text.as_str()).collect();
    let detected = crate::links::detect(&text);
    if detected.is_empty() {
        return;
    }
    // The column of every character of the row. The detected links use
    // byte offsets, so the offsets are counted in characters first.
    let mut columns = Vec::with_capacity(text.chars().count());
    for (index, cell) in cells.iter().enumerate() {
        for _ in 0..cell.text.chars().count() {
            columns.push(index);
        }
    }
    for link in detected {
        let Some(start) = char_index(&text, link.start) else {
            continue;
        };
        let Some(end) = char_index(&text, link.end) else {
            continue;
        };
        // The end offset is exclusive, so the last character of the link
        // is the one before it.
        let Some(&first) = columns.get(start) else {
            continue;
        };
        let Some(&last) = columns.get(end.saturating_sub(1)) else {
            continue;
        };
        if last < first {
            continue;
        }
        let shared: Arc<str> = Arc::from(link.uri.as_str());
        for cell in &mut cells[first..=last] {
            if cell.link.is_none() {
                cell.link = Some(shared.clone());
            }
        }
    }
}

/// Returns the index of the character at a byte offset.
///
/// The offset must sit on a character boundary. None means that the
/// offset is not a boundary of the text.
fn char_index(text: &str, byte: usize) -> Option<usize> {
    text.get(..byte).map(|prefix| prefix.chars().count())
}

/// The decoded pixels of the last PNG image.
///
/// The terminal asks the decoder for the pixels of an image. The
/// decoder keeps them in a thread-local buffer until the caller asks
/// for the release, so the pixels are decoded once and copied once.
#[derive(Default)]
struct Decoded {
    /// The decoded pixels.
    pixels: Vec<u8>,
}

thread_local! {
    static DECODED: RefCell<Decoded> = RefCell::new(Decoded::default());
}

/// Decode a PNG image into red, green, blue and alpha pixels.
///
/// The terminal calls this function when a program sends a PNG image
/// with the Kitty graphics protocol. The function stores the pixels in
/// a thread-local buffer and writes the address and the length of the
/// buffer to `out` and `out_len`. The width and the height of the
/// image are written to `dims`.
///
/// A false return means that the image is invalid or larger than the
/// limits of the protocol.
///
/// # Safety
///
/// The caller must pass the address and the length of the encoded
/// image. The address must stay valid for the call. The caller must
/// call `rt_png_release` after it copied the pixels.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_png_decode(
    data: *const u8,
    len: usize,
    out: *mut *const u8,
    out_len: *mut usize,
    dims: *mut u32,
) -> bool {
    if data.is_null() || len == 0 || out.is_null() || out_len.is_null() || dims.is_null() {
        return false;
    }
    // SAFETY: The terminal passes the address and the length of the
    // encoded image. The bytes are read once and copied.
    let bytes = unsafe { slice::from_raw_parts(data, len) };
    let Some((width, height, pixels)) = decode_png(bytes) else {
        return false;
    };
    DECODED.with(|cell| {
        let mut cached = cell.borrow_mut();
        cached.pixels = pixels;
        // SAFETY: The caller passes pointers to the output values.
        unsafe {
            *out = cached.pixels.as_ptr();
            *out_len = cached.pixels.len();
            *dims.add(0) = width;
            *dims.add(1) = height;
        }
    });
    true
}

/// Release the pixels of the last decoded PNG image.
///
/// The caller must call this function after it copied the pixels of a
/// decoded image, so the buffer does not stay in memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_png_release() {
    DECODED.with(|cell| {
        let mut cached = cell.borrow_mut();
        cached.pixels = Vec::new();
    });
}

/// Decode a PNG image into red, green, blue and alpha pixels.
///
/// The image must fit the limits of the protocol.
fn decode_png(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    // The limits of the protocol bound the size of the decoded image.
    // The allocation limit leaves room for the decoder itself.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(graphics::MAX_DIMENSION);
    limits.max_image_height = Some(graphics::MAX_DIMENSION);
    limits.max_alloc = Some(graphics::MAX_BYTES as u64 * 2);
    let mut reader =
        image::ImageReader::with_format(io::Cursor::new(bytes), image::ImageFormat::Png);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let width = decoded.width();
    let height = decoded.height();
    if !graphics::within_limits(width, height) {
        return None;
    }
    let pixels = decoded.to_rgba8().into_raw();
    Some((width, height, pixels))
}

impl Drop for Vt {
    fn drop(&mut self) {
        // Tracked references stay valid until they are freed. They are
        // released before the terminal they point into.
        for reference in self.tracked.drain(..) {
            if !reference.is_null() {
                unsafe { rt_tracked_free(reference) };
            }
        }
        // NonNull has a single owner and is released after the last callback.
        unsafe { rt_free(self.handle.as_ptr()) }
    }
}
