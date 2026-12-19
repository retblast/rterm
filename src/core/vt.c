// Only this adapter depends on the public Ghostty C ABI. One PTY worker
// exclusively owns each instance. Ghostty uses its default allocator.
#include <ghostty/vt.h>
#include <stdlib.h>
#include <string.h>

// The Rust side decodes a PNG image into red, green, blue and alpha
// pixels. The decoder keeps the pixels in a thread-local buffer. The
// caller copies the pixels and then releases the buffer.
bool rt_png_decode(
		const uint8_t *data,
		size_t len,
		const uint8_t **out,
		size_t *out_len,
		uint32_t *dims);
void rt_png_release(void);

typedef struct {
	GhosttyTerminal term;
	GhosttyRenderState render;
	GhosttyRenderStateRowIterator rows;
	GhosttyRenderStateRowCells cells;
	GhosttyKeyEncoder keys;
	GhosttyKeyEvent key;
	GhosttyMouseEncoder mouse;
	GhosttyMouseEvent event;
	GhosttySizeReportSize size;
	GhosttyBuffer text;
	GhosttyBuffer link;
	GhosttyBuffer replies;
	GhosttyColorRgb foreground;
	GhosttyColorRgb background;
	GhosttyColorRgb cursor;
	// The viewport row and column of the cell that is read next.
	uint16_t cell_row;
	uint16_t cell_col;
	// The number of rows read in the current frame.
	uint16_t row_count;
	// True when the current row holds at least one hyperlink.
	bool row_links;
	bool overflow;
} Vt;

// Never block, re-enter Ghostty or retain callback data. Rust provides a
// temporary buffer for each write and resize. Overflow ends the session
// explicitly. Calls without a buffer discard any reply.
static void reply(GhosttyTerminal term, void *data, const uint8_t *bytes, size_t len) {
	(void)term;
	Vt *vt = data;
	if (!vt->replies.ptr) return;
	if (len > vt->replies.cap - vt->replies.len) {
		vt->overflow = true;
		return;
	}
	memcpy(vt->replies.ptr + vt->replies.len, bytes, len);
	vt->replies.len += len;
}

static bool report_size(GhosttyTerminal term, void *data, GhosttySizeReportSize *out) {
	(void)term;
	*out = ((Vt *)data)->size;
	return true;
}

static bool attributes(GhosttyTerminal term, void *data, GhosttyDeviceAttributes *out) {
	(void)term;
	(void)data;
	*out = (GhosttyDeviceAttributes){
		.primary = {.conformance_level = 62, .features = {22}, .num_features = 1},
		.secondary = {.device_type = 1},
	};
	return true;
}

// Decode a PNG image for the Kitty graphics protocol.
//
// The library owns the returned buffer, so the pixels are copied into a
// buffer of the library. A failed decode refuses the image.
static bool rt_decode_png(
		void *userdata,
		const GhosttyAllocator *allocator,
		const uint8_t *data,
		size_t len,
		GhosttySysImage *out) {
	(void)userdata;
	const uint8_t *pixels = NULL;
	size_t size = 0;
	uint32_t dims[2] = {0, 0};
	if (!rt_png_decode(data, len, &pixels, &size, dims)) return false;
	if (!pixels || !size || !dims[0] || !dims[1]) {
		rt_png_release();
		return false;
	}
	uint8_t *buffer = ghostty_alloc(allocator, size);
	if (!buffer) {
		rt_png_release();
		return false;
	}
	memcpy(buffer, pixels, size);
	rt_png_release();
	out->width = dims[0];
	out->height = dims[1];
	out->data = buffer;
	out->data_len = size;
	return true;
}

void rt_free(Vt *vt) {
	if (vt->event) ghostty_mouse_event_free(vt->event);
	if (vt->mouse) ghostty_mouse_encoder_free(vt->mouse);
	if (vt->key) ghostty_key_event_free(vt->key);
	if (vt->keys) ghostty_key_encoder_free(vt->keys);
	if (vt->cells) ghostty_render_state_row_cells_free(vt->cells);
	if (vt->rows) ghostty_render_state_row_iterator_free(vt->rows);
	if (vt->render) ghostty_render_state_free(vt->render);
	if (vt->term) ghostty_terminal_free(vt->term);
	free(vt->text.ptr);
	free(vt->link.ptr);
	free(vt);
}

static bool resize_terminal(
		Vt *vt, uint16_t cols, uint16_t rows, uint16_t width, uint16_t height) {
	vt->size = (GhosttySizeReportSize){
		.columns = cols, .rows = rows, .cell_width = width, .cell_height = height,
	};
	GhosttyMouseEncoderSize size = {
		.size = sizeof(size),
		.screen_width = (uint32_t)cols * width,
		.screen_height = (uint32_t)rows * height,
		.cell_width = width, .cell_height = height,
	};
	ghostty_mouse_encoder_setopt(vt->mouse, GHOSTTY_MOUSE_ENCODER_OPT_SIZE, &size);
	return ghostty_terminal_resize(vt->term, cols, rows, width, height) == GHOSTTY_SUCCESS;
}

// Resize the terminal and copy replies (the mode 2048 in-band size report)
// into the Rust buffer. Written receives the reply length, or SIZE_MAX
// when the replies do not fit.
bool rt_resize(Vt *vt, uint16_t cols, uint16_t rows, uint16_t width, uint16_t height,
		uint8_t *out, size_t cap, size_t *written) {
	*written = 0;
	vt->overflow = false;
	vt->replies = (GhosttyBuffer){.ptr = out, .cap = cap};
	bool ok = resize_terminal(vt, cols, rows, width, height);
	size_t len = vt->replies.len;
	bool overflow = vt->overflow;
	vt->replies = (GhosttyBuffer){0};
	vt->overflow = false;
	if (!ok) return false;
	*written = overflow ? SIZE_MAX : len;
	return true;
}

Vt *rt_new(uint16_t cols, uint16_t rows, uint64_t storage_limit, size_t chunk_limit) {
	Vt *vt = calloc(1, sizeof(*vt));
	if (!vt) return NULL;
	// The limits of the Kitty graphics protocol and the transfer media.
	// Only the direct medium is allowed. The file, temporary file and
	// shared memory media read the host file system.
	bool disabled = false;
	vt->text.ptr = malloc(32);
	vt->text.cap = 32;
	vt->link.ptr = malloc(32);
	vt->link.cap = 32;
	if (!vt->text.ptr ||
	    !vt->link.ptr ||
	    ghostty_terminal_new(NULL, &vt->term, cols, rows) ||
	    ghostty_render_state_new(NULL, &vt->render) ||
	    ghostty_render_state_row_iterator_new(NULL, &vt->rows) ||
	    ghostty_render_state_row_cells_new(NULL, &vt->cells) ||
	    ghostty_key_encoder_new(NULL, &vt->keys) ||
	    ghostty_key_event_new(NULL, &vt->key) ||
	    ghostty_mouse_encoder_new(NULL, &vt->mouse) ||
	    ghostty_mouse_event_new(NULL, &vt->event) ||
	    ghostty_terminal_set(vt->term, GHOSTTY_TERMINAL_OPT_USERDATA, vt) ||
	    ghostty_terminal_set(vt->term, GHOSTTY_TERMINAL_OPT_WRITE_PTY, reply) ||
	    ghostty_terminal_set(vt->term, GHOSTTY_TERMINAL_OPT_SIZE, report_size) ||
	    ghostty_terminal_set(vt->term, GHOSTTY_TERMINAL_OPT_DEVICE_ATTRIBUTES, attributes) ||
	    ghostty_terminal_set(
		    vt->term, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT, &storage_limit) ||
	    ghostty_terminal_set(
		    vt->term, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_MEDIUM_FILE, &disabled) ||
	    ghostty_terminal_set(
		    vt->term, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_MEDIUM_SHARED_MEM, &disabled) ||
	    ghostty_terminal_set(
		    vt->term, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_MEDIUM_TEMP_FILE, NULL) ||
	    ghostty_terminal_set(
		    vt->term, GHOSTTY_TERMINAL_OPT_APC_MAX_BYTES_KITTY, &chunk_limit) ||
	    !resize_terminal(vt, cols, rows, 1, 1)) {
		rt_free(vt);
		return NULL;
	}
	// The PNG decoder is a process-global setting. Every session sets
	// the same function, so the value never changes. The value is the
	// address of the decoder function.
	ghostty_sys_set(GHOSTTY_SYS_OPT_DECODE_PNG, (const void *)rt_decode_png);
	return vt;
}

bool rt_configure(
		Vt *vt,
		const uint8_t *foreground,
		const uint8_t *background,
		const uint8_t *cursor,
		const uint8_t *palette,
		size_t lines,
		size_t bytes) {
	GhosttyColorRgb fg = {foreground[0], foreground[1], foreground[2]};
	GhosttyColorRgb bg = {background[0], background[1], background[2]};
	GhosttyColorRgb cr = {cursor[0], cursor[1], cursor[2]};
	GhosttyColorRgb colors[256];
	for (size_t i = 0; i < 256; i++) {
		colors[i] = (GhosttyColorRgb){palette[i * 3], palette[i * 3 + 1], palette[i * 3 + 2]};
	}
	if (ghostty_terminal_set(vt->term, GHOSTTY_TERMINAL_OPT_COLOR_FOREGROUND, &fg)) return false;
	if (ghostty_terminal_set(vt->term, GHOSTTY_TERMINAL_OPT_COLOR_BACKGROUND, &bg)) return false;
	if (ghostty_terminal_set(vt->term, GHOSTTY_TERMINAL_OPT_COLOR_CURSOR, &cr)) return false;
	if (ghostty_terminal_set(vt->term, GHOSTTY_TERMINAL_OPT_COLOR_PALETTE, colors)) return false;
	if (ghostty_terminal_set(vt->term, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_LINES, &lines)) return false;
	if (ghostty_terminal_set(vt->term, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, &bytes)) return false;
	return true;
}

size_t rt_write(Vt *vt, const uint8_t *bytes, size_t len, uint8_t *out, size_t cap) {
	vt->overflow = false;
	vt->replies = (GhosttyBuffer){.ptr = out, .cap = cap};
	ghostty_terminal_vt_write(vt->term, bytes, len);
	size_t written = vt->replies.len;
	bool overflow = vt->overflow;
	vt->replies = (GhosttyBuffer){0};
	vt->overflow = false;
	return overflow ? SIZE_MAX : written;
}

void rt_scroll(Vt *vt, int32_t delta) {
	ghostty_terminal_scroll_viewport(vt->term, (GhosttyTerminalScrollViewport){
		.tag = delta ? GHOSTTY_SCROLL_VIEWPORT_DELTA : GHOSTTY_SCROLL_VIEWPORT_BOTTOM,
		.value.delta = delta,
	});
}

static uint32_t rgb(GhosttyColorRgb color) {
	return (color.r << 16) | (color.g << 8) | color.b;
}

typedef struct {
	GhosttyString title;
	uint16_t x, y;
	uint8_t style;
	uint32_t foreground, background, cursor;
	bool visible, mouse, full, alternate;
} Frame;

#define CHECK(call) do { if ((call) != GHOSTTY_SUCCESS) return false; } while (0)
#define GET(key, out) CHECK(ghostty_render_state_get(vt->render, GHOSTTY_RENDER_STATE_DATA_##key, out))

bool rt_update(Vt *vt, Frame *frame) {
	CHECK(ghostty_render_state_update(vt->render, vt->term));
	// The render state carries the session theme. Cells without an
	// explicit colour use these values.
	GET(COLOR_FOREGROUND, &vt->foreground);
	GET(COLOR_BACKGROUND, &vt->background);
	GET(COLOR_CURSOR, &vt->cursor);
	frame->foreground = rgb(vt->foreground);
	frame->background = rgb(vt->background);
	frame->cursor = rgb(vt->cursor);
	CHECK(ghostty_terminal_get(vt->term, GHOSTTY_TERMINAL_DATA_TITLE, &frame->title));
	CHECK(ghostty_terminal_get(vt->term, GHOSTTY_TERMINAL_DATA_MOUSE_TRACKING, &frame->mouse));
	GhosttyTerminalScreen screen;
	CHECK(ghostty_terminal_get(vt->term, GHOSTTY_TERMINAL_DATA_ACTIVE_SCREEN, &screen));
	frame->alternate = screen == GHOSTTY_TERMINAL_SCREEN_ALTERNATE;
	GhosttyRenderStateDirty dirty;
	GhosttyRenderStateCursorVisualStyle style;
	bool in_view;
	GET(CURSOR_VISUAL_STYLE, &style);
	frame->style = style;
	GET(CURSOR_VISIBLE, &frame->visible);
	GET(CURSOR_VIEWPORT_HAS_VALUE, &in_view);
	frame->visible &= in_view;
	if (frame->visible) {
		GET(CURSOR_VIEWPORT_X, &frame->x);
		GET(CURSOR_VIEWPORT_Y, &frame->y);
	}
	GET(DIRTY, &dirty);
	frame->full = dirty == GHOSTTY_RENDER_STATE_DIRTY_FULL;
	GET(ROW_ITERATOR, &vt->rows);
	// The rows of this frame start at the first viewport row again.
	vt->row_count = 0;
	CHECK(ghostty_render_state_set(vt->render, GHOSTTY_RENDER_STATE_OPTION_DIRTY,
		&(GhosttyRenderStateDirty){GHOSTTY_RENDER_STATE_DIRTY_FALSE}));
	return true;
}

bool rt_row(Vt *vt, bool *dirty) {
	if (!ghostty_render_state_row_iterator_next(vt->rows)) return false;
	CHECK(ghostty_render_state_row_get(vt->rows, GHOSTTY_RENDER_STATE_ROW_DATA_DIRTY, dirty));
	CHECK(ghostty_render_state_row_get(vt->rows, GHOSTTY_RENDER_STATE_ROW_DATA_CELLS, &vt->cells));
	// The cells of this row follow this call. A row without a hyperlink
	// never needs a cell lookup. When the row does not report its state,
	// every cell is checked.
	vt->cell_col = 0;
	vt->cell_row = vt->row_count;
	vt->row_count++;
	vt->row_links = true;
	GhosttyRow raw;
	if (ghostty_render_state_row_get(vt->rows, GHOSTTY_RENDER_STATE_ROW_DATA_RAW, &raw) == GHOSTTY_SUCCESS) {
		bool has_links = false;
		if (ghostty_row_get(raw, GHOSTTY_ROW_DATA_HYPERLINK, &has_links) == GHOSTTY_SUCCESS) {
			vt->row_links = has_links;
		}
	}
	CHECK(ghostty_render_state_row_set(vt->rows, GHOSTTY_RENDER_STATE_ROW_OPTION_DIRTY, &(bool){false}));
	return true;
}

typedef struct {
	GhosttyString text;
	GhosttyString link;
	uint32_t fg, bg;
	bool bold, italic, underline, strike;
} Cell;

#define CELL(key, out) ghostty_render_state_row_cells_get(vt->cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_##key, out)

// Returned text is borrowed until the next cell. Empty strings mark the
// second column of wide characters. Blank cells contain a space.
bool rt_cell(Vt *vt, Cell *out) {
	if (!ghostty_render_state_row_cells_next(vt->cells)) return false;
	GhosttyStyle style = GHOSTTY_INIT_SIZED(GhosttyStyle);
	CHECK(CELL(STYLE, &style));
	GhosttyColorRgb fg, bg;
	// A cell without an explicit colour uses the session theme.
	if (CELL(FG_COLOR, &fg)) fg = vt->foreground;
	if (CELL(BG_COLOR, &bg)) bg = vt->background;
	out->fg = rgb(style.inverse ? bg : fg);
	out->bg = rgb(style.inverse ? fg : bg);
	out->bold = style.bold;
	out->italic = style.italic;
	out->underline = style.underline != 0;
	out->strike = style.strikethrough;
	if (style.faint)
		out->fg = (out->fg & out->bg) + (((out->fg ^ out->bg) & 0xfefefe) >> 1);
	GhosttyResult result = CELL(GRAPHEMES_UTF8, &vt->text);
	if (result == GHOSTTY_OUT_OF_SPACE) {
		uint8_t *ptr = realloc(vt->text.ptr, vt->text.len);
		if (!ptr) return false;
		vt->text.ptr = ptr;
		vt->text.cap = vt->text.len;
		result = CELL(GRAPHEMES_UTF8, &vt->text);
	}
	CHECK(result);
	out->text = (GhosttyString){vt->text.ptr, vt->text.len};
	if (!out->text.len || style.invisible) {
		GhosttyCell raw;
		GhosttyCellWide wide;
		CHECK(CELL(RAW, &raw));
		CHECK(ghostty_cell_get(raw, GHOSTTY_CELL_DATA_WIDE, &wide));
		out->text = (GhosttyString){(const uint8_t *)" ", wide != GHOSTTY_CELL_WIDE_SPACER_TAIL};
	}
	// The destination of an OSC 8 link. A cell without a hyperlink has
	// an empty destination.
	out->link = (GhosttyString){0};
	if (vt->row_links) {
		GhosttyPoint point = {
			.tag = GHOSTTY_POINT_TAG_VIEWPORT,
			.value.coordinate = {vt->cell_col, vt->cell_row},
		};
		GhosttyGridRef ref = GHOSTTY_INIT_SIZED(GhosttyGridRef);
		if (ghostty_terminal_grid_ref(vt->term, point, &ref) == GHOSTTY_SUCCESS) {
			size_t len = 0;
			GhosttyResult link = ghostty_grid_ref_hyperlink_uri(&ref, vt->link.ptr, vt->link.cap, &len);
			if (link == GHOSTTY_OUT_OF_SPACE) {
				uint8_t *ptr = realloc(vt->link.ptr, len);
				if (ptr) {
					vt->link.ptr = ptr;
					vt->link.cap = len;
					link = ghostty_grid_ref_hyperlink_uri(&ref, vt->link.ptr, vt->link.cap, &len);
				}
			}
			if (link == GHOSTTY_SUCCESS) {
				out->link = (GhosttyString){vt->link.ptr, len};
			}
		}
	}
	vt->cell_col++;
	return true;
}

size_t rt_paste(Vt *vt, char *data, size_t len, char *out, size_t cap) {
	GhosttyTerminalModeConfig mode = {.mode = GHOSTTY_MODE_BRACKETED_PASTE};
	size_t written;
	if (ghostty_terminal_get(vt->term, GHOSTTY_TERMINAL_DATA_MODE, &mode) ||
	    ghostty_paste_encode(data, len, mode.value, out, cap, &written))
		return SIZE_MAX;
	return written;
}

static GhosttyKey key_code(const char *name) {
	if (*name && !name[1]) {
		if (*name >= 'a' && *name <= 'z') return GHOSTTY_KEY_A + (*name - 'a');
		if (*name >= '0' && *name <= '9') return GHOSTTY_KEY_DIGIT_0 + (*name - '0');
	}
	if (*name == 'f') {
		char *end;
		long n = strtol(name + 1, &end, 10);
		if (!*end && n >= 1 && n <= 25) return GHOSTTY_KEY_F1 + (n - 1);
	}
	static const struct { const char *name; GhosttyKey code; } table[] = {
		{"up", GHOSTTY_KEY_ARROW_UP}, {"down", GHOSTTY_KEY_ARROW_DOWN},
		{"left", GHOSTTY_KEY_ARROW_LEFT}, {"right", GHOSTTY_KEY_ARROW_RIGHT},
		{"home", GHOSTTY_KEY_HOME}, {"end", GHOSTTY_KEY_END},
		{"insert", GHOSTTY_KEY_INSERT}, {"delete", GHOSTTY_KEY_DELETE},
		{"pageup", GHOSTTY_KEY_PAGE_UP}, {"pagedown", GHOSTTY_KEY_PAGE_DOWN},
		{"enter", GHOSTTY_KEY_ENTER}, {"backspace", GHOSTTY_KEY_BACKSPACE},
		{"escape", GHOSTTY_KEY_ESCAPE}, {"tab", GHOSTTY_KEY_TAB},
		{"space", GHOSTTY_KEY_SPACE}, {" ", GHOSTTY_KEY_SPACE},
		{"[", GHOSTTY_KEY_BRACKET_LEFT}, {"]", GHOSTTY_KEY_BRACKET_RIGHT},
		{"-", GHOSTTY_KEY_MINUS}, {"=", GHOSTTY_KEY_EQUAL},
		{"\\", GHOSTTY_KEY_BACKSLASH}, {"/", GHOSTTY_KEY_SLASH},
		{",", GHOSTTY_KEY_COMMA}, {".", GHOSTTY_KEY_PERIOD},
		{";", GHOSTTY_KEY_SEMICOLON}, {"'", GHOSTTY_KEY_QUOTE},
		{"`", GHOSTTY_KEY_BACKQUOTE},
	};
	for (size_t i = 0; i < sizeof(table)/sizeof(table[0]); i++)
		if (!strcmp(name, table[i].name)) return table[i].code;
	return GHOSTTY_KEY_UNIDENTIFIED;
}

size_t rt_key(Vt *vt, const char *name, const char *text, size_t len, uint8_t mods,
              uint32_t base, char *out, size_t cap) {
	ghostty_key_encoder_setopt_from_terminal(vt->keys, vt->term);
	ghostty_key_event_set_action(vt->key, GHOSTTY_KEY_ACTION_PRESS);
	ghostty_key_event_set_key(vt->key, key_code(name));
	ghostty_key_event_set_mods(vt->key, mods);
	ghostty_key_event_set_consumed_mods(vt->key, len ? mods & GHOSTTY_MODS_SHIFT : 0);
	ghostty_key_event_set_unshifted_codepoint(vt->key, base);
	ghostty_key_event_set_utf8(vt->key, text, len);
	size_t written;
	GhosttyResult result = ghostty_key_encoder_encode(vt->keys, vt->key, out, cap, &written);
	ghostty_key_event_set_utf8(vt->key, NULL, 0);
	return result ? SIZE_MAX : written;
}

size_t rt_mouse(Vt *vt, uint16_t x, uint16_t y, uint8_t button, uint8_t action,
                char *out, size_t cap) {
	if (button > 5 || action > 2) return 0;
	ghostty_mouse_encoder_setopt_from_terminal(vt->mouse, vt->term);
	ghostty_mouse_encoder_setopt(vt->mouse, GHOSTTY_MOUSE_ENCODER_OPT_ANY_BUTTON_PRESSED,
		&(bool){button && action != GHOSTTY_MOUSE_ACTION_RELEASE});
	ghostty_mouse_encoder_setopt(vt->mouse, GHOSTTY_MOUSE_ENCODER_OPT_TRACK_LAST_CELL, &(bool){true});
	ghostty_mouse_event_set_action(vt->event, action);
	if (button) ghostty_mouse_event_set_button(vt->event, button);
	else ghostty_mouse_event_clear_button(vt->event);
	ghostty_mouse_event_set_position(vt->event, (GhosttyMousePosition){
		.x = (x + 0.5f) * vt->size.cell_width,
		.y = (y + 0.5f) * vt->size.cell_height,
	});
	size_t written;
	if (ghostty_mouse_encoder_encode(vt->mouse, vt->event, out, cap, &written))
		return SIZE_MAX;
	return written;
}

// Plain text of a screen rectangle. The start column lets a caller skip a
// prompt or echoed input that shares the first row. Search uses column 0
// and keeps trailing cells, because a soft wrap continues them. The trim
// flag keeps physical rows; unwrap joins soft wraps for export. The two
// selection references and formatter borrow the terminal only for the
// duration of this call.
size_t rt_history_from(Vt *vt, uint16_t first_x, uint32_t first, uint16_t last_x, uint32_t last,
                       uint8_t *buf, size_t cap, bool trim, bool unwrap) {
	GhosttySelection sel = GHOSTTY_INIT_SIZED(GhosttySelection);
	sel.start.size = sel.end.size = sizeof(GhosttyGridRef);
	GhosttyPoint start = {.tag = GHOSTTY_POINT_TAG_SCREEN, .value.coordinate = {first_x, first}};
	GhosttyPoint end = {.tag = GHOSTTY_POINT_TAG_SCREEN, .value.coordinate = {last_x, last}};
	if (ghostty_terminal_grid_ref(vt->term, start, &sel.start) ||
	    ghostty_terminal_grid_ref(vt->term, end, &sel.end)) return SIZE_MAX;
	GhosttyFormatterTerminalOptions options = GHOSTTY_INIT_SIZED(GhosttyFormatterTerminalOptions);
	options.emit = GHOSTTY_FORMATTER_FORMAT_PLAIN;
	options.trim = trim;
	options.unwrap = unwrap;
	options.selection = &sel;
	GhosttyFormatter fmt;
	if (ghostty_formatter_terminal_new(NULL, &fmt, vt->term, options)) return SIZE_MAX;
	size_t len;
	GhosttyResult result = ghostty_formatter_format_buf(fmt, buf, cap, &len);
	ghostty_formatter_free(fmt);
	return result == GHOSTTY_SUCCESS || result == GHOSTTY_OUT_OF_SPACE ? len : SIZE_MAX;
}

bool rt_position(Vt *vt, size_t *total, size_t *offset) {
	GhosttyTerminalScrollbar bar;
	CHECK(ghostty_terminal_get(vt->term, GHOSTTY_TERMINAL_DATA_SCROLLBAR, &bar));
	*total = bar.total;
	*offset = bar.offset;
	return true;
}

// Mark the physical rows that continue into the next row. The search uses
// these flags to join soft-wrapped rows without losing their cell mapping.
bool rt_wrap_flags(Vt *vt, uint32_t first, uint32_t last, uint8_t *out) {
	for (uint32_t y = first; y <= last; y++) {
		GhosttyPoint point = {.tag = GHOSTTY_POINT_TAG_SCREEN, .value.coordinate = {0, y}};
		GhosttyGridRef ref;
		if (ghostty_terminal_grid_ref(vt->term, point, &ref) != GHOSTTY_SUCCESS) {
			out[y - first] = 0;
			continue;
		}
		GhosttyRow row;
		if (ghostty_grid_ref_row(&ref, &row) != GHOSTTY_SUCCESS) {
			out[y - first] = 0;
			continue;
		}
		bool wrapped = false;
		if (ghostty_row_get(row, GHOSTTY_ROW_DATA_WRAP, &wrapped) != GHOSTTY_SUCCESS)
			wrapped = false;
		out[y - first] = wrapped;
	}
	return true;
}

void rt_scroll_to(Vt *vt, size_t row) {
	ghostty_terminal_scroll_viewport(vt->term, (GhosttyTerminalScrollViewport){
		.tag = GHOSTTY_SCROLL_VIEWPORT_ROW, .value.row = row,
	});
}

// Cursor position in absolute screen coordinates. The cursor row is
// relative to the active area, so the first active row converts it to a
// screen coordinate. The viewport offset is not used: it moves when the
// user scrolls, but the active area stays at the end of the history.
bool rt_cursor(Vt *vt, uint16_t *col, uint32_t *row) {
	uint16_t x, y;
	if (ghostty_terminal_get(vt->term, GHOSTTY_TERMINAL_DATA_CURSOR_X, &x)) return false;
	if (ghostty_terminal_get(vt->term, GHOSTTY_TERMINAL_DATA_CURSOR_Y, &y)) return false;
	GhosttyTerminalScrollbar bar;
	if (ghostty_terminal_get(vt->term, GHOSTTY_TERMINAL_DATA_SCROLLBAR, &bar)) return false;
	size_t active = vt->size.rows;
	size_t first = bar.total > active ? bar.total - active : 0;
	*col = x;
	*row = (uint32_t)(first + y);
	return true;
}

// Track a cell in screen coordinates. The reference follows the cell
// through scrolling, pruning and reflow, and reports no value once the
// cell leaves the retained history.
bool rt_track(Vt *vt, uint16_t x, uint32_t y, GhosttyTrackedGridRef *out) {
	GhosttyPoint point = {.tag = GHOSTTY_POINT_TAG_SCREEN, .value.coordinate = {x, y}};
	return ghostty_terminal_grid_ref_track(vt->term, point, out) == GHOSTTY_SUCCESS;
}

// Current screen position of a tracked reference. The column matters when
// a range starts after a prompt or echoed input on the same row.
bool rt_tracked_point(GhosttyTrackedGridRef ref, uint16_t *x, uint32_t *y) {
	GhosttyPointCoordinate point;
	if (ghostty_tracked_grid_ref_point(ref, GHOSTTY_POINT_TAG_SCREEN, &point) != GHOSTTY_SUCCESS)
		return false;
	*x = point.x;
	*y = point.y;
	return true;
}

void rt_tracked_free(GhosttyTrackedGridRef ref) {
	ghostty_tracked_grid_ref_free(ref);
}

size_t rt_focus(Vt *vt, bool focused, char *out, size_t cap) {
	GhosttyTerminalModeConfig mode = {.mode = GHOSTTY_MODE_FOCUS_EVENT};
	if (ghostty_terminal_get(vt->term, GHOSTTY_TERMINAL_DATA_MODE, &mode)) return SIZE_MAX;
	if (!mode.value) return 0;
	size_t written;
	GhosttyFocusEvent event = focused ? GHOSTTY_FOCUS_GAINED : GHOSTTY_FOCUS_LOST;
	return ghostty_focus_encode(event, out, cap, &written) ? SIZE_MAX : written;
}

// One placement of an image in the viewport.
typedef struct {
	uint32_t image_id;
	uint32_t placement_id;
	int32_t z;
	uint32_t source_x;
	uint32_t source_y;
	uint32_t source_width;
	uint32_t source_height;
	uint32_t cols;
	uint32_t rows;
	int32_t col;
	int32_t row;
	bool visible;
} Placement;

// Read the placements of the active screen.
//
// The count stops at the capacity of the caller. A placement without an
// image or without a position is skipped.
size_t rt_placements(Vt *vt, Placement *out, size_t cap) {
	GhosttyKittyGraphics graphics = NULL;
	if (ghostty_terminal_get(vt->term, GHOSTTY_TERMINAL_DATA_KITTY_GRAPHICS, &graphics) != GHOSTTY_SUCCESS)
		return 0;
	if (!graphics) return 0;
	GhosttyKittyGraphicsPlacementIterator iterator = NULL;
	if (ghostty_kitty_graphics_placement_iterator_new(NULL, &iterator) != GHOSTTY_SUCCESS)
		return 0;
	if (ghostty_kitty_graphics_get(
			graphics, GHOSTTY_KITTY_GRAPHICS_DATA_PLACEMENT_ITERATOR, &iterator) != GHOSTTY_SUCCESS) {
		ghostty_kitty_graphics_placement_iterator_free(iterator);
		return 0;
	}
	size_t count = 0;
	while (count < cap && ghostty_kitty_graphics_placement_next(iterator)) {
		uint32_t image_id = 0;
		if (ghostty_kitty_graphics_placement_get(
				iterator, GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_IMAGE_ID, &image_id) != GHOSTTY_SUCCESS)
			continue;
		GhosttyKittyGraphicsImage image = ghostty_kitty_graphics_image(graphics, image_id);
		if (!image) continue;
		GhosttyKittyGraphicsPlacementRenderInfo info =
			GHOSTTY_INIT_SIZED(GhosttyKittyGraphicsPlacementRenderInfo);
		if (ghostty_kitty_graphics_placement_render_info(iterator, image, vt->term, &info) != GHOSTTY_SUCCESS)
			continue;
		Placement *placement = &out[count++];
		memset(placement, 0, sizeof(*placement));
		placement->image_id = image_id;
		ghostty_kitty_graphics_placement_get(
			iterator, GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_PLACEMENT_ID, &placement->placement_id);
		ghostty_kitty_graphics_placement_get(
			iterator, GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_Z, &placement->z);
		placement->source_x = info.source_x;
		placement->source_y = info.source_y;
		placement->source_width = info.source_width;
		placement->source_height = info.source_height;
		placement->cols = info.grid_cols;
		placement->rows = info.grid_rows;
		placement->col = info.viewport_col;
		placement->row = info.viewport_row;
		placement->visible = info.viewport_visible;
	}
	ghostty_kitty_graphics_placement_iterator_free(iterator);
	return count;
}

// The metadata of one stored image.
bool rt_image_info(
		Vt *vt,
		uint32_t image_id,
		uint32_t *width,
		uint32_t *height,
		uint8_t *format,
		uint64_t *generation) {
	GhosttyKittyGraphics graphics = NULL;
	if (ghostty_terminal_get(vt->term, GHOSTTY_TERMINAL_DATA_KITTY_GRAPHICS, &graphics) != GHOSTTY_SUCCESS)
		return false;
	if (!graphics) return false;
	GhosttyKittyGraphicsImage image = ghostty_kitty_graphics_image(graphics, image_id);
	if (!image) return false;
	GhosttyKittyImageFormat value = GHOSTTY_KITTY_IMAGE_FORMAT_RGBA;
	if (ghostty_kitty_graphics_image_get(image, GHOSTTY_KITTY_IMAGE_DATA_FORMAT, &value) != GHOSTTY_SUCCESS)
		return false;
	if (ghostty_kitty_graphics_image_get(image, GHOSTTY_KITTY_IMAGE_DATA_WIDTH, width) != GHOSTTY_SUCCESS)
		return false;
	if (ghostty_kitty_graphics_image_get(image, GHOSTTY_KITTY_IMAGE_DATA_HEIGHT, height) != GHOSTTY_SUCCESS)
		return false;
	if (ghostty_kitty_graphics_image_get(image, GHOSTTY_KITTY_IMAGE_DATA_GENERATION, generation) != GHOSTTY_SUCCESS)
		return false;
	*format = (uint8_t)value;
	return true;
}

// Copy the pixels of one stored image.
//
// The function returns the number of bytes the image needs. A value
// larger than the capacity means that the buffer is too small and that
// nothing was copied.
size_t rt_image_pixels(Vt *vt, uint32_t image_id, uint8_t *buf, size_t cap) {
	GhosttyKittyGraphics graphics = NULL;
	if (ghostty_terminal_get(vt->term, GHOSTTY_TERMINAL_DATA_KITTY_GRAPHICS, &graphics) != GHOSTTY_SUCCESS)
		return 0;
	if (!graphics) return 0;
	GhosttyKittyGraphicsImage image = ghostty_kitty_graphics_image(graphics, image_id);
	if (!image) return 0;
	const uint8_t *data = NULL;
	size_t len = 0;
	if (ghostty_kitty_graphics_image_get(image, GHOSTTY_KITTY_IMAGE_DATA_DATA_PTR, &data) != GHOSTTY_SUCCESS)
		return 0;
	if (ghostty_kitty_graphics_image_get(image, GHOSTTY_KITTY_IMAGE_DATA_DATA_LEN, &len) != GHOSTTY_SUCCESS)
		return 0;
	if (!data || !len) return 0;
	if (len > cap) return len;
	memcpy(buf, data, len);
	return len;
}
