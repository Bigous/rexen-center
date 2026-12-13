//! Checking for, installing and rolling out server updates (see
//! [`crate::host_updates`] for the rules).
//!
//! * **Check**: `host.call_plugin(host, "updater.py", "check_update", {})`
//!   on each live server, tried again while the plugin says it is busy
//!   (Xen Orchestra: every 2 s, 10 times). The answers are published on the
//!   connection ([`crate::backend::ConnectionView::updates`]).
//! * **Install**: `Async.host.call_plugin(host, "updater.py", "update", {})`,
//!   the coordinator first, then the install time is written to the host's
//!   `other_config` (the server's own clock, so it compares with its
//!   `boot_time`).
//! * **Rolling update**: for each server that must restart, the coordinator
//!   first: the VMs that cannot leave are shut down or suspended as the
//!   wizard chose, `host.disable`, `host.evacuate`, `host.reboot`, the wait
//!   for a new `agent_start_time` and a live server, `host.enable`, the
//!   VMs started or resumed again. Then the VMs go back to the servers
//!   they were on. HA is turned off for the duration and put back, also
//!   when the run fails or is cancelled. Every step is recorded in the
//!   pool's `other_config` first, so a run can be resumed.
//!
//!   The coordinator's restart drops the connection: the run then waits
//!   for the connection actor to log in again and continues with its new
//!   session. (A run started with another user's credentials has only
//!   that one session and cannot outlive the coordinator's restart.)
//!
//!   Cancel is honoured between steps only: a server is never left
//!   half-updated or mid-restart.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use xapi::error::codes;
use xapi::{Host, HostRecord, Ref, Session, Vm, VmOperations, VmPowerState, VmRecord};

use crate::actions::ActionRequest;
use crate::backend::{ConnectionId, OperationId, Shared};
use crate::host_updates::{
    self as rules, HostCheck, INSTALL_TIME, PLAN_KEY, PLUGIN, Package, Plan, PlanError, PlanHost,
    Prechecks, UpdateMode, UpdateSpec, errors,
};
use crate::model::ConnectionModel;
use crate::objects;
use crate::operations::{OperationStep, Span, TaskOutcome, UpdateStep, run_task};
use crate::rbac::{self, RbacCheck};
use crate::storage_run::{done, model};
use crate::xva_run::{CancelFlag, TransferControl};

fn client_error(code: &str, params: &[&str]) -> xapi::Error {
    crate::storage::client_error(code, params)
}

fn fail(code: &str, params: &[&str]) -> TaskOutcome {
    TaskOutcome::Failed(client_error(code, params))
}

/// An error kept in an `Arc`, as one to fail with.
fn copy_of(error: &xapi::Error) -> xapi::Error {
    match error {
        xapi::Error::Api { code, params } => xapi::Error::Api {
            code: code.clone(),
            params: params.clone(),
        },
        other => xapi::Error::Protocol(other.to_string()),
    }
}

// ---- checking --------------------------------------------------------------------

/// `check_update` on `host`, tried again while the plugin is busy.
pub(crate) async fn check(
    shared: &Shared,
    session: &Session,
    host: &Ref<Host>,
) -> xapi::Result<Vec<Package>> {
    let none = HashMap::new();
    let mut tries = 0;
    loop {
        match xapi::host::call_plugin(session, host, PLUGIN, "check_update", &none).await {
            Ok(answer) => {
                return rules::parse_packages(&answer)
                    .map_err(|why| client_error(errors::BAD_ANSWER, &[&why]));
            }
            Err(e) if rules::is_busy(&e) && tries < shared.options.updates_busy_tries => {
                tries += 1;
                tokio::time::sleep(shared.options.updates_busy_retry).await;
            }
            Err(e) => return Err(e),
        }
    }
}

fn publish(shared: &Shared, connection: ConnectionId, host: &Ref<Host>, check: HostCheck) {
    shared.update_connection(connection, |v| {
        Arc::make_mut(&mut v.updates)
            .hosts
            .insert(host.clone(), check);
    });
}

async fn check_and_publish(
    shared: &Shared,
    connection: ConnectionId,
    session: &Session,
    host: &Ref<Host>,
) -> Result<Vec<Package>, Arc<xapi::Error>> {
    let result = check(shared, session, host).await.map_err(Arc::new);
    if let Err(e) = &result {
        tracing::info!(error = %e, "checking a server for updates failed");
    }
    publish(
        shared,
        connection,
        host,
        HostCheck {
            checked: SystemTime::now(),
            result: result.clone(),
        },
    );
    result
}

fn live_hosts(model: &ConnectionModel) -> Vec<Ref<Host>> {
    rules::order(model)
        .into_iter()
        .filter(|h| {
            model
                .hosts
                .get(h)
                .is_some_and(|r| objects::host_is_live(model, r))
        })
        .collect()
}

/// Whether the connection's role may ask the plugin; publishes the answer.
fn may_check(shared: &Shared, connection: ConnectionId) -> bool {
    let state = shared.state();
    let Some(view) = state.connection(connection) else {
        return false;
    };
    let denied = matches!(
        rbac::check(&view.model, view.rbac.as_deref(), &["host.call_plugin"]),
        RbacCheck::Denied { .. }
    );
    if denied != view.updates.denied {
        shared.update_connection(connection, |v| {
            Arc::make_mut(&mut v.updates).denied = denied;
        });
    }
    !denied
}

/// Checks every live server of `connection` (Check Now, and the check
/// after connecting). Does nothing while a check runs.
pub(crate) fn start_check(shared: &Arc<Shared>, connection: ConnectionId, session: Session) {
    let already = shared
        .state()
        .connection(connection)
        .is_none_or(|v| v.updates.checking);
    if already || !may_check(shared, connection) {
        return;
    }
    shared.update_connection(connection, |v| {
        Arc::make_mut(&mut v.updates).checking = true;
    });
    let shared = shared.clone();
    tokio::spawn(async move {
        for host in live_hosts(&model(&shared, connection)) {
            let _ = check_and_publish(&shared, connection, &session, &host).await;
        }
        shared.update_connection(connection, |v| {
            Arc::make_mut(&mut v.updates).checking = false;
        });
    });
}

/// How often a connected server is checked by itself.
const AUTO_CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// The check after connecting and then daily, while the preference is on
/// and the connection exists. It holds no session: it takes the
/// connection's current one when a check is due.
pub(crate) async fn auto_check(shared: Arc<Shared>, connection: ConnectionId) {
    let delay = shared.options.updates_auto_check_delay;
    loop {
        // Counted from the moment the connection is (again) connected.
        let mut connected_for = Duration::ZERO;
        while connected_for < delay {
            let step = delay.min(Duration::from_secs(1));
            tokio::time::sleep(step).await;
            let state = shared.state();
            let Some(view) = state.connection(connection) else {
                return;
            };
            if view.status.is_failed() {
                return;
            }
            if view.status.is_connected() {
                connected_for += step;
            } else {
                connected_for = Duration::ZERO;
            }
        }
        let state = shared.state();
        let Some(view) = state.connection(connection) else {
            return;
        };
        let due = view
            .updates
            .last_checked()
            .and_then(|t| t.elapsed().ok())
            .is_none_or(|age| age >= AUTO_CHECK_EVERY)
            || view.updates.hosts.len() < view.model.hosts.len();
        if state.settings.preferences.check_server_updates
            && due
            && view.status.is_connected()
            && let Some(session) = shared.session(connection)
        {
            start_check(&shared, connection, session);
        }
        drop(state);
        tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    }
}

/// The Prechecks page's questions: `check_update` on every live server
/// and, for a run with restarts, the VMs that cannot leave each one.
pub(crate) async fn prechecks(
    shared: &Shared,
    session: &Session,
    connection: ConnectionId,
    rolling: bool,
) -> Prechecks {
    let mut out = Prechecks::default();
    for host in live_hosts(&model(shared, connection)) {
        let result = check_and_publish(shared, connection, session, &host).await;
        out.updates.push((host.clone(), result));
        if rolling {
            let blockers = xapi::host::get_vms_which_prevent_evacuation(session, &host)
                .await
                .map(|m| {
                    let mut v: Vec<_> = m.into_iter().collect();
                    v.sort_by(|a, b| a.0.cmp(&b.0));
                    v
                })
                .map_err(Arc::new);
            out.blockers.push((host, blockers));
        }
    }
    out
}

// ---- the operations --------------------------------------------------------------

struct Run<'a> {
    shared: &'a Arc<Shared>,
    connection: ConnectionId,
    op: OperationId,
    /// The session the operation started with.
    first: &'a Session,
    /// Run as another user: only `first` may be used.
    elevated: bool,
    cancel: Arc<CancelFlag>,
    /// How long to wait for the connection to come back.
    patience: Duration,
}

type Step<T = ()> = Result<T, TaskOutcome>;

impl Run<'_> {
    fn model(&self) -> Arc<ConnectionModel> {
        model(self.shared, self.connection)
    }

    fn step(&self, step: UpdateStep) {
        self.shared
            .update_operation(self.op, |o| o.step = Some(OperationStep::Update(step)));
    }

    fn progress(&self, value: f64) {
        self.shared
            .update_operation(self.op, |o| o.progress = Some(value));
    }

    fn check_cancel(&self) -> Step {
        if self.cancel.is_set() {
            Err(TaskOutcome::Cancelled)
        } else {
            Ok(())
        }
    }

    /// The session to use now: the connection's current one, waited for
    /// while the connection is down.
    async fn session(&self) -> Step<Session> {
        if self.elevated {
            return Ok(self.first.clone());
        }
        let deadline = tokio::time::Instant::now() + self.patience;
        loop {
            let state = self.shared.state();
            let Some(view) = state.connection(self.connection) else {
                return Err(fail(errors::CONNECTION_LOST, &[]));
            };
            if view.status.is_failed() {
                return Err(fail(errors::CONNECTION_LOST, &[]));
            }
            if view.status.is_connected()
                && let Some(session) = self.shared.session(self.connection)
            {
                return Ok(session);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(fail(errors::CONNECTION_LOST, &[]));
            }
            tokio::time::sleep(self.shared.options.task_poll_interval).await;
        }
    }

    /// A plain call, tried again while the server is away.
    async fn call<T, F>(&self, f: impl Fn(Session) -> F) -> Step<T>
    where
        F: Future<Output = xapi::Result<T>>,
    {
        let deadline = tokio::time::Instant::now() + self.patience;
        loop {
            let session = self.session().await?;
            match f(session).await {
                Ok(v) => return Ok(v),
                Err(e)
                    if (e.is_unreachable() || e.is_api(codes::SESSION_INVALID))
                        && !self.elevated
                        && tokio::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(self.shared.options.task_poll_interval).await;
                }
                Err(e) => return Err(TaskOutcome::Failed(e)),
            }
        }
    }

    /// A task started (tried again while the server is away, or with the
    /// connection's next session when this one is gone) and followed to
    /// its end.
    async fn task<F>(&self, span: Span, goes_away: bool, start: impl Fn(Session) -> F) -> Step
    where
        F: Future<Output = xapi::Result<Ref<xapi::Task>>>,
    {
        let deadline = tokio::time::Instant::now() + self.patience;
        let (session, task) = loop {
            let session = self.session().await?;
            match start(session.clone()).await {
                Ok(task) => break (session, task),
                Err(e)
                    if (e.is_unreachable() || e.is_api(codes::SESSION_INVALID))
                        && !self.elevated
                        && tokio::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(self.shared.options.task_poll_interval).await;
                }
                Err(e) => return Err(TaskOutcome::Failed(e)),
            }
        };
        let started = async { Ok(task) };
        done(run_task(self.shared, self.op, &session, started, span, goes_away).await)
    }

    /// `check_update` on `host`, published on the connection.
    async fn check(&self, host: &Ref<Host>) -> Result<Vec<Package>, Arc<xapi::Error>> {
        let result = match self
            .call(async |s| check(self.shared, &s, host).await)
            .await
        {
            Ok(packages) => Ok(packages),
            Err(TaskOutcome::Failed(e)) => Err(Arc::new(e)),
            Err(_) => Err(Arc::new(client_error(errors::CONNECTION_LOST, &[]))),
        };
        publish(
            self.shared,
            self.connection,
            host,
            HostCheck {
                checked: SystemTime::now(),
                result: result.clone(),
            },
        );
        result
    }

    fn host(&self, uuid: &str) -> Option<(Ref<Host>, Arc<HostRecord>)> {
        let model = self.model();
        model
            .hosts
            .iter()
            .find(|(_, h)| h.uuid == uuid)
            .map(|(r, h)| (r.clone(), h.clone()))
    }

    fn vm(&self, uuid: &str) -> Option<(Ref<Vm>, Arc<VmRecord>)> {
        let model = self.model();
        model
            .vms
            .iter()
            .find(|(_, v)| v.uuid == uuid)
            .map(|(r, v)| (r.clone(), v.clone()))
    }

    /// Writes `plan` to the pool.
    async fn save(&self, plan: &Plan) -> Step {
        let text = plan.to_text();
        self.call(async |s| {
            let pool = pool_ref(&s).await?;
            let _ = xapi::pool::remove_from_other_config(&s, &pool, PLAN_KEY).await;
            xapi::pool::add_to_other_config(&s, &pool, PLAN_KEY, &text).await
        })
        .await
    }

    async fn clear(&self) -> Step {
        self.call(async |s| {
            let pool = pool_ref(&s).await?;
            xapi::pool::remove_from_other_config(&s, &pool, PLAN_KEY).await
        })
        .await
    }
}

async fn pool_ref(session: &Session) -> xapi::Result<Ref<xapi::Pool>> {
    xapi::pool::get_all(session)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| xapi::Error::Protocol("the server has no pool".to_owned()))
}

/// Runs an update request made on one connection.
pub(crate) async fn run(
    shared: &Arc<Shared>,
    connection: ConnectionId,
    op: OperationId,
    session: &Session,
    request: &ActionRequest,
) -> TaskOutcome {
    let cancel = Arc::new(CancelFlag::default());
    shared.register_transfer(
        op,
        TransferControl {
            cancel: cancel.clone(),
            finish: None,
        },
    );
    let elevated = shared
        .state()
        .operation(op)
        .is_some_and(|o| o.elevated_as.is_some());
    let mut run = Run {
        shared,
        connection,
        op,
        first: session,
        elevated,
        cancel,
        patience: rules::DEFAULT_RESTART_TIMEOUT,
    };
    let outcome = match request {
        ActionRequest::InstallUpdates(spec) => {
            run.patience = spec.restart_timeout;
            match spec.mode {
                UpdateMode::InstallOnly => match install_only(&run).await {
                    Ok(()) => TaskOutcome::Succeeded,
                    Err(o) => o,
                },
                UpdateMode::Rolling => rolling(&run, spec).await,
            }
        }
        ActionRequest::DiscardRollingUpdate { restore_ha } => {
            match discard(&run, *restore_ha).await {
                Ok(()) => TaskOutcome::Succeeded,
                Err(o) => o,
            }
        }
        _ => TaskOutcome::Failed(xapi::Error::Protocol("not an update request".to_owned())),
    };
    shared.unregister_transfer(op);
    outcome
}

/// Installs the updates of `host` if it has any; returns how many
/// packages.
async fn install(run: &Run<'_>, host: &Ref<Host>, name: &str, at: (usize, usize)) -> Step<usize> {
    let (index, count) = at;
    run.step(UpdateStep::Checking {
        host: name.to_owned(),
    });
    let pending = run
        .check(host)
        .await
        .map_err(|e| TaskOutcome::Failed(copy_of(&e)))?;
    if pending.is_empty() {
        return Ok(0);
    }
    run.step(UpdateStep::Installing {
        host: name.to_owned(),
        index: index + 1,
        count,
    });
    let from = 0.25 * index as f64 / count.max(1) as f64;
    let span = Span(from, from + 0.25 / count.max(1) as f64);
    let none = HashMap::new();
    run.task(span, false, async |s| {
        xapi::host::async_call_plugin(&s, host, PLUGIN, "update", &none).await
    })
    .await?;
    // The server's own clock, as `boot_time` is.
    run.call(async |s| {
        let now = xapi::host::get_servertime(&s, host)
            .await
            .ok()
            .and_then(|t| t.unix_seconds())
            .or_else(|| {
                let now = SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .ok()?;
                i64::try_from(now.as_secs()).ok()
            })
            .unwrap_or(0);
        let _ = xapi::host::remove_from_other_config(&s, host, INSTALL_TIME).await;
        xapi::host::add_to_other_config(&s, host, INSTALL_TIME, &now.to_string()).await
    })
    .await?;
    // What is pending now (nothing, unless more was published meanwhile).
    let _ = run.check(host).await;
    Ok(pending.len())
}

/// "Install only, restart later".
async fn install_only(run: &Run<'_>) -> Step {
    let model = run.model();
    let hosts = live_hosts(&model);
    let count = hosts.len();
    for (index, host) in hosts.iter().enumerate() {
        run.check_cancel()?;
        let name = model
            .hosts
            .get(host)
            .map(|h| h.name_label.clone())
            .unwrap_or_default();
        install(run, host, &name, (index, count)).await?;
    }
    Ok(())
}

/// The rolling update, new or resumed. HA is put back whatever the
/// outcome; the plan is cleared only when everything is done.
async fn rolling(run: &Run<'_>, spec: &UpdateSpec) -> TaskOutcome {
    let model = run.model();
    let recorded = model.pool().and_then(|(_, p)| Plan::read(p));
    let mut plan = match (spec.resume, recorded) {
        (true, Some(Ok(plan))) => plan,
        (true, Some(Err(PlanError::Newer(v)))) => {
            return fail(errors::PLAN_UNREADABLE, &[&v.to_string()]);
        }
        (true, Some(Err(PlanError::Unreadable(why)))) => {
            return fail(errors::PLAN_UNREADABLE, &[&why]);
        }
        (true, None) => return fail(errors::NO_PLAN, &[]),
        (false, _) => Plan::new(&model, spec),
    };
    let mut stranded = Vec::new();
    let result = roll(run, spec, &mut plan, &mut stranded).await;
    let ha = restore_ha(run, &mut plan).await;
    match (result, ha) {
        (Err(outcome), _) => outcome,
        (Ok(()), Err(outcome)) => outcome,
        (Ok(()), Ok(())) => {
            if let Err(outcome) = run.clear().await {
                return outcome;
            }
            if stranded.is_empty() {
                TaskOutcome::Succeeded
            } else {
                fail(errors::NOT_MOVED_BACK, &[&stranded.join(", ")])
            }
        }
    }
}

async fn roll(
    run: &Run<'_>,
    spec: &UpdateSpec,
    plan: &mut Plan,
    stranded: &mut Vec<String>,
) -> Step {
    run.save(plan).await?;
    disable_ha(run, spec, plan).await?;

    // Every server gets its updates before any restarts, the coordinator
    // first: a failure here stops with every server still up.
    let count = plan.hosts.len();
    for index in 0..count {
        if plan.hosts[index].installed {
            continue;
        }
        run.check_cancel()?;
        let Some((host, rec)) = run.host(&plan.hosts[index].uuid) else {
            continue;
        };
        plan.hosts[index].packages = install(run, &host, &rec.name_label, (index, count)).await?;
        plan.hosts[index].installed = true;
        run.save(plan).await?;
    }

    for index in 0..count {
        if plan.hosts[index].done {
            continue;
        }
        run.check_cancel()?;
        restart_host(run, plan, index).await?;
    }

    if plan.move_back {
        move_back(run, plan, stranded).await?;
    }
    Ok(())
}

/// Turns HA off for the duration, remembering how to turn it on again.
async fn disable_ha(run: &Run<'_>, spec: &UpdateSpec, plan: &mut Plan) -> Step {
    let model = run.model();
    let Some((_, pool)) = model.pool() else {
        return Ok(());
    };
    if !pool.ha_enabled || !spec.disable_ha {
        return Ok(());
    }
    let mut ha = plan
        .ha
        .take()
        .unwrap_or_else(|| rules::saved_ha(&model, pool));
    ha.disabled = true;
    plan.ha = Some(ha);
    run.save(plan).await?;
    run.step(UpdateStep::DisablingHa);
    run.task(Span(0.0, 0.0), false, async |s| {
        xapi::pool::async_disable_ha(&s).await
    })
    .await
}

/// Turns HA on again with the settings it had, if the run turned it off.
async fn restore_ha(run: &Run<'_>, plan: &mut Plan) -> Step {
    let Some(ha) = plan.ha.clone().filter(|h| h.disabled) else {
        return Ok(());
    };
    run.step(UpdateStep::EnablingHa);
    let model = run.model();
    let srs: Vec<Ref<xapi::Sr>> = ha
        .heartbeat_srs
        .iter()
        .filter_map(|uuid| model.srs.iter().find(|(_, s)| &s.uuid == uuid))
        .map(|(r, _)| r.clone())
        .collect();
    let configuration: HashMap<String, String> = ha.configuration.into_iter().collect();
    let enabled = async {
        if !model.pool().is_some_and(|(_, p)| p.ha_enabled) {
            run.task(Span(0.98, 1.0), false, async |s| {
                xapi::pool::async_enable_ha(&s, &srs, &configuration).await
            })
            .await?;
        }
        run.call(async |s| {
            let pool = pool_ref(&s).await?;
            xapi::pool::set_ha_host_failures_to_tolerate(&s, &pool, ha.tolerate).await
        })
        .await
    }
    .await;
    match enabled {
        Ok(()) => {
            if let Some(ha) = plan.ha.as_mut() {
                ha.disabled = false;
            }
            // The plan may be about to be cleared; a failure to write it
            // here changes nothing.
            let _ = run.save(plan).await;
            Ok(())
        }
        Err(TaskOutcome::Failed(e)) => Err(fail(errors::HA_NOT_RESTORED, &[&e.to_string()])),
        Err(other) => Err(other),
    }
}

/// The span of server `index`'s restart, and a part of it.
fn host_span(plan: &Plan, index: usize, part: (f64, f64)) -> Span {
    let each = 0.65 / plan.hosts.len().max(1) as f64;
    let from = 0.25 + each * index as f64;
    Span(from + each * part.0, from + each * part.1)
}

/// Empties, restarts and enables one server, if it must restart.
async fn restart_host(run: &Run<'_>, plan: &mut Plan, index: usize) -> Step {
    let entry = plan.hosts[index].clone();
    let name = entry.name.clone();
    let Some((host, rec)) = run.host(&entry.uuid) else {
        return Err(fail(errors::RESTART_TIMEOUT, &[&name]));
    };
    let agent_start = |rec: &HostRecord| {
        rec.other_config
            .get("agent_start_time")
            .cloned()
            .unwrap_or_default()
    };
    let asked = !entry.agent_start.is_empty();
    let restarted = asked && agent_start(&rec) != entry.agent_start;
    if !asked && !entry.disabled && entry.packages == 0 && !rules::restart_required(&rec) {
        plan.hosts[index].done = true;
        return run.save(plan).await;
    }
    let coordinator = objects::is_coordinator(&run.model(), &host);

    if !restarted {
        halt_vms(run, plan, &entry, &host).await?;
        // A marker that never equals a real start time when the server
        // has none.
        let before = agent_start(&rec);
        plan.hosts[index].agent_start = if before.is_empty() {
            "-".to_owned()
        } else {
            before
        };
        plan.hosts[index].disabled = true;
        run.save(plan).await?;

        run.step(UpdateStep::Evacuating { host: name.clone() });
        run.call(async |s| xapi::host::disable(&s, &host).await)
            .await?;
        let emptied = run
            .task(host_span(plan, index, (0.0, 0.4)), false, async |s| {
                xapi::host::async_evacuate(&s, &host, None, None).await
            })
            .await;
        if let Err(outcome) = emptied {
            if entry.was_enabled {
                let _ = run
                    .call(async |s| xapi::host::enable(&s, &host).await)
                    .await;
            }
            plan.hosts[index].disabled = false;
            plan.hosts[index].agent_start.clear();
            let _ = run.save(plan).await;
            return Err(outcome);
        }

        run.step(UpdateStep::Restarting { host: name.clone() });
        run.task(host_span(plan, index, (0.4, 0.5)), coordinator, async |s| {
            xapi::host::async_reboot(&s, &host).await
        })
        .await?;
    }

    run.step(UpdateStep::WaitingFor { host: name.clone() });
    let before = plan.hosts[index].agent_start.clone();
    let deadline = tokio::time::Instant::now() + run.patience;
    let (host, rec) = loop {
        tokio::time::sleep(run.shared.options.task_poll_interval).await;
        let connected = run
            .shared
            .state()
            .connection(run.connection)
            .is_some_and(|v| v.status.is_connected());
        if connected
            && let Some((host, rec)) = run.host(&entry.uuid)
            && agent_start(&rec) != before
            && !agent_start(&rec).is_empty()
            && objects::host_is_live(&run.model(), &rec)
        {
            break (host, rec);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(fail(errors::RESTART_TIMEOUT, &[&name]));
        }
    };
    run.progress(host_span(plan, index, (0.0, 0.8)).1);

    if entry.was_enabled {
        run.step(UpdateStep::Enabling { host: name.clone() });
        if !rec.enabled {
            // `HOST_STILL_BOOTING` counts as "away" and is tried again.
            run.call(async |s| xapi::host::enable(&s, &host).await)
                .await?;
        }
        loop {
            if run.host(&entry.uuid).is_some_and(|(_, r)| r.enabled) {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(fail(errors::RESTART_TIMEOUT, &[&name]));
            }
            tokio::time::sleep(run.shared.options.task_poll_interval).await;
        }
    }
    plan.hosts[index].disabled = false;
    run.save(plan).await?;

    if run
        .host(&entry.uuid)
        .is_some_and(|(_, r)| rules::restart_required(&r))
    {
        return Err(fail(errors::STILL_PENDING, &[&name]));
    }
    let _ = run.check(&host).await;

    restore_vms(run, plan, &entry, &host).await?;
    plan.hosts[index].done = true;
    run.progress(host_span(plan, index, (0.0, 1.0)).1);
    run.save(plan).await
}

/// Shuts down or suspends the VMs of `entry`'s server the wizard chose.
async fn halt_vms(run: &Run<'_>, plan: &mut Plan, entry: &PlanHost, host: &Ref<Host>) -> Step {
    for i in 0..plan.halts.len() {
        let halt = plan.halts[i].clone();
        if halt.host != entry.uuid || halt.halted {
            continue;
        }
        let Some((vm, rec)) = run.vm(&halt.vm) else {
            continue;
        };
        let here = &rec.resident_on == host
            && matches!(
                rec.power_state,
                VmPowerState::Running | VmPowerState::Paused
            );
        if here {
            run.step(UpdateStep::HaltingVm {
                vm: rec.name_label.clone(),
                suspend: halt.how == rules::Halt::Suspend,
            });
            let clean = rec
                .allowed_operations
                .contains(&VmOperations::CleanShutdown);
            run.task(Span(0.25, 0.25), false, async |s| match halt.how {
                rules::Halt::Suspend => xapi::vm::async_suspend(&s, &vm).await,
                rules::Halt::ShutDown if clean => xapi::vm::async_clean_shutdown(&s, &vm).await,
                rules::Halt::ShutDown => xapi::vm::async_hard_shutdown(&s, &vm).await,
            })
            .await?;
            plan.halts[i].halted = true;
            run.save(plan).await?;
        }
    }
    Ok(())
}

/// Starts or resumes, on `host`, the VMs halted for its restart.
async fn restore_vms(run: &Run<'_>, plan: &mut Plan, entry: &PlanHost, host: &Ref<Host>) -> Step {
    for i in 0..plan.halts.len() {
        let halt = plan.halts[i].clone();
        if halt.host != entry.uuid || !halt.halted || halt.restored {
            continue;
        }
        if let Some((vm, rec)) = run.vm(&halt.vm) {
            let start = match rec.power_state {
                VmPowerState::Halted => Some(false),
                VmPowerState::Suspended => Some(true),
                _ => None,
            };
            if let Some(resume) = start {
                run.step(UpdateStep::RestoringVm {
                    vm: rec.name_label.clone(),
                    resume,
                });
                run.task(Span(0.9, 0.9), false, async |s| {
                    if resume {
                        xapi::vm::async_resume_on(&s, &vm, host, false, false).await
                    } else {
                        xapi::vm::async_start_on(&s, &vm, host, false, false).await
                    }
                })
                .await?;
            }
        }
        plan.halts[i].restored = true;
        run.save(plan).await?;
    }
    Ok(())
}

/// Migrates each VM back to the server it was on. A VM that will not go
/// is named in `stranded`; the others still move.
async fn move_back(run: &Run<'_>, plan: &Plan, stranded: &mut Vec<String>) -> Step {
    let moves: Vec<_> = plan
        .homes
        .iter()
        .filter_map(|(vm, home)| {
            let (vm, rec) = run.vm(vm)?;
            let (home, home_rec) = run.host(home)?;
            let model = run.model();
            (rec.power_state == VmPowerState::Running
                && rec.resident_on != home
                && home_rec.enabled
                && objects::host_is_live(&model, &home_rec))
            .then(|| {
                (
                    vm,
                    rec.name_label.clone(),
                    home,
                    home_rec.name_label.clone(),
                )
            })
        })
        .collect();
    let count = moves.len();
    let none = HashMap::new();
    for (index, (vm, vm_name, home, host_name)) in moves.into_iter().enumerate() {
        run.check_cancel()?;
        run.step(UpdateStep::MovingBack {
            vm: vm_name.clone(),
            host: host_name,
        });
        let from = 0.9 + 0.08 * index as f64 / count as f64;
        let moved = run
            .task(Span(from, from + 0.08 / count as f64), false, async |s| {
                xapi::vm::async_pool_migrate(&s, &vm, &home, &none).await
            })
            .await;
        match moved {
            Ok(()) => {}
            Err(TaskOutcome::Cancelled) => return Err(TaskOutcome::Cancelled),
            Err(outcome) => {
                if let TaskOutcome::Failed(e) = &outcome {
                    tracing::warn!(error = %e, "a VM could not be moved back");
                }
                stranded.push(vm_name);
            }
        }
    }
    Ok(())
}

/// Discard: what the run changed is put back (servers enabled, VMs
/// started or resumed, HA when asked) and the record is removed.
async fn discard(run: &Run<'_>, restore: bool) -> Step {
    let model = run.model();
    let mut plan = match model.pool().and_then(|(_, p)| Plan::read(p)) {
        None => return Err(fail(errors::NO_PLAN, &[])),
        // A record this version cannot read is only removed.
        Some(Err(_)) => return run.clear().await,
        Some(Ok(plan)) => plan,
    };
    let mut first_error = None;
    for entry in plan.hosts.clone() {
        let Some((host, rec)) = run.host(&entry.uuid) else {
            continue;
        };
        if entry.disabled && entry.was_enabled && !rec.enabled {
            run.step(UpdateStep::Enabling {
                host: entry.name.clone(),
            });
            if let Err(outcome) = run
                .call(async |s| xapi::host::enable(&s, &host).await)
                .await
            {
                first_error.get_or_insert(outcome);
                continue;
            }
        }
        if objects::host_is_live(&run.model(), &rec)
            && let Err(outcome) = restore_vms(run, &mut plan, &entry, &host).await
        {
            first_error.get_or_insert(outcome);
        }
    }
    if restore && let Err(outcome) = restore_ha(run, &mut plan).await {
        first_error.get_or_insert(outcome);
    }
    run.clear().await?;
    match first_error {
        Some(outcome) => Err(outcome),
        None => Ok(()),
    }
}
