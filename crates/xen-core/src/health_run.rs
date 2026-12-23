//! The load watcher: measures the hosts and VMs of one connection
//! ([`crate::load`]) while a Health view, the balancing dialog or an MCP
//! call needs it.
//!
//! The UI makes a [`HealthHandle`] / [`HealthLink`] pair with [`pair`],
//! keeps the handle and gives the link to the backend in
//! [`Command::WatchLoad`](crate::Command::WatchLoad). Every minute each
//! live host is asked once for its RRD rows of the window. The clocks
//! (`host.get_servertime`) are read when the watch starts and on
//! [`HealthHandle::refresh`] only. Dropping the handle stops it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::Notify;
use tokio::task::JoinSet;
use xapi::{Host, Ref, Session};
use xen_rrd::{Cf, RrdClient, UpdatesQuery};

use crate::backend::slot_get;
use crate::load::{ClockReading, LoadData, LoadWindow};
use crate::performance::{PerfEnv, host_endpoint};

#[derive(Debug, Default)]
struct HealthShared {
    data: Mutex<Arc<LoadData>>,
    window: Mutex<LoadWindow>,
    closed: AtomicBool,
    /// Read the clocks again too.
    clocks: AtomicBool,
    wake: Notify,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The UI's side. Dropping it stops the requests.
#[derive(Debug)]
pub struct HealthHandle {
    shared: Arc<HealthShared>,
}

/// The backend's side.
#[derive(Debug)]
pub struct HealthLink {
    shared: Arc<HealthShared>,
}

/// A new handle and its link.
pub fn pair(window: LoadWindow) -> (HealthHandle, HealthLink) {
    let shared = Arc::new(HealthShared {
        window: Mutex::new(window),
        clocks: AtomicBool::new(true),
        ..HealthShared::default()
    });
    (
        HealthHandle {
            shared: shared.clone(),
        },
        HealthLink { shared },
    )
}

impl HealthHandle {
    /// What the last round measured (cheap).
    pub fn data(&self) -> Arc<LoadData> {
        lock(&self.shared.data).clone()
    }

    pub fn window(&self) -> LoadWindow {
        *lock(&self.shared.window)
    }

    /// Measures over another window from now on.
    pub fn set_window(&self, window: LoadWindow) {
        let changed = std::mem::replace(&mut *lock(&self.shared.window), window) != window;
        if changed {
            self.shared.wake.notify_one();
        }
    }

    /// Measures again now, the clocks included.
    pub fn refresh(&self) {
        self.shared.clocks.store(true, Ordering::Release);
        self.shared.wake.notify_one();
    }
}

impl Drop for HealthHandle {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        self.shared.wake.notify_one();
    }
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// `host`'s clock against this computer's.
async fn read_clock(session: &Session, host: &Ref<Host>) -> xapi::Result<ClockReading> {
    let before = unix_now();
    let started = Instant::now();
    let time = xapi::host::get_servertime(session, host).await?;
    let round_trip = started.elapsed().as_secs_f64();
    let server = time
        .unix_seconds()
        .ok_or_else(|| xapi::Error::Protocol("unreadable server time".to_owned()))?;
    // The answer has whole seconds: the time was half a second later on
    // average.
    Ok(ClockReading {
        offset: server as f64 + 0.5 - (before + round_trip / 2.0),
        uncertainty: round_trip / 2.0 + 0.5,
    })
}

/// Runs until the handle is dropped or the connection is removed.
pub(crate) async fn run(env: PerfEnv, link: HealthLink) {
    let shared = link.shared;
    // A minute with the default 5 s.
    let every = env.shared.options.perf_interval * 12;
    let repaint = env.shared.repaint_fn();
    let mut clients: HashMap<String, RrdClient> = HashMap::new();
    let mut clocks: HashMap<Ref<Host>, ClockReading> = HashMap::new();
    while !shared.closed.load(Ordering::Acquire) {
        let state = env.shared.state();
        let Some(view) = state.connection(env.connection) else {
            break;
        };
        let model = view.model.clone();
        let connected = view.status.is_connected();
        drop(state);
        let mut done = false;
        if connected
            && let (Some(session), Some(endpoint)) = (slot_get(&env.session), env.endpoint_pub())
        {
            let window = *lock(&shared.window);
            let live: Vec<Ref<Host>> = model
                .hosts
                .iter()
                .filter(|(_, h)| crate::objects::host_is_live(&model, h))
                .map(|(r, _)| r.clone())
                .collect();
            let again = shared.clocks.swap(false, Ordering::AcqRel);
            clocks.retain(|h, _| live.contains(h));
            let mut reading = JoinSet::new();
            for host in &live {
                // A host that came up meanwhile has no reading yet, and
                // the window needs its time.
                if again || !clocks.contains_key(host) {
                    let (session, host) = (session.clone(), host.clone());
                    reading.spawn(async move {
                        let clock = read_clock(&session, &host).await;
                        (host, clock)
                    });
                }
            }
            while let Some(read) = reading.join_next().await {
                match read {
                    Ok((host, Ok(clock))) => {
                        clocks.insert(host, clock);
                    }
                    Ok((host, Err(e))) => {
                        clocks.remove(&host);
                        tracing::debug!(error = %e, "health: no server time");
                    }
                    Err(_) => {}
                }
            }
            // Every host at once: one that does not answer must not hold up
            // the others.
            let mut requests = JoinSet::new();
            let mut failed = Vec::new();
            for host in &live {
                let ep = host_endpoint(&model, &endpoint, host);
                let key = ep.authority();
                let client = match clients.get(&key) {
                    Some(c) => c.clone(),
                    None => match env.client(&model, host, &ep) {
                        Ok(c) => {
                            clients.insert(key.clone(), c.clone());
                            c
                        }
                        Err(e) => {
                            tracing::debug!(error = %e, "health: no client");
                            failed.push(host.clone());
                            continue;
                        }
                    },
                };
                let offset = clocks.get(host).map_or(0.0, |c| c.offset);
                let since = (unix_now() + offset) as i64 - window.seconds();
                let query = UpdatesQuery {
                    start: since,
                    interval: window.interval(),
                    cf: Cf::Average,
                    host: true,
                    vm_uuid: None,
                };
                let (session, host) = (session.clone(), host.clone());
                requests.spawn(async move {
                    let result = client.updates(session.session_ref().as_str(), &query).await;
                    (host, key, since, result)
                });
            }
            let mut data = LoadData {
                window,
                clocks: clocks.clone(),
                ..LoadData::default()
            };
            while let Some(answer) = requests.join_next().await {
                let Ok((host, key, since, result)) = answer else {
                    continue;
                };
                match result {
                    Ok(updates) => data.merge(&updates, since),
                    Err(e) => {
                        tracing::debug!(error = %e, "health: request failed");
                        clients.remove(&key);
                        failed.push(host);
                    }
                }
                if shared.closed.load(Ordering::Acquire) {
                    return;
                }
                // In the first round what is known shows at once: a host
                // that is gone takes long to fail.
                let mut published = lock(&shared.data);
                if published.rounds == 0 && !requests.is_empty() {
                    *published = Arc::new(data.clone());
                    drop(published);
                    repaint();
                }
            }
            failed.sort();
            data.failed = failed;
            let mut published = lock(&shared.data);
            data.rounds = published.rounds + 1;
            *published = Arc::new(data);
            drop(published);
            repaint();
            done = true;
        }
        // Not connected (yet): look again soon.
        let pause = if done {
            every
        } else {
            Duration::from_millis(500).min(every)
        };
        let _ = tokio::time::timeout(pause, shared.wake.notified()).await;
    }
}
