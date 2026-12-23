//! Unpacking one compressed grain or cluster, into a buffer of a known size.

use bytes::Bytes;

use super::DiskError;

/// How a piece is compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Packing {
    /// Deflate with zlib's header and checksum (VMDK).
    Zlib,
    /// Deflate alone (qcow2).
    Deflate,
    /// zstd (qcow2).
    Zstd,
}

/// The largest zstd window accepted: the 8 MiB the format's specification
/// asks decoders to take. A cluster is at most 2 MiB.
const ZSTD_WINDOW: u64 = 8 << 20;

/// Unpacks `packed`, which holds at most `max` bytes, on a blocking thread.
/// The bytes after the first `max` are never made: a VMDK grain with more is
/// refused, and a qcow2 cluster ends there.
pub(super) async fn unpack(
    packing: Packing,
    packed: Bytes,
    max: usize,
) -> Result<Bytes, DiskError> {
    tokio::task::spawn_blocking(move || match packing {
        Packing::Zlib => inflate(&packed, true, max + 1).filter(|b| b.len() <= max),
        Packing::Deflate => inflate(&packed, false, max),
        Packing::Zstd => zstd(&packed, max),
    })
    .await
    // A panic of a decoder on bad data is bad data too.
    .ok()
    .flatten()
    .map(Bytes::from)
    .ok_or_else(|| DiskError::corrupt("compressed data cannot be read"))
}

/// Up to `max` bytes of the stream; `None` when it is damaged or ends before
/// both its end and `max`.
fn inflate(packed: &[u8], zlib: bool, max: usize) -> Option<Vec<u8>> {
    let mut d = flate2::Decompress::new(zlib);
    let mut out = vec![0; max];
    loop {
        let (read, made) = (d.total_in() as usize, d.total_out() as usize);
        if made == max {
            return Some(out);
        }
        let status = d
            .decompress(
                packed.get(read..)?,
                &mut out[made..],
                flate2::FlushDecompress::None,
            )
            .ok()?;
        if status == flate2::Status::StreamEnd {
            out.truncate(d.total_out() as usize);
            return Some(out);
        }
        if (d.total_in() as usize, d.total_out() as usize) == (read, made) {
            return None;
        }
    }
}

/// The first `max` bytes of the frame; `None` when it is damaged or shorter.
fn zstd(packed: &[u8], max: usize) -> Option<Vec<u8>> {
    let mut decoder = ruzstd::decoding::FrameDecoder::new();
    decoder.set_max_window_size(ZSTD_WINDOW);
    let mut stream = ruzstd::decoding::StreamingDecoder::new_with_decoder(packed, decoder).ok()?;
    let mut out = vec![0; max];
    std::io::Read::read_exact(&mut stream, &mut out).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bombs_stop_at_the_size_asked_for() {
        use std::io::Write;
        let zeros = vec![0; 4 << 20];
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        z.write_all(&zeros).unwrap();
        let z = z.finish().unwrap();
        assert!(z.len() < 8192);
        assert_eq!(inflate(&z, true, 65536).unwrap().len(), 65536);
        let mut d = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
        d.write_all(&zeros).unwrap();
        assert_eq!(
            inflate(&d.finish().unwrap(), false, 512).unwrap().len(),
            512
        );

        // A zstd frame of `n` blocks of 128 KiB of one byte, 4 bytes each.
        let bomb = |window: u8, n: usize| {
            let mut f = vec![0x28, 0xb5, 0x2f, 0xfd, 0, window];
            for i in 0..n {
                let h = u32::from(i + 1 == n) | (1 << 1) | ((128 << 10) << 3);
                f.extend_from_slice(&h.to_le_bytes()[..3]);
                f.push(7);
            }
            f
        };
        // Windows of 8 MiB and of 128 MiB.
        assert_eq!(zstd(&bomb(13 << 3, 100_000), 65536).unwrap(), [7; 65536]);
        assert_eq!(zstd(&bomb(17 << 3, 4), 65536), None);
        assert_eq!(zstd(&bomb(13 << 3, 1), 1 << 20), None);
    }
}
