//! The client-side copy of the remote screen.
//!
//! Pixels are kept as opaque RGBA (what egui textures take). The decoders
//! write wire pixels ([`PixelFormat::BGRX`](crate::protocol::PixelFormat::BGRX))
//! into it; the console view uploads the rectangles changed since its last
//! look ([`Framebuffer::take_dirty_rects`]).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::protocol::{BYTES_PER_PIXEL, Rect};
use crate::stats::Stats;

/// Largest framebuffer side accepted from a server.
pub const MAX_DIMENSION: u16 = 8192;

/// Most separate changed rectangles kept; one more and they become their
/// bounding box. A handful covers what a desktop does (a clock in one
/// corner, a window in another) without making the list a cost of its own.
pub const MAX_DIRTY_RECTS: usize = 8;

/// The remote screen's pixels.
#[derive(Clone)]
pub struct Framebuffer {
    width: u16,
    height: u16,
    rgba: Vec<u8>,
    /// Changed rectangles, none of which overlaps or exactly continues
    /// another (see [`Framebuffer::mark`]).
    dirty: Vec<Rect>,
    generation: u64,
}

impl std::fmt::Debug for Framebuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Framebuffer")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("dirty", &self.dirty)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl Default for Framebuffer {
    fn default() -> Self {
        Self::new(0, 0)
    }
}

impl Framebuffer {
    /// A black framebuffer of `width` × `height`.
    pub fn new(width: u16, height: u16) -> Self {
        let mut fb = Self {
            width: 0,
            height: 0,
            rgba: Vec::new(),
            dirty: Vec::new(),
            generation: 0,
        };
        fb.resize(width, height);
        fb
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    /// RGBA bytes, row by row.
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// Increases with every change; the view compares it to know whether to
    /// look at [`Framebuffer::take_dirty`].
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The RGBA pixel at (`x`, `y`).
    pub fn pixel(&self, x: u16, y: u16) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (usize::from(y) * usize::from(self.width) + usize::from(x)) * 4;
        self.rgba.get(i..i + 4).map(|p| [p[0], p[1], p[2], p[3]])
    }

    /// Copies the RGBA pixels of `rect` (clipped to the screen), row by row.
    pub fn region(&self, rect: Rect) -> Vec<u8> {
        let mut out = Vec::new();
        self.region_into(rect, &mut out);
        out
    }

    /// Appends the RGBA pixels of `rect` (clipped to the screen) to `out`
    /// and returns the clipped rectangle.
    pub fn region_into(&self, rect: Rect, out: &mut Vec<u8>) -> Rect {
        let rect = self.clip(rect);
        out.reserve(usize::from(rect.width) * usize::from(rect.height) * 4);
        for row in rect.y..rect.y + rect.height {
            let start = self.offset(rect.x, row);
            out.extend_from_slice(&self.rgba[start..start + usize::from(rect.width) * 4]);
        }
        rect
    }

    /// Changes the size; the content becomes black and all of it dirty.
    pub fn resize(&mut self, width: u16, height: u16) {
        let width = width.min(MAX_DIMENSION);
        let height = height.min(MAX_DIMENSION);
        self.width = width;
        self.height = height;
        self.rgba.clear();
        self.rgba.extend(
            std::iter::repeat_n([0, 0, 0, 255], usize::from(width) * usize::from(height)).flatten(),
        );
        self.dirty.clear();
        self.dirty.push(Rect::new(0, 0, width, height));
        self.generation += 1;
    }

    /// The bounding box of what changed since the last call (the whole
    /// screen after a resize), or `None`.
    pub fn take_dirty(&mut self) -> Option<Rect> {
        self.dirty.drain(..).reduce(|a, b| a.union(&b))
    }

    /// The rectangles changed since the last call, at most
    /// [`MAX_DIRTY_RECTS`]: separate changes stay separate, so a change in
    /// two corners is not the whole screen.
    pub fn take_dirty_rects(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.dirty)
    }

    /// Writes `rect` from wire pixels (`[b, g, r, x]` each, row by row).
    /// The part outside the screen is dropped.
    pub fn put_bgrx(&mut self, rect: Rect, data: &[u8]) {
        let stride = usize::from(rect.width) * BYTES_PER_PIXEL;
        if data.len() < stride * usize::from(rect.height) {
            return;
        }
        let clipped = self.clip(rect);
        if clipped.is_empty() {
            return;
        }
        let dx = usize::from(clipped.x - rect.x);
        let dy = usize::from(clipped.y - rect.y);
        for row in 0..usize::from(clipped.height) {
            let src = &data[(dy + row) * stride + dx * BYTES_PER_PIXEL..];
            let start = self.offset(clipped.x, clipped.y + row as u16);
            let dst = &mut self.rgba[start..start + usize::from(clipped.width) * 4];
            let (dst, _) = dst.as_chunks_mut::<4>();
            let (src, _) = src.as_chunks::<BYTES_PER_PIXEL>();
            for (d, s) in dst.iter_mut().zip(src) {
                *d = [s[2], s[1], s[0], 255];
            }
        }
        self.mark(clipped);
    }

    /// Writes `rect` from pixels already in the framebuffer's form
    /// (`[r, g, b, 255]` each, row by row): rows are copied as they are.
    /// The part outside the screen is dropped.
    pub fn put_rgba(&mut self, rect: Rect, data: &[u8]) {
        let stride = usize::from(rect.width) * 4;
        if data.len() < stride * usize::from(rect.height) {
            return;
        }
        let clipped = self.clip(rect);
        if clipped.is_empty() {
            return;
        }
        let dx = usize::from(clipped.x - rect.x) * 4;
        let dy = usize::from(clipped.y - rect.y);
        let len = usize::from(clipped.width) * 4;
        for row in 0..usize::from(clipped.height) {
            let from = (dy + row) * stride + dx;
            let start = self.offset(clipped.x, clipped.y + row as u16);
            self.rgba[start..start + len].copy_from_slice(&data[from..from + len]);
        }
        self.mark(clipped);
    }

    /// Fills `rect` with one wire pixel (`[b, g, r, x]`).
    pub fn fill_bgrx(&mut self, rect: Rect, pixel: [u8; 4]) {
        self.fill_rgba(rect, [pixel[2], pixel[1], pixel[0], 255]);
    }

    /// Fills `rect` with one pixel in the framebuffer's form
    /// (`[r, g, b, 255]`).
    pub fn fill_rgba(&mut self, rect: Rect, rgba: [u8; 4]) {
        let clipped = self.clip(rect);
        if clipped.is_empty() {
            return;
        }
        for row in clipped.y..clipped.y + clipped.height {
            let start = self.offset(clipped.x, row);
            let row = &mut self.rgba[start..start + usize::from(clipped.width) * 4];
            row.as_chunks_mut::<4>().0.fill(rgba);
        }
        self.mark(clipped);
    }

    /// CopyRect: copies the `dst`-sized area at (`src_x`, `src_y`) to `dst`.
    pub fn copy_rect(&mut self, dst: Rect, src_x: u16, src_y: u16) {
        let src = Rect::new(src_x, src_y, dst.width, dst.height);
        if self.clip(src) != src || self.clip(dst) != dst || dst.is_empty() {
            return;
        }
        let row_bytes = usize::from(dst.width) * 4;
        let copy_row = |fb: &mut Self, row: u16| {
            let from = fb.offset(src_x, src_y + row);
            let to = fb.offset(dst.x, dst.y + row);
            fb.rgba.copy_within(from..from + row_bytes, to);
        };
        // Overlapping areas: copy rows in the direction that does not
        // overwrite rows still to be read.
        if dst.y > src_y {
            for row in (0..dst.height).rev() {
                copy_row(self, row);
            }
        } else {
            for row in 0..dst.height {
                copy_row(self, row);
            }
        }
        self.mark(dst);
    }

    fn offset(&self, x: u16, y: u16) -> usize {
        (usize::from(y) * usize::from(self.width) + usize::from(x)) * 4
    }

    fn clip(&self, rect: Rect) -> Rect {
        let x = rect.x.min(self.width);
        let y = rect.y.min(self.height);
        let right = rect.right().min(u32::from(self.width));
        let bottom = rect.bottom().min(u32::from(self.height));
        Rect::new(
            x,
            y,
            right.saturating_sub(u32::from(x)) as u16,
            bottom.saturating_sub(u32::from(y)) as u16,
        )
    }

    /// Adds `rect` to the changed rectangles. Two rectangles become one
    /// when their bounding box holds no pixel outside them (they overlap
    /// enough, or one continues the other: the tiles of a ZRLE rectangle
    /// end up as one). Past [`MAX_DIRTY_RECTS`] all become their bounding
    /// box.
    fn mark(&mut self, rect: Rect) {
        self.generation += 1;
        let mut rect = rect;
        // A merge can make the result mergeable with another: start again.
        while let Some(i) = self.dirty.iter().position(|d| mergeable(d, &rect)) {
            rect = self.dirty.swap_remove(i).union(&rect);
        }
        self.dirty.push(rect);
        if self.dirty.len() > MAX_DIRTY_RECTS {
            let all = self.dirty.drain(..).reduce(|a, b| a.union(&b));
            self.dirty.extend(all);
        }
    }
}

fn pixels(rect: &Rect) -> u64 {
    u64::from(rect.width) * u64::from(rect.height)
}

/// Whether the bounding box of `a` and `b` is no larger than the two
/// together.
fn mergeable(a: &Rect, b: &Rect) -> bool {
    pixels(&a.union(b)) <= pixels(a) + pixels(b)
}

/// The pointer shape the server sends (Cursor pseudo-encoding); the client
/// draws it at the local mouse position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub width: u16,
    pub height: u16,
    /// The hot spot, from the cursor's top-left corner.
    pub hotspot_x: u16,
    pub hotspot_y: u16,
    /// RGBA, transparent where the server's mask is clear.
    pub rgba: Vec<u8>,
}

/// What the console view reads: the framebuffer and the cursor.
#[derive(Debug, Default)]
pub struct ScreenState {
    pub framebuffer: Framebuffer,
    /// `None` until the server sends a shape, or when it hides the cursor
    /// (an empty shape).
    pub cursor: Option<Arc<Cursor>>,
    /// Increases with every cursor change.
    pub cursor_generation: u64,
    /// The desktop name from the server's `ServerInit`.
    pub desktop_name: String,
    /// Whether the server acknowledged the QEMU Extended Key Event (key
    /// events then carry scancodes).
    pub scancodes: bool,
}

/// How long after its last drawing a console still counts as shown.
const SHOWN_FOR: Duration = Duration::from_millis(1000);

/// A [`ScreenState`] shared between the protocol task and the view, with
/// the session's [`Stats`] and whether the view is being drawn.
#[derive(Debug)]
pub struct Screen {
    state: Mutex<ScreenState>,
    stats: Stats,
    created: Instant,
    /// Milliseconds since `created` of the view's last drawing, plus one;
    /// 0 while no view reported any (then the console counts as shown).
    drawn: AtomicU64,
}

impl Default for Screen {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            stats: Stats::default(),
            created: Instant::now(),
            drawn: AtomicU64::new(0),
        }
    }
}

impl Screen {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// What the session measured (see [`Stats`]).
    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    /// The view says it has just drawn the console. A view that reports
    /// its drawings and then stops (minimised, hidden behind another tab)
    /// makes [`Screen::is_shown`] false, and the session stops asking for
    /// updates faster than they come.
    pub fn mark_drawn(&self) {
        let millis = u64::try_from(self.created.elapsed().as_millis()).unwrap_or(u64::MAX - 1);
        self.drawn.store(millis + 1, Ordering::Release);
    }

    /// Whether the console is being drawn: always for a screen no view
    /// reports on, otherwise if it was drawn in the last second.
    pub fn is_shown(&self) -> bool {
        match self.drawn.load(Ordering::Acquire) {
            0 => true,
            stamp => {
                let drawn = Duration::from_millis(stamp - 1);
                self.created.elapsed().saturating_sub(drawn) < SHOWN_FOR
            }
        }
    }

    /// Locks the state (held only briefly by the protocol task).
    pub fn lock(&self) -> MutexGuard<'_, ScreenState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bgrx(r: u8, g: u8, b: u8) -> [u8; 4] {
        [b, g, r, 0]
    }

    #[test]
    fn writes_convert_wire_pixels_to_rgba_and_track_the_dirty_region() {
        let mut fb = Framebuffer::new(4, 3);
        assert_eq!(fb.take_dirty(), Some(Rect::new(0, 0, 4, 3)));
        assert_eq!(fb.take_dirty(), None);
        let g0 = fb.generation();
        let data: Vec<u8> = [bgrx(1, 2, 3), bgrx(4, 5, 6)].concat();
        fb.put_bgrx(Rect::new(1, 1, 2, 1), &data);
        assert_eq!(fb.pixel(1, 1), Some([1, 2, 3, 255]));
        assert_eq!(fb.pixel(2, 1), Some([4, 5, 6, 255]));
        assert_eq!(fb.pixel(0, 0), Some([0, 0, 0, 255]));
        fb.fill_bgrx(Rect::new(3, 2, 1, 1), bgrx(9, 9, 9));
        assert!(fb.generation() > g0);
        assert_eq!(fb.take_dirty(), Some(Rect::new(1, 1, 3, 2)));
    }

    #[test]
    fn writes_outside_the_screen_are_clipped() {
        let mut fb = Framebuffer::new(2, 2);
        fb.take_dirty();
        let data: Vec<u8> = [bgrx(1, 1, 1), bgrx(2, 2, 2), bgrx(3, 3, 3), bgrx(4, 4, 4)].concat();
        fb.put_bgrx(Rect::new(1, 1, 2, 2), &data);
        assert_eq!(fb.pixel(1, 1), Some([1, 1, 1, 255]));
        assert_eq!(fb.take_dirty(), Some(Rect::new(1, 1, 1, 1)));
        fb.fill_bgrx(Rect::new(5, 5, 3, 3), bgrx(7, 7, 7));
        assert_eq!(fb.take_dirty(), None);
    }

    #[test]
    fn copy_rect_handles_overlap() {
        let mut fb = Framebuffer::new(1, 4);
        for y in 0..4u16 {
            fb.fill_bgrx(Rect::new(0, y, 1, 1), bgrx(y as u8, 0, 0));
        }
        // Move rows 0..3 down by one (overlapping).
        fb.copy_rect(Rect::new(0, 1, 1, 3), 0, 0);
        let reds: Vec<u8> = (0..4).map(|y| fb.pixel(0, y).unwrap()[0]).collect();
        assert_eq!(reds, [0, 0, 1, 2]);
        // And back up.
        fb.copy_rect(Rect::new(0, 0, 1, 3), 0, 1);
        let reds: Vec<u8> = (0..4).map(|y| fb.pixel(0, y).unwrap()[0]).collect();
        assert_eq!(reds, [0, 1, 2, 2]);
        assert_eq!(
            fb.region(Rect::new(0, 1, 1, 2)),
            [1, 0, 0, 255, 2, 0, 0, 255]
        );
    }

    #[test]
    fn separate_changes_stay_separate_and_tiles_become_one() {
        let mut fb = Framebuffer::new(400, 300);
        fb.take_dirty();
        // Two corners: two rectangles, not the whole screen.
        fb.fill_bgrx(Rect::new(0, 0, 10, 10), bgrx(1, 1, 1));
        fb.fill_bgrx(Rect::new(390, 290, 10, 10), bgrx(2, 2, 2));
        let mut rects = fb.take_dirty_rects();
        rects.sort_by_key(|r| r.x);
        assert_eq!(
            rects,
            [Rect::new(0, 0, 10, 10), Rect::new(390, 290, 10, 10)]
        );
        assert!(fb.take_dirty_rects().is_empty());
        // The 64x64 tiles of a 192x128 rectangle, row by row: one again.
        for ty in [0u16, 64] {
            for tx in [0u16, 64, 128] {
                fb.fill_bgrx(Rect::new(100 + tx, 50 + ty, 64, 64), bgrx(3, 3, 3));
            }
        }
        assert_eq!(fb.take_dirty_rects(), [Rect::new(100, 50, 192, 128)]);
        // A rectangle inside another adds nothing.
        fb.fill_bgrx(Rect::new(0, 0, 50, 50), bgrx(4, 4, 4));
        fb.fill_bgrx(Rect::new(10, 10, 5, 5), bgrx(5, 5, 5));
        assert_eq!(fb.take_dirty_rects(), [Rect::new(0, 0, 50, 50)]);
        // More than the cap: their bounding box.
        for i in 0..=MAX_DIRTY_RECTS as u16 {
            fb.fill_bgrx(Rect::new(i * 20, i * 20, 4, 4), bgrx(6, 6, 6));
        }
        let last = MAX_DIRTY_RECTS as u16 * 20 + 4;
        assert_eq!(fb.take_dirty_rects(), [Rect::new(0, 0, last, last)]);
        // The bounding box is still there for who wants one rectangle.
        fb.fill_bgrx(Rect::new(0, 0, 1, 1), bgrx(7, 7, 7));
        fb.fill_bgrx(Rect::new(9, 9, 1, 1), bgrx(7, 7, 7));
        assert_eq!(fb.take_dirty(), Some(Rect::new(0, 0, 10, 10)));
    }

    #[test]
    fn a_screen_counts_as_shown_until_a_view_stops_drawing_it() {
        let screen = Screen::new();
        assert!(screen.is_shown());
        screen.mark_drawn();
        assert!(screen.is_shown());
        // As if the last drawing was long ago.
        screen.drawn.store(1, Ordering::Release);
        std::thread::sleep(SHOWN_FOR + Duration::from_millis(50));
        assert!(!screen.is_shown());
        screen.mark_drawn();
        assert!(screen.is_shown());
    }

    #[test]
    fn resize_clears_and_marks_everything() {
        let mut fb = Framebuffer::new(2, 2);
        fb.fill_bgrx(Rect::new(0, 0, 2, 2), bgrx(5, 5, 5));
        fb.take_dirty();
        fb.resize(3, 1);
        assert_eq!((fb.width(), fb.height()), (3, 1));
        assert_eq!(fb.pixel(0, 0), Some([0, 0, 0, 255]));
        assert_eq!(fb.take_dirty(), Some(Rect::new(0, 0, 3, 1)));
    }
}
