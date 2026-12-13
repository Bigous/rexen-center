//! ZRLE (RFC 6143 §7.7.6): 64×64 tiles, each raw, solid, packed-palette,
//! plain RLE or palette RLE, all inside one zlib stream that lasts for the
//! whole connection.
//!
//! Derived from vnc-rs 0.6.1 `src/codec/zrle.rs` (MIT; see `LICENSE-vnc-rs`).
//! Changes: only this client's pixel format (32 bpp, depth 24, so a CPIXEL
//! is 3 bytes `[b, g, r]`), tiles are written straight into the framebuffer,
//! and the payload limits use this crate's constants.

use std::sync::Arc;
use std::time::Instant;

use tokio::io::{AsyncRead, AsyncReadExt};

use super::zlib::inflate;
use super::{MAX_COMPRESSED, Outcome, area};
use crate::error::{Result, VncError};
use crate::framebuffer::Screen;
use crate::protocol::Rect;

const TILE: u16 = 64;

fn invalid(what: &str) -> VncError {
    VncError::protocol(format!("invalid ZRLE data: {what}"))
}

/// The inflated payload, read front to back.
struct Data<'a>(&'a [u8]);

impl<'a> Data<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        if self.0.len() < count {
            return Err(invalid("payload shorter than its tiles"));
        }
        let (head, rest) = self.0.split_at(count);
        self.0 = rest;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    /// A CPIXEL (`[b, g, r]`) as the framebuffer's `[r, g, b, 255]`.
    fn cpixel(&mut self) -> Result<[u8; 4]> {
        let p = self.take(3)?;
        Ok([p[2], p[1], p[0], 255])
    }

    fn run_length(&mut self, remaining: usize) -> Result<usize> {
        let mut run_length = 1;
        loop {
            let part = self.u8()?;
            run_length += usize::from(part);
            if run_length > remaining {
                return Err(invalid("run longer than the tile"));
            }
            if part != 255 {
                return Ok(run_length);
            }
        }
    }
}

fn palette_entry(palette: &[[u8; 4]], index: u8) -> Result<[u8; 4]> {
    palette
        .get(usize::from(index))
        .copied()
        .ok_or_else(|| invalid("palette index out of range"))
}

/// The most bytes the tiles of `rect` can inflate to: per tile a control
/// byte and a palette of up to 127 CPIXELs, per pixel at most a CPIXEL and
/// one run-length byte (plain RLE of single pixels).
fn inflated_limit(rect: Rect) -> usize {
    let tiles = usize::from(rect.width.div_ceil(TILE)) * usize::from(rect.height.div_ceil(TILE));
    tiles * (1 + 127 * 3) + usize::from(rect.width) * usize::from(rect.height) * 4
}

pub(super) struct Decoder {
    decompressor: Option<flate2::Decompress>,
    /// The inflated payload and one tile's pixels, kept between rectangles.
    inflated: Vec<u8>,
    pixels: Vec<u8>,
    /// Time spent inflating and drawing (not waiting for the payload).
    pub(super) busy: std::time::Duration,
}

impl Decoder {
    pub(super) fn new() -> Self {
        Self {
            decompressor: Some(flate2::Decompress::new(true)),
            inflated: Vec::new(),
            pixels: Vec::with_capacity(usize::from(TILE) * usize::from(TILE) * 4),
            busy: std::time::Duration::ZERO,
        }
    }

    pub(super) async fn decode<R: AsyncRead + Unpin>(
        &mut self,
        input: &mut R,
        rect: Rect,
        screen: &Arc<Screen>,
    ) -> Result<Outcome> {
        area(rect)?;
        let data_len = input.read_u32().await? as usize;
        if data_len > MAX_COMPRESSED {
            return Err(invalid("payload too large"));
        }
        let mut zlib_data = vec![0u8; data_len];
        input.read_exact(&mut zlib_data).await?;
        let started = Instant::now();
        // The stream is given back only after a rectangle decoded well: a
        // bad one leaves it in an unknown state.
        let mut decompressor = self
            .decompressor
            .take()
            .ok_or_else(|| invalid("zlib stream lost after an earlier error"))?;
        inflate(
            &mut decompressor,
            &zlib_data,
            &mut self.inflated,
            inflated_limit(rect),
        )?;
        let mut data = Data(&self.inflated);
        let pixels = &mut self.pixels;

        let mut palette: Vec<[u8; 4]> = Vec::with_capacity(128);
        let mut y = 0;
        while y < rect.height {
            let height = (rect.height - y).min(TILE);
            let mut x = 0;
            while x < rect.width {
                let width = (rect.width - x).min(TILE);
                let tile = Rect::new(rect.x + x, rect.y + y, width, height);
                let pixel_count = usize::from(height) * usize::from(width);
                let control = data.u8()?;
                let is_rle = control & 0x80 != 0;
                let palette_size = control & 0x7f;
                palette.clear();
                for _ in 0..palette_size {
                    palette.push(data.cpixel()?);
                }
                pixels.clear();
                match (is_rle, palette_size) {
                    (false, 0) => {
                        let raw = data.take(pixel_count * 3)?;
                        for p in raw.as_chunks::<3>().0 {
                            pixels.extend_from_slice(&[p[2], p[1], p[0], 255]);
                        }
                    }
                    (false, 1) => {
                        screen.lock().framebuffer.fill_rgba(tile, palette[0]);
                        x += width;
                        continue;
                    }
                    (false, 2..=16) => {
                        // Packed palette indexes; each row starts on a byte.
                        let bits: u32 = match palette_size {
                            2 => 1,
                            3..=4 => 2,
                            _ => 4,
                        };
                        let mask = (1u8 << bits) - 1;
                        let row_bytes = (usize::from(width) * bits as usize).div_ceil(8);
                        for _ in 0..height {
                            let row = data.take(row_bytes)?;
                            for i in 0..usize::from(width) {
                                let bit = i * bits as usize;
                                let shift = 8 - bits as usize - bit % 8;
                                let index = (row[bit / 8] >> shift) & mask;
                                pixels.extend_from_slice(&palette_entry(&palette, index)?);
                            }
                        }
                    }
                    (true, 0) => {
                        let mut count = 0;
                        while count < pixel_count {
                            let pixel = data.cpixel()?;
                            let run = data.run_length(pixel_count - count)?;
                            for _ in 0..run {
                                pixels.extend_from_slice(&pixel);
                            }
                            count += run;
                        }
                    }
                    (true, 2..=127) => {
                        let mut count = 0;
                        while count < pixel_count {
                            let code = data.u8()?;
                            let pixel = palette_entry(&palette, code & 0x7f)?;
                            let run = if code & 0x80 != 0 {
                                data.run_length(pixel_count - count)?
                            } else {
                                1
                            };
                            for _ in 0..run {
                                pixels.extend_from_slice(&pixel);
                            }
                            count += run;
                        }
                    }
                    _ => return Err(invalid(&format!("sub-encoding {control:#04x}"))),
                }
                screen.lock().framebuffer.put_rgba(tile, pixels);
                x += width;
            }
            y += height;
        }
        if !data.0.is_empty() {
            return Err(invalid("leftover data after the last tile"));
        }
        self.decompressor = Some(decompressor);
        self.busy += started.elapsed();
        Ok(Outcome::Drawn)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::super::tests::{rgb, screen};
    use super::*;

    /// One zlib stream shared by the payloads, sync-flushed after each one
    /// (as QEMU does).
    struct Encoder(flate2::write::ZlibEncoder<Vec<u8>>);

    impl Encoder {
        fn new() -> Self {
            Self(flate2::write::ZlibEncoder::new(
                Vec::new(),
                flate2::Compression::default(),
            ))
        }

        fn payload(&mut self, raw: &[u8]) -> Vec<u8> {
            self.0.write_all(raw).unwrap();
            self.0.flush().unwrap();
            let compressed = std::mem::take(self.0.get_mut());
            let mut out = (compressed.len() as u32).to_be_bytes().to_vec();
            out.extend_from_slice(&compressed);
            out
        }
    }

    #[tokio::test]
    async fn every_sub_encoding_over_one_zlib_stream() {
        let s = screen(70, 3);
        let mut enc = Encoder::new();
        let mut d = Decoder::new();

        // Rect 1, 70x1: tile 64x1 solid red, tile 6x1 raw.
        let mut raw = vec![1, 0, 0, 255];
        raw.push(0);
        for i in 0..6u8 {
            raw.extend_from_slice(&[i, 0, 0]);
        }
        let payload = enc.payload(&raw);
        d.decode(&mut &payload[..], Rect::new(0, 0, 70, 1), &s)
            .await
            .unwrap();
        assert_eq!(rgb(&s, 0, 0), [255, 0, 0]);
        assert_eq!(rgb(&s, 63, 0), [255, 0, 0]);
        assert_eq!(rgb(&s, 64, 0), [0, 0, 0]);
        assert_eq!(rgb(&s, 69, 0), [0, 0, 5]);

        // Rect 2, 3x2 packed palette (2 colours, 1 bit): rows 101 / 010.
        let mut raw = vec![2];
        raw.extend_from_slice(&[0, 255, 0]); // green
        raw.extend_from_slice(&[255, 255, 255]); // white
        raw.extend_from_slice(&[0b1010_0000, 0b0100_0000]);
        let payload = enc.payload(&raw);
        d.decode(&mut &payload[..], Rect::new(0, 1, 3, 2), &s)
            .await
            .unwrap();
        assert_eq!(rgb(&s, 0, 1), [255, 255, 255]);
        assert_eq!(rgb(&s, 1, 1), [0, 255, 0]);
        assert_eq!(rgb(&s, 2, 1), [255, 255, 255]);
        assert_eq!(rgb(&s, 0, 2), [0, 255, 0]);
        assert_eq!(rgb(&s, 1, 2), [255, 255, 255]);

        // Rect 3, 4x1 plain RLE: blue x3, red x1.
        let mut raw = vec![128];
        raw.extend_from_slice(&[255, 0, 0, 2]);
        raw.extend_from_slice(&[0, 0, 255, 0]);
        let payload = enc.payload(&raw);
        d.decode(&mut &payload[..], Rect::new(10, 2, 4, 1), &s)
            .await
            .unwrap();
        assert_eq!(rgb(&s, 12, 2), [0, 0, 255]);
        assert_eq!(rgb(&s, 13, 2), [255, 0, 0]);

        // Rect 4, one 64x5 tile of palette RLE with a run over 255:
        // index 1 x319, then index 0 x1.
        let s2 = screen(64, 5);
        let mut raw = vec![128 | 2];
        raw.extend_from_slice(&[0, 0, 0]);
        raw.extend_from_slice(&[0, 0, 255]);
        raw.extend_from_slice(&[0x80 | 1, 255, 63, 0]);
        let payload = enc.payload(&raw);
        d.decode(&mut &payload[..], Rect::new(0, 0, 64, 5), &s2)
            .await
            .unwrap();
        assert_eq!(rgb(&s2, 0, 0), [255, 0, 0]);
        assert_eq!(rgb(&s2, 62, 4), [255, 0, 0]);
        assert_eq!(rgb(&s2, 63, 4), [0, 0, 0]);
    }

    /// A whole screen whose tiles use every sub-encoding in turn (edge tiles
    /// narrower and shorter than 64), sent as one rectangle and then as two
    /// over the same zlib stream: every pixel must be the one encoded.
    #[tokio::test]
    async fn a_full_screen_of_every_tile_kind_decodes_pixel_for_pixel() {
        const W: u16 = 200;
        const H: u16 = 150;
        // The colour of palette entry `i` (CPIXEL order b, g, r).
        let colour = |i: usize| [(i * 37 % 256) as u8, (i * 11 % 256) as u8, (i * 5) as u8];
        // Encodes the tiles of `rect`; `want` gets each pixel as [r, g, b].
        let encode = |rect: Rect, want: &mut Vec<[u8; 3]>| {
            let mut raw = Vec::new();
            let mut kind = 0usize;
            for ty in (0..rect.height).step_by(64) {
                let th = (rect.height - ty).min(64);
                for tx in (0..rect.width).step_by(64) {
                    let tw = (rect.width - tx).min(64);
                    let count = usize::from(tw) * usize::from(th);
                    // The tile's pixels as palette indexes, by kind.
                    let (colours, index): (usize, Box<dyn Fn(usize) -> usize>) = match kind % 7 {
                        0 => (count, Box::new(|i| i)),
                        1 => (1, Box::new(|_| 0)),
                        2 => (2, Box::new(|i| i % 2)),
                        3 => (4, Box::new(|i| i * 7 % 4)),
                        4 => (16, Box::new(|i| i * 5 % 16)),
                        5 => (3, Box::new(|i| i / 300 % 3)),
                        _ => (40, Box::new(|i| i / 9 % 40)),
                    };
                    let indexes: Vec<usize> = (0..count).map(&index).collect();
                    match kind % 7 {
                        0 => {
                            raw.push(0);
                            for &i in &indexes {
                                raw.extend_from_slice(&colour(i));
                            }
                        }
                        1 => {
                            raw.push(1);
                            raw.extend_from_slice(&colour(0));
                        }
                        2..=4 => {
                            raw.push(colours as u8);
                            for c in 0..colours {
                                raw.extend_from_slice(&colour(c));
                            }
                            let bits = match colours {
                                2 => 1,
                                4 => 2,
                                _ => 4,
                            };
                            for row in indexes.chunks(usize::from(tw)) {
                                let mut byte = 0u8;
                                let mut used = 0;
                                for &i in row {
                                    byte |= (i as u8) << (8 - bits - used);
                                    used += bits;
                                    if used == 8 {
                                        raw.push(byte);
                                        byte = 0;
                                        used = 0;
                                    }
                                }
                                if used > 0 {
                                    raw.push(byte);
                                }
                            }
                        }
                        _ => {
                            let palette = kind % 7 == 6;
                            raw.push(if palette { 128 | colours as u8 } else { 128 });
                            if palette {
                                for c in 0..colours {
                                    raw.extend_from_slice(&colour(c));
                                }
                            }
                            let mut at = 0;
                            while at < count {
                                let run = indexes[at..]
                                    .iter()
                                    .take_while(|&&i| i == indexes[at])
                                    .count();
                                if palette && run == 1 {
                                    raw.push(indexes[at] as u8);
                                } else {
                                    if palette {
                                        raw.push(128 | indexes[at] as u8);
                                    } else {
                                        raw.extend_from_slice(&colour(indexes[at]));
                                    }
                                    let mut left = run - 1;
                                    while left >= 255 {
                                        raw.push(255);
                                        left -= 255;
                                    }
                                    raw.push(left as u8);
                                }
                                at += run;
                            }
                        }
                    }
                    for (n, &i) in indexes.iter().enumerate() {
                        let x = usize::from(rect.x + tx) + n % usize::from(tw);
                        let y = usize::from(rect.y + ty) + n / usize::from(tw);
                        let c = colour(i);
                        want[y * usize::from(W) + x] = [c[2], c[1], c[0]];
                    }
                    kind += 1;
                }
            }
            raw
        };

        let s = screen(W, H);
        let mut enc = Encoder::new();
        let mut d = Decoder::new();
        let mut want = vec![[0u8; 3]; usize::from(W) * usize::from(H)];
        let check = |want: &[[u8; 3]]| {
            let state = s.lock();
            for (i, p) in state.framebuffer.rgba().chunks(4).enumerate() {
                assert_eq!(p, [want[i][0], want[i][1], want[i][2], 255], "pixel {i}");
            }
        };
        let whole = Rect::new(0, 0, W, H);
        let payload = enc.payload(&encode(whole, &mut want));
        d.decode(&mut &payload[..], whole, &s).await.unwrap();
        check(&want);
        // The tiles became one changed rectangle.
        assert_eq!(s.lock().framebuffer.take_dirty_rects(), [whole]);

        // Two rectangles in two corners, the zlib stream carrying on.
        for rect in [Rect::new(3, 5, 70, 66), Rect::new(120, 80, 80, 70)] {
            let payload = enc.payload(&encode(rect, &mut want));
            d.decode(&mut &payload[..], rect, &s).await.unwrap();
        }
        check(&want);
        let mut dirty = s.lock().framebuffer.take_dirty_rects();
        dirty.sort_by_key(|r| r.x);
        assert_eq!(dirty, [Rect::new(3, 5, 70, 66), Rect::new(120, 80, 80, 70)]);
    }

    #[tokio::test]
    async fn truncated_and_leftover_data_are_errors() {
        let s = screen(4, 4);
        // A raw tile one pixel short.
        let mut enc = Encoder::new();
        let mut d = Decoder::new();
        let payload = enc.payload(&[0, 1, 2, 3]);
        let err = d
            .decode(&mut &payload[..], Rect::new(0, 0, 2, 1), &s)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("shorter than its tiles"), "{err}");
        // The stream is not used again after an error.
        let err = d
            .decode(&mut &payload[..], Rect::new(0, 0, 1, 1), &s)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("zlib stream lost"), "{err}");
        // A solid tile followed by bytes nothing asked for.
        let mut enc = Encoder::new();
        let mut d = Decoder::new();
        let payload = enc.payload(&[1, 9, 9, 9, 7, 7]);
        let err = d
            .decode(&mut &payload[..], Rect::new(0, 0, 1, 1), &s)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("leftover"), "{err}");
        // More than the rectangle can hold.
        let mut enc = Encoder::new();
        let mut d = Decoder::new();
        let payload = enc.payload(&vec![0u8; 100_000]);
        let err = d
            .decode(&mut &payload[..], Rect::new(0, 0, 1, 1), &s)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("more zlib data"), "{err}");
    }

    #[tokio::test]
    async fn bad_data_is_an_error() {
        let s = screen(4, 4);
        let mut enc = Encoder::new();
        let mut d = Decoder::new();
        // Palette RLE with an index outside the palette.
        let payload = enc.payload(&[128 | 2, 0, 0, 0, 1, 1, 1, 5]);
        let err = d
            .decode(&mut &payload[..], Rect::new(0, 0, 1, 1), &s)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("palette index"), "{err}");
    }

    /// Decoding speed, printed: `cargo test --release -p xen-vnc --lib
    /// decode_speed -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "a measurement, not a check"]
    async fn decode_speed() {
        const W: u16 = 1280;
        const H: u16 = 800;
        let tiles = usize::from(W.div_ceil(64)) * usize::from(H.div_ceil(64));
        let mut seed = 12345u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        };
        let mut kinds: Vec<(&str, Vec<u8>)> = Vec::new();
        // Raw tiles of noise (a photograph, a video).
        let mut raw = Vec::new();
        for ty in (0..H).step_by(64) {
            for tx in (0..W).step_by(64) {
                let n = usize::from((W - tx).min(64)) * usize::from((H - ty).min(64));
                raw.push(0);
                for _ in 0..n * 3 {
                    raw.push(next());
                }
            }
        }
        kinds.push(("raw tiles", raw));
        // Two-colour packed tiles (text).
        let mut raw = Vec::new();
        for ty in (0..H).step_by(64) {
            for tx in (0..W).step_by(64) {
                let (tw, th) = (usize::from((W - tx).min(64)), usize::from((H - ty).min(64)));
                raw.extend_from_slice(&[2, 0, 0, 0, 200, 200, 200]);
                for _ in 0..th * tw.div_ceil(8) {
                    raw.push(next());
                }
            }
        }
        kinds.push(("packed palette tiles", raw));
        // Plain RLE, runs of 8 pixels.
        let mut raw = Vec::new();
        for ty in (0..H).step_by(64) {
            for tx in (0..W).step_by(64) {
                let n = usize::from((W - tx).min(64)) * usize::from((H - ty).min(64));
                raw.push(128);
                for _ in 0..n / 8 {
                    raw.extend_from_slice(&[next(), next(), next(), 7]);
                }
            }
        }
        kinds.push(("plain RLE tiles", raw));
        assert!(tiles > 0);
        for (name, raw) in kinds {
            let s = screen(W, H);
            let mut enc = Encoder::new();
            let mut d = Decoder::new();
            let payloads: Vec<Vec<u8>> = (0..30).map(|_| enc.payload(&raw)).collect();
            let started = std::time::Instant::now();
            for payload in &payloads {
                d.decode(&mut &payload[..], Rect::new(0, 0, W, H), &s)
                    .await
                    .unwrap();
            }
            let each = started.elapsed() / payloads.len() as u32;
            println!("{name}: {each:?} per {W}x{H} update");
        }
    }
}
