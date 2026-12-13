//! This adapter never crosses the worker thread boundary. Each C call
//! borrows its arguments synchronously. No Ghostty pointer enters a snapshot.
use super::{Cell, Size, Snapshot};
use std::{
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
    visible: bool,
    mouse: bool,
    full: bool,
    alternate: bool,
}

#[derive(Default)]
#[repr(C)]
struct RawCell {
    text: Bytes,
    fg: u32,
    bg: u32,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

unsafe extern "C" {
    fn rt_new(cols: u16, rows: u16) -> Handle;
    fn rt_free(vt: Handle);
    fn rt_resize(vt: Handle, cols: u16, rows: u16, width: u16, height: u16) -> bool;
    fn rt_scroll(vt: Handle, delta: i32);
    fn rt_scroll_to(vt: Handle, row: usize);
    fn rt_position(vt: Handle, total: *mut usize, offset: *mut usize) -> bool;
    fn rt_history(vt: Handle, first: u32, last: u32, buf: *mut u8, cap: usize) -> usize;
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
}

pub(super) struct Vt {
    handle: NonNull<c_void>,
    size: Size,
    replies: Vec<u8>,
}

fn check(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::other("Ghostty operation failed"))
    }
}

impl Vt {
    pub fn new(size: Size) -> io::Result<Self> {
        let handle = NonNull::new(unsafe { rt_new(size.cols, size.rows) })
            .ok_or_else(|| io::Error::other("could not allocate terminal"))?;
        Ok(Self {
            handle,
            size,
            replies: vec![0; 256 * 1024],
        })
    }

    pub fn resize(&mut self, size: Size) -> io::Result<()> {
        check(unsafe {
            rt_resize(
                self.handle.as_ptr(),
                size.cols,
                size.rows,
                size.width,
                size.height,
            )
        })?;
        self.size = size;
        Ok(())
    }

    pub fn scroll(&mut self, delta: i32) {
        unsafe { rt_scroll(self.handle.as_ptr(), delta) }
    }

    pub fn reveal(&mut self, row: usize) {
        let top = row.saturating_sub(self.size.rows as usize / 2);
        unsafe { rt_scroll_to(self.handle.as_ptr(), top) }
    }

    pub fn position(&self) -> io::Result<(usize, usize)> {
        let (mut total, mut offset) = (0, 0);
        check(unsafe { rt_position(self.handle.as_ptr(), &mut total, &mut offset) })?;
        Ok((total, offset))
    }

    pub fn history<'a>(
        &mut self,
        first: usize,
        last: usize,
        buf: &'a mut Vec<u8>,
    ) -> io::Result<&'a str> {
        loop {
            let len = unsafe {
                rt_history(
                    self.handle.as_ptr(),
                    first as u32,
                    last as u32,
                    buf.as_mut_ptr(),
                    buf.len(),
                )
            };
            if len <= buf.len() {
                return str::from_utf8(&buf[..len]).map_err(io::Error::other);
            }
            check(len <= 8 * 1024 * 1024)?;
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
        snapshot.cursor_style = frame.style;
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
            for _ in 0..self.size.cols {
                let mut cell = RawCell::default();
                check(unsafe { rt_cell(vt, &mut cell) })?;
                cells.push(Cell {
                    text: unsafe { cell.text.copy() },
                    fg: cell.fg,
                    bg: cell.bg,
                    bold: cell.bold,
                    italic: cell.italic,
                    underline: cell.underline,
                    strike: cell.strike,
                });
            }
            *line = Arc::new(cells);
        }
        Ok(())
    }
}

impl Drop for Vt {
    fn drop(&mut self) {
        // NonNull has a single owner and is released after the last callback.
        unsafe { rt_free(self.handle.as_ptr()) }
    }
}
