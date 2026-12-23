//! A small read-only client of VMware vSphere, for importing VMs.
//!
//! It logs in to an ESXi host or a vCenter (vSphere 6.7 to 8.x), lists the
//! virtual machines and reads their disk files. It never changes anything on
//! the VMware side: the only calls it can make are the ones listed in
//! [`READ_ONLY_CALLS`], and `GET` and `HEAD` of datastore files.
//!
//! * [`Client`]: connection, login, logout.
//! * [`Inventory`], [`Vm`]: what [`Client::inventory`] returns.
//! * [`ineligibilities`]: why a VM cannot be imported.
//! * [`DatastoreFile`]: any file of a datastore, read by ranges.
//! * [`DatastoreDisk`]: a VM disk, through its descriptor and flat extent.
//! * `mock` (feature `testing`): a vSphere server for tests.
//!
//! ```no_run
//! # async fn example() -> vmware_import::Result<()> {
//! use vmware_import::{Client, Error};
//!
//! let trust = match Client::connect("vc.lab", "root", "secret".into(), None).await {
//!     // Show it to the user, who accepts it.
//!     Err(Error::UntrustedCertificate { fingerprint, .. }) => Some(fingerprint),
//!     other => return other.map(drop),
//! };
//! let client = Client::connect("vc.lab", "root", "secret".into(), trust).await?;
//! for vm in client.inventory().await?.vms {
//!     let reasons = vm.ineligibilities();
//!     if !reasons.is_empty() {
//!         println!("{}: {}", vm.name, reasons[0]);
//!         continue;
//!     }
//!     for location in vm.disks.iter().filter_map(|d| d.location.as_ref()) {
//!         let disk = client.open_disk(location).await?;
//!         let mut stream = disk.stream(0, disk.len());
//!         while let Some(piece) = stream.next().await? {
//!             // `stream.offset()` is now the end of `piece` on the disk.
//!             println!("{} bytes", piece.len());
//!         }
//!     }
//! }
//! client.logout().await
//! # }
//! ```
//!
//! # Certificates
//!
//! vSphere servers usually have self-signed certificates. As for XCP-ng
//! servers, the user confirms the SHA-256 fingerprint once: connecting
//! without a fingerprint, or with another one, fails with
//! [`Error::UntrustedCertificate`]; connect again with the fingerprint it
//! carries. Nothing is sent to the server before that, the password least of
//! all.
//!
//! # Sessions
//!
//! A vSphere server keeps a limited number of sessions, so each one is logged
//! out: [`Client::logout`] does it and waits; when the last handle on a
//! session (clients, files, disks and streams) is dropped without it, a
//! logout is started on the Tokio runtime the client was made on. That one is
//! best effort: it does not happen if that runtime is gone or stops first.
//!
//! A session ends on its own about 30 minutes after its last SOAP call, and
//! reading disks may not count, so the client makes a cheap call
//! (`CurrentTime`) from time to time while a handle exists.
//!
//! # Secrets
//!
//! The password is dropped once logged in. Neither it nor the session cookie
//! is ever in a log, an error or a `Debug` output.

mod client;
mod datastore;
mod eligibility;
mod error;
mod inventory;
#[cfg(feature = "testing")]
pub mod mock;
mod soap;
mod vmdk;
mod xml;

pub use client::{About, ApiType, Client, ConnectOptions, Password, READ_ONLY_CALLS};
pub use datastore::{DatastoreFile, DatastoreLocation, DatastoreStream};
pub use eligibility::{Ineligible, ineligibilities};
pub use error::{DiskProblem, Error, Result};
pub use inventory::{
    CdDrive, ComputeKind, ComputeNode, Controller, ControllerKind, DatacenterNode, Disk,
    DiskBacking, DiskMode, Firmware, Inventory, Location, Nic, NicKind, NicNetwork, PowerState,
    Tree, Vm,
};
pub use vmdk::{DatastoreDisk, Descriptor, DiskStream, Extent, ExtentKind};
pub use xapi::Fingerprint;
