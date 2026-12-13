//! Server updates: XCP-ng's `updater.py` host plugin and what a restart
//! does to a server's clocks.
//!
//! * `host.call_plugin(host, "updater.py", "check_update", {})` answers the
//!   JSON list of the packages pending on that server
//!   ([`crate::MockServer::set_pending_updates`]), as the real plugin does
//!   (`name`, `version`, `release`, `description`, `changelog`, `url`,
//!   `size`, `license`).
//! * `update` (plain or `Async.`) installs them: the list empties and the
//!   server is recorded in [`crate::MockServer::updates_installed`]. Its
//!   answer is the plugin's `{stdout, stderr, command, returncode}`.
//! * While busy ([`crate::MockServer::set_updater_busy`]) every function
//!   fails with the plugin's `Failure('-1', ['The updater plugin is busy
//!   (current operation: update)', …])`.
//! * A failing server ([`crate::MockServer::fail_updates_on`]) answers a yum
//!   failure: `Failure('1', ["Command '…' failed with code: 1", …])`.
//! * `host.reboot` gives the server a new `boot_time` and
//!   `agent_start_time`, later than the clock (so later than any install
//!   time written before it), and records it in
//!   [`crate::MockServer::host_reboots`]. A server told to stay down
//!   ([`crate::MockServer::keep_down_after_reboot`]) is not live afterwards
//!   and keeps its old times.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::{Db, Reply, api_error};

/// A pending package: name, version, release.
pub type Pending = (String, String, String);

#[derive(Default)]
pub(crate) struct World {
    /// Per server (reference), the packages with an update.
    pub(crate) pending: HashMap<String, Vec<Pending>>,
    /// How many more plugin calls answer "busy".
    pub(crate) busy: u32,
    /// Servers whose `check_update` or `update` fails.
    pub(crate) failing: Vec<String>,
    /// Servers updated, in order.
    pub(crate) installed: Vec<String>,
    /// Servers restarted, in order.
    pub(crate) reboots: Vec<String>,
    /// Servers that do not come back from a restart.
    pub(crate) stay_down: Vec<String>,
}

impl Db {
    /// The `updater.py` plugin of `host.call_plugin`.
    pub(crate) fn updater_call(&mut self, host: &str, function: &str) -> Reply {
        if self.rec("host", host).is_none() {
            return api_error("HANDLE_INVALID", &["host", host]);
        }
        if self.updates.busy > 0 {
            self.updates.busy -= 1;
            return api_error(
                "-1",
                &[
                    "The updater plugin is busy (current operation: update)",
                    "",
                    "",
                ],
            );
        }
        let failing = self.updates.failing.iter().any(|h| h == host);
        match function {
            "check_update" | "update" if failing => api_error(
                "1",
                &[
                    "Command '['yum', 'update', '-y']' failed with code: 1",
                    "stdout: '', stderr: 'Cannot find a valid baseurl for repo: xcp-ng-base'",
                    "",
                ],
            ),
            "check_update" => {
                let packages: Vec<Value> = self
                    .updates
                    .pending
                    .get(host)
                    .into_iter()
                    .flatten()
                    .map(|(name, version, release)| {
                        json!({
                            "name": name, "version": version, "release": release,
                            "description": format!("The {name} package"),
                            "changelog": Value::Null, "url": "https://xcp-ng.org",
                            "size": 1_048_576, "license": "GPLv2",
                        })
                    })
                    .collect();
                Ok(json!(Value::Array(packages).to_string()))
            }
            "update" => {
                self.updates.pending.remove(host);
                self.updates.installed.push(host.to_owned());
                Ok(json!(
                    json!({
                        "stdout": "Complete!", "stderr": "",
                        "command": ["yum", "update", "--disablerepo=*",
                                    "--enablerepo=xcp-ng-base,xcp-ng-updates", "-y"],
                        "returncode": 0,
                    })
                    .to_string()
                ))
            }
            _ => api_error("XENAPI_PLUGIN_FAILURE", &[function, "AttributeError", ""]),
        }
    }

    /// The clocks of a server that just restarted: `(boot_time,
    /// agent_start_time)`, or `None` if it stays down.
    pub(crate) fn rebooted(&mut self, host: &str) -> Option<(String, String)> {
        self.updates.reboots.push(host.to_owned());
        if self.updates.stay_down.iter().any(|h| h == host) {
            return None;
        }
        let boot = self.vmss.now() + 60 * self.updates.reboots.len() as i64;
        Some((format!("{boot}."), format!("{}.", boot + 45)))
    }
}
