//! UI-independent core of the management console.
//!
//! * [`model`]: the live object cache of one connection ([`ConnectionModel`],
//!   one map per XenAPI class the event loop delivers) and the infrastructure
//!   tree derived from it.
//! * [`objects`]: facts derived from cached objects (VM home server, SR
//!   broken, host memory, NIC and network names…) and [`format`](mod@format): sizes and
//!   durations as the original console shows them.
//! * [`backend`]: the asynchronous connection manager. It runs on a tokio
//!   runtime outside the UI thread, takes [`Command`]s over an mpsc channel,
//!   publishes an immutable [`AppState`] snapshot (an `Arc`, swapped
//!   atomically) after each batch of changes and calls a repaint callback so
//!   the UI redraws. Each connection is an actor ([`connection`]) with
//!   reconnection, heartbeat and coordinator redirect.
//! * [`actions`]: the VM and host operations and when each is offered;
//!   [`rbac`]: what the logged-in user may do.
//! * [`console`]: the VM and host consoles (VNC through the XAPI tunnel,
//!   reconnecting while the VM runs).
//! * [`performance`]: the performance data of a host or VM (XAPI's RRDs,
//!   through [`xen_rrd`]) and the default graphs; [`alerts`]: the XAPI
//!   messages shown as alerts; [`perfmon`]: the performance alert
//!   configuration (`other_config["perfmon"]`).
//! * [`operations`]: the operation history behind the Events panel, and the
//!   operations themselves (run as XAPI tasks).
//! * [`provisioning`]: VM creation, templates, snapshots and disks (the
//!   New VM wizard's request, when each operation is offered, the ISO and
//!   disk lists); [`provision_run`]: how each runs, call for call as the
//!   original's actions.
//! * [`storage`]: storage repositories (the New SR wizard's request, when
//!   each SR operation is offered, the probe answers); [`storage_run`]: how
//!   each runs, call for call as the original's actions.
//! * [`ha`]: high availability (restart priorities, the failure tolerance,
//!   the HA tab's rows, when the commands run); [`ad`]: Active Directory
//!   (the Users tab's rules); [`ha_run`]: how their operations run, call
//!   for call as the original's actions.
//! * [`xva`]: XVA files (the streaming verifier, `ova.xml`, `.gz`) and the
//!   import and export wizards' rules; [`xva_run`]: how an export or an
//!   import runs, call for call as the original's actions.
//! * [`disk`]: readers of the disks of other hypervisors (VMDK, VHDX,
//!   qcow2) and [`disk::vhd_stream`]: the dynamic VHD made of one while it
//!   is uploaded; [`disk_upload`]: sending a disk to a new VDI.
//!   [`guest_os`]: the template closest to another hypervisor's guest.
//! * [`vmware_run`]: importing VMs from an ESXi host or a vCenter.
//! * [`migrate`]: the Migrate, Move and Copy VM wizard (destinations,
//!   storage and network mappings, the feasibility checks);
//!   [`migrate_run`]: `VM.migrate_send` across pools or with storage
//!   motion, and Move VM, call for call as the original's actions.
//! * [`vapp`]: vApps (Manage vApps, New vApp, Properties, Start and Shut
//!   Down, Assign to vApp); [`vapp_run`]: how they run.
//! * [`vmss`]: scheduled snapshots (the policies, their schedules in the
//!   server's time and their run history); [`vmss_run`]: how they run.
//! * [`dr`]: disaster recovery (Configure, the wizard's lists, pre-checks
//!   and report); [`dr_run`]: replication, `DR_task`, metadata sessions
//!   and recovery, call for call as the original's actions.
//! * [`org`]: folders, tags and custom fields in XenCenter's storage
//!   format and the original's actions as call plans; [`org_run`]: how
//!   they run. [`search`]: searches and their `.xensearch` XML;
//!   [`search_eval`]: properties, filters, grouping, the navigation views
//!   and the built-in searches; [`search_metrics`]: the Search tab's
//!   performance figures.
//! * [`devices`]: GPUs and vGPUs, USB pass-through and vTPMs (the
//!   original's rules and requests); [`memory`]: the memory settings
//!   dialog's limits and its plan; [`devices_run`]: how they run;
//!   [`consoles`]: the external SSH and Remote Desktop consoles (F14a).
//! * [`settings`], [`secrets`] and [`store`]: preferences and the saved
//!   server list (TOML, with portable mode), pinned certificates, and
//!   passwords in the OS keyring; [`migration`]: carrying them over from the
//!   console's former name. [`branding`]: the product's name.
//!
//! This crate does not depend on any UI toolkit.

pub mod actions;
pub mod ad;
pub mod alerts;
pub mod backend;
pub mod backup;
pub mod backup_files;
pub mod backup_headless;
pub mod backup_run;
pub mod balance;
pub mod balance_run;
pub mod branding;
pub mod connection;
pub mod console;
pub mod consoles;
pub mod devices;
pub mod devices_run;
pub mod disk;
pub mod disk_image;
pub mod disk_upload;
pub mod dr;
pub mod dr_run;
pub mod format;
pub mod guest_os;
pub mod ha;
pub mod ha_run;
pub mod health;
pub mod health_run;
pub mod host_updates;
pub mod host_updates_run;
pub mod inventory;
pub mod load;
pub mod memory;
pub mod migrate;
pub mod migrate_run;
pub mod migration;
pub mod model;
pub mod network;
pub mod network_run;
pub mod objects;
pub mod operations;
pub mod org;
pub mod org_run;
pub mod ova;
pub mod ovf;
pub mod ovf_package;
pub mod ovf_rules;
pub mod ovf_run;
pub mod perfmon;
pub mod performance;
pub mod pool;
pub mod pool_run;
pub mod properties;
pub mod provision_run;
pub mod provisioning;
pub mod rbac;
pub mod search;
pub mod search_eval;
pub mod search_metrics;
pub mod secrets;
pub mod settings;
pub mod storage;
pub mod storage_run;
pub mod store;
pub mod vapp;
pub mod vapp_run;
pub mod vmss;
pub mod vmss_run;
pub mod vmware_run;
pub mod xva;
pub mod xva_run;

pub use actions::{ActionRequest, HostAction, HostMenu, PerfmonObjectRef, VmAction};
pub use backend::{
    AppState, BackendHandle, BackendOptions, CertificatePrompt, Command, ConnectionError,
    ConnectionId, ConnectionStatus, ConnectionView, ElevationOutcome, Notification, OperationId,
    Password, RepaintFn,
};
pub use console::{ConsoleEvent, ConsoleHandle, ConsoleLink, ConsoleStatus, ConsoleTarget};
pub use model::{
    ClassMap, ConnectionModel, ModelClass, TreeHost, TreeOptions, TreePool, TreeSr, TreeVm,
};
pub use operations::{
    BackupKind, BackupStep, Operation, OperationFailure, OperationKind, OperationObject,
    OperationStatus, OperationStep, Precheck, PrecheckResult, UpdateStep, UpdatesKind,
};
pub use performance::{PerfData, PerfHandle, PerfLink, PerfStatus, PerfTarget};
pub use rbac::{RbacCheck, SessionRbac};
pub use secrets::{KeyringSecretStore, MemorySecretStore, SecretStore};
pub use settings::{ConfigLocation, ConfigPaths, Preferences, SavedServer, Settings, ThemeSetting};
pub use store::Store;
pub use vmware_import;
