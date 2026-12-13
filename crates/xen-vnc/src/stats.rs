//! What a console session measures about itself: updates, rectangles and
//! bytes per encoding, the time spent decoding and uploading, the interval
//! between updates and the update requests sent.
//!
//! The counters live in the [`Screen`](crate::Screen) (one per console) and
//! start again with every session. They hold numbers only: no pixels, no
//! clipboard text and nothing about the tunnel.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use crate::protocol::encoding;

/// Update intervals kept for the median and the 95th percentile.
const INTERVALS: usize = 256;

/// What one encoding carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EncodingCount {
    /// The encoding's number (see [`encoding`]).
    pub encoding: i32,
    pub rectangles: u64,
    /// Bytes of the rectangles' payloads and headers.
    pub bytes: u64,
}

impl EncodingCount {
    /// The encoding's usual name ("ZRLE"), or its number.
    pub fn name(&self) -> String {
        encoding_name(self.encoding)
    }
}

/// The usual name of an encoding ("ZRLE"), or its number.
pub fn encoding_name(encoding: i32) -> String {
    match encoding {
        encoding::RAW => "Raw".to_owned(),
        encoding::COPY_RECT => "CopyRect".to_owned(),
        encoding::RRE => "RRE".to_owned(),
        encoding::CORRE => "CoRRE".to_owned(),
        encoding::HEXTILE => "Hextile".to_owned(),
        encoding::ZRLE => "ZRLE".to_owned(),
        encoding::CURSOR => "Cursor".to_owned(),
        encoding::DESKTOP_SIZE => "DesktopSize".to_owned(),
        encoding::QEMU_EXT_KEY => "ExtendedKey".to_owned(),
        other => other.to_string(),
    }
}

/// The counters at one moment.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    /// Since the session's `ServerInit`.
    pub elapsed: Duration,
    /// `FramebufferUpdate` messages received.
    pub updates: u64,
    /// Rectangles in them (pseudo-encodings included).
    pub rectangles: u64,
    /// Bytes received from the server (every message).
    pub bytes: u64,
    /// Update requests sent (full and incremental).
    pub requests: u64,
    /// Time from an update's header to its last rectangle drawn. It
    /// includes waiting for the update's own bytes.
    pub receive_time: Duration,
    /// Time spent turning payloads already received into pixels.
    pub decode_time: Duration,
    /// Time the view spent copying and uploading changed pixels.
    pub upload_time: Duration,
    /// Texture uploads done by the view.
    pub uploads: u64,
    /// Per encoding, most bytes first.
    pub encodings: Vec<EncodingCount>,
    /// The interval between consecutive updates, over the last
    /// [`INTERVALS`] of them: minimum, median and 95th percentile.
    pub interval_min: Option<Duration>,
    pub interval_median: Option<Duration>,
    pub interval_p95: Option<Duration>,
    /// Updates and bytes per second over the last few seconds.
    pub updates_per_second: f64,
    pub bytes_per_second: f64,
}

impl Snapshot {
    /// The encoding that carried most bytes (pseudo-encodings aside).
    pub fn main_encoding(&self) -> Option<&EncodingCount> {
        self.encodings.iter().find(|e| e.encoding >= 0)
    }
}

#[derive(Debug)]
struct Inner {
    started: Instant,
    updates: u64,
    rectangles: u64,
    bytes: u64,
    requests: u64,
    receive_time: Duration,
    decode_time: Duration,
    upload_time: Duration,
    uploads: u64,
    encodings: Vec<EncodingCount>,
    last_update: Option<Instant>,
    /// Microseconds between consecutive updates, oldest first.
    intervals: VecDeque<u64>,
    /// `(when, updates, bytes)` samples for the per-second rates.
    samples: VecDeque<(Instant, u64, u64)>,
}

impl Inner {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            updates: 0,
            rectangles: 0,
            bytes: 0,
            requests: 0,
            receive_time: Duration::ZERO,
            decode_time: Duration::ZERO,
            upload_time: Duration::ZERO,
            uploads: 0,
            encodings: Vec::new(),
            last_update: None,
            intervals: VecDeque::with_capacity(INTERVALS),
            samples: VecDeque::new(),
        }
    }
}

/// The counters of one console. Cheap: a short lock per update, not per
/// pixel.
#[derive(Debug)]
pub struct Stats {
    inner: Mutex<Inner>,
}

impl Default for Stats {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner::new()),
        }
    }
}

/// The window of the per-second rates.
const RATE_WINDOW: Duration = Duration::from_secs(3);

impl Stats {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new session starts: every counter goes back to zero.
    pub(crate) fn reset(&self) {
        *self.lock() = Inner::new();
    }

    /// The header of a `FramebufferUpdate` was read.
    pub(crate) fn update_started(&self) {
        let now = Instant::now();
        let mut s = self.lock();
        s.updates += 1;
        if let Some(last) = s.last_update {
            if s.intervals.len() == INTERVALS {
                s.intervals.pop_front();
            }
            let micros = now.duration_since(last).as_micros();
            s.intervals
                .push_back(u64::try_from(micros).unwrap_or(u64::MAX));
        }
        s.last_update = Some(now);
    }

    /// One rectangle of `encoding` took `bytes` on the wire.
    pub(crate) fn rectangle(&self, encoding: i32, bytes: u64) {
        let mut s = self.lock();
        s.rectangles += 1;
        match s.encodings.iter_mut().find(|e| e.encoding == encoding) {
            Some(e) => {
                e.rectangles += 1;
                e.bytes += bytes;
            }
            None => s.encodings.push(EncodingCount {
                encoding,
                rectangles: 1,
                bytes,
            }),
        }
    }

    /// An update is complete: `received` bytes so far in the session,
    /// `receive` from its header to its end, `decode` of that on decoding.
    pub(crate) fn update_finished(&self, received: u64, receive: Duration, decode: Duration) {
        let now = Instant::now();
        let mut s = self.lock();
        s.bytes = received;
        s.receive_time += receive;
        s.decode_time += decode;
        let (updates, bytes) = (s.updates, s.bytes);
        s.samples.push_back((now, updates, bytes));
        while s
            .samples
            .front()
            .is_some_and(|(t, ..)| now.duration_since(*t) > RATE_WINDOW)
            && s.samples.len() > 2
        {
            s.samples.pop_front();
        }
    }

    /// An update request went out.
    pub(crate) fn request_sent(&self) {
        self.lock().requests += 1;
    }

    /// The view uploaded changed pixels, which took `time`.
    pub fn uploaded(&self, time: Duration) {
        let mut s = self.lock();
        s.uploads += 1;
        s.upload_time += time;
    }

    /// The counters now.
    pub fn snapshot(&self) -> Snapshot {
        let now = Instant::now();
        let s = self.lock();
        let mut sorted: Vec<u64> = s.intervals.iter().copied().collect();
        sorted.sort_unstable();
        let at = |q: f64| {
            let last = sorted.len().checked_sub(1)?;
            let index = ((last as f64) * q).round() as usize;
            sorted.get(index.min(last)).copied()
        };
        let micros = |v: Option<u64>| v.map(Duration::from_micros);
        let mut encodings = s.encodings.clone();
        encodings.sort_by_key(|e| std::cmp::Reverse(e.bytes));
        // Rates: from the oldest sample of the window to now, so a console
        // that went quiet shows its rate falling.
        let (updates_per_second, bytes_per_second) = match s.samples.front() {
            Some((t, updates, bytes)) => {
                let span = now.duration_since(*t).as_secs_f64();
                if span > 0.0 && now.duration_since(*t) <= RATE_WINDOW * 2 {
                    (
                        (s.updates - updates) as f64 / span,
                        (s.bytes - bytes) as f64 / span,
                    )
                } else {
                    (0.0, 0.0)
                }
            }
            None => (0.0, 0.0),
        };
        Snapshot {
            elapsed: now.duration_since(s.started),
            updates: s.updates,
            rectangles: s.rectangles,
            bytes: s.bytes,
            requests: s.requests,
            receive_time: s.receive_time,
            decode_time: s.decode_time,
            upload_time: s.upload_time,
            uploads: s.uploads,
            encodings,
            interval_min: micros(sorted.first().copied()),
            interval_median: micros(at(0.5)),
            interval_p95: micros(at(0.95)),
            updates_per_second,
            bytes_per_second,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn intervals_rates_and_encodings_are_counted() {
        let stats = Stats::default();
        let mut received = 0;
        for i in 0..21u64 {
            stats.update_started();
            stats.rectangle(encoding::ZRLE, 1000);
            stats.rectangle(encoding::CURSOR, 10);
            received += 1010;
            stats.update_finished(received, Duration::from_millis(2), Duration::from_millis(1));
            stats.request_sent();
            // 20 intervals: 19 of 40 ms and one of 200 ms.
            let pause = if i == 10 { 200 } else { 40 };
            tokio::time::sleep(Duration::from_millis(pause)).await;
        }
        let s = stats.snapshot();
        assert_eq!((s.updates, s.rectangles, s.requests), (21, 42, 21));
        assert_eq!(s.bytes, 21 * 1010);
        assert_eq!(s.decode_time, Duration::from_millis(21));
        assert_eq!(s.interval_min, Some(Duration::from_millis(40)));
        assert_eq!(s.interval_median, Some(Duration::from_millis(40)));
        assert_eq!(s.interval_p95, Some(Duration::from_millis(40)));
        let main = s.main_encoding().unwrap();
        assert_eq!((main.name().as_str(), main.rectangles), ("ZRLE", 21));
        assert!(s.updates_per_second > 15.0 && s.updates_per_second < 26.0);
        // A new session starts from zero.
        stats.reset();
        assert_eq!(stats.snapshot().updates, 0);
        assert_eq!(stats.snapshot().interval_median, None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_quiet_console_has_no_rate() {
        let stats = Stats::default();
        stats.update_started();
        stats.update_finished(100, Duration::ZERO, Duration::ZERO);
        tokio::time::sleep(Duration::from_secs(30)).await;
        let s = stats.snapshot();
        assert_eq!(s.updates_per_second, 0.0);
        assert_eq!(s.bytes_per_second, 0.0);
    }
}
