//! Reading files of a datastore over HTTPS.
//!
//! ESXi and vCenter serve them at
//! `/folder/<path>?dcPath=<datacenter>&dsName=<datastore>`, with the cookie
//! of the SOAP session. On an ESXi host the datacenter is always
//! `ha-datacenter`; on a vCenter it is the inventory path, with its folders.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use reqwest::header::{CONTENT_LENGTH, CONTENT_RANGE, HeaderMap};
use reqwest::{Method, Response};

use crate::client::{Client, Shared};
use crate::error::{Error, Result};

/// The datacenter path of every ESXi host.
pub(crate) const ESXI_DATACENTER: &str = "ha-datacenter";
/// Received bytes that count as progress and start the retry count again.
const PROGRESS: u64 = 64 * 1024;
const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);

/// Where a file is: enough to read it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DatastoreLocation {
    /// Inventory path of the datacenter, such as `Folder/DC1`, as the server
    /// names it (`%2f` for a slash in a name).
    pub datacenter_path: String,
    /// Name of the datastore, as the server names it.
    pub datastore: String,
    /// Path of the file in the datastore, such as `vm/vm.vmdk`.
    pub path: String,
}

impl DatastoreLocation {
    /// The file `name` in the same folder.
    pub fn sibling(&self, name: &str) -> Self {
        let path = match self.path.rsplit_once('/') {
            Some((folder, _)) => format!("{folder}/{name}"),
            None => name.to_owned(),
        };
        Self {
            path,
            ..self.clone()
        }
    }

    /// The path and query for `/folder`.
    ///
    /// The server decodes the two inventory names twice (found by libvirt,
    /// commit 6c9d2591c668: `datastore2+` is only found as `%252B`). Only `%`
    /// and `+` change in the second pass, so only these are encoded twice:
    /// that is the same for a server that decodes once and the usual names.
    fn url_path(&self) -> Result<String> {
        let bad = |part: &str| part.is_empty() || part == "." || part == "..";
        if self.path.split('/').any(bad) || self.datastore.is_empty() {
            return Err(Error::BadDatastorePath(self.to_string()));
        }
        let path: Vec<String> = self.path.split('/').map(percent_encode).collect();
        let twice = |s: &str| percent_encode(&s.replace('%', "%25").replace('+', "%2B"));
        Ok(format!(
            "/folder/{}?dcPath={}&dsName={}",
            path.join("/"),
            twice(&self.datacenter_path),
            twice(&self.datastore)
        ))
    }
}

impl fmt::Display for DatastoreLocation {
    /// The usual form: `[datastore] folder/file`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.datastore, self.path)
    }
}

/// Splits `[datastore] folder/file`.
pub(crate) fn split_datastore_path(text: &str) -> Option<(&str, &str)> {
    let (datastore, path) = text.strip_prefix('[')?.split_once(']')?;
    let path = path.strip_prefix(' ').unwrap_or(path);
    (!datastore.is_empty() && !path.is_empty()).then_some((datastore, path))
}

/// Encodes everything but letters, digits and `-._~`.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A file of a datastore, open for reading.
///
/// It keeps the session alive: the logout on drop waits for the last file.
/// Cheap to clone; reads can run at the same time.
#[derive(Clone)]
pub struct DatastoreFile {
    shared: Arc<Shared>,
    location: Arc<DatastoreLocation>,
    url: Arc<str>,
    len: u64,
}

impl fmt::Debug for DatastoreFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DatastoreFile")
            .field("location", &self.location)
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Opens a file and asks for its size.
    pub async fn open_file(&self, location: &DatastoreLocation) -> Result<DatastoreFile> {
        let url = format!("{}{}", self.shared.base_url(), location.url_path()?);
        let mut file = DatastoreFile {
            shared: self.shared.clone(),
            location: Arc::new(location.clone()),
            url: url.into(),
            len: 0,
        };
        let mut retry = Retry::default();
        file.len = loop {
            match file.ask_len().await {
                Ok(len) => break len,
                Err(e) => retry.after(&file, 0, e).await?,
            }
        };
        Ok(file)
    }
}

impl DatastoreFile {
    /// Size in bytes. For a thin flat extent this is its full size.
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Where the file is.
    pub fn location(&self) -> &DatastoreLocation {
        &self.location
    }

    /// Reads `len` bytes from `offset`; fewer only at the end of the file
    /// (none past it). A dropped connection is resumed where it stopped, see
    /// [`crate::ConnectOptions::retries`].
    pub async fn read_at(&self, offset: u64, len: usize) -> Result<Bytes> {
        let mut stream = self.stream(offset, len as u64);
        let Some(first) = stream.next().await? else {
            return Ok(Bytes::new());
        };
        if stream.remaining() == 0 {
            return Ok(first);
        }
        // Grown as data comes, so that a wrong size does not allocate.
        let mut out = BytesMut::from(first);
        while let Some(chunk) = stream.next().await? {
            out.extend_from_slice(&chunk);
        }
        Ok(out.freeze())
    }

    /// Reads up to `len` bytes from `offset` in one go, in pieces as they
    /// come from the network: the fastest way to read a large file. Resumes
    /// like [`DatastoreFile::read_at`].
    pub fn stream(&self, offset: u64, len: u64) -> DatastoreStream {
        DatastoreStream {
            file: self.clone(),
            offset: offset.min(self.len),
            end: offset.saturating_add(len).min(self.len),
            response: None,
            retry: Retry::default(),
        }
    }

    fn name(&self) -> String {
        self.location.to_string()
    }

    async fn ask_len(&self) -> Result<u64> {
        let response = self
            .shared
            .file_request(Method::HEAD, &self.url, None)
            .await?;
        let status = response.status().as_u16();
        if status == 200
            && let Some(len) = header_number(response.headers(), CONTENT_LENGTH.as_str())
        {
            return Ok(len);
        }
        if !matches!(status, 200 | 405 | 501) {
            return Err(self.status_error(status));
        }
        // No usable HEAD: a range tells the size as well.
        let response = self
            .shared
            .file_request(Method::GET, &self.url, Some((0, 0)))
            .await?;
        let status = response.status().as_u16();
        match (status, content_range(response.headers())) {
            (206, Some(ContentRange { total: Some(t), .. })) => Ok(t),
            (416, _) => Ok(0),
            (200 | 206, _) => Err(Error::RangeIgnored { file: self.name() }),
            _ => Err(self.status_error(status)),
        }
    }

    /// Asks for the bytes from `start` up to (not including) `end`, and
    /// checks that the answer is really about them.
    async fn request(&self, start: u64, end: u64) -> Result<Response> {
        let response = self
            .shared
            .file_request(Method::GET, &self.url, Some((start, end - 1)))
            .await?;
        let changed = || Error::FileChanged { file: self.name() };
        let ignored = || Error::RangeIgnored { file: self.name() };
        match response.status().as_u16() {
            206 => match content_range(response.headers()) {
                Some(r) if r.total.is_some_and(|t| t != self.len) => Err(changed()),
                Some(r) if r.start == start => Ok(response),
                _ => Err(ignored()),
            },
            // The whole file, which is right only if that was asked for.
            200 if start == 0 && end == self.len => {
                match header_number(response.headers(), CONTENT_LENGTH.as_str()) {
                    Some(len) if len != self.len => Err(changed()),
                    _ => Ok(response),
                }
            }
            200 => Err(ignored()),
            416 => Err(changed()),
            status => Err(self.status_error(status)),
        }
    }

    fn status_error(&self, status: u16) -> Error {
        match status {
            401 => Error::SessionExpired,
            403 => Error::NoPermission { privilege: None },
            404 => Error::FileNotFound { file: self.name() },
            _ => Error::Http {
                status,
                file: self.name(),
            },
        }
    }
}

/// Counts failures and waits between tries.
#[derive(Debug, Default)]
struct Retry {
    failures: u32,
    /// Bytes received since the last failure.
    progress: u64,
}

impl Retry {
    fn received(&mut self, bytes: usize) {
        self.progress = self.progress.saturating_add(bytes as u64);
        if self.progress >= PROGRESS {
            self.failures = 0;
        }
    }

    /// Waits if `error` may go away, else returns it.
    async fn after(&mut self, file: &DatastoreFile, offset: u64, error: Error) -> Result<()> {
        if !error.is_transient() {
            return Err(error);
        }
        let options = &file.shared.options;
        if self.failures >= options.retries {
            return Err(match error {
                // Says enough on its own.
                Error::Http { .. } => error,
                last => Error::Interrupted {
                    file: file.name(),
                    offset,
                    attempts: self.failures + 1,
                    last: Box::new(last),
                },
            });
        }
        let delay = options
            .retry_delay
            .saturating_mul(1 << self.failures.min(16))
            .min(MAX_RETRY_DELAY);
        self.failures += 1;
        self.progress = 0;
        tracing::debug!(
            offset,
            attempt = self.failures,
            "reading a datastore file failed, trying again: {error}"
        );
        tokio::time::sleep(delay).await;
        Ok(())
    }
}

/// A sequential read of a [`DatastoreFile`].
pub struct DatastoreStream {
    file: DatastoreFile,
    offset: u64,
    end: u64,
    response: Option<Response>,
    retry: Retry,
}

impl fmt::Debug for DatastoreStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DatastoreStream")
            .field("file", &self.file)
            .field("offset", &self.offset)
            .field("end", &self.end)
            .finish_non_exhaustive()
    }
}

impl DatastoreStream {
    /// Where in the file the next piece starts.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Bytes still to come.
    pub fn remaining(&self) -> u64 {
        self.end - self.offset
    }

    /// The next piece, `None` at the end. Never an empty piece. Dropping the
    /// future does not lose data.
    pub async fn next(&mut self) -> Result<Option<Bytes>> {
        while self.offset < self.end {
            match self.piece().await {
                Ok(mut piece) => {
                    let left = usize::try_from(self.remaining()).unwrap_or(usize::MAX);
                    piece.truncate(left);
                    if piece.is_empty() {
                        continue;
                    }
                    self.offset += piece.len() as u64;
                    self.retry.received(piece.len());
                    if self.offset == self.end {
                        self.response = None;
                    }
                    return Ok(Some(piece));
                }
                Err(e) => {
                    self.response = None;
                    self.retry.after(&self.file, self.offset, e).await?;
                }
            }
        }
        Ok(None)
    }

    async fn piece(&mut self) -> Result<Bytes> {
        let shared = &self.file.shared;
        let response = match &mut self.response {
            Some(r) => r,
            none => none.insert(self.file.request(self.offset, self.end).await?),
        };
        tokio::time::timeout(shared.options.stall_timeout, response.chunk())
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|e| shared.transport_error(e))?
            .ok_or(Error::ClosedEarly)
    }
}

struct ContentRange {
    start: u64,
    /// `None` if the server does not say (`*`).
    total: Option<u64>,
}

/// Reads `Content-Range: bytes 0-99/1234`.
fn content_range(headers: &HeaderMap) -> Option<ContentRange> {
    let text = headers.get(CONTENT_RANGE)?.to_str().ok()?.trim();
    let (range, total) = text.strip_prefix("bytes")?.trim().split_once('/')?;
    let (start, _) = range.split_once('-')?;
    Some(ContentRange {
        start: start.trim().parse().ok()?,
        total: total.trim().parse().ok(),
    })
}

fn header_number(headers: &HeaderMap, name: &str) -> Option<u64> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn location(dc: &str, ds: &str, path: &str) -> DatastoreLocation {
        DatastoreLocation {
            datacenter_path: dc.into(),
            datastore: ds.into(),
            path: path.into(),
        }
    }

    #[test]
    fn urls_are_encoded() {
        let url = location("Folder/São Paulo", "data store+", "a b/c#d?+é%.vmdk").url_path();
        assert_eq!(
            url.unwrap(),
            "/folder/a%20b/c%23d%3F%2B%C3%A9%25.vmdk?dcPath=Folder%2FS%C3%A3o%20Paulo\
             &dsName=data%20store%252B"
        );
        // A slash in a name comes from the server as `%2f`.
        let url = location("a%2fb", "ds", "x").url_path();
        assert_eq!(url.unwrap(), "/folder/x?dcPath=a%25252fb&dsName=ds");
    }

    #[test]
    fn paths_cannot_leave_the_folder() {
        for bad in ["", "a//b", "../x", "a/./b", "a/.."] {
            assert!(location("dc", "ds", bad).url_path().is_err(), "{bad}");
        }
        assert!(location("dc", "", "a").url_path().is_err());
    }

    #[test]
    fn datastore_paths_split() {
        assert_eq!(
            split_datastore_path("[ds 1] a b/c.vmdk"),
            Some(("ds 1", "a b/c.vmdk"))
        );
        assert_eq!(split_datastore_path("[ds]a"), Some(("ds", "a")));
        for bad in ["", "ds a", "[ds", "[ds]", "[] a", "/vmfs/volumes/x"] {
            assert_eq!(split_datastore_path(bad), None, "{bad}");
        }
        assert_eq!(location("", "ds", "a/b").sibling("c").path, "a/c");
        assert_eq!(location("", "ds", "b").sibling("c").path, "c");
    }

    #[test]
    fn content_ranges() {
        let parse = |s: &str| {
            let mut h = HeaderMap::new();
            h.insert(CONTENT_RANGE, s.parse().unwrap());
            content_range(&h).map(|r| (r.start, r.total))
        };
        assert_eq!(parse("bytes 5-9/100"), Some((5, Some(100))));
        assert_eq!(parse("bytes 5-9/*"), Some((5, None)));
        assert_eq!(parse("bytes */100"), None);
        assert_eq!(parse("nonsense"), None);
    }
}
