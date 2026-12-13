/*
Copyright (c) 2016  whitequark <whitequark@whitequark.org>
Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:
The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.
THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
*/

//! Inflates one ZRLE payload with the zlib stream kept for the whole
//! connection (RFB ZRLE uses a single zlib stream per connection).
//!
//! Derived from vnc-rs 0.6.1 `src/codec/zlib.rs` (MIT; see `LICENSE-vnc-rs`),
//! which carries the notice above. Changed: the payload is inflated in one
//! go into a buffer the decoder then reads as a slice, instead of one small
//! read through the zlib stream per pixel.

use std::io::{Error, ErrorKind, Result};

/// Inflates all of `input` into `out` (emptied first), up to `limit` bytes.
///
/// A server ends each payload with a sync flush, so everything the payload
/// holds comes out; more than `limit` is an error (the caller knows the
/// most a rectangle can take).
pub(super) fn inflate(
    decompressor: &mut flate2::Decompress,
    mut input: &[u8],
    out: &mut Vec<u8>,
    limit: usize,
) -> Result<()> {
    let invalid = |what: &str| Error::new(ErrorKind::InvalidData, what.to_owned());
    out.clear();
    loop {
        if out.len() == out.capacity() {
            if out.len() >= limit {
                return Err(invalid("more zlib data than the rectangle can hold"));
            }
            out.reserve((limit - out.len()).min(256 * 1024));
        }
        let in_before = decompressor.total_in();
        let out_before = decompressor.total_out();
        let status = decompressor
            .decompress_vec(input, out, flate2::FlushDecompress::Sync)
            .map_err(|e| Error::new(ErrorKind::InvalidData, e))?;
        let consumed = (decompressor.total_in() - in_before) as usize;
        let produced = decompressor.total_out() - out_before;
        input = &input[consumed..];
        if status == flate2::Status::StreamEnd {
            return Err(invalid("zlib stream end"));
        }
        // Room left in the buffer: nothing more is waiting to come out.
        if out.len() < out.capacity() {
            if input.is_empty() {
                return Ok(());
            }
            if consumed == 0 && produced == 0 {
                return Err(invalid("zlib data that cannot be read"));
            }
        }
    }
}
