//! The read tools an assistant needs to plan a change: templates, ISOs,
//! running tasks and a summary of a VM's recent load. Like the other read
//! tools they answer from the cache (the summary reads the server's RRDs,
//! as the performance tool does).

use serde_json::{Value, json};
use xen_core::objects::{self, VmKind};
use xen_core::provisioning;

use crate::server::{Args, Call, McpServer, ToolError, ToolResult};
use crate::tools::{connections, contains, tagged, tool};

/// The definitions of these tools.
pub(crate) fn definitions() -> Vec<Value> {
    let name_filter =
        json!({"type": "string", "description": "Only names containing this text (any case)."});
    vec![
        tool(
            "list_templates",
            "List templates",
            "The templates a VM can be made from: vCPUs, memory, the disks they bring or make, and whether making a VM needs an SR.",
            json!({
                "name": name_filter,
                "include_default": {"type": "boolean", "description": "Also the templates that come with the server (default true)."}
            }),
            &[],
            false,
        ),
        tool(
            "list_isos",
            "List ISOs",
            "The ISO images of the pool's ISO libraries, for a VM's DVD drive.",
            json!({"name": name_filter}),
            &[],
            false,
        ),
        tool(
            "list_tasks",
            "List running tasks",
            "The operations running on the server now (XAPI tasks), by any client: name, progress, when they started and on which host.",
            json!({}),
            &[],
            false,
        ),
        tool(
            "get_vm_metrics_summary",
            "VM load summary",
            "The average, minimum, maximum and latest of a VM's CPU, memory, disk and network figures over a recent window, from the server's RRDs. Percent for CPU, bytes for memory, bytes per second for throughput.",
            json!({
                "vm": {"type": "string", "description": "VM UUID or name."},
                "interval": {"type": "string", "enum": ["5s", "1m", "1h", "1d"], "description": "Resolution (default 1m)."},
                "points": {"type": "integer", "minimum": 1, "maximum": 400, "description": "How many of the newest points make the window (default 60: the last hour at 1m)."}
            }),
            &["vm"],
            false,
        ),
    ]
}

pub(crate) async fn call(
    server: &McpServer,
    call: &mut Call,
    name: &str,
    args: &Args<'_>,
) -> ToolResult {
    match name {
        "list_templates" => list_templates(server, call, args).await,
        "list_isos" => list_isos(server, call, args).await,
        "list_tasks" => list_tasks(server, call, args).await,
        _ => metrics_summary(server, call, args).await,
    }
}

async fn list_templates(server: &McpServer, call: &mut Call, args: &Args<'_>) -> ToolResult {
    args.only(&["server", "name", "include_default"])?;
    let name = args.str("name")?;
    let defaults = args.bool("include_default")?.unwrap_or(true);
    let conns = connections(server, call, args).await?;
    let several = conns.len() > 1;
    let mut out = Vec::new();
    for c in &conns {
        let model = &c.model;
        let mut list: Vec<_> = model
            .vms
            .iter()
            .filter(|(_, v)| match objects::vm_kind(v) {
                VmKind::UserTemplate => objects::vm_is_shown(v, false),
                VmKind::DefaultTemplate => defaults,
                _ => false,
            })
            .filter(|(_, v)| contains(&v.name_label, name))
            .collect();
        list.sort_by(|a, b| objects::natural_cmp(&a.1.name_label, &b.1.name_label));
        let items = list
            .into_iter()
            .map(|(_, v)| {
                let provision = v
                    .other_config
                    .get("disks")
                    .map(|xml| provisioning::parse_provision(xml))
                    .unwrap_or_default();
                let disks: Vec<Value> = if provision.is_empty() {
                    provisioning::vm_disks(model, v)
                        .into_iter()
                        .map(|(_, _, _, d)| {
                            json!({
                                "name": d.name_label,
                                "size_bytes": d.virtual_size,
                                "sr": model.get(&d.sr).map(|s| s.name_label.clone()),
                            })
                        })
                        .collect()
                } else {
                    provision
                        .iter()
                        .map(|d| json!({"device": d.device, "size_bytes": d.size, "new": true}))
                        .collect()
                };
                json!({
                    "uuid": v.uuid,
                    "name": v.name_label,
                    "description": v.name_description,
                    "kind": if objects::vm_kind(v) == VmKind::DefaultTemplate { "default" } else { "custom" },
                    "vcpus": v.vcpus_max,
                    "memory_bytes": v.memory_static_max,
                    "disks": disks,
                    // New disks have to go somewhere: `sr` is needed.
                    "needs_sr": !provision.is_empty(),
                    "can_create": provisioning::can_create_from(v),
                })
            })
            .collect();
        out.extend(tagged(items, c, several));
    }
    Ok(json!({"count": out.len(), "templates": out}))
}

async fn list_isos(server: &McpServer, call: &mut Call, args: &Args<'_>) -> ToolResult {
    args.only(&["server", "name"])?;
    let name = args.str("name")?;
    let conns = connections(server, call, args).await?;
    let several = conns.len() > 1;
    let mut out = Vec::new();
    for c in &conns {
        let model = &c.model;
        let mut items = Vec::new();
        for group in provisioning::iso_groups(model, None) {
            let sr_uuid = model.get(&group.sr).map(|s| s.uuid.clone());
            for (vdi, iso_name) in &group.isos {
                if !contains(iso_name, name) {
                    continue;
                }
                let Some(record) = model.get(vdi) else {
                    continue;
                };
                items.push(json!({
                    "uuid": record.uuid,
                    "name": iso_name,
                    "size_bytes": record.virtual_size,
                    "sr": {"uuid": sr_uuid, "name": group.sr_name},
                }));
            }
        }
        out.extend(tagged(items, c, several));
    }
    Ok(json!({"count": out.len(), "isos": out}))
}

async fn list_tasks(server: &McpServer, call: &mut Call, args: &Args<'_>) -> ToolResult {
    args.only(&["server"])?;
    let conns = connections(server, call, args).await?;
    let several = conns.len() > 1;
    let mut out = Vec::new();
    for c in &conns {
        let model = &c.model;
        let mut list: Vec<_> = model
            .tasks
            .values()
            .filter(|t| t.status == xapi::TaskStatusType::Pending)
            .collect();
        list.sort_by_key(|t| t.created.unix_seconds().unwrap_or(0));
        let items = list
            .into_iter()
            .map(|t| {
                json!({
                    "uuid": t.uuid,
                    "name": t.name_label,
                    "description": t.name_description,
                    "progress_percent": (t.progress * 100.0).round(),
                    "started": t.created.unix_seconds().filter(|s| *s > 0).map(crate::audit::unix_rfc3339),
                    "host": model.get(&t.resident_on).map(|h| h.name_label.clone()),
                    "can_cancel": t.allowed_operations.contains(&xapi::TaskAllowedOperations::Cancel),
                })
            })
            .collect();
        out.extend(tagged(items, c, several));
    }
    Ok(json!({"count": out.len(), "tasks": out}))
}

async fn metrics_summary(server: &McpServer, call: &mut Call, args: &Args<'_>) -> ToolResult {
    args.only(&["server", "vm", "interval", "points"])?;
    let interval = crate::perf::interval(args.str("interval")?)?;
    let points = args.u64("points")?.unwrap_or(60).clamp(1, 400) as usize;
    let vm = args.req_str("vm")?;
    let (_, conn) = server.connection(call, args.str("server")?).await?;
    let (target, described) = crate::perf::target(&conn, None, Some(vm))?;
    call.target = Some(described.clone());
    let data = crate::perf::query(server, &conn, target, described, interval, points, None).await?;
    let mut series = Vec::new();
    let mut cpus = Vec::new();
    for s in data["series"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let values: Vec<f64> = s["points"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|p| p[1].as_f64())
            .collect();
        if values.is_empty() {
            continue;
        }
        let average = values.iter().sum::<f64>() / values.len() as f64;
        let name = s["name"].as_str().unwrap_or_default();
        if name
            .strip_prefix("cpu")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        {
            cpus.push(average);
        }
        series.push(json!({
            "name": name,
            "unit": s["unit"],
            "average": average,
            "minimum": values.iter().copied().fold(f64::INFINITY, f64::min),
            "maximum": values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            "latest": s["latest"],
            "samples": values.len(),
        }));
    }
    if series.is_empty() {
        return Err(ToolError::Failed(
            "the server has no performance data for this VM in that window".into(),
        ));
    }
    let mut out = json!({
        "object": data["object"],
        "status": data["status"],
        "interval": data["interval"],
        "points": points,
        "series": series,
    });
    if !cpus.is_empty() {
        out["cpu_average_percent"] = json!(cpus.iter().sum::<f64>() / cpus.len() as f64);
    }
    Ok(out)
}
