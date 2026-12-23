//! The command-line modes, which do not open the window:
//!
//! ```text
//! rexencenter --add-server <address> [--user <name>] --password-stdin
//! rexencenter --forget-server <address>
//! rexencenter --mcp [--mcp-config <file>]
//! rexencenter --mcp --http [<address>:<port>] [--mcp-config <file>]
//! rexencenter --mcp-token [--rotate]
//! rexencenter --backup [--job <name>] [--backup-config <file>] [--list]
//! ```
//!
//! `--add-server` saves the server (marked to reconnect on the next start)
//! and stores the password read from standard input in the OS keyring, like
//! the connect dialog does with "Remember password". The certificate is
//! still confirmed in the window on first connection. `--forget-server`
//! removes the server and its saved password.
//!
//! `--mcp` runs the Model Context Protocol server on standard input and
//! output instead of the window (the `xen-mcp` crate); its configuration is
//! `mcp.toml` in the configuration folder unless `--mcp-config` names
//! another file. With `--http` it serves MCP's Streamable HTTP instead, on
//! this machine only unless `mcp.toml` allows more; `--mcp-token` prints the
//! bearer token its clients need, and `--rotate` replaces it.
//!
//! `--backup` runs the backup jobs that are due and ends
//! ([`xen_core::backup_headless`]); it is what the operating system's
//! scheduler starts. `--job` runs one job whether it is due or not,
//! `--list` prints the jobs and their next run.

use std::io::BufRead;
use std::net::SocketAddr;

use xapi::Endpoint;
use xen_core::{Store, backup_headless};

/// What the command line asks for.
pub enum Cli {
    /// Open the window.
    Gui,
    AddServer {
        address: String,
        user: String,
    },
    ForgetServer {
        address: String,
    },
    /// Serve MCP on stdio, or over HTTP on the address `http`; `config`
    /// overrides `mcp.toml`'s location.
    Mcp {
        config: Option<std::path::PathBuf>,
        http: Option<SocketAddr>,
    },
    /// Print the bearer token of MCP over HTTP, after replacing it with
    /// `rotate`.
    McpToken {
        rotate: bool,
    },
    /// Run the backup jobs that are due.
    Backup(backup_headless::Options),
    Help,
}

/// Parses the arguments (without the program name).
pub fn parse(args: &[String]) -> Result<Cli, String> {
    let mut iter = args.iter();
    let Some(first) = iter.next() else {
        return Ok(Cli::Gui);
    };
    match first.as_str() {
        "-h" | "--help" => Ok(Cli::Help),
        "--add-server" => {
            let address = iter.next().ok_or("--add-server needs an address")?.clone();
            let mut user = "root".to_owned();
            let mut stdin = false;
            while let Some(arg) = iter.next() {
                match arg.as_str() {
                    "--user" => user = iter.next().ok_or("--user needs a name")?.clone(),
                    "--password-stdin" => stdin = true,
                    other => return Err(format!("unexpected argument {other}")),
                }
            }
            if !stdin {
                return Err(
                    "--add-server reads the password from standard input: add --password-stdin"
                        .into(),
                );
            }
            Ok(Cli::AddServer { address, user })
        }
        "--forget-server" => {
            let address = iter
                .next()
                .ok_or("--forget-server needs an address")?
                .clone();
            match iter.next() {
                Some(other) => Err(format!("unexpected argument {other}")),
                None => Ok(Cli::ForgetServer { address }),
            }
        }
        "--mcp" => {
            let mut config = None;
            let mut http = None;
            let mut iter = iter.peekable();
            while let Some(arg) = iter.next() {
                match arg.as_str() {
                    "--mcp-config" => {
                        config = Some(iter.next().ok_or("--mcp-config needs a file")?.into());
                    }
                    "--http" => {
                        http = Some(match iter.next_if(|a| !a.starts_with("--")) {
                            Some(address) => http_address(address)?,
                            None => DEFAULT_HTTP,
                        });
                    }
                    other => return Err(format!("unexpected argument {other}")),
                }
            }
            Ok(Cli::Mcp { config, http })
        }
        "--mcp-token" => match (iter.next().map(String::as_str), iter.next()) {
            (None, _) => Ok(Cli::McpToken { rotate: false }),
            (Some("--rotate"), None) => Ok(Cli::McpToken { rotate: true }),
            (Some("--rotate"), Some(other)) => Err(format!("unexpected argument {other}")),
            (Some(other), _) => Err(format!("unexpected argument {other}")),
        },
        "--backup" => {
            let mut options = backup_headless::Options::default();
            while let Some(arg) = iter.next() {
                match arg.as_str() {
                    "--job" => {
                        options.job = Some(iter.next().ok_or("--job needs a name")?.clone());
                    }
                    "--backup-config" => {
                        options.config =
                            Some(iter.next().ok_or("--backup-config needs a file")?.into());
                    }
                    "--list" => options.list = true,
                    other => return Err(format!("unexpected argument {other}")),
                }
            }
            Ok(Cli::Backup(options))
        }
        other => Err(format!("unknown argument {other} (see --help)")),
    }
}

/// Where `--http` listens when it names no address: this machine, on a
/// port the system chooses.
const DEFAULT_HTTP: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0);

/// `<address>:<port>`; `localhost` is the IPv4 loopback address.
fn http_address(text: &str) -> Result<SocketAddr, String> {
    let numeric = match text.strip_prefix("localhost:") {
        Some(port) => format!("127.0.0.1:{port}"),
        None => text.to_owned(),
    };
    numeric
        .parse()
        .map_err(|_| format!("--http needs an IP address and a port (127.0.0.1:8765), not {text}"))
}

/// The `--help` text: the subtitle and the usage.
pub fn usage() -> String {
    let bin = xen_core::branding::BINARY_NAME;
    let pad = " ".repeat(bin.len());
    format!(
        "{subtitle}

usage:
  {bin}                                   open the window
  {bin} --add-server <address> [--user <name>] --password-stdin
  {pad}                                   save a server and its password (read from stdin)
  {bin} --forget-server <address>         remove a saved server and its password
  {bin} --mcp [--mcp-config <file>]       run the MCP server on stdin/stdout (mcp.toml)
  {bin} --mcp --http [<address>:<port>] [--mcp-config <file>]
  {pad}                                   run the MCP server over HTTP
  {bin} --mcp-token [--rotate]            print (or replace) the token of the HTTP server
  {bin} --backup [--job <name>] [--backup-config <file>]
  {pad}                                   run the backup jobs that are due (or that one)
  {bin} --backup --list                   print the backup jobs and their next run",
        subtitle = xen_core::branding::SUBTITLE,
    )
}

/// Runs a provisioning command; returns the process exit code.
pub fn run(cli: Cli, store: &Store) -> i32 {
    match cli {
        Cli::Gui | Cli::Mcp { .. } | Cli::McpToken { .. } | Cli::Backup(_) => 0,
        Cli::Help => {
            println!("{}", usage());
            0
        }
        Cli::AddServer { address, user } => {
            let endpoint = match Endpoint::parse(&address) {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            };
            let mut password = String::new();
            if let Err(e) = std::io::stdin().lock().read_line(&mut password) {
                eprintln!("could not read the password: {e}");
                return 2;
            }
            let password = password.trim_end_matches(['\r', '\n']);
            if password.is_empty() {
                eprintln!("empty password on standard input");
                return 2;
            }
            if let Err(e) = store.save_password(&user, &endpoint, password) {
                eprintln!("could not save the password in the keyring: {e}");
                return 1;
            }
            let label = endpoint.to_string();
            store.remember_server(None, &label, &user);
            println!("saved {label} (user {user})");
            0
        }
        Cli::ForgetServer { address } => {
            let label = Endpoint::parse(&address).map_or(address, |e| e.to_string());
            let before = store.settings().servers.len();
            let after = store.forget_server(&label).servers.len();
            if after < before {
                println!("forgot {label}");
                0
            } else {
                eprintln!("{label} is not a saved server");
                1
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use xen_core::{MemorySecretStore, SecretStore};

    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parses_commands() {
        assert!(matches!(parse(&[]), Ok(Cli::Gui)));
        assert!(matches!(
            parse(&args(&["--add-server", "10.0.0.1", "--password-stdin"])),
            Ok(Cli::AddServer { ref user, .. }) if user == "root"
        ));
        assert!(matches!(
            parse(&args(&["--add-server", "h", "--user", "admin", "--password-stdin"])),
            Ok(Cli::AddServer { ref user, .. }) if user == "admin"
        ));
        assert!(
            parse(&args(&["--add-server", "h"])).is_err(),
            "no password source"
        );
        assert!(parse(&args(&["--add-server", "h", "--password", "x"])).is_err());
        assert!(matches!(
            parse(&args(&["--forget-server", "h"])),
            Ok(Cli::ForgetServer { .. })
        ));
        assert!(parse(&args(&["--bogus"])).is_err());
        assert!(matches!(
            parse(&args(&["--mcp"])),
            Ok(Cli::Mcp {
                config: None,
                http: None
            })
        ));
        assert!(matches!(
            parse(&args(&["--mcp", "--mcp-config", "/tmp/m.toml"])),
            Ok(Cli::Mcp { config: Some(ref p), http: None }) if p.ends_with("m.toml")
        ));
        assert!(parse(&args(&["--mcp", "--mcp-config"])).is_err());
        assert!(parse(&args(&["--mcp", "--write"])).is_err());
    }

    #[test]
    fn parses_the_http_transport_and_its_token() {
        let http = |list: &[&str]| match parse(&args(list)) {
            Ok(Cli::Mcp { config, http }) => Ok((http.map(|a| a.to_string()), config.is_some())),
            Ok(_) => panic!("not --mcp"),
            Err(e) => Err(e),
        };
        let at = |a: &str| Some(a.to_owned());
        assert_eq!(http(&["--mcp", "--http"]), Ok((at("127.0.0.1:0"), false)));
        assert_eq!(
            http(&["--mcp", "--http", "--mcp-config", "f"]),
            Ok((at("127.0.0.1:0"), true))
        );
        assert_eq!(
            http(&["--mcp", "--http", "localhost:8765", "--mcp-config", "f"]),
            Ok((at("127.0.0.1:8765"), true))
        );
        assert_eq!(
            http(&["--mcp", "--http", "[::1]:8765"]),
            Ok((at("[::1]:8765"), false))
        );
        for bad in ["8765", "127.0.0.1", "example.com:80"] {
            assert!(http(&["--mcp", "--http", bad]).is_err(), "{bad}");
        }
        assert!(parse(&args(&["--http"])).is_err());
        assert!(matches!(
            parse(&args(&["--mcp-token"])),
            Ok(Cli::McpToken { rotate: false })
        ));
        assert!(matches!(
            parse(&args(&["--mcp-token", "--rotate"])),
            Ok(Cli::McpToken { rotate: true })
        ));
        assert!(parse(&args(&["--mcp-token", "--rotat"])).is_err());
        assert!(parse(&args(&["--mcp-token", "--rotate", "x"])).is_err());
    }

    #[test]
    fn parses_backup() {
        let backup = |list: &[&str]| match parse(&args(list)) {
            Ok(Cli::Backup(o)) => Ok((o.job, o.config.map(|p| p.display().to_string()), o.list)),
            Ok(_) => panic!("not --backup"),
            Err(e) => Err(e),
        };
        assert_eq!(backup(&["--backup"]), Ok((None, None, false)));
        assert_eq!(
            backup(&["--backup", "--job", "nightly", "--backup-config", "b.toml"]),
            Ok((Some("nightly".into()), Some("b.toml".into()), false))
        );
        assert_eq!(backup(&["--backup", "--list"]), Ok((None, None, true)));
        for bad in [
            &["--backup", "--job"][..],
            &["--backup", "--backup-config"],
            &["--backup", "nightly"],
            &["--job", "nightly"],
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn usage_names_the_program() {
        let text = usage();
        assert!(text.starts_with(xen_core::branding::SUBTITLE), "{text}");
        assert!(
            text.contains("  rexencenter --mcp [--mcp-config <file>]"),
            "{text}"
        );
        assert!(!text.to_lowercase().contains("xenadmin"), "{text}");
    }

    #[test]
    fn forget_removes_entry_and_password() {
        let secrets = Arc::new(MemorySecretStore::new());
        let store = Store::in_memory(secrets.clone());
        let endpoint = Endpoint::parse("10.0.0.1").unwrap();
        store.save_password("root", &endpoint, "pw").unwrap();
        store.remember_server(None, "10.0.0.1", "root");
        let code = run(
            Cli::ForgetServer {
                address: "https://10.0.0.1:443".into(),
            },
            &store,
        );
        assert_eq!(code, 0);
        assert!(store.settings().servers.is_empty());
        assert_eq!(secrets.get("root@https://10.0.0.1:443").unwrap(), None);
        assert_eq!(
            run(
                Cli::ForgetServer {
                    address: "10.0.0.1".into()
                },
                &store
            ),
            1
        );
    }
}
