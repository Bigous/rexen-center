//! `rexencenter --backup`: runs the jobs that are due (or one of them) and
//! ends, for the operating system's scheduler to start.
//!
//! It connects as `--mcp` does: the saved servers with the passwords of the
//! keyring, the certificates pinned in the window only, and a [`Store`]
//! opened read only, so that nothing is written to the saved servers, the
//! pins or the keyring. What it writes is the runs' own: the restore
//! points, `backup-state.toml`, the job locks and `logs/backup.jsonl`.
//!
//! Exit codes: 0 all went well (or nothing was due), 1 a VM's backup
//! failed, 2 a job could not run: its file or its server is wrong, the user
//! may not back up, or it is running already.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::backend::{
    BackendHandle, BackendOptions, Command, ConnectionId, ConnectionStatus, Notification,
};
use crate::backup::{self, CONFIG_FILE, Every, Job, Jobs, Outcome, STATE_FILE, State};
use crate::backup_run::{self, errors};
use crate::operations::{OperationFailure, OperationStatus};
use crate::rbac::{self, RbacCheck};
use crate::settings::ConfigPaths;
use crate::store::Store;
use crate::{ActionRequest, format};

/// What the command line asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// This job only, due or not, enabled or not.
    pub job: Option<String>,
    /// Another `backups.toml`.
    pub config: Option<PathBuf>,
    /// Print the jobs and their next run instead.
    pub list: bool,
}

/// How long a server may take to log in and load.
const CONNECT: Duration = Duration::from_secs(180);
/// How often the state is looked at.
const LOOK: Duration = Duration::from_millis(100);

/// The worst of two exit codes.
fn worst(a: i32, b: i32) -> i32 {
    a.max(b)
}

/// A local date and time, `2026-12-22 02:00`.
fn local(t: i64, offset: backup::Offset) -> String {
    let text = format::iso_utc(t + offset(t));
    text.get(..16).unwrap_or(&text).replace('T', " ")
}

/// `--list`: a line per job.
pub fn list(jobs: &Jobs, state: &State, now: i64, offset: backup::Offset) -> String {
    let mut out = String::new();
    for j in &jobs.jobs {
        let every = match j.schedule.every {
            Every::Hour => "hourly",
            Every::Day => "daily",
            Every::Week => "weekly",
        };
        let remembered = state.job.get(&j.name);
        let next = if j.is_due(remembered, now, offset) {
            "due now".to_owned()
        } else {
            j.next_run(now, offset)
                .map_or_else(|| "disabled".to_owned(), |t| local(t, offset))
        };
        let last = remembered.and_then(|s| s.runs.last()).map_or_else(
            || "never".to_owned(),
            |r| {
                let how = match r.outcome {
                    Outcome::Succeeded => "succeeded",
                    Outcome::Failed => "failed",
                    Outcome::Cancelled => "cancelled",
                };
                format!("{} {how}", local(r.start, offset))
            },
        );
        out.push_str(&format!(
            "{}\n  server: {}\n  schedule: {every}\n  next run: {next}\n  last run: {last}\n",
            j.name, j.server
        ));
    }
    if jobs.jobs.is_empty() {
        out.push_str("no backup jobs\n");
    }
    out
}

/// Runs the command; `print` gets what goes to standard output, one line at
/// a time. Once `stop` resolves (a termination signal), the run under way
/// is cancelled. Returns the exit code. Call it within a tokio runtime.
pub async fn run(
    store: Arc<Store>,
    options: BackendOptions,
    asked: Options,
    stop: impl Future<Output = ()>,
    print: impl Fn(&str),
) -> i32 {
    let Some(paths) = store.paths().cloned() else {
        print("no configuration directory: the backup jobs need the saved servers");
        return 2;
    };
    let file = asked
        .config
        .clone()
        .unwrap_or_else(|| paths.dir.join(CONFIG_FILE));
    if asked.config.is_some() && !file.is_file() {
        print(&format!("{}: no such file", file.display()));
        return 2;
    }
    let jobs = match Jobs::load(&file) {
        Ok(j) => j,
        Err(e) => {
            print(&format!("invalid backup configuration: {e}"));
            return 2;
        }
    };
    let now = backup::now();
    let state_file = paths.dir.join(STATE_FILE);
    let state = State::load(&state_file);
    if asked.list {
        print(list(&jobs, &state, now, backup::local_offset).trim_end());
        return 0;
    }
    let chosen: Vec<Job> = match &asked.job {
        Some(name) => match jobs.get(name) {
            Some(j) => vec![j.clone()],
            None => {
                print(&format!("no backup job is named '{name}'"));
                return 2;
            }
        },
        None => jobs
            .jobs
            .iter()
            .filter(|j| j.is_due(state.job.get(&j.name), now, backup::local_offset))
            .cloned()
            .collect(),
    };
    // A job seen for the first time is due from its next time on.
    let new: Vec<String> = jobs
        .jobs
        .iter()
        .filter(|j| j.enabled && !state.job.contains_key(&j.name))
        .map(|j| j.name.clone())
        .collect();
    if !new.is_empty()
        && let Err(e) = backup_run::update_state(&paths.dir, |s| {
            for name in new {
                s.job.entry(name).or_default().first_seen.get_or_insert(now);
            }
        })
    {
        print(&format!("{}: {e}", state_file.display()));
        return 2;
    }
    if chosen.is_empty() {
        print("no backup job is due");
        return 0;
    }

    let mut backend = BackendHandle::spawn(
        &tokio::runtime::Handle::current(),
        BackendOptions {
            store,
            restore_connections: false,
            updates_auto_check: false,
            ..options
        },
        Arc::new(|| {}),
    );
    let mut runner = Runner {
        backend: &mut backend,
        paths: &paths,
        connections: HashMap::new(),
        print: &print,
    };
    let mut code = 0;
    tokio::pin!(stop);
    for job in &chosen {
        match runner.run_job(job, &mut stop).await {
            Some(c) => code = worst(code, c),
            // Stopped.
            None => {
                code = worst(code, 1);
                break;
            }
        }
    }
    let (done, wait) = std::sync::mpsc::channel();
    backend.send(Command::Shutdown { done });
    let _ = tokio::task::spawn_blocking(move || wait.recv_timeout(Duration::from_secs(6))).await;
    code
}

struct Runner<'a, P> {
    backend: &'a mut BackendHandle,
    paths: &'a ConfigPaths,
    /// By saved address: the connection, or why there is none.
    connections: HashMap<String, Result<ConnectionId, String>>,
    print: &'a P,
}

impl<P: Fn(&str)> Runner<'_, P> {
    /// Runs one job. `None`: `stop` resolved.
    async fn run_job(
        &mut self,
        job: &Job,
        stop: &mut (impl Future<Output = ()> + Unpin),
    ) -> Option<i32> {
        let connected = tokio::select! {
            c = self.connection(&job.server) => c,
            () = &mut *stop => return None,
        };
        let request = ActionRequest::RunBackup(Box::new(job.clone()));
        let ready = connected.and_then(|id| self.permitted(id, &request).map(|()| id));
        let connection = match ready {
            Ok(id) => id,
            Err(why) => {
                tracing::error!(error = %why, "a backup job could not start");
                (self.print)(&format!("{}: {why}", job.name));
                backup_run::record_not_started(self.paths, &job.name, errors::NOT_STARTED, &why);
                return Some(2);
            }
        };
        (self.print)(&format!("{}: started", job.name));
        let (reply, id) = tokio::sync::oneshot::channel();
        self.backend.send(Command::ActionTracked {
            connection,
            request,
            reply,
        });
        let Ok(id) = id.await else {
            (self.print)(&format!("{}: the run did not start", job.name));
            return Some(2);
        };
        let mut stopped = false;
        let ended = loop {
            let ended = self
                .backend
                .state()
                .operation(id)
                .filter(|o| !o.is_running())
                .cloned();
            if let Some(op) = ended {
                break op;
            }
            tokio::select! {
                () = tokio::time::sleep(LOOK) => {}
                () = &mut *stop, if !stopped => {
                    stopped = true;
                    self.backend.send(Command::CancelOperation { operation: id });
                }
            }
        };
        let code = match &ended.status {
            OperationStatus::Succeeded => {
                self.report(&job.name);
                0
            }
            OperationStatus::Failed(why) => {
                let text = match why {
                    OperationFailure::Xapi(e) => backup_run::error_text(e),
                    OperationFailure::Connection(e) => e.describe(),
                    OperationFailure::NotConnected => "not connected".into(),
                    OperationFailure::Disconnected => "disconnected".into(),
                };
                let of_vms = matches!(why, OperationFailure::Xapi(e)
                    if e.is_api(errors::VMS_FAILED) || e.is_api(errors::TESTS_FAILED));
                if of_vms {
                    self.report(&job.name);
                }
                (self.print)(&format!("{}: {text}", job.name));
                if of_vms { 1 } else { 2 }
            }
            _ => {
                (self.print)(&format!("{}: cancelled", job.name));
                1
            }
        };
        if stopped { None } else { Some(code) }
    }

    /// The VMs of the job's last run, a line each.
    fn report(&self, job: &str) {
        let state = State::load(&self.paths.dir.join(STATE_FILE));
        let Some(run) = state.job.get(job).and_then(|j| j.runs.last()) else {
            return;
        };
        for v in &run.vms {
            let what = match (&v.error, v.kind) {
                (Some(e), _) => format!("failed: {}", e.text),
                (None, Some(kind)) => {
                    format!(
                        "{} backup, {}",
                        kind.name(),
                        format::disk_size(v.bytes as i64)
                    )
                }
                (None, None) => "cancelled".into(),
            };
            let test = match v.test.as_ref().map(|t| &t.error) {
                Some(None) => ", restore test passed".to_owned(),
                Some(Some(e)) => format!(", restore test failed: {}", e.text),
                None => String::new(),
            };
            (self.print)(&format!("{job}: {}: {what}{test}", v.vm));
        }
    }

    fn permitted(&self, id: ConnectionId, request: &ActionRequest) -> Result<(), String> {
        let state = self.backend.state();
        let view = state.connection(id).ok_or("not connected")?;
        match rbac::check(&view.model, view.rbac.as_deref(), &request.rbac_methods()) {
            RbacCheck::Allowed => Ok(()),
            RbacCheck::Denied { authorized } => {
                let roles: Vec<&str> = authorized.iter().map(|r| r.name_label.as_str()).collect();
                Err(format!(
                    "the user {} may not run this backup; it needs one of the roles: {}",
                    view.username,
                    roles.join(", ")
                ))
            }
        }
    }

    /// The connection to a saved server, made once.
    async fn connection(&mut self, server: &str) -> Result<ConnectionId, String> {
        let address =
            xapi::Endpoint::parse(server).map_or_else(|_| server.to_owned(), |e| e.to_string());
        if let Some(known) = self.connections.get(&address) {
            return known.clone();
        }
        let made = self.connect(&address).await;
        self.connections.insert(address, made.clone());
        made
    }

    async fn connect(&mut self, address: &str) -> Result<ConnectionId, String> {
        let saved = self.backend.state().settings.clone();
        let Some(server) = saved.servers.iter().find(|s| s.address == address) else {
            return Err(format!("{address} is not a saved server"));
        };
        let before = self.backend.state().connections.len();
        self.backend.send(Command::Connect {
            server: server.address.clone(),
            username: server.username.clone(),
            password: None,
            remember_password: true,
        });
        let deadline = Instant::now() + CONNECT;
        let mut loaded: Option<Instant> = None;
        loop {
            while let Some(n) = self.backend.try_recv() {
                match n {
                    Notification::CertificatePrompt(p) => {
                        let changed = p.previous.is_some();
                        p.reject();
                        return Err(if changed {
                            format!(
                                "the certificate of {address} has changed: connect once with the window to check it"
                            )
                        } else {
                            format!(
                                "the certificate of {address} is not trusted yet: connect once with the window to check it"
                            )
                        });
                    }
                    Notification::ConnectionRefused { error, .. } => {
                        return Err(format!("{address}: {}", error.describe()));
                    }
                    _ => {}
                }
            }
            let state = self.backend.state();
            if let Some(view) = state.connections.get(before) {
                match &view.status {
                    ConnectionStatus::Connected { .. } => {
                        // The user's rights come just after; a server that
                        // cannot tell them decides itself.
                        let since = *loaded.get_or_insert_with(Instant::now);
                        if view.rbac.is_some() || since.elapsed() > Duration::from_secs(10) {
                            return Ok(view.id);
                        }
                    }
                    ConnectionStatus::Failed { error } => {
                        return Err(format!("{address}: {}", error.describe()));
                    }
                    ConnectionStatus::Connecting | ConnectionStatus::Reconnecting { .. } => {}
                }
            }
            if Instant::now() > deadline {
                return Err(format!("{address}: no connection in time"));
            }
            tokio::time::sleep(LOOK).await;
        }
    }
}
