//! The health and load balancing tools: what the window's Health views and
//! Balance Load dialog show, from the same functions
//! ([`xen_core::health`], [`xen_core::balance`]). They only read: no tool
//! here moves a VM.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use xen_core::balance::{Excluded, HostLoad, NotReady, Snapshot, Verdict, Why};
use xen_core::balance_run::BalanceInput;
use xen_core::health::{self, Area, Severity};
use xen_core::health_run;
use xen_core::load::{LoadData, LoadWindow};
use xen_core::{Command, ConnectionView, Precheck, PrecheckResult};

use crate::server::{Args, Call, McpServer, ToolError, ToolResult};
use crate::tools::{connections, tagged, tool};

/// The backup jobs, whose VMs need no snapshot schedule; none when there
/// are none or their file cannot be read.
fn backup_jobs(server: &McpServer) -> xen_core::backup::Jobs {
    let Some(dir) = &server.config_dir else {
        return Default::default();
    };
    xen_core::backup::Jobs::load(&dir.join(xen_core::backup::CONFIG_FILE)).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "backup jobs");
        Default::default()
    })
}

pub(crate) fn definitions() -> Vec<Value> {
    let severities: Vec<&str> = Severity::ALL.map(Severity::id).to_vec();
    let areas: Vec<&str> = Area::ALL.map(Area::id).to_vec();
    vec![
        tool(
            "get_health",
            "Health findings",
            "What the console's health checks find wrong in the pools: severity, object, what it is, why it matters. Uses the thresholds and the ignored findings of the window's Options > Health. 'server' also takes a pool's name or UUID; without it, every configured server's pool.",
            json!({
                "severity": {"type": "string", "enum": severities, "description": "Only findings at least this serious."},
                "area": {"type": "string", "enum": areas, "description": "Only findings of this area."},
                "include_ignored": {"type": "boolean", "description": "Also those the user chose to ignore (default false)."}
            }),
            &[],
            false,
        ),
        tool(
            "get_balance_recommendations",
            "Load balancing advice",
            "The VM migrations that would even out the load of a pool's hosts, each checked with the server, with the hosts' CPU and memory now and after. It only recommends: nothing is moved. VMs tagged 'no-balance' stay, VMs sharing a tag 'anti-affinity:<group>' are kept apart. 'server' also takes a pool's name or UUID.",
            json!({
                "window": {"type": "string", "enum": ["15m", "1h", "1d"], "description": "Average the load over this time (default 15m)."}
            }),
            &[],
            false,
        ),
    ]
}

/// Measures the load of the hosts of `conns` over `window`, all at once: a
/// whole round each, or what is known when the time is up.
async fn measure(
    server: &McpServer,
    conns: &[Arc<ConnectionView>],
    window: LoadWindow,
) -> Vec<Arc<LoadData>> {
    let handles: Vec<_> = conns
        .iter()
        .map(|c| {
            let (handle, link) = health_run::pair(window);
            server.backend.send(Command::WatchLoad {
                connection: c.id,
                link,
            });
            handle
        })
        .collect();
    let deadline = Instant::now() + server.timings.performance_wait;
    while handles.iter().any(|h| h.data().rounds == 0) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    handles.iter().map(|h| h.data()).collect()
}

pub(crate) async fn get_health(server: &McpServer, call: &mut Call, args: &Args<'_>) -> ToolResult {
    args.only(&["server", "severity", "area", "include_ignored"])?;
    let severity = match args.str("severity")? {
        None => Severity::Information,
        Some(s) => Severity::ALL
            .into_iter()
            .find(|x| x.id() == s)
            .ok_or_else(|| {
                ToolError::Invalid(format!(
                    "severity '{s}' is not one of error, warning, information"
                ))
            })?,
    };
    let area = match args.str("area")? {
        None => None,
        Some(a) => Some(Area::ALL.into_iter().find(|x| x.id() == a).ok_or_else(|| {
            let all = Area::ALL.map(Area::id).join(", ");
            ToolError::Invalid(format!("area '{a}' is not one of {all}"))
        })?),
    };
    let ignored = args.bool("include_ignored")?.unwrap_or(false);
    let conns = connections(server, call, args).await?;
    let several = conns.len() > 1;
    let loads = measure(server, &conns, LoadWindow::QuarterHour).await;
    let settings = server.backend.state().settings.health.clone();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let jobs = backup_jobs(server);
    let mut out = Vec::new();
    let mut pools = Vec::new();
    for (c, load) in conns.iter().zip(&loads) {
        let found = health::findings(health::Input {
            model: &c.model,
            settings: &settings,
            now,
            load: Some(load),
            backed_up: &xen_core::backup::covered_vms(&jobs, &c.server, &c.model),
        });
        let [errors, warnings, information] = health::counts(found.iter());
        // Hosts whose load is not known: the checks that need it said
        // nothing about them.
        let unmeasured: Vec<&str> = c
            .model
            .hosts
            .iter()
            .filter(|(r, h)| {
                xen_core::objects::host_is_live(&c.model, h)
                    && (load.failed.contains(r) || load.host(h).is_none())
            })
            .map(|(_, h)| h.name_label.as_str())
            .collect();
        pools.push(json!({
            "server": c.server,
            "pool": c.model.pool().map(|(_, p)| xen_core::objects::pool_name(&c.model, p)),
            "errors": errors,
            "warnings": warnings,
            "information": information,
            "ignored": found.iter().filter(|f| f.ignored).count(),
            "hosts_not_measured": unmeasured,
        }));
        let items = found
            .iter()
            .filter(|f| f.severity <= severity)
            .filter(|f| area.is_none_or(|a| f.check.area() == a))
            .filter(|f| ignored || !f.ignored)
            .map(|f| {
                let mut v = json!({
                    "check": f.check.id(),
                    "area": f.check.area().id(),
                    "severity": f.severity.id(),
                    "object": {"kind": f.object.class(), "uuid": f.uuid, "name": f.name},
                    "finding": f.statement_en(),
                    "why": f.why_en(),
                });
                if f.ignored {
                    v["ignored"] = json!(true);
                }
                v
            })
            .collect();
        out.extend(tagged(items, c, several));
    }
    Ok(json!({"count": out.len(), "findings": out, "pools": pools}))
}

/// One decimal is all the figures are good for.
fn round(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn host_json(h: &HostLoad) -> Value {
    json!({
        "name": h.name,
        "cpu_percent": round(h.cpu),
        "cpu_peak_percent": h.cpu_peak.map(round),
        "memory_percent": round(h.memory),
    })
}

pub(crate) async fn get_balance_recommendations(
    server: &McpServer,
    call: &mut Call,
    args: &Args<'_>,
) -> ToolResult {
    args.only(&["server", "window"])?;
    let window = match args.str("window")?.unwrap_or("15m") {
        "15m" => LoadWindow::QuarterHour,
        "1h" => LoadWindow::Hour,
        "1d" => LoadWindow::Day,
        other => {
            return Err(ToolError::Invalid(format!(
                "window '{other}' is not one of 15m, 1h, 1d"
            )));
        }
    };
    let (_, conn) = server.connection(call, args.str("server")?).await?;
    let load = measure(server, std::slice::from_ref(&conn), window).await;
    let load = load.first().cloned().unwrap_or_default();
    let settings = server.backend.state().settings.health.balance;
    let snapshot = Snapshot::new(&conn.model, &load).map_err(|e| {
        ToolError::Failed(
            match e {
                NotReady::OneHost => {
                    "balancing needs at least two hosts that are running and not in maintenance mode"
                }
                NotReady::NoFigures => "the hosts gave no performance data in time",
            }
            .into(),
        )
    })?;
    let input = BalanceInput {
        snapshot: snapshot.clone(),
        settings,
    };
    let check = Precheck::Balance {
        input: Box::new(input),
    };
    let plan = match server.precheck(conn.id, check).await? {
        PrecheckResult::Balance(Ok(plan)) => plan,
        PrecheckResult::Balance(Err(e)) => {
            return Err(ToolError::Failed(format!(
                "the moves could not be checked: {e}"
            )));
        }
        _ => return Err(ToolError::Failed("unexpected answer".into())),
    };
    let after = snapshot.after(plan.moves.iter().map(|m| (&m.vm, &m.to)));
    let moves: Vec<Value> = plan
        .moves
        .iter()
        .map(|m| {
            let change = |c: &xen_core::balance::Change| {
                json!({
                    "cpu_percent": {"before": round(c.cpu.0), "after": round(c.cpu.1)},
                    "memory_percent": {"before": round(c.memory.0), "after": round(c.memory.1)},
                })
            };
            json!({
                "vm": {"uuid": m.vm_uuid, "name": m.vm_name},
                "from": m.from_name,
                "to": m.to_name,
                "reason": match m.why {
                    Why::Cpu => "the source host's CPU is overloaded",
                    Why::Memory => "the source host's memory is nearly full",
                    Why::Spread => "the source host is much busier than the target",
                },
                "source": change(&m.leaving),
                "target": change(&m.joining),
            })
        })
        .collect();
    let excluded: Vec<Value> = snapshot
        .vms
        .iter()
        .filter_map(|v| {
            let why = match v.excluded? {
                Excluded::Tagged => "tagged no-balance",
                Excluded::Pinned => "it has local disks or devices",
                Excluded::NotOffered => "the server cannot migrate it now",
                Excluded::NoFigures => "it has no performance data",
            };
            Some(json!({"name": v.name, "reason": why}))
        })
        .collect();
    Ok(json!({
        "pool": conn.model.pool().map(|(_, p)| xen_core::objects::pool_name(&conn.model, p)),
        "verdict": match plan.verdict {
            Verdict::Balanced => "balanced",
            Verdict::Solved => "the moves balance the pool",
            Verdict::Improved => "the moves help, but do not balance the pool completely",
            Verdict::Stuck => "not balanced, but no VM can move to improve it",
        },
        "moves": moves,
        "hosts": snapshot.hosts.iter().map(host_json).collect::<Vec<_>>(),
        "hosts_after": after.iter().map(host_json).collect::<Vec<_>>(),
        "hosts_not_measured": snapshot.unknown,
        "vms_that_stay": excluded,
        "thresholds": {
            "cpu_percent": settings.cpu_percent,
            "memory_percent": settings.memory_percent,
            "margin_points": settings.margin,
            "max_moves": settings.max_moves,
        },
    }))
}

impl McpServer {
    /// Asks the backend's question `check` and waits for its answer.
    async fn precheck(
        &self,
        connection: xen_core::ConnectionId,
        check: Precheck,
    ) -> Result<PrecheckResult, ToolError> {
        let id = self.precheck_numbers.fetch_add(1, Ordering::Relaxed);
        let (tell, answer) = tokio::sync::oneshot::channel();
        self.prechecks().insert(id, tell);
        self.backend.send(Command::Precheck {
            connection,
            id,
            check,
        });
        let answer = tokio::time::timeout(self.timings.performance_wait, answer).await;
        self.prechecks().remove(&id);
        match answer {
            Ok(Ok(result)) => Ok(result),
            _ => Err(ToolError::Failed(
                "the server did not answer in time".into(),
            )),
        }
    }
}
