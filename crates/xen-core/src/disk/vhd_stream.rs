//! A dynamic VHD made of a disk while it is sent.
//!
//! A dynamic VHD starts with the table of its blocks (2 MiB each), so which
//! blocks it holds is decided before the first byte: that is a [`VhdPlan`].
//! It also gives the exact length, which `PUT /import_raw_vdi` needs.
//!
//! The plan leaves out the blocks the image does not store, from its tables
//! alone. An image may also store zeros: a thick or flat disk stores all of
//! them. There are two ways:
//!
//! * Without [`VhdOptions::scan_zeros`] such blocks are sent. The disk's data
//!   is read once.
//! * With it, every stored block is read before the plan is made, up to its
//!   first byte that is not zero, and the blocks of zeros are left out. The
//!   zeros are read twice and the data hardly more than once; for a flat disk
//!   on a fast source and a slow link to the server that is the better way.
//!
//! Its layout: a copy of the footer, the header, the block table, the blocks
//! in the order of the disk, each after a bitmap saying that all its sectors
//! are there, and the footer. One block at a time is in memory.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use bytes::{Buf, Bytes};

use super::{BoxFuture, DiskError, DiskReader};
use crate::disk_image::{fixed_vhd_footer, round_up_mib};

/// The bytes of the disk a block holds.
const BLOCK: u64 = 2 << 20;
/// The bitmap before each block: a bit for each of its 4096 sectors.
const BITMAP: u64 = 512;
/// Where the block table is: after the footer's copy and the header.
const TABLE: u64 = 512 + 1024;
/// The largest disk of a VHD.
pub const MAX_VHD_SIZE: u64 = 2040 << 30;
/// How much is looked at between two chances to stop or tell progress.
const PLAN_STEP: u64 = 1 << 30;
/// How much is read at a time to find a byte that is not zero.
const SCAN_STEP: u64 = 256 << 10;

/// How to make the VHD.
#[derive(Debug, Clone, Copy, Default)]
pub struct VhdOptions {
    /// Read the stored blocks first and leave out those of zeros (see the
    /// module's description).
    pub scan_zeros: bool,
    /// The VHD's unique identifier.
    pub uuid: [u8; 16],
}

/// Which blocks the VHD of a disk holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VhdPlan {
    /// The disk's size, rounded up to a whole MiB.
    size: u64,
    /// The blocks sent, in order.
    blocks: Vec<u32>,
    uuid: [u8; 16],
}

impl VhdPlan {
    /// Looks at which blocks of `disk` to send. `progress` is told how many
    /// bytes of the disk have been looked at. Dropping the future stops it.
    pub async fn new(
        disk: &dyn DiskReader,
        options: VhdOptions,
        progress: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<Self, DiskError> {
        let source = disk.virtual_size();
        if source == 0 {
            return Err(DiskError::Empty);
        }
        if source > MAX_VHD_SIZE {
            return Err(DiskError::TooLargeForVhd(source));
        }
        let mut blocks: Vec<u32> = Vec::new();
        let mut at = 0;
        while at < source {
            let run = disk.run_at(at, PLAN_STEP.min(source - at)).await?;
            if run.len == 0 || run.len > source - at {
                return Err(DiskError::OutOfRange);
            }
            if run.allocated {
                let (first, last) = (at / BLOCK, (at + run.len - 1) / BLOCK);
                for block in first..=last {
                    // At most 2040 GiB / 2 MiB.
                    let block = block as u32;
                    if blocks.last() != Some(&block)
                        && (!options.scan_zeros || has_data(disk, block).await?)
                    {
                        blocks.push(block);
                    }
                }
            }
            at += run.len;
            progress(at);
            tokio::task::yield_now().await;
        }
        Ok(Self {
            size: round_up_mib(source),
            blocks,
            uuid: options.uuid,
        })
    }

    /// The size of the VHD's disk: the source's, rounded up to a whole MiB.
    /// The VDI must have this size.
    pub fn virtual_size(&self) -> u64 {
        self.size
    }

    /// The bytes of the disk that are sent.
    pub fn data_size(&self) -> u64 {
        self.blocks.len() as u64 * BLOCK
    }

    /// The exact length of the VHD.
    pub fn vhd_length(&self) -> u64 {
        TABLE + self.table_length() + self.blocks.len() as u64 * (BITMAP + BLOCK) + 512
    }

    fn table_length(&self) -> u64 {
        (self.size.div_ceil(BLOCK) * 4).next_multiple_of(512)
    }

    /// The VHD, read from `disk` while it is sent: the same disk the plan was
    /// made of.
    pub fn stream(self, disk: Arc<dyn DiskReader>) -> VhdStream {
        VhdStream {
            footer: self.footer(),
            disk,
            plan: self,
            next: Next::Start,
            reading: None,
            chunk: Bytes::new(),
        }
    }

    fn footer(&self) -> [u8; 512] {
        let mut f = fixed_vhd_footer(self.size, self.uuid);
        f[16..24].copy_from_slice(&512u64.to_be_bytes()); // the header
        f[60..64].copy_from_slice(&3u32.to_be_bytes()); // dynamic
        checksum(&mut f, 64);
        f
    }

    /// The footer's copy, the header and the block table.
    fn start(&self, footer: &[u8; 512]) -> Bytes {
        let mut out = Vec::with_capacity((TABLE + self.table_length()) as usize);
        out.extend_from_slice(footer);
        let mut h = [0u8; 1024];
        h[..8].copy_from_slice(b"cxsparse");
        h[8..16].copy_from_slice(&u64::MAX.to_be_bytes()); // nothing after it
        h[16..24].copy_from_slice(&TABLE.to_be_bytes());
        h[24..28].copy_from_slice(&0x0001_0000u32.to_be_bytes()); // version 1.0
        h[28..32].copy_from_slice(&(self.size.div_ceil(BLOCK) as u32).to_be_bytes());
        h[32..36].copy_from_slice(&(BLOCK as u32).to_be_bytes());
        checksum(&mut h, 36);
        out.extend_from_slice(&h);
        let table = out.len();
        out.resize(table + self.table_length() as usize, 0xff);
        // In sectors. The last is under 2^32: 1 044 480 blocks of 4097.
        let mut at = (TABLE + self.table_length()) / 512;
        for block in &self.blocks {
            let entry = table + *block as usize * 4;
            out[entry..entry + 4].copy_from_slice(&(at as u32).to_be_bytes());
            at += (BITMAP + BLOCK) / 512;
        }
        out.into()
    }
}

/// Whether a block of the disk holds a byte that is not zero.
async fn has_data(disk: &dyn DiskReader, block: u32) -> Result<bool, DiskError> {
    let start = u64::from(block) * BLOCK;
    let end = (start + BLOCK).min(disk.virtual_size());
    let mut at = start;
    while at < end {
        let n = SCAN_STEP.min(end - at);
        let bytes = disk.read_at(at, n as usize).await?;
        if !is_zero(&bytes) {
            return Ok(true);
        }
        at += n;
    }
    Ok(false)
}

fn is_zero(b: &[u8]) -> bool {
    let (words, rest) = b.as_chunks::<16>();
    words.iter().all(|w| u128::from_ne_bytes(*w) == 0) && rest.iter().all(|x| *x == 0)
}

/// Writes at `at` the VHD checksum of `b`: the complement of the sum of its
/// other bytes.
fn checksum(b: &mut [u8], at: usize) {
    b[at..at + 4].fill(0);
    let sum: u32 = b.iter().map(|x| u32::from(*x)).sum();
    b[at..at + 4].copy_from_slice(&(!sum).to_be_bytes());
}

enum Next {
    Start,
    /// The bitmap of the `n`th block sent, then the block.
    Bitmap(usize),
    Block(usize),
    Footer,
    End,
}

/// The bytes of a dynamic VHD, made as they are asked for: in pieces with
/// [`next_chunk`](Self::next_chunk), or as a [`tokio::io::AsyncRead`], whose
/// errors carry the [`DiskError`].
pub struct VhdStream {
    disk: Arc<dyn DiskReader>,
    plan: VhdPlan,
    footer: [u8; 512],
    next: Next,
    reading: Option<BoxFuture<'static, Result<Bytes, DiskError>>>,
    /// For `AsyncRead`: what is left of the last piece.
    chunk: Bytes,
}

impl VhdStream {
    /// The exact number of bytes of the whole VHD.
    pub fn vhd_length(&self) -> u64 {
        self.plan.vhd_length()
    }

    /// The next piece, of a block at most; `None` at the end. After an error
    /// there is nothing more. Dropping the future loses nothing.
    pub async fn next_chunk(&mut self) -> Option<Result<Bytes, DiskError>> {
        std::future::poll_fn(|cx| self.poll_chunk(cx)).await
    }

    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, DiskError>>> {
        let sent = |n: usize| {
            if n < self.plan.blocks.len() {
                Next::Bitmap(n)
            } else {
                Next::Footer
            }
        };
        let (chunk, next) = match self.next {
            Next::Start => (self.plan.start(&self.footer), sent(0)),
            Next::Bitmap(n) => (Bytes::from_static(&[0xff; BITMAP as usize]), Next::Block(n)),
            Next::Block(n) => {
                let start = u64::from(self.plan.blocks[n]) * BLOCK;
                let reading = self.reading.get_or_insert_with(|| {
                    let disk = self.disk.clone();
                    Box::pin(async move { read_block(&*disk, start).await })
                });
                let read = ready!(reading.as_mut().poll(cx));
                self.reading = None;
                match read {
                    Ok(bytes) => (bytes, sent(n + 1)),
                    Err(e) => {
                        self.next = Next::End;
                        return Poll::Ready(Some(Err(e)));
                    }
                }
            }
            Next::Footer => (Bytes::copy_from_slice(&self.footer), Next::End),
            Next::End => return Poll::Ready(None),
        };
        self.next = next;
        Poll::Ready(Some(Ok(chunk)))
    }
}

/// The block at `start`, with zeros after the end of the disk.
async fn read_block(disk: &dyn DiskReader, start: u64) -> Result<Bytes, DiskError> {
    let len = BLOCK.min(disk.virtual_size().saturating_sub(start));
    let bytes = disk.read_at(start, len as usize).await?;
    if bytes.len() as u64 == BLOCK {
        return Ok(bytes);
    }
    let mut whole = Vec::with_capacity(BLOCK as usize);
    whole.extend_from_slice(&bytes);
    whole.resize(BLOCK as usize, 0);
    Ok(whole.into())
}

impl tokio::io::AsyncRead for VhdStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        while self.chunk.is_empty() {
            match ready!(self.poll_chunk(cx)) {
                Some(chunk) => self.chunk = chunk?,
                None => return Poll::Ready(Ok(())),
            }
        }
        let n = self.chunk.len().min(buf.remaining());
        buf.put_slice(&self.chunk[..n]);
        self.chunk.advance(n);
        Poll::Ready(Ok(()))
    }
}
