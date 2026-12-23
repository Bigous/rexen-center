use std::collections::HashSet;
use std::io::Read;

use serde_json::Value;

use super::*;
use crate::health::{self, HealthSettings};

const NOW: i64 = 1_795_608_000;

fn export(db: &Value) -> Vec<Csv> {
    let model = ConnectionModel::from_database(db);
    let findings = health::findings(health::Input {
        model: &model,
        settings: &HealthSettings::default(),
        now: NOW,
        load: None,
        backed_up: &HashSet::new(),
    });
    tables(&[Source {
        model: &model,
        findings: &findings,
        now: NOW,
    }])
}

/// A strict RFC 4180 reader.
fn parse(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => {
                quoted = false;
                assert!(matches!(chars.peek(), Some(',' | '\r')), "after a quote");
            }
            '"' => {
                assert!(cell.is_empty(), "a quote inside a bare cell");
                quoted = true;
            }
            c if quoted => cell.push(c),
            ',' => row.push(std::mem::take(&mut cell)),
            '\r' => {
                assert_eq!(chars.next(), Some('\n'));
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            '\n' => panic!("a bare line feed"),
            c => cell.push(c),
        }
    }
    assert!(!quoted && cell.is_empty() && row.is_empty());
    rows
}

fn table<'a>(all: &'a [Csv], file: &str) -> &'a Csv {
    all.iter().find(|t| t.file == file).unwrap()
}

/// The cell of `column` in the row whose `key` column is `value`.
fn cell<'a>(t: &'a Csv, key: &str, value: &str, column: &str) -> &'a str {
    let at = |name: &str| t.columns.iter().position(|c| c == name).unwrap();
    let row = t
        .rows
        .iter()
        .find(|r| r[at(key)] == value)
        .unwrap_or_else(|| panic!("no {key} {value} in {}", t.file));
    &row[at(column)]
}

fn dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("xen-core-inventory-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
fn the_lab_pool_matches_its_model() {
    let db = xapi_mock::fixture_records();
    let model = ConnectionModel::from_database(&db);
    let all = export(&db);
    assert_eq!(table(&all, "pools.csv").rows.len(), 1);
    assert_eq!(table(&all, "servers.csv").rows.len(), model.hosts.len());
    assert_eq!(table(&all, "server_nics.csv").rows.len(), model.pifs.len());
    let guests = model
        .vms
        .values()
        .filter(|v| objects::vm_kind(v) == VmKind::Guest)
        .count();
    let vms = table(&all, "vms.csv");
    assert_eq!(vms.rows.len(), guests);
    let web = model
        .vms
        .values()
        .find(|v| v.name_label == "web-01")
        .unwrap();
    assert_eq!(cell(vms, "name", "web-01", "uuid"), web.uuid);
    assert_eq!(cell(vms, "name", "web-01", "power_state"), "Running");
    assert_eq!(cell(vms, "name", "web-01", "server"), "xcp-host-01");
    assert_eq!(
        cell(vms, "name", "web-01", "memory_static_max_bytes"),
        web.memory_static_max.to_string()
    );
    let servers = table(&all, "servers.csv");
    assert_eq!(
        cell(servers, "name", "xcp-host-02", "maintenance_mode"),
        "true"
    );
    assert_eq!(cell(servers, "name", "xcp-host-01", "coordinator"), "true");
    let health = table(&all, "health.csv");
    assert_eq!(cell(health, "check", "sr_broken", "severity"), "error");
    assert_eq!(cell(health, "check", "sr_broken", "object"), "ISO library");
    // Every row has a UUID and the pool's.
    for t in &all {
        let pool = t.columns.iter().position(|c| c == "pool_uuid").unwrap();
        for row in &t.rows {
            assert_eq!(row.len(), t.columns.len(), "{}", t.file);
            assert!(!row[pool].is_empty());
        }
    }
}

#[test]
fn times_are_iso_and_unset_ones_empty() {
    let mut db = xapi_mock::fixture_records();
    db["vm"]["OpaqueRef:vm-web-snap"]["snapshot_time"] = serde_json::json!("20261001T10:30:00Z");
    let all = export(&db);
    let taken = |all: &[Csv]| table(all, "snapshots.csv").rows[0][7].clone();
    assert_eq!(table(&all, "snapshots.csv").columns[7], "taken");
    assert_eq!(taken(&all), "2026-10-01T10:30:00Z");
    db["vm"]["OpaqueRef:vm-web-snap"]["snapshot_time"] = serde_json::json!("19700101T00:00:00Z");
    assert_eq!(taken(&export(&db)), "");
}

#[test]
fn awkward_names_survive_the_format() {
    let mut db = xapi_mock::fixture_records();
    let name = "a \"quoted\", name\r\nwith a line\u{e7}\u{e3}o ";
    db["vm"]["OpaqueRef:vm-web"]["name_label"] = serde_json::json!(name);
    let all = export(&db);
    for t in &all {
        let parsed = parse(&t.text());
        assert_eq!(parsed[0], t.columns);
        assert_eq!(parsed[1..], t.rows[..], "{}", t.file);
    }
    assert!(table(&all, "vms.csv").rows.iter().any(|r| r[2] == name));
}

/// Marks every value of the maps that may hold credentials, then looks for
/// the marks in the files.
#[test]
fn no_secret_is_exported() {
    let mut db = xapi_mock::capture_records();
    let mut marked = 0;
    let secret = [
        "device_config",
        "power_on_config",
        "xenstore_data",
        "sm_config",
        "guest_agent_config",
        "gui_config",
        "external_auth_configuration",
        "license_params",
        "license_server",
        "pv_args",
        "last_booted_record",
        "snapshot_metadata",
        "iscsi_iqn",
        "location",
        "other_config",
    ];
    for (_, records) in db.as_object_mut().unwrap() {
        let Some(records) = records.as_object_mut() else {
            continue;
        };
        for record in records.values_mut() {
            for field in secret {
                match record.get_mut(field) {
                    Some(Value::Object(map)) => {
                        map.insert("password".into(), "S3CRET-MARK".into());
                        map.insert("chappassword".into(), "S3CRET-MARK".into());
                        marked += 1;
                    }
                    Some(v @ Value::String(_)) => {
                        *v = "S3CRET-MARK".into();
                        marked += 1;
                    }
                    _ => {}
                }
            }
        }
    }
    assert!(marked > 100, "{marked}");
    for t in export(&db) {
        assert!(!t.text().contains("S3CRET-MARK"), "{}", t.file);
    }
}

#[test]
fn a_folder_is_replaced_whole() {
    let all = export(&xapi_mock::fixture_records());
    let dir = dir("folder");
    assert!(!folder_has_export(&dir));
    write_folder(&dir, &all).unwrap();
    assert!(folder_has_export(&dir));
    fs::write(dir.join("vms.csv"), "old").unwrap();
    write_folder(&dir, &all).unwrap();
    let mut files: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    let mut expected: Vec<String> = TABLES.iter().map(|(f, _)| (*f).to_owned()).collect();
    expected.sort();
    assert_eq!(files, expected);
    assert_eq!(
        fs::read_to_string(dir.join("vms.csv")).unwrap(),
        table(&all, "vms.csv").text()
    );
    // A name that cannot be written: the others are left as they were.
    fs::remove_file(dir.join("disks.csv")).unwrap();
    fs::create_dir(dir.join("disks.csv.tmp")).unwrap();
    fs::write(dir.join("pools.csv"), "kept").unwrap();
    assert!(write_folder(&dir, &all).is_err());
    assert_eq!(fs::read_to_string(dir.join("pools.csv")).unwrap(), "kept");
    assert!(!dir.join("pools.csv.tmp").exists());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_zip_holds_the_same_files() {
    let all = export(&xapi_mock::fixture_records());
    let dir = dir("zip");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("inventory.zip");
    write_zip(&path, &all).unwrap();
    assert!(!tmp_path(&path).exists());
    let mut zip = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
    assert_eq!(zip.len(), TABLES.len());
    for t in &all {
        let mut text = String::new();
        zip.by_name(&t.file)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, t.text());
    }
    assert!(write_zip(&dir.join("missing").join("x.zip"), &all).is_err());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_readme_lists_every_column() {
    let readme = include_str!("../../../README.md");
    for (file, columns) in TABLES {
        let line = readme
            .lines()
            .find(|l| l.contains(&format!("`{file}`")))
            .unwrap_or_else(|| panic!("the README does not describe {file}"));
        for c in columns {
            assert!(line.contains(&format!("`{c}`")), "{file}: {c}");
        }
    }
}
