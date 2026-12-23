//! `rexencenter --backup` as a process: what it prints and its exit codes
//! where no server is needed. The runs themselves are tested in
//! `xen-core` (`tests/backup_headless.rs`), with a keyring in memory.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Config(PathBuf);

impl Config {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("rexen-backup-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn run(&self, args: &[&str]) -> (Option<i32>, String) {
        let out: Output = Command::new(env!("CARGO_BIN_EXE_rexencenter"))
            .arg("--backup")
            .args(args)
            .env("REXENCENTER_CONFIG_DIR", &self.0)
            .env(
                "REXENCENTER_KEYRING_SERVICE",
                "rexen-center-backup-cli-test",
            )
            .output()
            .expect("the program runs");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        (out.status.code(), text)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Config {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn job(name: &str, to: &Path, more: &str) -> String {
    format!(
        "[[job]]\nname = \"{name}\"\nserver = \"192.0.2.10\"\nvms = [\"web-01\"]\nmode = \"full\"\n\
         destination = '{}'\nschedule = {{ every = \"day\", at = \"02:00\" }}\n{more}\n",
        to.display()
    )
}

#[test]
fn lists_the_jobs_and_says_what_is_wrong() {
    let c = Config::new("list");
    assert_eq!(c.run(&["--list"]), (Some(0), "no backup jobs\n".into()));
    let text = job("nightly", &c.0, "") + &job("off", &c.0, "enabled = false");
    c.write("backups.toml", &text);
    let (code, out) = c.run(&["--list"]);
    assert_eq!(code, Some(0));
    assert!(
        out.starts_with("nightly\n  server: 192.0.2.10\n  schedule: daily\n"),
        "{out}"
    );
    assert!(out.contains("next run: disabled"), "{out}");
    let (code, out) = c.run(&["--job", "weekly"]);
    assert_eq!(
        (code, out.as_str()),
        (Some(2), "no backup job is named 'weekly'\n")
    );
    // Its server is not saved: nothing is asked of a keyring.
    let (code, out) = c.run(&["--job", "nightly"]);
    assert_eq!(
        (code, out.as_str()),
        (Some(2), "nightly: 192.0.2.10 is not a saved server\n")
    );
    let bad = c.write("bad.toml", &(text + "sevrer = 1\n"));
    let (code, out) = c.run(&["--backup-config", bad.to_str().unwrap()]);
    assert_eq!(code, Some(2));
    assert!(out.starts_with("invalid backup configuration: "), "{out}");
    // A log of its own, apart from the window's.
    let logs: Vec<String> = std::fs::read_dir(c.0.join("logs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        logs.iter().any(|l| l.starts_with("rexen-center-backup")),
        "{logs:?}"
    );
    assert!(logs.contains(&"backup.jsonl".to_owned()), "{logs:?}");
}
