//! Approval in the window (`approval = "window"`): how the MCP server
//! (the `--mcp` process) and the running window exchange a request and
//! the person's answer.
//!
//! They are two processes of the same user, so the channel is a folder in
//! the configuration folder, `mcp-approvals/`, that only that user can
//! open (mode 0700 where the system has modes; on Windows the profile's
//! own access rules):
//!
//! * the server makes the folder when it starts with
//!   `approval = "window"`; a window that finds the folder keeps
//!   `window.alive` fresh while it runs, so the server can tell that
//!   somebody will see the request (and a window writes nothing for a
//!   user who does not use this);
//! * the server writes `<id>.request.json`: who asks (the MCP client's
//!   name), the plan's title and rationale, each step's tool, arguments
//!   and what it does in words, and the plan's hash;
//! * the window shows it and writes `<id>.decision.json` with the hash of
//!   **what it showed** (computed from the request's content, not copied
//!   from it) and the answer;
//! * the server runs the plan only if that hash is the one of the plan it
//!   holds. A request changed on the way gives another hash, and nothing
//!   runs.
//!
//! Files are written whole under another name and renamed, so neither
//! side reads half a file.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The folder, in the configuration folder.
pub const FOLDER: &str = "mcp-approvals";
const ALIVE_FILE: &str = "window.alive";
const REQUEST_SUFFIX: &str = ".request.json";
const DECISION_SUFFIX: &str = ".decision.json";

/// How often the window says it is there.
pub const ALIVE_EVERY: Duration = Duration::from_secs(2);
/// How old the window's sign of life may be.
pub const ALIVE_FOR: Duration = Duration::from_secs(10);

/// One step of a plan, as the person reads it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepRequest {
    pub tool: String,
    pub arguments: Value,
    /// What it does, in words.
    pub summary: String,
    #[serde(default)]
    pub creates: Vec<String>,
    #[serde(default)]
    pub destroys: Vec<String>,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// What the server asks the window to show.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    /// The hash of the plan the server holds ([`content_hash`]).
    pub hash: String,
    /// The MCP client that asked (its `clientInfo`).
    pub client: String,
    pub title: String,
    #[serde(default)]
    pub rationale: String,
    pub steps: Vec<StepRequest>,
    /// Unix seconds after which the request is void.
    pub expires: i64,
}

impl Request {
    /// The hash of what this request says would run: the one a decision
    /// carries.
    pub fn shown_hash(&self) -> String {
        content_hash(
            &self.title,
            &self.rationale,
            self.steps.iter().map(|s| (s.tool.as_str(), &s.arguments)),
        )
    }

    /// The request's own hash is the one of its content.
    pub fn is_consistent(&self) -> bool {
        self.hash == self.shown_hash()
    }

    pub fn expired(&self) -> bool {
        unix_now() >= self.expires
    }
}

/// The person's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub id: String,
    /// The hash of what the window showed.
    pub hash: String,
    pub approved: bool,
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// SHA-256 (hexadecimal) of a plan's content: its title, its rationale
/// and each step's tool and arguments, in order.
pub fn content_hash<'a>(
    title: &str,
    rationale: &str,
    steps: impl Iterator<Item = (&'a str, &'a Value)>,
) -> String {
    let canonical = json!({
        "title": title,
        "rationale": rationale,
        "steps": steps
            .map(|(tool, arguments)| json!({"tool": tool, "arguments": arguments}))
            .collect::<Vec<_>>(),
    });
    let digest = ring::digest::digest(&ring::digest::SHA256, canonical.to_string().as_bytes());
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// An id is safe as a file name.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The approvals folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approvals {
    dir: PathBuf,
}

impl Approvals {
    /// The folder of the configuration folder `config_dir`.
    pub fn in_config_dir(config_dir: &Path) -> Self {
        Self {
            dir: config_dir.join(FOLDER),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Makes the folder (the server, when approvals go through the
    /// window): a window answers requests only where it exists.
    pub fn prepare(&self) -> std::io::Result<()> {
        self.ensure_dir()
    }

    /// Whether the folder is there (some server wants the window's
    /// approvals).
    pub fn wanted(&self) -> bool {
        self.dir.is_dir()
    }

    fn ensure_dir(&self) -> std::io::Result<()> {
        if self.dir.is_dir() {
            return Ok(());
        }
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&self.dir)
    }

    fn write(&self, name: &str, text: &str) -> std::io::Result<()> {
        self.ensure_dir()?;
        let tmp = self.dir.join(format!("{name}.tmp"));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        {
            use std::io::Write;
            let mut file = options.open(&tmp)?;
            file.write_all(text.as_bytes())?;
            file.flush()?;
        }
        std::fs::rename(&tmp, self.dir.join(name))
    }

    // ---- the window's side -------------------------------------------------

    /// The window is running: called every [`ALIVE_EVERY`].
    pub fn mark_alive(&self) -> std::io::Result<()> {
        self.write(ALIVE_FILE, &unix_now().to_string())
    }

    /// The window is closing.
    pub fn mark_gone(&self) {
        let _ = std::fs::remove_file(self.dir.join(ALIVE_FILE));
    }

    /// The requests waiting for an answer, oldest first. Expired ones and
    /// ones that cannot be read are left out.
    pub fn pending(&self) -> Vec<Request> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut found: Vec<(SystemTime, Request)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(REQUEST_SUFFIX) else {
                continue;
            };
            if !valid_id(id) || self.dir.join(format!("{id}{DECISION_SUFFIX}")).exists() {
                continue;
            }
            let Some(request) = std::fs::read_to_string(entry.path())
                .ok()
                .and_then(|text| serde_json::from_str::<Request>(&text).ok())
            else {
                continue;
            };
            if request.id != id || request.expired() {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            found.push((modified, request));
        }
        found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.id.cmp(&b.1.id)));
        found.into_iter().map(|(_, r)| r).collect()
    }

    /// Writes the person's answer to `request`, bound to what was shown.
    pub fn decide(&self, request: &Request, approved: bool) -> std::io::Result<()> {
        let decision = Decision {
            id: request.id.clone(),
            hash: request.shown_hash(),
            approved,
        };
        self.write(
            &format!("{}{DECISION_SUFFIX}", request.id),
            &serde_json::to_string(&decision).map_err(std::io::Error::other)?,
        )
    }

    // ---- the server's side -------------------------------------------------

    /// Whether a window showed a sign of life in the last [`ALIVE_FOR`].
    pub fn window_alive(&self) -> bool {
        std::fs::read_to_string(self.dir.join(ALIVE_FILE))
            .ok()
            .and_then(|text| text.trim().parse::<i64>().ok())
            .is_some_and(|seen| (unix_now() - seen).abs() <= ALIVE_FOR.as_secs() as i64)
    }

    /// Asks the window to show `request`.
    pub fn ask(&self, request: &Request) -> std::io::Result<()> {
        if !valid_id(&request.id) {
            return Err(std::io::Error::other("invalid request id"));
        }
        self.write(
            &format!("{}{REQUEST_SUFFIX}", request.id),
            &serde_json::to_string_pretty(request).map_err(std::io::Error::other)?,
        )
    }

    /// The answer to request `id`, once given.
    pub fn decision(&self, id: &str) -> Option<Decision> {
        let text = std::fs::read_to_string(self.dir.join(format!("{id}{DECISION_SUFFIX}"))).ok()?;
        serde_json::from_str::<Decision>(&text)
            .ok()
            .filter(|d| d.id == id)
    }

    /// Removes the request and its answer.
    pub fn withdraw(&self, id: &str) {
        if !valid_id(id) {
            return;
        }
        let _ = std::fs::remove_file(self.dir.join(format!("{id}{REQUEST_SUFFIX}")));
        let _ = std::fs::remove_file(self.dir.join(format!("{id}{DECISION_SUFFIX}")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> Approvals {
        let dir = std::env::temp_dir().join(format!(
            "xen-mcp-approval-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        Approvals::in_config_dir(&dir)
    }

    fn request(id: &str) -> Request {
        let steps = vec![StepRequest {
            tool: "vm_start".into(),
            arguments: json!({"vm": "build-runner"}),
            summary: "start of VM 'build-runner'".into(),
            creates: Vec::new(),
            destroys: Vec::new(),
            notes: Vec::new(),
        }];
        let mut r = Request {
            id: id.into(),
            hash: String::new(),
            client: "tests".into(),
            title: "Start the runner".into(),
            rationale: "the queue is long".into(),
            steps,
            expires: unix_now() + 60,
        };
        r.hash = r.shown_hash();
        r
    }

    #[test]
    fn a_request_is_answered_and_the_answer_names_what_was_shown() {
        let a = scratch("answer");
        assert!(!a.window_alive(), "no window yet");
        a.mark_alive().unwrap();
        assert!(a.window_alive());
        let r = request("plan-1-abcd");
        a.ask(&r).unwrap();
        assert_eq!(a.pending(), vec![r.clone()]);
        assert!(a.decision(&r.id).is_none());
        a.decide(&r, true).unwrap();
        assert!(a.pending().is_empty(), "answered");
        let d = a.decision(&r.id).unwrap();
        assert!(d.approved);
        assert_eq!(d.hash, r.hash);
        a.withdraw(&r.id);
        assert!(a.decision(&r.id).is_none());
        a.mark_gone();
        assert!(!a.window_alive());
        let _ = std::fs::remove_dir_all(a.dir());
    }

    #[test]
    fn a_changed_request_gives_another_hash() {
        let a = scratch("tampered");
        let r = request("plan-2-abcd");
        a.ask(&r).unwrap();
        // Somebody rewrites the request on the way: another VM, same hash.
        let path = a.dir().join("plan-2-abcd.request.json");
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("build-runner", "db-01");
        std::fs::write(&path, text).unwrap();
        let shown = a.pending().pop().unwrap();
        assert_eq!(shown.hash, r.hash, "the copied hash is the old one");
        assert!(!shown.is_consistent());
        a.decide(&shown, true).unwrap();
        let d = a.decision(&r.id).unwrap();
        assert_ne!(d.hash, r.hash, "the answer names what was shown");
        let _ = std::fs::remove_dir_all(a.dir());
    }

    #[test]
    fn expired_and_odd_requests_are_not_shown() {
        let a = scratch("expired");
        let mut old = request("plan-3-abcd");
        old.expires = unix_now() - 1;
        a.ask(&old).unwrap();
        assert!(a.ask(&request("../escape")).is_err());
        std::fs::write(a.dir().join("x.request.json"), "{not json").unwrap();
        // A request whose id is not its file's name.
        let other = request("plan-4-abcd");
        std::fs::write(
            a.dir().join("plan-5-abcd.request.json"),
            serde_json::to_string(&other).unwrap(),
        )
        .unwrap();
        assert!(a.pending().is_empty());
        let _ = std::fs::remove_dir_all(a.dir());
    }

    #[test]
    fn the_hash_covers_every_part() {
        let args = json!({"vm": "a"});
        let base = content_hash("t", "r", [("vm_start", &args)].into_iter());
        assert_eq!(base.len(), 64);
        assert_eq!(
            base,
            content_hash("t", "r", [("vm_start", &args)].into_iter())
        );
        assert_ne!(
            base,
            content_hash("t2", "r", [("vm_start", &args)].into_iter())
        );
        assert_ne!(
            base,
            content_hash("t", "r2", [("vm_start", &args)].into_iter())
        );
        assert_ne!(
            base,
            content_hash("t", "r", [("vm_reboot", &args)].into_iter())
        );
        let other = json!({"vm": "b"});
        assert_ne!(
            base,
            content_hash("t", "r", [("vm_start", &other)].into_iter())
        );
        assert_ne!(
            base,
            content_hash(
                "t",
                "r",
                [("vm_start", &args), ("vm_start", &args)].into_iter()
            )
        );
    }
}
