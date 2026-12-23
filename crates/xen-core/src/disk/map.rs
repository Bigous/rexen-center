//! What the readers share: finding where each piece of a disk is, reading
//! and unpacking it, and a cache of table pages and unpacked clusters.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;

use super::source::{holds, read_exact};
use super::{BoxFuture, ByteSource, DiskError, DiskFormat, DiskReader, Run};

/// The piece of a table read and kept at once.
const PAGE: u64 = 64 << 10;
/// The bytes of table pages kept for one disk.
pub(super) const TABLE_CACHE: usize = 4 << 20;
/// The bytes of unpacked clusters kept for one disk.
pub(super) const UNPACKED_CACHE: usize = 8 << 20;

/// Where a piece of the disk is.
pub(super) enum Place<P> {
    /// Nowhere: it reads as zeros.
    Zero,
    /// As it is, at `offset` of the source `id`.
    File { id: u32, offset: u64 },
    /// `skip` bytes into the unpacked `unit`.
    Packed { unit: P, skip: usize },
}

pub(super) struct Piece<P> {
    pub len: u64,
    pub place: Place<P>,
}

/// What each format gives; [`Mapped`] makes a [`DiskReader`] of it.
pub(super) trait Map: Send + Sync {
    /// A compressed piece of the disk.
    type Packed: Send + Sync;

    fn size(&self) -> u64;

    fn source(&self, id: u32) -> &dyn ByteSource;

    /// Where the piece at `offset` is; its length is from 1 to `max`. A
    /// place in a source has been checked to lie inside it. `offset + max`
    /// is inside the disk and `max` is not 0.
    fn map(
        &self,
        offset: u64,
        max: u64,
    ) -> impl Future<Output = Result<Piece<Self::Packed>, DiskError>> + Send;

    /// The unpacked bytes, at least as many as the pieces mapped into it need.
    fn unpack(
        &self,
        packed: &Self::Packed,
    ) -> impl Future<Output = Result<Bytes, DiskError>> + Send;
}

/// The disk a [`Map`] describes.
pub(super) struct Mapped<M> {
    format: DiskFormat,
    map: M,
}

impl<M: Map> Mapped<M> {
    pub fn new(format: DiskFormat, map: M) -> Self {
        Self { format, map }
    }

    async fn read(&self, offset: u64, len: usize) -> Result<Bytes, DiskError> {
        if offset
            .checked_add(len as u64)
            .is_none_or(|end| end > self.map.size())
        {
            return Err(DiskError::OutOfRange);
        }
        let mut out = Vec::new();
        let mut done = 0;
        while done < len {
            let piece = self
                .map
                .map(offset + done as u64, (len - done) as u64)
                .await?;
            let n = piece.len as usize;
            let bytes = match piece.place {
                Place::Zero => None,
                Place::File { id, offset } => {
                    Some(read_exact(self.map.source(id), offset, n).await?)
                }
                Place::Packed { unit, skip } => {
                    let unpacked = self.map.unpack(&unit).await?;
                    if unpacked.len() < skip + n {
                        return Err(DiskError::corrupt("a compressed piece is too short"));
                    }
                    Some(unpacked.slice(skip..skip + n))
                }
            };
            if n == len {
                // One piece: nothing to copy.
                return Ok(bytes.unwrap_or_else(|| vec![0; len].into()));
            }
            if out.is_empty() {
                out = vec![0; len];
            }
            if let Some(b) = bytes {
                out[done..done + n].copy_from_slice(&b);
            }
            done += n;
        }
        Ok(out.into())
    }

    async fn run(&self, offset: u64, max: u64) -> Result<Run, DiskError> {
        let size = self.map.size();
        if offset >= size || max == 0 {
            return Err(DiskError::OutOfRange);
        }
        let max = max.min(size - offset);
        let mut run: Option<Run> = None;
        let mut steps = 0u32;
        while run.is_none_or(|r| r.len < max) {
            let len = run.map_or(0, |r| r.len);
            let piece = self.map.map(offset + len, max - len).await?;
            let allocated = !matches!(piece.place, Place::Zero);
            if run.is_some_and(|r| r.allocated != allocated) {
                break;
            }
            run = Some(Run {
                len: len + piece.len,
                allocated,
            });
            // Tables in the cache never wait: let other tasks run.
            steps += 1;
            if steps.is_multiple_of(4096) {
                tokio::task::yield_now().await;
            }
        }
        run.ok_or(DiskError::OutOfRange)
    }
}

impl<M: Map> DiskReader for Mapped<M> {
    fn format(&self) -> DiskFormat {
        self.format
    }

    fn virtual_size(&self) -> u64 {
        self.map.size()
    }

    fn read_at<'a>(&'a self, offset: u64, len: usize) -> BoxFuture<'a, Result<Bytes, DiskError>> {
        Box::pin(self.read(offset, len))
    }

    fn run_at<'a>(&'a self, offset: u64, max: u64) -> BoxFuture<'a, Result<Run, DiskError>> {
        Box::pin(self.run(offset, max))
    }
}

/// The pieces used last, by source and offset, up to a number of bytes.
pub(super) struct Cache {
    budget: usize,
    kept: Mutex<Kept>,
}

#[derive(Default)]
struct Kept {
    /// Each piece with when it was last used.
    pieces: HashMap<(u32, u64), (Bytes, u64)>,
    bytes: usize,
    clock: u64,
}

impl Cache {
    pub fn new(budget: usize) -> Self {
        Self {
            budget,
            kept: Mutex::default(),
        }
    }

    pub fn get(&self, id: u32, offset: u64) -> Option<Bytes> {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        kept.clock += 1;
        let now = kept.clock;
        let (bytes, used) = kept.pieces.get_mut(&(id, offset))?;
        *used = now;
        Some(bytes.clone())
    }

    /// Keeps `bytes`, and forgets the pieces not used for longest when there
    /// are too many (the last one put in always stays).
    pub fn put(&self, id: u32, offset: u64, bytes: Bytes) {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        kept.clock += 1;
        let now = kept.clock;
        kept.bytes += bytes.len();
        if let Some((old, _)) = kept.pieces.insert((id, offset), (bytes, now)) {
            kept.bytes -= old.len();
        }
        while kept.bytes > self.budget && kept.pieces.len() > 1 {
            let Some(oldest) = kept
                .pieces
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| *k)
            else {
                break;
            };
            if let Some((old, _)) = kept.pieces.remove(&oldest) {
                kept.bytes -= old.len();
            }
        }
    }

    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.kept.lock().unwrap().bytes
    }
}

/// The tables of one source, read by pages through a cache.
pub(super) struct Tables {
    pub source: Arc<dyn ByteSource>,
    id: u32,
    cache: Arc<Cache>,
}

impl Tables {
    pub fn new(source: Arc<dyn ByteSource>, id: u32, cache: Arc<Cache>) -> Self {
        Self { source, id, cache }
    }

    /// Whether the file holds the `len` bytes at `offset`.
    pub fn holds(&self, offset: u64, len: u64) -> bool {
        holds(&*self.source, offset, len)
    }

    /// Entries of `size` bytes of the table at `table` (a multiple of 512),
    /// from the one numbered `first`: at least one and at most `max`, as many
    /// as are in one page.
    pub async fn entries(
        &self,
        table: u64,
        first: u64,
        size: u64,
        max: u64,
    ) -> Result<Bytes, DiskError> {
        let at = first
            .checked_mul(size)
            .and_then(|o| o.checked_add(table))
            .filter(|at| self.holds(*at, size))
            .ok_or_else(|| DiskError::corrupt("a table lies past the end of the file"))?;
        let start = at / PAGE * PAGE;
        let page = match self.cache.get(self.id, start) {
            Some(page) => page,
            None => {
                let len = PAGE.min(self.source.len() - start) as usize;
                let page = read_exact(&*self.source, start, len).await?;
                self.cache.put(self.id, start, page.clone());
                page
            }
        };
        let skip = (at - start) as usize;
        let n = ((page.len() - skip) as u64 / size).min(max);
        // Tables start at multiples of 512, so no entry is on two pages.
        Ok(page.slice(skip..skip + (n * size) as usize))
    }
}
