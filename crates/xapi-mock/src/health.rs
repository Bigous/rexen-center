//! Health checks and load balancing: settable performance figures, a
//! listener per pool member, server clocks that are wrong, and moves the
//! server refuses.
//!
//! * [`MockServer::set_load`] fixes a data source's value for one host or
//!   VM (otherwise it is a wave, see [`crate::rrd`]).
//! * On a pool, a client asks each host for its own figures.
//!   [`MockServer::serve_member`] opens another port that stands for a
//!   member and writes it to the host's `address`; `rrd_updates` there
//!   answers for that host.
//! * [`MockServer::set_clock_offset`] puts `host.get_servertime` of a host
//!   off by some seconds. The first call also moves every host from the
//!   fixed clock of [`crate::vmss`] to this computer's.
//! * [`MockServer::refuse_boot`] makes `VM.assert_can_boot_here` and
//!   `VM.pool_migrate` refuse one VM on one host.

use std::collections::HashMap;

use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::{Db, MockServer, lock, serve};

#[derive(Default)]
pub(crate) struct World {
    /// `(reference, data source)` → value.
    load: HashMap<(String, String), f64>,
    /// Authority (`host:port`) → the member it stands for.
    members: HashMap<String, String>,
    /// Seconds each host's clock is off, once clocks follow this
    /// computer's.
    clocks: Option<HashMap<String, i64>>,
    /// `(vm, host)` → the refusal.
    refusals: HashMap<(String, String), (String, Vec<String>)>,
}

impl World {
    pub(crate) fn load(&self, r: &str, source: &str) -> Option<f64> {
        self.load.get(&(r.to_owned(), source.to_owned())).copied()
    }

    pub(crate) fn member(&self, authority: &str) -> Option<String> {
        self.members.get(authority).cloned()
    }

    /// `Err` with the refusal when `vm` may not run on `host`.
    pub(crate) fn may_boot(&self, vm: &str, host: &str) -> Result<(), (String, Vec<String>)> {
        match self.refusals.get(&(vm.to_owned(), host.to_owned())) {
            Some(refusal) => Err(refusal.clone()),
            None => Ok(()),
        }
    }
}

impl Db {
    /// `host.get_servertime`, in Unix seconds.
    pub(crate) fn server_time(&self, host: &str) -> i64 {
        match &self.health.clocks {
            Some(offsets) => self.rrd_now() + offsets.get(host).copied().unwrap_or(0),
            None => self.vmss.now(),
        }
    }
}

impl MockServer {
    /// Data source `source` (`cpu_avg`, `cpu_usage`,
    /// `memory_internal_free`…) of the host or VM `r` is `value` from now
    /// on, in every row; `None`: made up again.
    pub fn set_load(&self, r: &str, source: &str, value: Option<f64>) {
        let mut db = self.state.db();
        let key = (r.to_owned(), source.to_owned());
        match value {
            Some(v) => db.health.load.insert(key, v),
            None => db.health.load.remove(&key),
        };
    }

    /// Gives the pool member `host` a port of its own (its `address` is set
    /// to it), and returns `host:port`.
    pub async fn serve_member(&self, host: &str) -> String {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind member");
        let authority = listener.local_addr().expect("local addr").to_string();
        self.state
            .db()
            .health
            .members
            .insert(authority.clone(), host.to_owned());
        lock(&self.members).push(serve(listener, self.tls, self.state.clone()));
        self.set_field("host", host, "address", json!(authority));
        authority
    }

    /// The clock of `host` is `seconds` ahead (negative: behind) of this
    /// computer's.
    pub fn set_clock_offset(&self, host: &str, seconds: i64) {
        self.state
            .db()
            .health
            .clocks
            .get_or_insert_default()
            .insert(host.to_owned(), seconds);
    }

    /// `VM.assert_can_boot_here` and `VM.pool_migrate` of `vm` to `host`
    /// fail with XAPI error `code` and `params`; `None`: allowed again.
    pub fn refuse_boot(&self, vm: &str, host: &str, error: Option<(&str, &[&str])>) {
        let mut db = self.state.db();
        let key = (vm.to_owned(), host.to_owned());
        match error {
            Some((code, params)) => db.health.refusals.insert(
                key,
                (
                    code.to_owned(),
                    params.iter().map(|p| (*p).to_owned()).collect(),
                ),
            ),
            None => db.health.refusals.remove(&key),
        };
    }

    /// The host each running guest is on: `(vm, host)` references.
    pub fn residents(&self) -> Vec<(String, String)> {
        self.state
            .db()
            .objects
            .iter()
            .filter(|((c, _), rec)| {
                c == "vm" && rec.get("power_state").and_then(Value::as_str) == Some("Running")
            })
            .filter_map(|((_, r), rec)| {
                Some((r.clone(), rec.get("resident_on")?.as_str()?.to_owned()))
            })
            .collect()
    }
}
