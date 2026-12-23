//! Sending a disk to a new VDI: `VDI.create`, then `PUT /import_raw_vdi`
//! with a task followed to its end.
//!
//! What is sent is either the bytes of a file as they are (a raw image, a
//! VHD), or a disk of another hypervisor read through a [`DiskReader`] and
//! made a dynamic VHD on the way ([`crate::disk::vhd_stream`]), so that its
//! holes and zeros are not transferred. A disk larger than a VHD holds
//! (2040 GiB) is sent whole, as raw bytes.

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::{Buf, Bytes};
use tokio::io::AsyncReadExt;
use xapi::{Ref, Session, Sr, Vdi, VdiType};

use crate::backend::{ConnectionId, Shared};
use crate::disk::vhd_stream::{VhdOptions, VhdPlan};
use crate::disk::{DiskError, DiskReader};
use crate::disk_image::{ImageFormat, round_up_mib};
use crate::operations::TaskOutcome;
use crate::ovf_run::errors;
use crate::storage_run::model;
use crate::xva_run::CancelFlag;

/// Of an upload's progress, the part of reading the source first.
const READING: f64 = 0.3;
/// Blocks (2 MiB) of a remote disk read at once.
const REMOTE_BLOCKS: usize = 4;
/// Raw bytes read at a time from a [`DiskReader`].
const RAW_STEP: u64 = 1 << 20;

fn client_error(code: &str, params: &[&str]) -> TaskOutcome {
    TaskOutcome::Failed(crate::storage::client_error(code, params))
}

/// The failure of a disk of another hypervisor: the file, which problem
/// ([`DiskError::key`]), its detail.
pub fn disk_failure(file: &str, e: &DiskError) -> xapi::Error {
    let (key, detail) = e.key();
    crate::storage::client_error(errors::DISK_UNREADABLE, &[file, key, &detail])
}

/// Where the bytes come from.
pub(crate) enum DiskData {
    /// `length` bytes at `offset` of a file.
    File {
        path: PathBuf,
        offset: u64,
        length: u64,
        format: ImageFormat,
    },
    /// A disk of another hypervisor, in a local file.
    Reader(Arc<dyn DiskReader>),
    /// One on a server, where asking takes long: several blocks at once.
    Remote(Arc<dyn DiskReader>),
}

/// A disk to make.
pub(crate) struct NewDisk {
    pub label: String,
    pub description: String,
    /// The least size of the VDI, in bytes.
    pub size: u64,
    /// The file it comes from, for messages.
    pub file: String,
    pub sr: Ref<Sr>,
    pub data: DiskData,
}

/// What an upload tells while it runs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum UploadEvent {
    /// The VDI is being made.
    Preparing,
    /// The source is read to find its data.
    Reading,
    /// The disk is sent.
    Sending,
    /// How far the whole is, from 0 to 1.
    Progress(f64),
}

pub(crate) type Report = Arc<dyn Fn(UploadEvent) + Send + Sync>;

/// What an upload works with.
pub(crate) struct Uploader<'a> {
    pub shared: &'a Arc<Shared>,
    pub connection: ConnectionId,
    pub session: &'a Session,
    pub cancel: &'a Arc<CancelFlag>,
}

impl Uploader<'_> {
    /// Makes the VDI and fills it. The VDI is in `made` from the moment it
    /// exists, for the caller to destroy when something fails.
    pub async fn send(
        &self,
        disk: NewDisk,
        report: &Report,
        made: &mut Vec<Ref<Vdi>>,
    ) -> Result<Ref<Vdi>, TaskOutcome> {
        let s = self.session;
        let m = model(self.shared, self.connection);
        let held = match &disk.data {
            DiskData::File { format, length, .. } if *format != ImageFormat::Vhd => *length,
            DiskData::File { .. } => 0,
            DiskData::Reader(r) | DiskData::Remote(r) => r.virtual_size(),
        };
        let size = round_up_mib(disk.size.max(held));
        report(UploadEvent::Preparing);
        if let Some(r) = m.srs.get(&disk.sr) {
            let free = (r.physical_size - r.physical_utilisation).max(0) as u64;
            if r.physical_size > 0 && size > free {
                return Err(client_error(
                    errors::OVF_SR_SPACE,
                    &[
                        &r.name_label,
                        &crate::format::disk_size(size as i64),
                        &disk.label,
                    ],
                ));
            }
        }
        // The source is looked at before anything is made.
        let source = self.open(&disk, report).await?;
        let record = xapi::VdiRecord {
            name_label: disk.label.clone(),
            name_description: disk.description.clone(),
            sr: disk.sr.clone(),
            virtual_size: size as i64,
            r#type: VdiType::User,
            sharable: false,
            read_only: false,
            managed: true,
            on_boot: xapi::OnBoot::Persist,
            snapshot_time: xapi::DateTime("19700101T00:00:00Z".to_owned()),
            ..Default::default()
        };
        let vdi = xapi::vdi::create(s, &record)
            .await
            .map_err(TaskOutcome::Failed)?;
        made.push(vdi.clone());
        self.fill(&disk, source, &vdi, report).await?;
        Ok(vdi)
    }

    async fn open(&self, disk: &NewDisk, report: &Report) -> Result<Source, TaskOutcome> {
        match &disk.data {
            DiskData::File {
                path,
                offset,
                length,
                format,
            } => {
                let failed = |e: std::io::Error| {
                    client_error(errors::OVF_FILE_ERROR, &[&disk.file, &e.to_string()])
                };
                let mut file = tokio::fs::File::open(path).await.map_err(failed)?;
                tokio::io::AsyncSeekExt::seek(&mut file, std::io::SeekFrom::Start(*offset))
                    .await
                    .map_err(failed)?;
                Ok(Source {
                    reader: Box::new(file.take(*length)),
                    length: *length,
                    format: format.transfer_format(),
                    from: 0.0,
                })
            }
            DiskData::Reader(reader) | DiskData::Remote(reader) => {
                report(UploadEvent::Reading);
                let total = reader.virtual_size().max(1) as f64;
                let looked = {
                    let report = report.clone();
                    move |bytes: u64| {
                        report(UploadEvent::Progress(READING * bytes as f64 / total));
                    }
                };
                let options = VhdOptions {
                    scan_zeros: true,
                    uuid: random_uuid(),
                    at_once: match disk.data {
                        DiskData::Remote(_) => REMOTE_BLOCKS,
                        _ => 1,
                    },
                };
                let planned = tokio::select! {
                    p = VhdPlan::new(&**reader, options, &looked) => p,
                    () = self.cancel.wait() => return Err(TaskOutcome::Cancelled),
                };
                match planned {
                    Ok(plan) => Ok(Source {
                        length: plan.vhd_length(),
                        reader: Box::new(plan.stream(reader.clone())),
                        format: "vhd",
                        from: READING,
                    }),
                    Err(DiskError::TooLargeForVhd(length)) => Ok(Source {
                        length,
                        reader: Box::new(RawStream::new(reader.clone())),
                        format: "raw",
                        from: 0.0,
                    }),
                    Err(e) => Err(TaskOutcome::Failed(disk_failure(&disk.file, &e))),
                }
            }
        }
    }

    async fn fill(
        &self,
        disk: &NewDisk,
        source: Source,
        vdi: &Ref<Vdi>,
        report: &Report,
    ) -> Result<(), TaskOutcome> {
        let (s, shared) = (self.session, self.shared);
        let uuid = xapi::vdi::get_uuid(s, vdi)
            .await
            .map_err(TaskOutcome::Failed)?;
        // The server that has the storage, else the coordinator.
        let m = model(shared, self.connection);
        let host = m
            .srs
            .get(&disk.sr)
            .and_then(|r| crate::objects::sr_home(&m, r))
            .cloned()
            .or_else(|| m.pool().map(|(_, p)| p.master.clone()))
            .unwrap_or_default();
        let (client, _) = crate::pool_run::transfer_client(
            shared,
            self.connection,
            &host,
            shared.options.transfer_timeout,
        )
        .map_err(TaskOutcome::Failed)?;
        let task = xapi::task::create(
            s,
            "import_raw_vdi_task",
            &format!("Importing disk {} to VDI {uuid}", disk.file),
        )
        .await
        .map_err(TaskOutcome::Failed)?;
        report(UploadEvent::Sending);
        let Source {
            reader,
            length,
            format,
            from,
        } = source;
        let reader: Reader = match shared.options.transfer_faults.short_read_after {
            Some(n) => Box::new(reader.take(n.min(length))),
            None => reader,
        };
        let sent = {
            let (report, total) = (report.clone(), length.max(1) as f64);
            Arc::new(move |bytes: u64| {
                let f = (bytes as f64 / total).min(1.0);
                report(UploadEvent::Progress(from + (1.0 - from) * f));
            }) as Arc<dyn Fn(u64) + Send + Sync>
        };
        let cancelled = {
            let cancel = self.cancel.clone();
            Arc::new(move || cancel.is_set()) as Arc<dyn Fn() -> bool + Send + Sync>
        };
        let session_ref = s.session_ref().as_str().to_owned();
        let params = [
            ("session_id", session_ref.as_str()),
            ("task_id", task.as_str()),
            ("vdi", uuid.as_str()),
            ("format", format),
        ];
        let buffer = shared.options.transfer_buffer.max(1);
        let uploaded = tokio::select! {
            r = client.put_reader("import_raw_vdi", &params, reader, length, buffer, sent, cancelled) => r,
            () = self.cancel.wait() => Err(xapi::Error::Cancelled),
        };
        let followed = crate::backup_run::end_task(shared, s, &task, uploaded.is_ok()).await;
        if self.cancel.is_set() {
            return Err(TaskOutcome::Cancelled);
        }
        match (uploaded, followed) {
            (Ok(()), TaskOutcome::Succeeded) => Ok(()),
            (Ok(()), other) => Err(other),
            (Err(xapi::Error::Cancelled), _) => Err(TaskOutcome::Cancelled),
            // The source failed, not the server.
            (Err(xapi::Error::Io(e)), _) => Err(match disk_error_of(&e) {
                Some(d) => TaskOutcome::Failed(disk_failure(&disk.file, d)),
                None if !matches!(disk.data, DiskData::File { .. }) => {
                    TaskOutcome::Failed(disk_failure(&disk.file, &DiskError::Io(e)))
                }
                None => client_error(errors::OVF_FILE_ERROR, &[&disk.file, &e.to_string()]),
            }),
            (Err(_), TaskOutcome::Failed(server)) => Err(TaskOutcome::Failed(server)),
            (Err(e), _) => Err(client_error(
                errors::OVF_IMPORT_FAILED,
                &[&disk.file, &e.to_string()],
            )),
        }
    }
}

type Reader = Box<dyn tokio::io::AsyncRead + Unpin + Send>;

struct Source {
    reader: Reader,
    length: u64,
    /// `format` of `/import_raw_vdi`.
    format: &'static str,
    /// The progress made before the first byte is sent.
    from: f64,
}

/// The [`DiskError`] an `io::Error` carries.
fn disk_error_of(e: &std::io::Error) -> Option<&DiskError> {
    e.get_ref()?.downcast_ref()
}

fn random_uuid() -> [u8; 16] {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 16];
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    b
}

type Reading = Pin<Box<dyn Future<Output = Result<Bytes, DiskError>> + Send>>;

/// The bytes of a disk, in order.
struct RawStream {
    disk: Arc<dyn DiskReader>,
    at: u64,
    chunk: Bytes,
    reading: Option<Reading>,
}

impl RawStream {
    fn new(disk: Arc<dyn DiskReader>) -> Self {
        Self {
            disk,
            at: 0,
            chunk: Bytes::new(),
            reading: None,
        }
    }
}

impl tokio::io::AsyncRead for RawStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        while self.chunk.is_empty() {
            let left = self.disk.virtual_size() - self.at;
            if left == 0 {
                return Poll::Ready(Ok(()));
            }
            let (disk, at) = (self.disk.clone(), self.at);
            let reading = self.reading.get_or_insert_with(|| {
                Box::pin(async move { disk.read_at(at, RAW_STEP.min(left) as usize).await })
            });
            let read = std::task::ready!(reading.as_mut().poll(cx));
            self.reading = None;
            self.chunk = read?;
            self.at += self.chunk.len() as u64;
        }
        let n = self.chunk.len().min(buf.remaining());
        buf.put_slice(&self.chunk[..n]);
        self.chunk.advance(n);
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_raw_stream_is_the_disk() {
        let bytes: Vec<u8> = (0..(3 << 20) + 512u32).map(|i| (i % 251) as u8).collect();
        let disk = crate::disk::open_raw(Arc::new(Bytes::from(bytes.clone()))).unwrap();
        let mut out = Vec::new();
        RawStream::new(disk).read_to_end(&mut out).await.unwrap();
        assert!(out == bytes);
    }
}
