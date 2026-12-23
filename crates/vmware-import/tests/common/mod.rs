//! Helpers shared by the tests.
#![allow(dead_code)]

use std::time::Duration;

use vmware_import::mock::{MockInventory, MockVsphere, PASSWORD, USERNAME};
use vmware_import::{Client, ConnectOptions, DatastoreLocation, Inventory, Vm};

/// Options that do not make a test wait.
pub fn quick() -> ConnectOptions {
    ConnectOptions {
        retry_delay: Duration::from_millis(5),
        ..ConnectOptions::default()
    }
}

pub async fn connect_with(server: &MockVsphere, options: ConnectOptions) -> Client {
    Client::connect_with(
        &server.address(),
        USERNAME,
        PASSWORD.into(),
        Some(server.fingerprint()),
        options,
    )
    .await
    .expect("connect")
}

pub async fn started(inventory: MockInventory) -> (MockVsphere, Client) {
    let server = MockVsphere::start(inventory).await;
    let client = connect_with(&server, quick()).await;
    (server, client)
}

pub fn vm<'a>(inventory: &'a Inventory, name: &str) -> &'a Vm {
    let vm = inventory.vms.iter().find(|v| v.name == name);
    vm.unwrap_or_else(|| panic!("no VM {name}"))
}

pub fn esxi_file(path: &str) -> DatastoreLocation {
    DatastoreLocation {
        datacenter_path: "ha-datacenter".into(),
        datastore: "datastore1".into(),
        path: path.into(),
    }
}
