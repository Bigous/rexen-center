//! Listing VMs, and which can be imported.

mod common;

use common::{started, vm};
use vmware_import::mock::{MockDisk, MockInventory, MockNic, MockVm, pattern};
use vmware_import::{
    ApiType, ComputeKind, ControllerKind, DiskBacking, DiskMode, Error, Firmware, Ineligible,
    NicKind, NicNetwork, PowerState,
};

#[tokio::test]
async fn an_esxi_host() {
    let (server, client) = started(MockInventory::esxi_lab()).await;
    let inventory = client.inventory().await.unwrap();
    assert_eq!(inventory.api_type, ApiType::Esxi);
    assert_eq!(inventory.vms.len(), 2 + MockVm::ineligible().len());
    let tree = inventory.tree();
    assert!(tree.datacenters.is_empty());
    assert_eq!(tree.others.len(), inventory.vms.len());

    let web = vm(&inventory, "web");
    assert!(web.ineligibilities().is_empty());
    assert_eq!(web.firmware, Firmware::Bios);
    assert!(!web.secure_boot && !web.vtpm && !web.home_encrypted && !web.template);

    let win = vm(&inventory, "accounting");
    assert_eq!(win.ineligibilities(), []);
    assert_eq!(win.power_state, PowerState::Off);
    assert_eq!(
        (win.cpus, win.cores_per_socket, win.memory_mib),
        (4, 2, 4096)
    );
    assert_eq!(win.firmware, Firmware::Efi);
    assert!(win.secure_boot && win.vtpm && win.home_encrypted);
    assert_eq!(win.guest_id, "windows2019srv_64Guest");
    assert_eq!(
        win.guest_full_name,
        "Microsoft Windows Server 2019 (64-bit)"
    );
    assert_eq!(win.annotation, "Accounting & <payroll>\nCall \"Ana\" first");
    // Sorted, whatever the order of the devices.
    let [first, second] = win.disks.as_slice() else {
        panic!("{:?}", win.disks);
    };
    assert_eq!(first.controller.kind, ControllerKind::Scsi);
    assert_eq!(first.capacity, 2 * 1024 * 1024);
    assert_eq!(first.backing, DiskBacking::Flat);
    assert_eq!(first.mode, DiskMode::Persistent);
    assert_eq!(first.thin, Some(true));
    assert!(first.first_in_boot_order && !second.first_in_boot_order);
    assert_eq!(first.datastore, "datastore1");
    assert_eq!(first.datastore_type, "VMFS");
    let location = first.location.as_ref().unwrap();
    assert_eq!(location.datacenter_path, "ha-datacenter");
    assert_eq!(location.path, "accounting/accounting_1.vmdk");
    assert_eq!(first.file_name, location.to_string());
    assert_eq!(second.controller.kind, ControllerKind::Sata);
    assert_eq!((second.controller.bus, second.controller.unit), (0, 1));
    assert_eq!(win.disks_size(), 2 * 1024 * 1024 + 512 * 1024);
    let nics: Vec<_> = win
        .nics
        .iter()
        .map(|n| (n.kind.clone(), n.mac.as_str(), n.network.name()))
        .collect();
    assert_eq!(
        nics,
        [
            (NicKind::Vmxnet3, "00:50:56:00:00:02", "VM Network"),
            (NicKind::E1000, "00:50:56:00:00:03", "Backup"),
        ]
    );
    assert_eq!(
        win.cd_drives[0].iso.as_deref(),
        Some("[datastore1] iso/tools.iso")
    );
    assert_eq!(web.cd_drives[0].iso, None);
    client.logout().await.unwrap();
    assert_eq!(server.changing_calls(), []);
    // The views were given back.
    assert_eq!(
        server.call_count("CreateContainerView"),
        server.call_count("DestroyView")
    );
}

#[tokio::test]
async fn a_vcenter_in_pages() {
    let mut lab = MockInventory::vcenter_lab();
    for i in 0..40 {
        lab.add_vm(MockVm::linux(&format!("bulk-{i:02}")));
    }
    let (server, client) = started(lab).await;
    let whole = client.inventory().await.unwrap();
    assert_eq!(server.call_count("ContinueRetrievePropertiesEx"), 0);
    server.set_page_size(7);
    let inventory = client.inventory().await.unwrap();
    assert!(server.call_count("ContinueRetrievePropertiesEx") > 5);
    assert_eq!(inventory, whole);
    assert_eq!(inventory.vms.len(), 43 + MockVm::ineligible().len());

    let tree = inventory.tree();
    assert!(tree.others.is_empty());
    let [dc2, dc1] = tree.datacenters.as_slice() else {
        panic!("{tree:?}");
    };
    assert_eq!(
        (dc1.name.as_str(), dc1.path.as_str()),
        ("DC 1", "Europe/DC 1")
    );
    assert_eq!((dc2.name.as_str(), dc2.path.as_str()), ("DC/2", "DC/2"));
    assert_eq!(dc1.computes.len(), 1);
    assert_eq!(dc1.computes[0].name, "Cluster A");
    assert_eq!(dc1.computes[0].kind, ComputeKind::Cluster);
    assert_eq!(dc1.computes[0].vms.len(), inventory.vms.len() - 1);
    assert_eq!(dc2.computes[0].name, "esx3");
    assert_eq!(dc2.computes[0].kind, ComputeKind::Host);
    let db = &inventory.vms[dc2.computes[0].vms[0]];
    assert_eq!(db.name, "db");
    assert!(
        matches!(&db.nics[0].network, NicNetwork::Distributed { key, name: Some(n) }
            if key.starts_with("dvportgroup-") && n == "Production"),
        "{:?}",
        db.nics
    );
    assert_eq!(
        vm(&inventory, "accounting").location.as_ref().unwrap().host,
        "esx2"
    );

    // Every readable disk opens, through folders and odd names.
    for name in ["web", "accounting", "db"] {
        for disk in &vm(&inventory, name).disks {
            let location = disk.location.as_ref().unwrap();
            let opened = client.open_disk(location).await.unwrap();
            assert_eq!(opened.len(), disk.capacity);
        }
    }
    assert_eq!(server.changing_calls(), []);
}

#[tokio::test]
async fn an_empty_server() {
    let (_server, client) = started(MockInventory::vcenter()).await;
    let inventory = client.inventory().await.unwrap();
    assert!(inventory.vms.is_empty());
    assert_eq!(inventory.tree(), Default::default());
}

#[tokio::test]
async fn every_reason() {
    let mut lab = MockInventory::esxi_lab();
    lab.add_datastore("ha-datacenter", "vsanDatastore", "vsan");
    lab.add_vm_on("esx1", "vsanDatastore", MockVm::linux("bad-vsan"));
    let mut several = MockVm::linux("bad-several");
    several.power_state = PowerState::On;
    several.disks[0].mode = "independent_nonpersistent".into();
    several.disks[0].multi_writer = true;
    lab.add_vm(several);
    let mut odd = MockVm::linux("bad-size");
    odd.disks[0].content = pattern(1000, 0).into();
    lab.add_vm(odd);
    let mut other = MockVm::linux("bad-pmem");
    other.disks[0].backing = DiskBacking::Other("VirtualDiskLocalPMemBackingInfo".into());
    lab.add_vm(other);
    let mut diskless = MockVm::linux("no-disks");
    diskless.disks.clear();
    lab.add_vm(diskless);
    let (_server, client) = started(lab).await;
    let inventory = client.inventory().await.unwrap();
    let reasons = |name: &str| vm(&inventory, name).ineligibilities();
    let disk = || "Hard disk 1".to_owned();
    use Ineligible::*;
    assert_eq!(reasons("bad-powered-on"), [PoweredOn]);
    assert_eq!(reasons("bad-suspended"), [Suspended]);
    assert_eq!(reasons("bad-template"), [Template]);
    assert_eq!(
        reasons("bad-inaccessible"),
        [Unreachable {
            state: "inaccessible".into()
        }]
    );
    assert_eq!(reasons("bad-hidden"), [SettingsUnreadable]);
    let format = |format: &str| UnreadableFormat {
        disk: disk(),
        format: format.into(),
    };
    assert_eq!(reasons("bad-snapshots"), [HasSnapshots, format("seSparse")]);
    assert_eq!(
        reasons("bad-linked-clone"),
        [DiskHasParent { disk: disk() }]
    );
    assert_eq!(reasons("bad-rdm"), [RawDevice { disk: disk() }]);
    assert_eq!(
        reasons("bad-independent"),
        [IndependentDisk { disk: disk() }]
    );
    assert_eq!(reasons("bad-multi-writer"), [SharedDisk { disk: disk() }]);
    assert_eq!(reasons("bad-shared-bus"), [SharedDisk { disk: disk() }]);
    assert_eq!(reasons("bad-encrypted"), [EncryptedDisk { disk: disk() }]);
    assert_eq!(reasons("bad-sesparse"), [format("seSparse")]);
    assert_eq!(reasons("bad-sparse"), [format("sparse")]);
    assert_eq!(
        reasons("bad-pmem"),
        [format("VirtualDiskLocalPMemBackingInfo")]
    );
    assert_eq!(
        reasons("bad-vsan"),
        [ObjectStorage {
            disk: disk(),
            datastore_type: "vsan".into()
        }]
    );
    assert_eq!(reasons("bad-size"), [BadSize { disk: disk() }]);
    assert_eq!(
        reasons("bad-several"),
        [
            PoweredOn,
            IndependentDisk { disk: disk() },
            SharedDisk { disk: disk() }
        ]
    );
    assert_eq!(reasons("no-disks"), []);
    for v in &inventory.vms {
        assert_eq!(v.name.starts_with("bad-"), !v.ineligibilities().is_empty());
        for reason in v.ineligibilities() {
            assert!(!reason.to_string().is_empty());
        }
    }
}

#[tokio::test]
async fn odd_names_survive() {
    const ODD: &str = "a<b> & \"c\" 'd' ção 漢字 50% x+y #1? [z]=&amp;";
    let mut lab = MockInventory::vcenter();
    lab.add_datacenter(&["R&D <1>", "São Paulo+50%"]);
    lab.add_compute("São Paulo+50%", "c&d", true, &["esx9"]);
    lab.add_datastore("São Paulo+50%", "d s+1 & 50%/x", "VMFS");
    let mut odd = MockVm::linux(ODD);
    odd.annotation = ODD.into();
    odd.disks = vec![MockDisk::new(pattern(4096, 9))];
    odd.nics = vec![
        MockNic::new(NicKind::E1000e, "00:50:56:00:00:09", ODD),
        MockNic::distributed(NicKind::Vmxnet3, "00:50:56:00:00:0a", "vlan 1/2 & <x>"),
    ];
    lab.add_vm_on("esx9", "d s+1 & 50%/x", odd);
    let (_server, client) = started(lab).await;
    let inventory = client.inventory().await.unwrap();
    let odd = vm(&inventory, ODD);
    assert_eq!(odd.annotation, ODD);
    assert_eq!(odd.nics[0].network.name(), ODD);
    assert_eq!(odd.nics[1].network.name(), "vlan 1/2 & <x>");
    assert_eq!(odd.disks[0].datastore, "d s+1 & 50%/x");
    let location = odd.location.as_ref().unwrap();
    assert_eq!(location.datacenter_path, "R&D <1>/São Paulo+50%");
    let disk = client
        .open_disk(odd.disks[0].location.as_ref().unwrap())
        .await
        .unwrap();
    assert_eq!(disk.read_at(0, 9999).await.unwrap(), pattern(4096, 9));
}

#[tokio::test]
async fn malformed_answers_are_errors() {
    let (server, client) = started(MockInventory::esxi_lab()).await;
    let envelope = |body: &str| {
        format!(
            "<e:Envelope xmlns:e=\"http://schemas.xmlsoap.org/soap/envelope/\" \
             xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><e:Body>{body}</e:Body>\
             </e:Envelope>"
        )
    };
    let endless = envelope(
        "<RetrievePropertiesExResponse><returnval><token>1</token></returnval>\
         </RetrievePropertiesExResponse>",
    );
    for body in [
        String::new(),
        "<".into(),
        "plain text".into(),
        envelope(""),
        envelope("<RetrievePropertiesExResponse>").replace("</e:Body>", ""),
        envelope(
            "<RetrievePropertiesExResponse><returnval><objects/></returnval></RetrievePropertiesExResponse>",
        ),
        "<!DOCTYPE a [<!ENTITY b \"c\">]><a>&b;</a>".into(),
        endless,
        " ".repeat(40 * 1024 * 1024),
    ] {
        server.answer("RetrievePropertiesEx", 200, body.clone());
        let result = client.inventory().await;
        assert!(result.is_err(), "{:.200}", body);
    }
    // Objects without anything useful do not fail, nor do they look fine.
    let vms = "<objects><obj type=\"VirtualMachine\">1</obj><propSet><name>config.hardware.device\
               </name><val xsi:type=\"ArrayOfVirtualDevice\"><VirtualDevice/><VirtualDevice \
               xsi:type=\"VirtualDisk\"><key>x</key><unitNumber>-1</unitNumber><capacityInKB>\
               99999999999999999999</capacityInKB></VirtualDevice></val></propSet><propSet/>\
               </objects>";
    server.answer(
        "RetrievePropertiesEx",
        200,
        envelope(&format!(
            "<RetrievePropertiesExResponse><returnval>{vms}</returnval>\
             </RetrievePropertiesExResponse>"
        )),
    );
    let inventory = client.inventory().await.unwrap();
    assert!(inventory.vms[0].ineligibilities().len() > 3);
    // A session that ended can also show in the objects.
    server.answer(
        "RetrievePropertiesEx",
        200,
        envelope(
            "<RetrievePropertiesExResponse><returnval><objects><obj type=\"Folder\">x</obj>\
             <missingSet><path>name</path><fault><fault xsi:type=\"NotAuthenticated\"/>\
             </fault></missingSet></objects></returnval></RetrievePropertiesExResponse>",
        ),
    );
    assert!(matches!(
        client.inventory().await,
        Err(Error::SessionExpired)
    ));
}

#[tokio::test]
async fn the_state_of_one_vm_is_looked_at_again() {
    let (server, client) = started(MockInventory::esxi_lab()).await;
    let vms = client.inventory().await.unwrap().vms;
    let web = vms.iter().find(|v| v.name == "web").unwrap();
    assert_eq!(client.check(&web.moref).await.unwrap(), []);
    server.change(|i| {
        i.change_vm(&web.moref, |v| {
            v.power_state = PowerState::On;
            v.has_snapshots = true;
        });
    });
    assert_eq!(
        client.check(&web.moref).await.unwrap(),
        [Ineligible::PoweredOn, Ineligible::HasSnapshots]
    );
    // Gone meanwhile.
    let e = client.check("9999").await.unwrap_err();
    assert!(
        matches!(&e, Error::Fault { kind, .. } if kind == "ManagedObjectNotFound"),
        "{e:?}"
    );
    assert!(server.changing_calls().is_empty());
    client.logout().await.unwrap();
}
