<!--
  The download links below name the release version (v0.5.0); update them
  together with the workspace version in Cargo.toml at each release.
  Screenshots: docs/screenshots/, rendered from the mock server (see
  "Development and tests").
-->

<div align="center">

<img src="packaging/icons/icon.svg" alt="ReXen Center icon" width="128" height="128">

<h1>ReXen Center</h1>

<p><strong>XCP-ng Center, born again in Rust</strong></p>

<p>
  <a href="https://github.com/carcamano/rexen-center/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/carcamano/rexen-center?sort=semver&label=release"></a>
  <a href="https://github.com/carcamano/rexen-center/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/carcamano/rexen-center/actions/workflows/ci.yml/badge.svg?branch=main"></a>
  <a href="LICENSE"><img alt="Licence: BSD-2-Clause" src="https://img.shields.io/badge/licence-BSD--2--Clause-blue"></a>
  <img alt="Platforms: macOS, Windows, Linux" src="https://img.shields.io/badge/platforms-macOS%20%7C%20Windows%20%7C%20Linux-informational">
  <img alt="Rust 1.88 or newer" src="https://img.shields.io/badge/rust-1.88%2B-orange">
</p>

<p>
  A cross-platform desktop console for <a href="https://xcp-ng.org">XCP-ng</a> pools, written in Rust with
  <a href="https://github.com/emilk/egui">egui</a>: a rewrite of XCP-ng Center / XenAdmin 25.04 that keeps the
  original's layout, dialogs and messages, and also runs as an MCP server for AI assistants.
</p>

<p>
  <a href="#download"><b>Download</b></a> ·
  <a href="#install"><b>Install</b></a> ·
  <a href="#features"><b>Features</b></a> ·
  <a href="#mcp-server"><b>MCP server</b></a> ·
  <a href="#build-from-source"><b>Build from source</b></a> ·
  <a href="CHANGELOG.md"><b>Changelog</b></a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/main-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/main-light.png">
  <img alt="The ReXen Center main window: the infrastructure tree of a pool with two hosts, and the General tab of a running VM" src="docs/screenshots/main-light.png">
</picture>

</div>

> [!NOTE]
> ReXen Center is an independent community project. It is **not** an official
> XCP-ng, Vates or Citrix product, and it does not use their logos.

## Highlights

- 🔌 **Connect** to XCP-ng 8.2+ hosts and pools over HTTPS, several at once, with
  trust-on-first-use certificate pinning, passwords in the OS keyring and automatic
  reconnection.
- 🖥️ **Manage** VMs, templates, snapshots, disks, storage repositories, networks,
  bonds, pools, HA, Active Directory users, vApps, schedules and disaster recovery,
  with the original's wizards and confirmations.
- 📺 **Console** for every VM and host: scaled or 1:1, undocked or full screen,
  scancodes so the guest's own keyboard layout applies, clipboard both ways.
- 📈 **Performance graphs and alerts** from XAPI's round-robin databases, with the
  original's zoom levels and alert settings.
- 🩹 **Server updates**: what each XCP-ng server has pending, and a rolling pool
  update that restarts one server at a time while the VMs keep running.
- 💾 **Backups**: scheduled full or incremental VM backups to a folder or a mounted
  share, kept for as long as you say, checked, test-restored and restored from the
  window or by `rexencenter --backup`.
- 📦 **Coming from VMware**: copies powered-off VMs from an ESXi host or a vCenter
  straight into a pool, and imports VMDK, VHDX and qcow2 disks, alone or in an
  OVF/OVA package. No appliance and no converter needed.
- 🤖 **MCP server** (`rexencenter --mcp`): let an AI assistant read your pools and,
  only for the VMs you allow, operate them: lifecycle, snapshots, memory, disks,
  interfaces, migration, new VMs. It can say what it would do first (dry run) and
  put several changes in one plan that you approve in the window.
- 🎨 Light and dark themes, native file dialogs, a single binary per platform.

<table>
  <tr>
    <td width="50%"><img alt="The Console tab of a running Debian VM" src="docs/screenshots/console-dark.png"><br><sub><b>Console</b>: the guest's screen over VNC, through XAPI's console tunnel.</sub></td>
    <td width="50%"><img alt="The Performance tab of a host: CPU and memory graphs" src="docs/screenshots/performance-dark.png"><br><sub><b>Performance</b>: live graphs from the host's round-robin databases.</sub></td>
  </tr>
  <tr>
    <td width="50%"><img alt="The New VM wizard on its installation media page" src="docs/screenshots/new-vm-wizard-light.png"><br><sub><b>New VM wizard</b>: template, media and boot mode, CPU and memory, disks, networks.</sub></td>
    <td width="50%" align="center"><img alt="The About window" src="docs/screenshots/about-light.png" width="300"><br><sub><b>About</b>: version, build and credits.</sub></td>
  </tr>
</table>

<sub>Screenshots are rendered by the app's own test harness against its mock XAPI server: every host, VM and address in them is made up.</sub>

## Download

Version **0.5.0** — [all releases](https://github.com/carcamano/rexen-center/releases) · [release notes](https://github.com/carcamano/rexen-center/releases/tag/v0.5.0) ·
[`SHA256SUMS`](https://github.com/carcamano/rexen-center/releases/download/v0.5.0/SHA256SUMS) ·
[`SHA256SUMS.minisig`](https://github.com/carcamano/rexen-center/releases/download/v0.5.0/SHA256SUMS.minisig)

| Platform | File | Kind |
|---|---|---|
| 🍎 macOS 11+ — Apple Silicon | [`rexen-center-0.5.0-macos-arm64.dmg`](https://github.com/carcamano/rexen-center/releases/download/v0.5.0/rexen-center-0.5.0-macos-arm64.dmg) | disk image |
| 🍎 macOS 11+ — Intel | [`rexen-center-0.5.0-macos-x86_64.dmg`](https://github.com/carcamano/rexen-center/releases/download/v0.5.0/rexen-center-0.5.0-macos-x86_64.dmg) | disk image |
| 🪟 Windows 10 / 11 — x64 | [`rexen-center-0.5.0-windows-x64.msi`](https://github.com/carcamano/rexen-center/releases/download/v0.5.0/rexen-center-0.5.0-windows-x64.msi) | installer |
| 🪟 Windows 10 / 11 — x64 | [`rexen-center-0.5.0-windows-x64.zip`](https://github.com/carcamano/rexen-center/releases/download/v0.5.0/rexen-center-0.5.0-windows-x64.zip) | portable |
| 🐧 Debian 12+, Ubuntu 22.04+ — x86_64 | [`rexen-center_0.5.0-1_amd64.deb`](https://github.com/carcamano/rexen-center/releases/download/v0.5.0/rexen-center_0.5.0-1_amd64.deb) | package |
| 🐧 Fedora — x86_64 | [`rexen-center-0.5.0-1.x86_64.rpm`](https://github.com/carcamano/rexen-center/releases/download/v0.5.0/rexen-center-0.5.0-1.x86_64.rpm) | package |
| 🐧 Other Linux — x86_64, glibc 2.35+ | [`rexen-center-0.5.0-linux-x86_64.tar.gz`](https://github.com/carcamano/rexen-center/releases/download/v0.5.0/rexen-center-0.5.0-linux-x86_64.tar.gz) | archive |

The packages are built by GitHub Actions from the tagged source
([`.github/workflows/release.yml`](.github/workflows/release.yml)). Check them with
`sha256sum -c SHA256SUMS --ignore-missing` on Linux or
`shasum -a 256 -c SHA256SUMS --ignore-missing` on macOS. Since 0.2.0, releases also
publish `SHA256SUMS.minisig`, the release key's [minisign](https://jedisct1.github.io/minisign/)
signature of the checksum file:
`minisign -V -m SHA256SUMS -P RWTJqnKdXYiTS8U7nG6cjVGIH6sRYUZ09F+rVLOHHTzUmtAjTz3Oqc9k`
(the key is also in [`packaging/release-signing/`](packaging/release-signing/)).

> [!IMPORTANT]
> The packages are **not signed with an Apple Developer ID or a Windows code-signing
> certificate, and not notarized**, so macOS and Windows warn before the first start (the
> minisign signature above is for checking downloads, not for the operating system). The
> steps below get past the warning. Only a Developer ID signature with Apple's
> notarization would remove the macOS warning entirely; the project does not have one.

## Install

<details>
<summary><b>🍎 macOS</b> — open the <code>.dmg</code>, drag to Applications, then allow the app once</summary>

The app is ad-hoc signed: its signature is complete and macOS checks it, but it names
no Apple Developer ID, so macOS cannot tell who made it.

1. Open the `.dmg` and drag **ReXen Center** to **Applications**.
2. Start it. macOS says **"ReXen Center" Not Opened** — Apple could not verify it is free
   of malware: click **Done** (not Move to Trash).
3. Open **System Settings › Privacy & Security**, click **Open Anyway** next to the
   message that ReXen Center was blocked, then **Open Anyway** again and confirm with
   your password or Touch ID. macOS remembers the choice. (On macOS 14 and earlier,
   right-click the app in Finder and choose **Open** instead.)

Or clear the quarantine flag from a terminal, which skips the warning:

```sh
xattr -dr com.apple.quarantine "/Applications/ReXen Center.app"
```

The packages of 0.2.0 and earlier lack the bundle's signature, and macOS says
**"ReXen Center" is damaged and can't be opened** instead, with no Open Anyway. The
download is not damaged (check it with `SHA256SUMS` above): use the command above.

</details>

<details>
<summary><b>🪟 Windows</b> — the <code>.msi</code> installer or the portable <code>.zip</code></summary>

- **Installer:** run the `.msi` to install for all users (Start menu shortcut; uninstall
  from **Settings › Apps**).
- **Portable:** unzip the `.zip` anywhere and run `rexencenter.exe`. An empty file named
  `portable` next to it keeps the settings beside the executable.

SmartScreen may say **"Windows protected your PC"**: click **More info**, then
**Run anyway**.

</details>

<details>
<summary><b>🐧 Debian and Ubuntu</b> — the <code>.deb</code> package</summary>

```sh
sudo apt install ./rexen-center_0.5.0-1_amd64.deb
```

apt pulls in the libraries it needs. Remove it with `sudo apt remove rexen-center`.

</details>

<details>
<summary><b>🐧 Fedora</b> — the <code>.rpm</code> package</summary>

```sh
sudo dnf install ./rexen-center-0.5.0-1.x86_64.rpm
```

Remove it with `sudo dnf remove rexen-center`.

</details>

<details>
<summary><b>🐧 Other Linux</b> — the <code>.tar.gz</code> archive</summary>

```sh
tar xzf rexen-center-0.5.0-linux-x86_64.tar.gz
rexen-center-0.5.0/bin/rexencenter
```

Copy `share/` to `~/.local/share` for the menu entry and icon. It needs glibc 2.35 or
newer, OpenGL (or EGL) and xkbcommon, and an X11 or Wayland session.

</details>

On Linux, "Remember password" stores passwords through the Secret Service (GNOME
Keyring, KWallet), and the file dialogs use the XDG desktop portal
(`xdg-desktop-portal` with a GTK or KDE backend); both come with the usual desktops.

## Updates

ReXen Center looks for a newer release on GitHub about ten seconds after it starts,
at most once a day. When there is one, an **Update to _version_** button appears at
the top of the window (in the title bar on macOS); it opens the release notes, with
**Skip This Version** (not offered again by the daily check), **Later** (until the
next check) and the install button. **Help › Check for Updates…** (on macOS
**ReXen Center › Check for Updates…**) checks at once and says when you are up to
date or why the check failed; the daily check fails silently. Only stable releases
newer than the running one are offered, never a pre-release or an older version.

It finds out how it was installed and updates the same way:

| Installed from | What the update does |
|---|---|
| macOS `.dmg` (Apple Silicon or Intel) | downloads the disk image for this Mac, copies the new app out of it and, on **Restart Now**, closes your server connections as Quit does, replaces the app where it is and starts the new one |
| Windows `.zip` (portable) | downloads the zip and replaces `rexencenter.exe`, `LICENSE` and `README.md` in place on **Restart Now**; the `portable` marker and the `settings/` folder are kept |
| Linux `.tar.gz` | likewise, file by file, keeping anything else in the folder |
| Windows `.msi` | downloads the new installer and, on **Quit and Install**, quits and hands it to Windows Installer (which asks for consent itself) |
| Linux `.deb` / `.rpm` | downloads the package and shows the exact command to install it (`sudo apt install …`, `sudo dnf install …`), with **Copy Command** and **Open with Software Installer**: it never gains root rights by itself |
| anything else (a build from source, an AppImage, a renamed executable, an app macOS runs from a temporary copy because it was never moved out of Downloads) | opens the release page |

An in-place update keeps the old copy until the new version has opened its window.
If the new version exits or does not open within a minute, it is stopped, the old
files are put back, the old version starts again and tells you why the update was
undone. Updating in place needs write access to the folder the app is in: an app in
`/Applications` installed by an administrator cannot be updated by a standard user
(the dialog says so and links to the release page). On macOS the new copy may ask
again for access to the saved passwords in the keychain, as after a manual update:
an ad-hoc signed app is known to the keychain only by its exact code, which changes
with every version.

**Integrity.** Each release publishes `SHA256SUMS` with the checksum of every
package, and `SHA256SUMS.minisig`, a [minisign](https://jedisct1.github.io/minisign/)
(Ed25519) signature of that file made with the project's release key. The app has
the release key's public half built in. The check fetches both files and verifies
the signature; the download goes to a private temporary folder and is checked
against that signed checksum file. A release without the checksum file or the
signature, whose signature is not valid or was made with a key the app does not
know, without an entry for the package, or whose package does not match is not
installed: the dialog says why and offers only the release page.

What the signature guarantees: the package is the one the holder of the release key
signed for that release. Someone who can change the release page (a stolen GitHub
account or token, a compromised download path) cannot make the app install
something else, because they cannot sign it. What it does not: it is **not the
operating system's code signing** — the packages are not signed with an Apple
Developer ID or a Windows certificate, nor notarized, so macOS Gatekeeper and Windows
SmartScreen warn exactly as before
(see [Install](#install)), and installing by hand is not checked unless you run
`minisign` yourself. It does not protect against a stolen release key (that is
what the key's rotation is for, see
[`packaging/release-signing/README.md`](packaging/release-signing/README.md)), and
it does not make a release safe to run: it only says who published it.

**Privacy and networks.** A check is one anonymous `GET` of
`api.github.com/repos/carcamano/rexen-center/releases/latest` with the user agent
`rexen-center-updater`: no version, identifier, token or cookie is sent. Downloads
come from GitHub over HTTPS (redirects to anything else are refused), through the
proxy set in `HTTPS_PROXY` / `NO_PROXY` or, on macOS and Windows, the system's
proxy settings, and are checked against the system's certificate authorities. On
isolated management networks turn off **Options › Updates › Check for updates
automatically**; Check for Updates… still works when asked. The last check and a
skipped version are kept in `update.toml` in the configuration folder.
`REXENCENTER_UPDATE_API` points the updater at another server (`https://`, or
`http://` on the local machine only), for testing; what it serves must still be
signed with the built-in release key.

## Features

ReXen Center ports XCP-ng Center's windows one by one and keeps their layout, fields,
questions and messages. Open an area to see what works:

<details>
<summary><b>🔌 Connections, security and settings</b></summary>

- connecting to XCP-ng 8.2+ hosts (XAPI API 2.16 or later) with a user name
  and password over JSON-RPC/HTTPS, **several servers at once**;
- trust on first use: an unknown certificate shows its SHA-256 fingerprint
  and is asked about before credentials are sent; a **changed** certificate
  is asked about again, showing both fingerprints. Trusted fingerprints are
  saved per server (`known_servers.toml`);
- **pool members redirect to the coordinator** (`HOST_IS_SLAVE`), and
  connecting twice to the same server or pool is refused;
- **automatic reconnection**: when a server goes away (toolstack restart,
  network loss, reboot) the connection retries with exponential backoff
  (2 s doubling up to 60 s; "Retry Now" skips the wait) while the last tree
  stays visible. A **heartbeat** (`host.get_servertime` every 15 s) notices a
  dead link that a long-poll would not. `event.from` uses a 60 s server
  timeout, always shorter than its HTTP timeout. The cache is reloaded in
  full on `EVENTS_LOST`, and the session is re-established on
  `SESSION_INVALID`;
- **saved servers and passwords**: servers that connect are saved; with
  "Remember password" the password goes to the OS keyring (macOS Keychain,
  Windows Credential Manager, Secret Service on Linux) and is read from
  there at each login. Servers that were connected when the app closed
  **reconnect on start without asking for the password**;
- **settings** in TOML (`settings.toml`) with a **portable mode**, and
  **file logging** (never with passwords or session references);
- **RBAC**: the session's rights (and, for an Active Directory user, who
  they are) are read after login, each operation is
  checked against them before it runs, and a user whose role is not enough
  is offered the role elevation dialog (another user's credentials, checked
  and used for that operation only);
- an **Events panel**: the history of this client's operations and
  connection events, with progress and Cancel for those that run as XAPI
  tasks, plus the tasks other clients run on the connected servers (also
  cancellable);

</details>

<details>
<summary><b>🌳 Infrastructure tree, tabs, views and search</b></summary>

- an infrastructure tree per connection, as in the original: pool → hosts →
  VMs and local storage, with shared storage, VMs without a home server and
  templates under the pool. Icons show the VM power state (running, halted,
  suspended, paused, busy), templates, snapshots, hosts in maintenance mode or
  unreachable, and broken or default SRs. The View menu shows or hides custom
  and built-in templates, local storage, snapshots (under their VM) and hidden
  objects (saved in the settings), and a filter keeps the objects whose name
  matches and their parents. Control domains are never shown. The tree is
  kept live by `event.from` with no manual refresh, and also lists the saved
  servers that are not connected;
- read-only detail tabs for the selected object, with the original's
  layout and fields: **General** (VM, template, snapshot, host, pool, SR),
  **Memory** (host bars and per-VM settings), **Storage** (a VM's disks, an
  SR's virtual disks, the SRs of a host or pool), **Networking** (a VM's
  interfaces with guest IPs; the networks and IP configuration of a host or
  pool) and **NICs**. They follow `event.from` live;
- **navigation views** (the buttons under the tree, as the original's
  navigation pane): Infrastructure, Objects (by type), Organization Views
  (Objects by Tag, by Folder, by Custom Field, vApps) and Saved Searches
  (the seven built-in searches and those saved on the pools), each with
  its tree; the tree's search box narrows them. Networks, virtual disks,
  vApps and folders can be selected there; a folder, a group or a view
  shows the Search tab;
- the **Search tab** (pools and servers, and the views): what to search
  for, the filter tree (all of / any of / none of, name, description,
  UUID, tags, pool, server, memory, address, start time, power state,
  tools, OS, HA restart priority, read caching, Windows Update, size,
  shared, HA, partially upgraded, in a pool or standalone, network,
  vApp, parent or ancestor folder, not in a folder, custom fields), the
  grouping levels, and the results grid with its columns (Name, CPU Usage,
  Used Memory, Disks, Network, Address, HA, Uptime, one per custom field;
  the figures read from `rrd_updates` every 30 seconds), sorting,
  collapsible groups and a column chooser; Save... (on a pool's
  `gui_config`, as XenCenter), Export... and Import... of `.xensearch`
  files. The original's search XML is read and written for the filter
  and grouping classes its builder makes; others are kept but not edited;
- **folders, tags and custom fields**, stored exactly as XenCenter stores
  them (`other_config["folder"]`, the pool's `EMPTY_FOLDERS`, the `tags`
  field, the pool's `gui_config["XenCenter.CustomFields"]` XML and
  `other_config["XenCenter.CustomFields.<name>"]`): the General tab's
  Folder, Tags and Custom Fields rows; the Folder row and the Custom
  Fields page of the pool, server and SR Properties dialogs; a VM
  Properties dialog (General with folder and tags, Custom Fields); New
  Folder, Rename and Delete Folder, Remove from folder, Rename and Delete
  Tag, Untag in the views' menus; **drag and drop** of objects into a
  folder, onto a tag, and of a running VM onto another server of its pool
  (live migration, with the usual question);
- a **home page** when nothing is selected (in place of the original's web
  page), with Add a Server;

</details>

<details>
<summary><b>⚡ VM and host operations, consoles</b></summary>

- **VM and host operations** (as the original's commands): Start, Shut
  Down, Reboot, Suspend, Resume, Pause, Unpause, Force Shut Down, Force
  Reboot, Start on Server, Resume on Server and Migrate to Server (live,
  within the pool) for VMs; Reboot, Shut Down, Power On, Enter/Exit
  Maintenance Mode and Restart Toolstack for hosts. They are offered from
  the server's `allowed_operations` (in the VM and Server menus, the
  toolbar, the details header and the tree's context menus), ask the
  original's confirmation questions, run as `Async.*` tasks with progress
  in the Events panel, and report XAPI errors with the original's friendly
  messages (`FriendlyErrorNames`). The server submenus check each server
  with `VM.assert_can_boot_here`, and maintenance mode lists the VMs that
  cannot be migrated (`host.get_vms_which_prevent_evacuation`);
- the **Console tab** of a VM and of a server (its control domain's text
  console), as the original's: the guest's screen over VNC through XAPI's
  console tunnel (`CONNECT` to `console.location` with the session cookie,
  over TLS pinned to the host's certificate; a pool member's certificate is
  accepted when the pool lists it), **Scale** (fit, keeping the aspect
  ratio) or one screen pixel per guest pixel, **Undock** to its own window
  (Alt+Shift+U), **Fullscreen** (Ctrl+Alt+F), **Send Ctrl+Alt+Del** (also
  Ctrl+Alt+Insert), clipboard text both ways (RFB carries Latin-1), the
  guest's cursor shape, the mouse mapped to the guest pixel under it at
  any scale (wheel included), and Right Ctrl to release the keyboard.
  Keys go as **XT scancodes** of their physical position (QEMU Extended Key
  Event), so the guest's own layout (US, ABNT2…) decides the characters;
  consoles without it (PV guests, dom0) get keysyms. The console
  **reconnects by itself** after a reboot, a toolstack restart or a dropped
  link while the VM runs, shows the original's messages when it is shut
  down, suspended or paused (with "Click here to start it" / "resume it"),
  and the window **switches to the Console tab** when a VM started or
  resumed from it begins to run. Over a link with latency (a VPN) the
  console **keeps an update request pending at the server** (this
  console's own): QEMU's VNC server sends updates only from a timer, to a
  client whose request arrived before the tick, and slows the timer down
  when a tick has changes and no request. So the next request leaves as
  soon as an update's header is read, and while the console is in use (an
  update or input in the last 2 seconds) and drawn, one more every 20 ms;
  a quiet or hidden console sends none by itself, and the text consoles of
  dom0 and PV guests, which answer each request at once, get one request
  per update. **View > Console Statistics** shows the session's numbers in
  the console's corner (updates and kilobytes per second, the interval
  between updates, decoding and drawing time, the encoding); the same
  numbers go to the log at `debug` level (`RUST_LOG=xen_vnc=debug`) every
  5 seconds and when the session ends. To compare on a real host, start
  with `REXEN_CONSOLE_PACING=after-decode` (one request after each update,
  as the original and as before) or `on-header`;
- **external consoles**: Launch SSH Console on the Console tab (Linux VMs
  with an address, and servers) runs the platform's terminal with `ssh
  root@<address>`, or PuTTY or an OpenSSH binary set in Options > External
  Tools; Remote Desktop (Windows guests whose agent offers it: Turn on
  Remote Desktop, then Open Remote Desktop) finds the address that accepts
  port 3389 and starts the platform's client (`mstsc` on Windows, the
  `.rdp` handler on macOS, `xfreerdp` elsewhere, or a program set in
  Options). Remote Desktop is not embedded (plan decision);

</details>

<details>
<summary><b>📈 Performance graphs and alerts</b></summary>

- the **Performance tab** of a server and of a VM, as the original's: the
  default graphs (CPU per CPU or vCPU, used memory, network send/receive
  per NIC or interface, and disk read/write per disk for VMs) drawn from
  XAPI's round-robin databases, with the original's data source names and
  units, and the VM lifecycle events (started, shut down…) as markers.
  This console lays them out as a dashboard, under the period (a pull-down
  on the left) and Alert Settings (on the right): tiles with the newest CPU
  use (and its line), memory used of the total, network sent and
  received, disk read and written, then each graph in a card (two columns
  when wide) with its newest value, a filled area, horizontal grid lines
  only, and its key under it with each series' value (the pointer brings
  a line forward, a click hides it). A graph of several CPUs shows their
  average with the band from the least to the most used and the busiest
  CPU dashed, or one small graph per CPU, or a heat map. **Zoom** shows the last 10 minutes,
  1 hour, 2 hours, 1 day, 1 week, 1 month or 1 year; as in the original
  the range picks the archive (5-second rows for 10 minutes, minute rows
  for 2 hours, hourly rows for a week, daily rows for a year) and the
  newest finer rows are averaged in so the line reaches the present. The
  whole RRD is read when the tab opens (`/host_rrds`, `/vm_rrds`), then
  `/rrd_updates` every 5 seconds (and every minute, hour and day for the
  coarser archives), asking for **JSON** (`json=true`, which XCP-ng 8.3
  serves) and reading XML when a server answers in XML. A VM that is not
  running shows its archived data;
- **alerts** in the notifications area (Alerts next to Events): the XAPI
  messages of every connected server, newest first, with severity,
  title and description (perfmon alarms and failed logins in words, other
  messages with the original's friendly texts), server or pool and date;
  **Dismiss**, **Dismiss Selected** and **Dismiss All** ask first and
  destroy the messages on the server (with the RBAC check and role
  elevation of other operations). VM lifecycle messages are not alerts
  (they go on the graphs), as in the original;
- **performance alert settings** (the original's "Alerts" properties
  page) for a VM (CPU, network, disk), a server (CPU, network, free
  memory) or an SR (storage throughput), from the Performance tab, an
  SR's header or an alarm's "Alarm Settings": thresholds, durations and
  the repeat interval, saved to `other_config["perfmon"]` in the
  original's XML (other perfmon variables are kept), followed by the
  perfmon plugin's `refresh` on the hosts concerned;

</details>

<details>
<summary><b>🖥️ VM creation, snapshots, disks and devices</b></summary>

- the **New VM wizard**, as the original's: Template (custom templates,
  built-in ones and snapshots, with a search box), Name, Installation
  Media (an ISO from the ISO libraries, or the network) with the **boot
  mode** (BIOS, UEFI, UEFI Secure Boot, as the template supports) and an
  optional **vTPM**, Home Server, CPU & Memory (vCPUs, topology, memory),
  Storage (the template's disks, sizes and SRs, extra disks, fast clone
  or full copy of a custom template), Networking and Finish (start the VM
  automatically). It runs like `CreateVMAction`: the template is cloned
  (or copied) under a hidden name, provisioned with its disk instructions
  removed, then named and given its settings, DVD drive and ISO, disks
  (each owned by the VM), interfaces and vTPM, and started; a failure
  before the interfaces are made removes the half-made VM and its disks.
  The new VM is selected once made;
- **Copy VM / Copy Template** (fast clone or full copy to an SR),
  **Convert to Template**, **Delete VM / Delete Template** with the
  original's dialog (the disks only this VM uses, checked when its drives
  own them, and its snapshots), **New VM from Snapshot** and **Create
  Template from Snapshot**;
- the **Snapshots tab** of a VM: Take Snapshot (disks only, or disks and
  memory of a running VM), Revert To (optionally taking a snapshot of the
  current state first; a VM running at the snapshot is started or
  resumed again), the Actions menu and Delete (several at once; the
  snapshots' own disks go with them);
- on a VM's **Storage tab**: its **DVD drives** (load an ISO, Eject, or
  create a drive when it has none) and its disks with **Add**, **Attach**
  (an existing disk, optionally read-only), **Properties** (resize; a
  disk cannot shrink), **Detach**, **Move** (to another SR: storage live
  migration while a running VM uses it, else copy and re-attach) and
  **Delete**, with the original's confirmations; a disk or drive that
  cannot be plugged into a running VM says it needs a restart;
- **Install XCP-ng VM Tools**: the guest tools ISO into the VM's DVD
  drive (the original's leftover `InstallPVToolsAction`; XCP-ng Center
  25.04 offers no such menu on XCP-ng 8.x);
- **GPUs** (F14a): the GPU tab of a pool or server (the placement policy,
  one row per group of identical physical GPUs with a bar per GPU showing
  its vGPUs, the allowed vGPU types; Edit... / Edit Selected GPUs... to
  allow or disallow types, a type in use cannot be disallowed); the pool
  and server Properties' GPU page (placement policy, integrated GPU
  pass-through after the next reboot); the VM Properties' GPU page (Add
  virtual GPU with the original's compatible-type and allowed-type rules,
  Delete; only while the VM is halted and not protected by HA);
- **USB pass-through**: the server's USB tab (enable or disable
  pass-through per device, asked first; not while a VM uses it) and the VM
  Properties' USB page (Attach USB with the devices of the servers the VM
  can run on, Detach, asked first; attaching switches the VM to the
  upstream device model, as the original);
- **vTPM**: VM > Manage vTPMs... for UEFI VMs (Add vTPM, Remove vTPM,
  asked first, following the server's allowed operations), and the
  General tab's Device Security row;
- **memory settings**: Edit... on the Memory tab's VM rows (halted VMs, or
  running ones with known tools): the dialog for one VM (a fixed memory or
  a range; minimum, maximum and static maximum when the VM balloons) and
  the wizard for several, with the original's limits (the pool's memory
  ratio, the server's free memory, the template's maximum) and its
  question before a static maximum change reboots a running VM; the change
  runs live (`VM.set_memory_dynamic_range`) or with a clean shutdown and a
  start around `VM.set_memory_limits`;

</details>

<details>
<summary><b>💾 Storage</b></summary>

- the **New SR wizard**, as the original's: Type, Name (with the
  original's automatic description) and Location for **NFS** (Scan for
  existing SRs, NFS version, create or reattach one), **iSCSI** (CHAP,
  Scan Target Host, the target IQN and LUN lists, then the original's
  choice to reattach the SR found on the LUN or format it), **SMB**
  (credentials, Scan, create or reattach), **local storage** (ext, LVM or
  XFS on a device of the coordinator), and the **NFS** and **SMB/CIFS ISO
  libraries** (an already attached library is refused). It runs like
  `SrCreateAction` (passwords through a `secret` destroyed afterwards; a
  PBD that will not plug forgets the SR again; the pool's first shared
  SR becomes its default), `SrIntroduceAction` (an SR the scan found) or
  `SrReattachAction` (a detached SR: the wizard opens as "Attach Storage
  Repository"; a failed reattach removes the PBDs it made). Hardware HBA,
  software FCoE, GFS2 and the SR types only XCP-ng ships are not offered;
- the **Storage menu** and an SR's context menu, offered as the
  original's commands offer them: **Repair** (a dialog with each host's
  connection; missing PBDs made, unplugged ones plugged), **Set as
  Default**, **Reclaim freed space** (the `trim` plugin), **Detach**,
  **Reattach**, **Forget**, **Destroy** (with the original's
  confirmations) and **Properties** (name, description, tags, the SR's
  performance alerts and read caching); **New SR** on the toolbar and the
  pool and host menus; **Rescan** on an SR's Storage tab;

</details>

<details>
<summary><b>🌐 Networking</b></summary>

- the **New Network wizard** (Add Network on a host's or the pool's
  Networking tab), as the original's: an **external network** (a VLAN on
  a NIC or bond of every host, with the original's NIC, VLAN tag and MTU
  checks), a **single-server private network**, a **cross-server private
  network** (a tunnel over each host's management interface; as the
  original, not shown on XCP-ng 8.2 and later, and on older servers
  offered only with a vSwitch Controller) and a **bonded network** (2 to 4 NICs,
  active-active, active-passive or LACP with its load balancing; the
  original's warnings before moving a management or secondary interface
  onto the bond). It runs like `NetworkAction`, `CreateChinAction` and
  `CreateBondAction` (bonds on every host, the coordinator last); unlike
  the original, a network whose VLAN or tunnels cannot be made is
  removed again, and a bond that fails on one host is undone on every
  host. SR-IOV networks are not offered;
- a host's or the pool's **Networking tab** with **Properties** (name,
  description, tags, automatically add to new VMs, MTU, the NIC and VLAN
  of a VLAN or private network, a bond's mode; a new MTU replugs the
  network) and **Remove Network** (a bond's network is deleted as a
  bond), and **Configure** for the **IP addresses**: the management
  interface and secondary interfaces of a host, or of every host of a
  pool (an address range), DHCP or static, added, renamed, moved to
  another network or removed, with the original's warning before the
  management interface changes (`ChangeNetworkingAction`; a pool moves
  its management interface with `pool.management_reconfigure`);
- the **NICs tab**: **Create Bond**, **Delete Bond** (with the original's
  warnings) and **Rescan** (`PIF.scan`);
- a VM's **Networking tab**: **Add Interface** (network, MAC address
  generated or typed, with the original's duplicate MAC question, and a
  QoS limit), **Properties** (the interface made again with the new
  settings), **Remove Interface** (confirmed) and **Activate** /
  **Deactivate**; a new interface of a running VM is hot-plugged when the
  server allows it, else the user is told to restart the VM;

</details>

<details>
<summary><b>🏊 Pools, high availability and Active Directory</b></summary>

- **pools** (the original's Pool menu and the server menu's pool
  entries): **New Pool** (name, description, coordinator, and every
  connected server listed with the reason it can or cannot join, as
  `PoolJoinRules`), **Add Server** / **Add to Pool** (the servers that
  cannot join are listed with why; the move is confirmed; the licensing,
  CPU and Active Directory questions; **Add New Server** connects first),
  **Remove Server** / **Remove From Pool** (confirmed; the removed server
  is connected to again once it answers), **Make into standalone server**,
  and in **Enter Maintenance Mode** on a pool's coordinator the choice of
  the **new coordinator** (`pool.designate_new_master`; the connection
  follows it). A joined server leaves the console's own connections. When
  no member could join, New Pool is undone (the original leaves the named
  pool behind);
- the **pool and server Properties** dialogs with the pages the original
  shows for the object and server version: General (name, description,
  tags, a server's iSCSI IQN), Alerts, Email Notifications, Multipathing
  (maintenance mode only; PBDs replugged), Log Destination (remote
  syslog), Power On (disabled, Wake-on-LAN, DRAC, custom script; passwords
  in secrets), Auto-start on server boot, Live Patching (before XCP-ng
  8.3), Network (IGMP snooping), Clustering, Advanced (migration
  compression) and NRPE (read with the `nrpe` plugin), each with the
  original's checks; OK saves only what changed;
- the server menu's **Control Domain Memory** (maintenance mode; the
  server reboots), **Password → Change Server Password** (the current
  password checked; later logins use the new one), **Certificate →
  Install / Reset**, **Back Up** and **Restore From Backup** (files streamed
  through `GET /host_backup` and `PUT /host_restore`; paths are typed, there
  is no native file dialog), and the Pool menu's **Rotate Pool Secret** and
  **Enable Certificate Verification**;
- **high availability** (the Pool menu's **High Availability**, the pool's
  **HA** tab): the **Configure HA** wizard (prerequisites; a blocking RBAC
  page for users who may not configure HA; the **heartbeat SR**, each
  shared SR checked with `SR.assert_can_host_ha_statefile`; each VM's
  **restart priority**, **start order** and **delay**, with its agility
  from `VM.assert_agile` and the original's proposals; the **number of
  server failures to tolerate**, its maximum computed by the server for
  the chosen priorities and capped by the pool's HCI limit; the summary),
  the **HA settings** dialog once HA is on, **Disable HA** (confirmed), and
  the HA tab (configured and current failure capacity, heartbeating per
  server and heartbeat SR). Other operations ask what the original asks:
  maintenance mode, reboot and shut down of a server lower the tolerance
  first (after a question), it can be raised again once a server leaves
  maintenance mode, a VM start that breaks the failover plan offers a
  lower tolerance, a protected VM that is not agile has its priority
  cleared before it starts; and HA blocks what the original blocks;
- **Active Directory** (the **Users** tab of a pool or standalone server):
  **Join Domain** / **Leave Domain** (with the domain account, or
  "Ignore"), **Add** users and groups (each name resolved, then given
  access, with its progress), **Remove**, **Change Role** (one role;
  logged-in users whose role changes are logged out), **Logout User**,
  who is logged in (every 5 seconds), and the original's questions,
  including removing or logging out oneself. **Add Server** and **New
  Pool** join a server to the pool's domain first, asking for a domain
  account (asked again when refused);

</details>

<details>
<summary><b>🩹 Server updates and rolling pool update</b></summary>

This console's own (the original never handled XCP-ng's updates; not to be
confused with [Updates](#updates), which is about this application):

- **what is pending**: each server is asked through XCP-ng's `updater.py`
  host plugin (`check_update`, installed on every XCP-ng 8.2 and 8.3
  server) for the packages that have an update. The **Updates** view of the
  notifications area (next to Alerts and Events) shows, per pool or
  standalone server, how many servers have updates and how many packages,
  each server's packages and new versions, when it was checked, and a pool
  whose servers are not at the same level; **Check Now** asks again. A
  server that cannot reach its repositories shows the error, never "up to
  date". The General tab of a pool and of a server has an **Updates** row.
  A server that was updated but not restarted shows **restart required**
  (the install time is kept in the host's
  `other_config["rpm_patch_installation_time"]` and compared with its
  `boot_time`, as Xen Orchestra does, so both tools agree);
- servers are checked about ten seconds after connecting and then daily,
  unless **Options › Check servers for updates** is off (the servers contact
  their repositories for it). A role that may not call host plugins is not
  asked, and the view says so;
- the **Install Updates** wizard (Tools menu, the Pool and Server menus,
  the Updates view): **Select Servers** (a pool is updated whole),
  **Permissions** (a restricted role; blocking), **Update Mode**,
  **Prechecks**, **Install** (the progress, per server, with Cancel) and
  **Summary**. Modes: a **rolling pool update** (on a standalone server:
  install and restart it), or **install only, restart later**;
- the **prechecks**: every server live; `check_update` answered on each; the
  VMs that cannot be migrated off a server that will restart
  (`host.get_vms_which_prevent_evacuation`: local storage, pass-through
  devices, no other server with the memory…), each with its answer — shut
  down and start afterwards, or suspend and resume afterwards, also for
  all of them at once; HA, turned off for the duration when the box is
  ticked; a server in maintenance mode (updated and restarted too, left
  disabled); other tasks running on the pool; a rolling update already
  recorded. **Check Again** asks anew; Install is offered only when nothing
  blocking is left;
- the **rolling pool update**, as Xen Orchestra's: HA is turned off (its
  heartbeat SRs, configuration and tolerance remembered); every server
  gets its updates, the coordinator first, so a failed install stops with
  every server still up; then one server at a time, the coordinator
  first: its chosen VMs shut down or suspended, `host.disable`,
  `host.evacuate`, `host.reboot`, the wait for it to come back (20 minutes
  by default, set on the Update Mode page), `host.enable`, its VMs started
  or resumed; then every VM migrated back to the server it was on (a
  checkbox); HA turned on again. The coordinator's restart drops the
  connection: the run waits for it and goes on. A failure stops the run
  where it is, never moving on to the next server by itself. **Cancel**
  stops after the current step: a server is never left half-updated or in
  the middle of a restart;
- **Resume**: each step is first recorded on the pool
  (`other_config["rexen-center.rolling_update"]`), so a run survives the
  application closing. A pool with a record shows it in the Updates view
  with **Resume...** (the wizard, its prechecks again, then only what is
  left) and **Discard** (asked first: the servers the run disabled are
  enabled, the VMs it stopped are started or resumed, HA turned on again
  when asked, the record removed). A record written by a newer version of
  the format is shown and can be discarded, not resumed.

Not done: major version upgrades from installation media, XenServer's
`pool.repository` updates and Citrix hotfixes, choosing packages,
repositories or proxies, updating guest tools, scheduling an update for
later, and ejecting a local ISO from the wizard (shut the VM down or
suspend it there, or eject it first). A run started with another user's
credentials (role elevation) has that one session only and cannot outlive
the coordinator's restart: log in as a pool administrator for a rolling
update. The MCP server never checks or installs updates.

</details>

<details>
<summary><b>📦 Import, export and migration</b></summary>

- **XVA export and import**, as the original's wizards: **Export...** (VM
  menu, and the context menus of VMs, servers and pools) opens the Export
  wizard for the XVA format (file name and folder, checked; a blocking
  RBAC page for restricted users; the halted or suspended VM to export,
  with the folder's free space checked; **Verify export on completion**);
  templates and snapshots have **Export to File...** / **Export Snapshot
  As Template...** (file, verify, a question when space may be short).
  The archive streams from `GET /export` into `<file>.tmp`, checked as it
  arrives (tar headers, every block's SHA-1 or XXH64 checksum, the end of
  the archive), then renamed; a cancelled or failed export removes it,
  with the original's messages (checksum mismatch, disk full, disk in use
  elsewhere). **Import...** (File menu, and the context menus of servers
  and pools) opens the Import wizard: the `.xva` (an `.xva.gz` is
  uncompressed next to it first), the home server or pool, the RBAC page,
  the SR, then **Import >** streams the file to `PUT /import` with its
  progress and Cancel; once the server made the VM the wizard shows its
  interfaces (MAC, network, add, delete), then the summary and **Start
  the new VM(s) automatically**. The imported VM gets a free name and its
  home server; interfaces are moved, created or removed as asked, and
  networks the import made but left unused are destroyed. A cancelled or
  failed transfer leaves no VM or disk behind. Files are never held in
  memory (32 KiB at a time). Progress and Cancel are in the Events panel;
- **OVF/OVA packages and disk images**, as the original's wizards. The
  Export wizard's default format is **OVF/OVA**: several VMs, an EULAs
  page (text files, by path), **Advanced Options** (create a manifest,
  create an OVA, compress; signing is shown but not available) and the
  summary with **Verify export on completion**. Each disk comes from `GET
  /export_raw_vdi?format=vhd` into `<folder>/<name>/<vdi uuid>.vhd`
  (gzipped with Compress), hashed on the way; then `<name>.ovf` (the
  original's descriptor: CPU, memory, interfaces, disks, DVD drive and the
  Xen settings) and the SHA-256 manifest `<name>.mf`. An OVA is written in
  one pass (descriptor, disks, manifest last). The Import wizard takes an
  `.ovf`, `.ova` (`.ova.gz` uncompressed first) or a disk image (`.vhd`,
  `.vmdk`, `.vhdx`, `.qcow2`/`.qcow`, `.img`/`.raw`, `.iso`): a package shows its EULAs, the location, the
  RBAC page, Storage (one SR for all disks, or one per disk), Networking,
  **Security** (verify the manifest, or the signature against the
  certificate's key) and the summary; an image shows VM Definition (name,
  CPUs, memory), the location, Storage, Networking and **Boot options**
  (BIOS, UEFI, UEFI Secure Boot). The import checks the package first,
  then makes each VM with `VM.create`, its interfaces, an empty DVD drive
  and each disk (`VDI.create`, `PUT /import_raw_vdi`: a dynamic VHD as
  VHD, a fixed VHD, raw image or ISO as raw bytes, `VBD.create`). A
  cancelled or failed export leaves no file, a cancelled or
  failed import no VM or disk. An imported package becomes a **vApp**
  named after it, its VMs with the package's start order and delays;
- **VMDK, VHDX and qcow2 disks**, alone or in an OVF/OVA package, are
  converted while they upload, by the console itself and without a file in
  between: the disk is sent as a dynamic VHD made on the fly, so what is not
  allocated or is all zeros is not sent (a disk above 2040 GiB goes as raw
  bytes). Read are VMDK (sparse, stream-optimized as in an OVA, flat, and
  split in several files, whose extents are looked for next to the
  descriptor), VHDX (fixed and dynamic) and qcow2 (versions 2 and 3, zlib
  and zstd). A snapshot or any disk with a parent, an encrypted disk, a VHDX
  that was not closed cleanly and WIM files are refused with the reason. The
  summary shows the source format, the virtual size and the size of the
  data. A package exported by vSphere keeps its firmware (UEFI, Secure
  Boot), cores per socket, network adapters and disk order, and takes the
  platform settings of the template nearest to its guest system;
- **Import from VMware...** (File menu, and the context menus of servers and
  pools) copies VMs from an ESXi host or a vCenter, vSphere 6.7 to 8, into a
  pool. The certificate is confirmed by its SHA-256 fingerprint before the
  password is sent, and remembered; the password is not saved. The wizard
  lists the VMs by datacenter and cluster, with a search box, and greys the
  ones it cannot import with the reason: only VMs that are **powered off and
  have no snapshots** come over, and none with raw, independent, shared or
  encrypted disks, or on vSAN or vVols datastores. Then the home server or
  pool, the storage (one SR, or one per disk), the network of each port
  group, **Keep the MAC addresses**, and per VM the boot mode and the
  template of its platform settings; how many VMs at once, and whether to
  start them. The disks are read over HTTPS from the datastore through this
  computer, with nothing written to its disk; a thin disk is read at its
  full size, but its zeros are not sent on. A VM that fails or is cancelled
  leaves nothing on the pool, and after the first failure the wizard asks
  whether to go on with the rest. A VM that had a vTPM gets an empty one:
  what the original holds cannot be copied. The last page says what to do in
  each guest. **Nothing is changed on the VMware side**: the client can only
  list and read;
- **Migrate, Move and Copy VM** (the original's `CrossPoolMigrateWizard`):
  "Migrate VM wizard..." at the end of the Migrate to Server submenu, Move
  VM... (Migrate VM... for a suspended VM) and Copy VM... / Copy... of a
  halted VM or template that may migrate (`migrate_send` offered). Pages:
  Destination (each connected pool or standalone server and, per VM, its
  servers; each asked about as the original does, `host.migrate_receive`
  on the destination and `VM.assert_can_migrate` on the source, refused
  ones shown with the reason: current server, older server, the server's
  error), Permissions (blocking, for a restricted role on either side),
  Storage (all disks on one SR, or an SR per disk, with the free space
  checks), Networking (to another pool, a network per interface),
  Migration Network and Finish (the summary). Finish runs `VM.migrate_send`
  (live, `copy=true` for a copy) to another pool or with storage motion,
  `VM.pool_migrate` within the pool, or the Move action (each disk copied
  to its new SR) for a halted VM within the pool. Copy mode first chooses
  a copy within the pool (Name and Storage: fast clone or full copy) or to
  another pool. A VM that may not migrate gets the F7 Copy dialog or the
  Move VM dialog (an SR for all disks). Progress and Cancel are in the
  Events panel;

</details>

<details>
<summary><b>🗓️ vApps, scheduled snapshots and disaster recovery</b></summary>

- **vApps**: Manage vApps... (Pool menu: the pool's vApps and their VMs;
  New vApp..., Delete, Properties, Start, Shut down, Export, Import), the
  New vApp wizard (Name, Virtual Machines, VM Startup Sequence with start
  order and delay, Finish), vApp Properties (General, Virtual Machines,
  VM Startup Sequence), and in the VM menus Start vApp, Shut Down vApp
  (asked first) and Assign to vApp (New vApp... and each vApp; assigning a
  VM of another vApp is asked first);
- **scheduled snapshots** (VMSS): VM Snapshot Schedules... (Pool menu: the
  pool's schedules with their status, number of VMs, next snapshot time
  here and on the server, last result; New..., Properties, Enable /
  Disable, Run Now, Delete asked first, and the selected schedule's run
  history, a failure listing the VMs that failed and why), the New
  Snapshot Schedule wizard (Name, Virtual Machines, Snapshot Type: disks
  only or disks and memory, Snapshot Schedule: hourly at a quarter, daily
  or weekly at a time with the days, the number of snapshots kept and the
  next run here and on the server; Finish with "run now"); a schedule
  without VMs is made disabled. Properties (General, Virtual Machines,
  Snapshot Type, Snapshot Schedule), Assign to Snapshot Schedule in the
  VM menus, and the VM's Snapshots tab says which schedule it is in. The
  schedule is stored in the server's local time, rounded to a quarter of
  an hour, as the original does;
- **disaster recovery**: Pool > Disaster Recovery > Configure... (the SRs
  that can hold the pool's metadata, at most 8) and the Disaster Recovery
  wizard (Failover, Failback, Test Failover): the SRs with VM
  configuration data, also found on an iSCSI target or the HBAs and
  introduced with a `DR_task`; the vApps and VMs of each pool found, with
  the power state after the recovery; the pre-checks (HA off for a test
  failover, nothing running in the source pool when connected, VMs and
  vApps already here, the SRs the recovery needs) with Resolve, Resolve
  All and Check Again; the recovery one vApp or VM at a time, then the
  start; the clean-up (the `DR_task`s, a test failover's VMs, vApps and
  SRs, what the fixes changed) and the summary report. Cancelling cleans
  up too;

</details>

<details>
<summary><b>🎨 Look and feel, platform and API</b></summary>

- **light and dark themes** (F14b, this console's own): Tools > Options >
  Appearance chooses Light, Dark or the system's setting, saved and applied
  at once. Status texts, alert badges, tree icons, graph lines and the
  memory and GPU bars have a variant for each theme (a test checks their
  contrast against both);
- **languages**: every user-visible string is in one message catalogue
  (`crates/xenadmin/src/locale.rs`; the English catalogue is exported to
  `crates/xenadmin/locales/en.toml`), and Tools > Options > Language
  chooses among the shipped languages or follows the system. Only English
  ships (plan decision 5); `crates/xenadmin/locales/README.md` explains
  how to add pt-BR;
- **GNOME and KDE Plasma title bar** (this console's own): on these
  desktops the window draws its own title bar instead of winit's plain
  frame, with the menus in it, the title centred, and the window buttons in
  the desktop's look (Adwaita's round buttons, Breeze's glyphs) where the
  desktop puts them (`button-layout` in GNOME, `ButtonsOnLeft` and
  `ButtonsOnRight` in `kwinrc`). Drag it to move the window; double-,
  middle- and right-clicks do what the desktop's settings say; the window's
  edges resize it. Undocked consoles get the same bar;
- **Windows title bar** (this console's own): the menus sit in the title
  bar, as in Office or Visual Studio Code, with the icon, the title and
  Windows 11's caption buttons (46×32 Minimize, Maximize or Restore and
  Close, a subtle fill under the pointer and red under it on Close, faded
  while the window is inactive, in light and dark). Dragging the bar moves
  the window with the system's move loop, so Snap keeps working;
  double-clicking it maximizes or restores; right-clicking it or clicking
  the icon opens the window menu. The system keeps the window's shadow,
  border and rounded corners. Snap Layouts (the flyout over Maximize) is not
  offered: it needs a `WM_NCHITTEST` answer that winit cannot give without
  unsafe code. Undocked consoles get the same bar.
  `REXENCENTER_TITLE_BAR=system` keeps the system's frame on Windows, GNOME
  and KDE; `gnome`, `kde` or `windows` forces that look on any platform;
- **dialogs in the desktop's look** (this console's own): with that title
  bar the dialogs (Connect, Options, About, the wizards, the confirmations…)
  take the same desktop's look. On GNOME they are libadwaita's rounded
  cards with a flat header, the title in the middle and Adwaita's round
  close button; on KDE Plasma they have Breeze's title bar with its close
  glyph (red under the pointer); on Windows the title is on the left and
  Windows 11's Close button sits in the top-right corner. The close button
  sits at the end where the window's is. While a dialog is open the window
  behind it is dimmed and takes no input, but its title bar still moves it.
  The dialogs stay inside the main window, so on Wayland they stay centred
  on it. Elsewhere they keep egui's look;
- **dialog buttons and tabs** (this console's own): the dialogs' buttons
  sit at the bottom right in the platform's order, the main action at the
  right end with Cancel before it on macOS, GNOME and the other Linux
  desktops, and the main action before Cancel on Windows and KDE Plasma.
  Path fields fill their row so their Browse... buttons line up at the
  right, and no line separates them from the contents. The detail tabs
  are a segmented control centred on the pane's top line, as in a macOS
  tab view, so they no longer look like buttons; Infrastructure, Objects
  and a More menu (organization views, saved searches) are tabs at the top
  of the tree. Properties dialogs list their pages as a
  sidebar, and table headings are plain text with a sort chevron;
- **macOS menu bar and unified title bar** (this console's own): on macOS
  the menus are in the system's menu bar, as Apple's Human Interface
  Guidelines ask, not in the window. The ReXen Center menu holds About
  ReXen Center, Settings… (⌘, — Tools > Options elsewhere), Services, Hide
  (⌘H), Hide Others (⌥⌘H), Show All and Quit (⌘Q); then come File, Edit
  (Cut, Copy, Paste and Select All for text fields and consoles), View (with
  Enter Full Screen, ⌃⌘F), Pool, VM, Server and Storage (built from the
  selection, as the window's menus are elsewhere), Window (Minimize ⌘M,
  Zoom, Bring All to Front and the open windows) and Help (macOS's menu
  search). The toolbar sits in the title bar right of the window buttons,
  as in macOS 11 and later: dragging its empty space moves the window, and
  a double-click zooms or minimizes it as System Settings say. The window
  keeps macOS's own buttons and resizing. `REXENCENTER_TITLE_BAR=system`
  keeps the system's title bar with the toolbar under it;
- **native file dialogs**: a Browse... button beside every file or folder
  field (certificates, server backups, XVA and OVF/OVA import and export,
  saved searches, the external tools) opens the platform's Open, Save or
  folder dialog; a typed path still works;
- an About window and an Options window;
- the complete XenAPI surface, generated from the upstream datamodel: every
  class, record, enum and call, with `Async.*` variants (`crates/xapi-codegen`);
- a client-side cache of every class the server delivers through events,
  loaded after an `event.inject` token so nothing is lost between the load
  and the first `event.from`.

</details>

<details>
<summary><b>🚧 Not ported yet, and known limitations</b></summary>

The original 25.04 still has the HA and Users pages but no longer adds them
to the tab list; they are shown as the earlier XenCenter showed them (HA on
a pool, Users on a pool or a live standalone server). Editing from the tabs
(the VM Properties pages beyond General, Custom Fields, GPU and USB, so
also a VM's own HA page) and custom graphs (New/Edit Graph) are not ported
yet (Remote Desktop runs in the platform's own client, not embedded). The OVF wizards leave out signing a package (it
needs a `.pfx` reader), the OS Fixup page (its ISO is not shipped), the
LUN-per-VDI page and URL sources. Import from VMware does not copy running
VMs or snapshots, and does not change anything inside the guests (drivers,
VMware Tools). The New VM wizard leaves out the pages the
original shows only for Citrix features (vGPU, cloud-config, LUN per VDI,
copying BIOS strings).

Console limitations: shortcuts the operating system keeps (Alt+Tab, the
Windows key, Ctrl+Alt+Del) never reach the console, as in the original
without its Windows keyboard hook; use the buttons and Ctrl+Alt+Insert.
egui reports numpad keys as their main-keyboard twins (same characters,
other scancodes), and gives no key event for numpad `*` and `.` on some
platforms. A VNC password (a guest's own VNC server) is not supported: XAPI
consoles never ask for one. Over a slow link a floor remains whatever the
client does: a key press shows one round trip, plus one tick of the
server's timer (30 ms at best), plus one frame later. After a quiet moment
QEMU's timer has slowed down (up to 3 seconds between ticks) and only
input puts it back, so output that starts by itself can appear late; this
console sends no fake input to prevent it. The server's encodings limit
the rest: XCP-ng's QEMU sends no lossy (JPEG) updates, and this console
asks for full colour.

</details>

<details>
<summary><b>🩺 Health, load balancing and inventory</b></summary>

- a **Health** tab on a pool and on a standalone server, and a **Health**
  page over every connected pool (from the home page and the views menu
  under the tree): what is wrong, how serious it is, why it matters, and
  buttons for the actions of the console that fix it, with their usual
  questions and permission checks. It looks at servers (CPU, memory,
  control domain memory, versions, maintenance, clocks, certificates),
  storage (space, over-allocation, broken or unplugged repositories,
  default storage, disks attached to nothing, multipath), networks (bond
  links, the management interface), VMs (old snapshots, guest tools, what
  keeps a VM on its server, long halted), high availability and unread
  alerts. What a server does not report is left out, never guessed. A
  finding can be ignored for one object; each check and its threshold is
  in **Options > Health**; a pool with errors has a red dot on its icon;
  **Copy Report** and **Save Report** write Markdown;
- **Pool > Balance Load**: each server's CPU and memory over the last 15
  minutes, hour or day, and the VM migrations that would even them out, now
  and after. Each move was checked with the server first. Moves can be
  unticked, and nothing moves before Apply; then they run one at a time in
  the Events panel, a failure stops the rest and Cancel stops after the
  current one. VMs tagged `no-balance` never move, VMs that share a tag
  `anti-affinity:<group>` are kept on different servers, and an HA pool must
  still survive the failures it is set to;
- **File > Export Inventory**: the contents of the pools as CSV files, in a
  folder or one ZIP file, and **Export to CSV** on the Search tab for the
  grid it shows. The files are UTF-8 with a header row; sizes are bytes,
  times are UTC in ISO 8601, lists are joined with `; ` and what a server
  does not say is empty. No password, key or storage configuration is
  written. Names are written as they are, so a spreadsheet may read one that
  starts with `=` as a formula: import the columns as text if other people
  name your objects. The columns are stable: one may be added, and renaming
  one is announced in the changelog.

| File | One row per | Columns |
|---|---|---|
| `pools.csv` | pools and standalone servers | `pool`, `pool_uuid`, `description`, `coordinator`, `coordinator_uuid`, `servers`, `vms`, `running_vms`, `default_storage`, `default_storage_uuid`, `ha_enabled`, `ha_failures_to_tolerate`, `tags` |
| `servers.csv` | servers | `pool`, `pool_uuid`, `name`, `uuid`, `description`, `hostname`, `address`, `coordinator`, `enabled`, `live`, `maintenance_mode`, `product`, `version`, `build`, `xen_version`, `kernel_version`, `cpu_model`, `cpu_sockets`, `cpus`, `memory_total_bytes`, `memory_free_bytes`, `running_vms`, `manufacturer`, `model`, `serial_number`, `started`, `tags` |
| `server_nics.csv` | the servers' network interfaces | `pool`, `pool_uuid`, `server`, `server_uuid`, `name`, `uuid`, `device`, `mac`, `mtu`, `vlan`, `network`, `network_uuid`, `link`, `speed_mbit`, `management`, `ip_mode`, `ip`, `netmask`, `gateway`, `dns` |
| `vms.csv` | VMs, without templates and snapshots | `pool`, `pool_uuid`, `name`, `uuid`, `description`, `power_state`, `server`, `server_uuid`, `home_server`, `vcpus`, `vcpus_max`, `memory_static_max_bytes`, `memory_dynamic_min_bytes`, `memory_dynamic_max_bytes`, `memory_actual_bytes`, `os`, `ip_addresses`, `guest_tools`, `guest_tools_version`, `boot_mode`, `ha_restart_priority`, `started`, `disks`, `disks_bytes`, `snapshots`, `tags` |
| `vm_disks.csv` | the VMs' disks | `pool`, `pool_uuid`, `vm`, `vm_uuid`, `position`, `device`, `bootable`, `read_only`, `attached`, `disk`, `disk_uuid`, `size_bytes`, `storage`, `storage_uuid` |
| `vm_interfaces.csv` | the VMs' network interfaces | `pool`, `pool_uuid`, `vm`, `vm_uuid`, `uuid`, `device`, `mac`, `mtu`, `network`, `network_uuid`, `attached`, `ip_addresses` |
| `snapshots.csv` | snapshots | `pool`, `pool_uuid`, `vm`, `vm_uuid`, `name`, `uuid`, `description`, `taken`, `with_memory`, `scheduled`, `disks_bytes` |
| `storage.csv` | storage repositories | `pool`, `pool_uuid`, `name`, `uuid`, `description`, `type`, `content`, `shared`, `default`, `server`, `connected`, `size_bytes`, `used_bytes`, `allocated_bytes`, `tags` |
| `disks.csv` | virtual disks | `pool`, `pool_uuid`, `name`, `uuid`, `description`, `storage`, `storage_uuid`, `type`, `size_bytes`, `used_bytes`, `read_only`, `snapshot`, `snapshot_of_uuid`, `attached_to`, `changed_block_tracking`, `tags` |
| `networks.csv` | networks | `pool`, `pool_uuid`, `name`, `uuid`, `description`, `bridge`, `vlan`, `nic`, `mtu`, `vm_interfaces`, `tags` |
| `health.csv` | the findings of the health checks | `pool`, `pool_uuid`, `severity`, `area`, `check`, `object_type`, `object`, `object_uuid`, `finding`, `explanation`, `ignored` |

</details>

<details>
<summary><b>💾 Backups</b></summary>

**Tools > Backups** holds the backup jobs. A job backs up VMs of one saved
server, chosen one by one, by tag, or both, to a folder of this computer or a
share the system has mounted. There is no server component: the computer
that runs ReXen Center reads the disks over HTTPS and writes the files.

- **Modes.** *Full* writes the whole VM each time as an XVA file, which any
  XCP-ng host imports without this console. *Incremental* writes a full
  backup, then only the blocks changed since the last one, as VHD files, and
  a new full one after `full_every` increments. The VM keeps running: a
  snapshot is taken, read and removed. Incremental mode keeps its last
  snapshot on the pool as the base of the next backup (on thick-provisioned
  LVM storage it takes as much space as the disks); deleting it is safe and
  makes the next backup a full one, and the Snapshots tab says so;
- **Runs.** **Run Now**, or on a schedule (hourly, daily, weekly, in this
  computer's time) that the operating system starts, see below. Runs of
  the window are in the Events panel, with progress and Cancel;
- **Retention.** The last `keep` restore points of each VM are kept. An
  increment is never left without the points it needs, so incremental jobs
  can hold up to a chain more. Nothing is removed before the new point is
  complete;
- **Checks.** Every file is hashed (SHA-256) and its structure checked while
  it is written. A point is written under `*.tmp` and renamed when complete,
  so a run that failed or was cancelled leaves nothing that looks like a
  backup. **Verify Backup** reads a point and its chain again. A **restore
  test** (**Test Restore**, or after each run of a job) restores the point,
  starts the VM without a network, waits for its guest agent and destroys it;
- **Restore.** **File > Restore from Backup** reads a folder, also one made on
  another computer: no job or configuration is needed. The VM is always
  restored as a new one, on the server, storage and networks you choose, and
  the existing VM is never touched;
- **Health** lists the running VMs that are in no snapshot schedule and no
  enabled backup job.

Not in a backup: the memory of a running or suspended VM (incremental mode),
and the contents of a virtual TPM: a VM with one is restored with an empty
TPM, and a disk encrypted with a key it held asks for its recovery key. The
backup files are **not encrypted**: whoever reads the folder reads the disks.
Incremental mode needs storage that keeps its disks as VHD (local, NFS, LVM;
where the server cannot tell the differences the backup is a full one, and
says so), and a server exports no VHD over 2040 GiB: use Full there.

**Running on a schedule.** `rexencenter --backup` runs the jobs that are due
and ends; start it every 15 minutes with the system's scheduler. **Tools >
Backups > Schedule on This Computer** shows the entry to install (systemd,
cron, launchd or Task Scheduler). It opens no window, needs no display, and
connects with the saved servers, pinned certificates and passwords of the
keyring, so it must run as you, with your keyring unlocked. A job missed
while the computer was off runs once at the next start.

```sh
rexencenter --backup                    # the jobs that are due
rexencenter --backup --job nightly      # this one, now
rexencenter --backup --list             # the jobs and their next run
```

It exits with 0 when all went well or nothing was due, 1 when a VM's backup
failed and 2 when a job could not run. `--backup-config <file>` reads another
job file.

The jobs are in `backups.toml` in the
[configuration folder](#settings-passwords-and-logs). It can be written by
hand; the window writes it anew when a job is changed there, without its
comments:

```toml
[[job]]
name = "nightly"
server = "https://192.0.2.10"         # a saved server
vms = ["web-01"]                      # names or UUIDs
tags = ["backup"]                     # and every VM with one of these tags
mode = "incremental"                  # or "full"
destination = "/mnt/backups"
schedule = { every = "day", at = "02:00" }  # "hour", "day", or "week" with days = ["sat"]
keep = 14                             # restore points per VM
full_every = 7                        # increments before the next full backup
compress = true                       # gzip, on this computer
concurrency = 2                       # VMs at the same time
```

`backup-state.toml` beside it remembers the last runs, and
`logs/backup.jsonl` has one line per VM and run. None of them holds a password.

</details>

## MCP server

`rexencenter --mcp` runs a [Model Context Protocol](https://modelcontextprotocol.io)
server instead of the window, so an MCP client (Claude Code, Claude
Desktop, any other) can read the saved servers' pools, hosts, VMs, storage,
networks, alerts and performance data and, only when the configuration
allows it, change the VMs it names: lifecycle, snapshots, configuration,
disks, migration, provisioning, tags and folders, in groups you switch on
by name. Every write tool can say what it would do without doing it
(`dry_run`), several changes go in one plan, and you choose who agrees to a
change: the assistant passing `confirm: true`, a question in the MCP
client, or a dialog in the running window. It speaks JSON-RPC
over standard input and output (protocol revisions 2024-11-05 to
2025-11-25), or [over HTTP](#mcp-over-http) with `--http`; logs go to
stderr and `logs/rexen-center-mcp.*.log`, never to stdout.

It uses the window's configuration folder, read only:

- it connects to the **saved servers** (all of them, or those `mcp.toml`
  lists) with their **saved passwords** from the keyring. Save one in the
  window with "Remember password", or with `rexencenter --add-server`;
- it accepts only **pinned certificates** (`known_servers.toml`): an
  unknown or changed certificate is refused and `list_servers` says why.
  Connect once in the window to trust it;
- it never changes the saved list, the pins or the keyring (but for one
  entry of its own, the token of the HTTP transport), and never sends
  a password, session reference or keyring detail to the client, the log
  or the audit log.

Register it with Claude Code (the server then starts with each session):

```sh
claude mcp add --scope user rexen-center -- /path/to/rexencenter --mcp
```

<details>
<summary><b>Other clients and options</b></summary>

Claude Code (the server then starts with each session; `--scope user`
makes it available in every project):

```sh
claude mcp add --scope user rexen-center -- /path/to/rexencenter --mcp
# with another configuration folder or keyring service:
claude mcp add --scope user rexen-center \
  -e REXENCENTER_CONFIG_DIR=/path/to/config -e REXENCENTER_KEYRING_SERVICE=rexen-center \
  -- /path/to/rexencenter --mcp
```

On macOS the binary of the packaged app is
`/Applications/ReXen Center.app/Contents/MacOS/rexencenter` (quote it, it has
a space). Other clients take
the same command in their JSON configuration (a project's `.mcp.json`,
Claude Desktop's `claude_desktop_config.json`):

```json
{
  "mcpServers": {
    "rexen-center": {
      "command": "/path/to/rexencenter",
      "args": ["--mcp"]
    }
  }
}
```

`--mcp-config <file>` reads another file than `mcp.toml`. On Windows the
release build has no console window, but its standard input and output
still work through the pipes an MCP client gives it.

</details>

<a id="mcp-over-http"></a>
<details>
<summary><b>Over HTTP: a client that cannot start the program, or on another machine</b></summary>

`rexencenter --mcp --http` serves the same tools, resources, rules and
audit log over MCP's Streamable HTTP, until it is stopped (Ctrl+C or
SIGTERM), when it logs out of every server:

```sh
rexencenter --mcp --http 127.0.0.1:8765
# MCP server listening on http://127.0.0.1:8765/mcp     (on stderr)
```

Without an address it listens on `127.0.0.1` and a free port, which it
prints. Prefer stdio when the client can start the program itself: it opens
no port.

#### The token

Every request needs a bearer token. It is made on the first start and kept
in the system's keyring, never in a file; without a keyring the HTTP server
does not start.

```sh
rexencenter --mcp-token            # prints it (and makes it, if there is none)
rexencenter --mcp-token --rotate   # replaces it and prints the new one
```

A running server refuses the old token within a few seconds of `--rotate`.
Whoever has the token can do everything `mcp.toml` allows, so treat it as a
password. The release build for Windows has no console window: pipe the
command to see what it prints (`rexencenter --mcp-token | Out-String` in
PowerShell).

#### Clients

Claude Code:

```sh
claude mcp add --scope user --transport http rexen-center \
  http://127.0.0.1:8765/mcp \
  --header "Authorization: Bearer $(rexencenter --mcp-token)"
```

That writes the token into Claude Code's configuration. In a project's
`.mcp.json`, name an environment variable instead:

```json
{
  "mcpServers": {
    "rexen-center": {
      "type": "http",
      "url": "http://127.0.0.1:8765/mcp",
      "headers": { "Authorization": "Bearer ${REXEN_MCP_TOKEN}" }
    }
  }
}
```

Claude Desktop starts local servers over stdio, so on the same machine use
the stdio registration above. Its custom connectors connect from
Anthropic's cloud, not from your computer, and do not reach a loopback or
private address. To reach a ReXen Center on another machine, let it start a
bridge such as [`mcp-remote`](https://github.com/punkpeye/mcp-remote) in
`claude_desktop_config.json` (the space is in `env` because of a bug with
spaces in `args` on Windows):

```json
{
  "mcpServers": {
    "rexen-center": {
      "command": "npx",
      "args": ["mcp-remote", "https://console.example:8765/mcp",
               "--header", "Authorization:${AUTH_HEADER}"],
      "env": { "AUTH_HEADER": "Bearer <the token>" }
    }
  }
}
```

#### Who may connect: `[http]` in `mcp.toml`

```toml
[http]
# Serve an address other machines reach. Needs cert and key too.
allow_remote = false
# The certificate chain and its private key, PEM files (a relative path
# starts at the folder of mcp.toml). With them, loopback is HTTPS as well.
cert = "mcp.cert.pem"
key = "mcp.key.pem"
# Browser origins that may connect. Empty: no browser page.
allowed_origins = []
```

Only this machine can connect unless `allow_remote = true` **and** there is
a certificate; otherwise an address such as `0.0.0.0:8765` stops the start,
with the reason. `allow_remote` exposes to your network a program that can
read every configured pool and make every change `mcp.toml` allows, with the
token as the only thing between: open the port in the firewall to the
machines that need it only, keep the allow-lists short, and prefer an
`approval` mode that asks a person. The certificate must be one the client
trusts, and is read when the server starts.

With `approval = "client"` the question reaches the person at the MCP
client. With `approval = "window"` it appears in the ReXen Center window of
the machine that **runs the server**: with a client on another machine, the
person who approves has to be at the server's.

#### Details

- One endpoint, `/mcp`. `POST` takes one message (at most 1 MiB, no
  batches) and answers with JSON, or with an event stream when the client
  is asked something or the result takes more than 10 seconds. `DELETE`
  ends the session. `GET` is `405`: the server sends nothing on its own,
  and streams cannot be resumed.
- Up to 32 sessions, each with its own plans and the VMs it made. When all
  are taken, one unused for 10 minutes gives way to a new one; its client
  gets `404` and initializes again.
- A client that disconnects does not cancel the operation it started: it
  ends, and the audit log has its result.
- Refusals: `403` for an origin that is not listed, `401` without the right
  token, `413` for a body over the limit, `503` when no session is free.

</details>

<details>
<summary><b>Configuration, tools, resources and audit log</b></summary>

#### Configuration: `mcp.toml`

In the configuration folder, next to `settings.toml`. Without the file the
server connects to every saved server and is **read only**.

```toml
# Saved servers to connect to (addresses as in the server list).
# Empty or absent: all of them.
servers = ["192.0.2.10"]

[writes]
# The write tools exist only when this is true.
enabled = false
# The groups of write tools that exist. Without this line: `lifecycle` and
# `snapshots`, with the tools they had before groups (and no plan tools).
groups = ["lifecycle", "snapshots", "config", "disks", "migration",
          "provisioning", "organization", "alerts"]
# The tools that destroy a VM or a disk exist only when this is true.
destructive = false
# Who agrees to a change: "confirm", "client" or "window" (see Approval).
approval = "confirm"
# How long a proposed plan can still be run.
plan_expiry_minutes = 15

# Per server, the only VMs the write tools may touch: UUIDs, or names that
# exactly one VM has. A server without an entry allows no write.
[writes.allow]
"192.0.2.10" = ["test-vm-01", "0b0b0b0b-0000-4000-8000-000000000003"]

# Also every VM carrying one of these tags.
[writes.allow_tags]
"192.0.2.10" = ["mcp-managed"]

# The SRs, networks and hosts a tool may use as a target (UUIDs, or names
# that exactly one has). Without an entry, no tool that names one works.
[writes.allow_targets]
"192.0.2.10" = { srs = ["nfs-lab"], networks = ["lab-net"], hosts = ["host-2"] }
```

An unknown key (a misspelt `enable = true`), group or approval mode stops
the start with an error instead of leaving the server in another mode than
intended. A file written before groups existed behaves exactly as it did:
`enabled = true` alone lists the same eight tools. Optional timings:
`connect_wait_seconds` (30), `operation_timeout_seconds` (600),
`performance_wait_seconds` (60), `approval_wait_seconds` (300). The `[http]`
section is described [above](#mcp-over-http).

#### Tools

Objects are named by UUID or exact name (a name several objects share is
refused, listing their UUIDs). `server` (a saved address, pool name or pool
UUID) may be left out when one server is configured; list tools without it
cover every configured server. Read tools answer from the live cache the
connection keeps through `event.from`, so they make no call to the server;
`get_performance` reads the RRDs as the Performance tab does, and the
health and balancing tools measure the servers' load as the window does.

| Tool | What it returns or does |
|---|---|
| `list_servers` | The configured servers: status (or why one cannot connect), pool, API version, the write switch, groups, approval mode, allow-lists and targets |
| `get_pool` | Pool: coordinator, hosts, VM counts, default SR, HA |
| `list_hosts`, `get_host` | Hosts: address, enabled, live, maintenance mode, memory, CPUs, versions, NICs, storage, running VMs |
| `list_vms`, `get_vm` | VMs (filters: name, power state, host, tag; templates, snapshots and control domains on request): power state, host, vCPUs, memory, OS, IP addresses, disks, interfaces, snapshots, allowed operations |
| `list_srs`, `get_sr` | Storage: type, shared, size, utilisation, hosts, virtual disks and their VMs (never `device_config`) |
| `list_networks`, `get_network` | Networks: bridge, MTU, VLAN, NICs, VM interfaces |
| `list_alerts` | Alerts newest first (filters: priority, object) |
| `get_performance` | A host's or VM's recent data per data source (interval 5s, 1m, 1h or 1d; CPU in percent, memory in bytes, throughput in bytes per second) |
| `get_vm_metrics_summary` | The average, minimum, maximum and latest of each of a VM's figures over a recent window, so a plan needs no raw series |
| `list_templates`, `list_isos` | What a VM can be made from (vCPUs, memory, disks, whether an SR is needed), and the ISO libraries' images |
| `list_tasks` | The operations running on the server now, by any client |
| `get_health` | What the health checks of the window find (filters: severity, area, pool), with its thresholds and ignored findings |
| `get_balance_recommendations` | The VM migrations that would balance a pool, checked with the server, and each host's load now and after; nothing is moved |

The write tools, by group (a tool is listed only when its group is on):

| Group | Tools |
|---|---|
| `lifecycle` | `vm_start`, `vm_shutdown` (`force` for a forced shutdown), `vm_reboot` (`force`), `vm_suspend`, `vm_resume`, `vm_pause`, `vm_unpause` |
| `snapshots` | `vm_snapshot` (`name`, `description`, `memory`), `vm_snapshot_revert`, `vm_snapshot_delete` |
| `config` | `vm_set_memory` (a fixed amount or a range; a change that restarts the VM needs `allow_reboot: true`), `vm_set_name_description`, `vm_cd_insert`, `vm_cd_eject`, `vm_vif_add`, `vm_vif_remove` |
| `disks` | `vm_disk_add`, `vm_disk_attach`, `vm_disk_detach`, `vm_disk_resize` (grow only), `vm_disk_move`, `vm_disk_delete` (destructive; the VM must be halted, which is stricter than the window) |
| `migration` | `vm_migrate` (a running VM to another server of its pool), `vm_move_storage` (every disk of a halted VM to another SR) |
| `provisioning` | `vm_create_from_template`, `vm_clone` (a fast clone, or with `sr` a full copy), `vm_convert_to_template`, `vm_delete` (destructive; `delete_disks`, `delete_snapshots`) |
| `organization` | `set_tags` (`add`, `remove`), `set_folder`, `set_custom_field` |
| `alerts` | `alert_dismiss` |
| (with `groups`) | `plan_propose`, `plan_execute`, `plan_list`, `plan_cancel` |

Before anything reaches the server a write is refused, with the reason,
when: writes are disabled, the tool's group is off, or it is destructive
and `destructive` is not true; nobody agreed (see Approval); the VM (for a
snapshot, the VM it belongs to) is not allowed, by `allow`, by a tag of
`allow_tags`, or as a VM this session made; an SR, network or host it
uses as a target is not in `allow_targets`; the window would not offer the
operation now (power state, `allowed_operations`, a host to run on, room on
the SR, an operation of this client already running on it); the pool's HA
protects a VM to start or resume (the window checks the HA plan first); or
the user's roles do not allow it (no role elevation here). Otherwise the
operation runs exactly as from the window (the same request, so the same
checks, rollbacks and history entry), and the tool waits for its end.

- **Dry run.** Every write tool takes `dry_run: true`: it makes every
  check and answers with what it would do (in words, the objects with
  their UUIDs, the XAPI calls, what would be made and destroyed), or with
  the refusal, and touches nothing. A dry run needs no agreement.
- **New VMs.** A VM made by `vm_create_from_template` or `vm_clone` may be
  changed by the same session, and is given the server's first
  `allow_tags` tag so that it stays allowed afterwards (without one, the
  tool says that it is allowed for the session only).
- **Tags that allow.** A tag listed in `allow_tags` cannot be added or
  removed with `set_tags`: an assistant cannot allow itself another VM.
- **Disks of other VMs.** `vm_disk_attach` takes a free disk on an allowed
  SR, or a disk of another allowed VM; the disk of a VM that no list names
  is not attached, even while that VM is halted.
- **Organization and alerts** work on any VM, host, SR, network or the
  pool, on servers that have an `allow` or `allow_tags` entry.
- Nothing that changes a host, pool, SR, network, HA, AD, vApp, schedule
  or DR setting is a tool. Changing vCPUs is not one either: the window has
  no such operation to reuse.

#### Plans

`plan_propose` takes a title, a rationale and up to 20 ordered steps, each
a write tool and its arguments. Every step is checked at once, as a dry
run, and gets a verdict: `ok`, `refused`, or `depends` when the only
objection is the VM's present state and an earlier step of the plan
changes that VM (a start after a shutdown), in which case that check is
made when the step's turn comes. A plan with a refused step cannot be run.

`plan_execute` runs an approved plan in order. Each step goes through all
the checks again when its turn comes; the plan stops at the first step
that fails, the steps before it stay done, and the answer has each step's
result. A plan runs once, expires after `plan_expiry_minutes`, and is void
when a VM it touches has disappeared or changed power state since it was
proposed. `plan_list` shows the session's plans; `plan_cancel` drops one.

#### Approval

`[writes] approval` says who agrees to a change:

| Mode | A single write call | A plan |
|---|---|---|
| `"confirm"` (default) | passes `confirm: true` | `plan_execute` passes `confirm: true` |
| `"client"` | the MCP client asks you (MCP elicitation, protocol 2025-06-18 on) | the same, showing every step |
| `"window"` | the running ReXen Center window asks you | the same, showing every step |

With `"client"` or `"window"`, `confirm: true` alone is not enough: every
write is shown to you first, a single call as a plan of one step. A client
that cannot ask (no elicitation capability) is told so, and nothing runs;
with no window running, `"window"` refuses with that reason.

For the window, the `--mcp` process and the window are two programs of the
same user, and exchange the request and your answer through
`mcp-approvals/` in the configuration folder, which only you can open. The
folder is made by an MCP server started with `approval = "window"`; a
window writes nothing there for anyone else. The dialog names the client
that asks (its `clientInfo`), the plan's title and rationale, and each
step in words with what it makes and destroys and the exact tool and
arguments. Your answer is bound to a hash of what the dialog showed: a
request changed on the way cannot be approved, and an answer that is not
for the plan the server holds runs nothing. You are asked every time.

A worked example, with `approval = "window"`:

1. You ask the assistant to give `db-01` more memory.
2. It calls `get_vm_metrics_summary` and `get_vm`, then `plan_propose`
   with "snapshot `before-memory`, set the memory to 12 GiB (with
   `allow_reboot`), reboot". The answer has `ok` for each step.
3. It calls `plan_execute`. The window shows **Approve an Assistant's
   Changes** with the three steps; nothing has run.
4. You click Approve. The steps run in order as entries of the Events
   view, and the assistant gets each step's result. Reject instead, and
   it is told that you rejected it.

#### Resources

The same views, as JSON: `rexencenter://servers`;
`rexencenter://server/{server}/{list}` with `{list}` one of `pool`, `hosts`,
`vms`, `srs`, `networks`, `alerts` (listed by `resources/list`); and the
templates `rexencenter://server/{server}/{kind}/{uuid}` (`kind`: pool, host,
vm, sr, network) and `rexencenter://server/{server}/{host|vm}/{uuid}/performance`
(the last hour, a point a minute). `{server}` is the saved address,
percent-encoded.

#### Audit log

Every tool call and resource read appends one JSON line to
`logs/mcp-audit.jsonl`: the time (UTC), the tool, its arguments (any
argument whose name looks like a secret, such as `password`, `token` or
`session`, is replaced by `[redacted]`), the server and object it resolved
to, the outcome (`ok`, `dry_run`, `refused` or `error`), the refusal or error
text or the operation's end, and the duration. A plan adds its proposal
(with every step), a `plan_approval` line for each approval or rejection
(with the plan's content, its hash and who was asked) and a line for each
step it ran.

#### Not supported yet

Over HTTP there is no OAuth, and one token serves every client. The
2026-07-28 revision of the protocol, whose HTTP transport has no sessions,
is not spoken: the client must speak 2025-11-25 or an older one. Operations on
hosts, pools, storage repositories, networks, HA, AD, vApps, scheduled
snapshots and disaster recovery, a VM's vCPUs, GPUs, USB devices and
vTPMs, migration to another pool, and performance alert settings are not
tools. A plan's steps are checked against the present state, so a plan
cannot use an object an earlier step makes (start a VM the plan
creates): that takes two plans.

</details>

## Settings, passwords and logs

<details>
<summary><b>Where settings, saved passwords and logs live</b></summary>

The configuration folder is, in order of preference:

1. `REXENCENTER_CONFIG_DIR`, if set (the former name
   `XENADMIN_CONFIG_DIR` is still honoured when it is not);
2. `settings/` next to the executable when a file named `portable` sits
   beside it (**portable mode**);
3. the per-user folder: `~/Library/Application Support/rexen-center` on
   macOS, `%APPDATA%\rexen-center\config` on Windows,
   `$XDG_CONFIG_HOME/rexen-center` on Linux.

It holds `settings.toml` (preferences, including `theme`, `language` and
`check_for_updates`, and the saved servers),
`known_servers.toml` (the trusted certificate fingerprint of each
`host:port`), `update.toml` (the last update check and a skipped version,
see [Updates](#updates)), `backups.toml` and `backup-state.toml` (the backup
jobs and their last runs) and `logs/` (one file per day, the last 7 kept). Tools > Options
shows where it is.

Passwords are never written to these files: with "Remember password" they go
to the OS keyring under the service `rexen-center`
(`REXENCENTER_KEYRING_SERVICE` overrides the name, e.g. to keep a test
profile apart; the former `XENADMIN_KEYRING_SERVICE` is still honoured when
it is not set), one entry per `user@https://host:port`. Without it the password stays
in memory for the session only. Forgetting a server (right-click a saved
server > Forget Server) deletes its saved password.

**Upgrading from xenadmin-rs.** Before it was named ReXen Center the
console kept its per-user settings in a `xenadmin-rs` folder (for example
`~/Library/Application Support/xenadmin-rs`) and its passwords under the
keyring service `xenadmin-rs`. On the first start, when the `rexen-center`
folder does not exist yet and the `xenadmin-rs` one does, ReXen Center
copies the old folder's files (saved servers, pinned certificates,
preferences, `mcp.toml`; not the old logs) and copies each saved server's
password to the new keyring service, then logs one line saying what it
carried over. Nothing is deleted: the old folder and keyring entries stay
in place. Once the new folder exists this never runs again, so later
changes are not overwritten. A portable `settings/` folder and an explicit
`REXENCENTER_CONFIG_DIR` are used as they are.

Servers can also be saved from a script, without opening the window:

```sh
printf '%s\n' "$PASSWORD" | rexencenter --add-server 192.0.2.10 --user root --password-stdin
rexencenter --forget-server 192.0.2.10
```

Logging goes to stderr and the log folder; the level comes from `RUST_LOG`
(default `warn,xapi=info,xen_core=info,xen_mcp=info,rexencenter=info`). Passwords and session
references are never logged: calls are traced by method name only, and the
client redacts the session reference XAPI puts in `SESSION_INVALID` errors.
A test runs every flow at `trace` level and checks the log for both.
`Ctrl+C` or `SIGTERM` close the app normally, logging out of every server.

</details>

## Build from source

<details>
<summary><b>Toolchain, build and run</b></summary>

You need a stable Rust toolchain (edition 2024, Rust 1.88 or newer) from
[rustup](https://rustup.rs) and a C compiler. On Linux the keyring also
needs pkg-config and the D-Bus headers (Debian/Ubuntu:
`sudo apt install build-essential pkg-config libdbus-1-dev`; Fedora:
`sudo dnf install gcc pkgconf-pkg-config dbus-devel`); eframe loads its
X11, Wayland and OpenGL libraries at run time and needs no headers. On
Windows, use the MSVC toolchain (Visual Studio Build Tools).

```sh
git clone https://github.com/carcamano/rexen-center.git
cd rexen-center
cargo run --release -p xenadmin     # builds and starts the rexencenter program
```

The program is `target/release/rexencenter` (`rexencenter.exe` on
Windows). The name, the subtitle, the program name (`rexencenter`) and the
identifier used for the settings folder, the keyring and the packages
(`rexen-center`) are defined once, in `crates/xen-core/src/branding.rs`;
the packaging scripts read them from there. Inside the source tree the
app's crate (`crates/xenadmin`, package `xenadmin`) and some internal names
keep the console's former development name, xenadmin-rs.

</details>

<details>
<summary><b>Trying it without an XCP-ng host</b></summary>

To try the app without a real host, start the mock server in another terminal
and connect to the address it prints (user `root`, password `mock-password`;
users with one RBAC role each, such as `vm-operator-user` /
`vm-operator-password`, are listed in `crates/xapi-mock/src/ops.rs`):

```sh
cargo run -p xapi-mock --example serve             # HTTPS with a self-signed certificate
cargo run -p xapi-mock --example serve -- http     # plain HTTP
cargo run -p xapi-mock --example serve -- capture  # a sanitized real XCP-ng 8.3 host
```

To check a real host read-only from the command line:

```sh
XAPI_HOST=192.0.2.10 XAPI_USER=root XAPI_PASSWORD=... cargo run -p xapi --example list_objects
```

</details>

<details>
<summary><b>Release packages</b></summary>

Each platform has a script under `packaging/` that builds a release binary
(`cargo build --release --locked`) and packs it with the icon
(`packaging/icons/`: SVG sources, rendered sizes and `render.sh`, see its
README; the Windows `.ico` is embedded in the executable). The macOS app is ad-hoc
signed (`codesign --sign -`), and the build fails unless `codesign --verify --deep
--strict` accepts it, as built and inside the disk image; no package is signed with a
Developer ID or a Windows certificate, or notarized. The output folder defaults to
`target/dist`.

| Platform | Command | Result |
|---|---|---|
| macOS | `packaging/macos/build.sh [out-dir]` | `ReXen Center.app` and `rexen-center-<version>-macos-<arch>.dmg` (Xcode command line tools only: `iconutil`, `hdiutil`, `plutil`, `codesign`; `TARGET=x86_64-apple-darwin` builds for Intel) |
| Linux | `packaging/linux/build.sh [out-dir]` | `rexen-center-<version>-linux-<arch>.tar.gz`, plus a `.deb` with [cargo-deb](https://crates.io/crates/cargo-deb), an `.rpm` with [cargo-generate-rpm](https://crates.io/crates/cargo-generate-rpm) and an AppImage with `appimagetool`, each when installed (the `.deb` and `.rpm` are described in `crates/xenadmin/Cargo.toml`) |
| Windows | `powershell -ExecutionPolicy Bypass -File packaging\windows\build.ps1 [-Out <dir>]` | `rexen-center-<version>-windows-<arch>.zip` (`rexencenter.exe`, `LICENSE`, `README.md`), plus an `.msi` installer (`packaging/windows/rexen-center.wxs`) when the [WiX Toolset](https://wixtoolset.org) 5 is installed (`dotnet tool install --global wix --version 5.0.2`) |

The release workflow (`.github/workflows/release.yml`) runs these scripts
on GitHub-hosted runners: both macOS architectures, Windows x64 and Linux
x86_64 on Ubuntu 22.04 (so the Linux binary needs glibc 2.35 or newer).
Pushing a tag `v<version>` that matches the workspace version in
`Cargo.toml` publishes the packages and their `SHA256SUMS` as a GitHub
Release; a push to the `release-prep` branch or a manual run only keeps
them as the run's artifacts.

The updater installs only a release whose `SHA256SUMS` is signed with the
release key (`SHA256SUMS.minisig`). With the repository secret
`RELEASE_SIGNING_KEY` the workflow signs it; without it the tag makes a
**draft** release, which the owner signs offline and then publishes:

```sh
gh release download v<version> --repo carcamano/rexen-center -D release-v<version>
packaging/sign-release.sh --key <path to the secret key> release-v<version>
cargo run -p xen-update --example verify-release -- release-v<version>   # the app's own check
gh release upload v<version> release-v<version>/SHA256SUMS.minisig --repo carcamano/rexen-center
gh release edit v<version> --draft=false --repo carcamano/rexen-center
```

`packaging/sign-release.sh` checks that `SHA256SUMS` lists every file of the
release and matches it before signing (minisign's legacy mode, `-l`, the one
the app accepts), then checks the signature against the app's public keys in
`packaging/release-signing/`. That folder's README describes the key, its
backup and its rotation. `.github/workflows/ci.yml` checks formatting,
clippy and the tests on Linux for every pull request and push to `main`.

Windows release builds have no console window, so the command-line modes
(`--add-server`, `--forget-server`) report through their exit code only
(`--mcp` still works through the pipes its client gives it).

</details>

## Development and tests

<details>
<summary><b>Tests, real-host checks and screenshots</b></summary>

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

After adding or changing a UI string, rewrite the exported English
catalogue with `XENADMIN_BLESS=1 cargo test -p xenadmin english_catalogue`
(the test fails while `locales/en.toml` is out of date). Native file
dialogs never open under test: tests queue the path the dialog returns.

The tests need no XCP-ng host and never touch the owner's settings or
saved passwords: they use an in-memory store, and the tests that start the
program itself (`crates/xenadmin/tests/`) give it a scratch configuration
folder (or a scratch `HOME`) and keyring service names nobody uses. `crates/xapi-mock` is a JSON-RPC server loaded
with fixtures from `tests/fixtures/`: `records.json`, a small hand-written lab
pool (two hosts, one in maintenance mode, VMs in several power states,
templates, a snapshot, local, NFS and ISO storage with a broken SR, the
storage types' SM plugins, networks with a VLAN, NICs and metrics), and `xcp-ng-8.3-capture.json`, a sanitized read-only capture of a real
XCP-ng 8.3 host covering every class it delivers. The tests use it to check,
end to end:

- login (including bad passwords and certificate pinning);
- that every real record decodes into the generated types and re-encodes
  without losing a field;
- the generated calls (`get_all_records`, `get_record`, `get_by_uuid`, field
  getters, `event.inject`, optional parameters) for any class;
- every VM and host operation of the console (power state, placement and
  `allowed_operations` changes, host disable/evacuate/reboot/shutdown/power
  on, toolstack restart), injected failures, and RBAC users whose calls are
  checked against their role;
- `event.from` long-polling and the live updates it drives, for any class;
- the cache's full reload on `EVENTS_LOST` and its re-login on
  `SESSION_INVALID`, and classes an older server does not know;
- reconnection after the server stops and restarts on the same port (every
  session forgotten, like a toolstack restart), "Retry Now", and the
  heartbeat noticing a server that stops answering;
- the `HOST_IS_SLAVE` redirect to the coordinator (and redirect loops),
  duplicate servers and pools being refused, several pools at once;
- the "certificate changed" question after the server comes back with a
  renewed certificate, and refusing it;
- settings, pinned certificates and passwords surviving an app restart and
  restoring the connection with no password and no question; a password not
  remembered never reaching the keyring; the password being read from the
  keyring at each reconnection;
- VM and host operations as tasks with progress, cancel and `task.destroy`
  (forced operations cancelling what still runs on the VM, hosts enabled
  again after a failed reboot or evacuation), and other clients' tasks
  followed and cancelled;
- RBAC: the session's rights, the roles that could run an operation, a
  server-side `RBAC_PERMISSION_DENIED`, and role elevation (wrong password,
  a user without the role, a user with it);
- logs at `trace` level free of passwords and session references;
- the tree (homes, storage, templates, snapshots, view options, filter) and
  every tab's data against the hand-written pool and the real-host capture;
- the egui window itself, run headlessly with `egui_kittest`: connect dialog,
  certificate prompt, tree, View options and filter, the detail tabs and
  their live updates, Events panel (progress, cancel, other clients' tasks),
  context menus offering only what can run, confirmations, the Migrate and
  Start on Server submenus, the maintenance mode dialog, host operations,
  the role elevation dialog and friendly error messages,
  the reconnection shown after a server restart, servers restored on start,
  and Options;
- the console: the RFB handshake (3.3 and 3.8), every decoder (Raw,
  CopyRect, RRE, CoRRE, Hextile, ZRLE over one zlib stream, the Cursor,
  DesktopSize and QEMU Extended Key pseudo-encodings), key events as
  scancodes and as keysyms, Ctrl+Alt+Del, pointer, clipboard, bell, desktop
  resize and a dropped session, against a fake guest console
  (`xen_vnc::testing::MockConsole`, served by the mock XAPI behind
  `CONNECT /console` with the session cookie checked); the scancode of every
  key position the US and ABNT2 layouts use, checked against the Linux
  keymaps of those layouts; the pacing of update requests against the fake
  console pacing itself as QEMU does, over a link with latency on tokio's
  paused clock (the rate with 0 to 50 ms each way, an idle, a hidden and a
  text console sending nothing by themselves, the full request after a
  resize, and that only message types QEMU knows are ever sent); the
  session's statistics; the backend console reconnecting after a reboot
  and a toolstack restart, waiting while the VM is halted, and the dom0
  console in keysym mode; and in the window: the Console tab, keys (US and
  ABNT2 positions, Tab and arrows kept from egui), the mouse landing on the
  guest pixel under it while scaled, Ctrl+Alt+Del, paste, undock, full
  screen, reconnection after a reboot, the switch to the Console tab on
  Start, and the server console sending nothing;
- performance data: `rrd_updates` and whole RRDs in JSON and XML, read
  from sanitized answers of a real XCP-ng 8.3 host
  (`tests/fixtures/rrd/`) and served by the mock (made-up values that
  move with the clock); the archives, the finer rows averaged in, a VM
  that stops (its graphs kept) and starts again, a server without JSON,
  data sources listed without units, the requests stopping when the tab
  closes, and the session reference never reaching the log;
- alerts from messages (perfmon alarms, failed logins, friendly titles),
  dismissing them (one already gone is fine), the RBAC check, and the
  performance alert settings (units, other variables kept, the key
  removed when nothing is on, the perfmon refresh); in the window: the
  Performance tab's graphs, zoom and feeds, the Alerts view with its
  questions, and the settings window;
- VM creation, templates, snapshots and disks against the mock, which
  implements `VM.clone` / `copy` / `provision` / `snapshot` /
  `checkpoint` / `revert` / `destroy`, the `VDI`, `VBD`, `VIF` and `VTPM`
  calls, field setters and map calls, and refuses empty enum values in
  records as XAPI does: a new VM from a built-in template (ISO, disks,
  networks, UEFI Secure Boot, vTPM, start) and the exact call order, a
  network boot, the rollback of a half-made VM, new VMs from a snapshot
  and from a custom template copied to an SR, copy and fast clone,
  templates, deletion with chosen disks and snapshots, snapshots with and
  without memory, revert (restarting or resuming the VM), deleting
  snapshots with their disks, every disk operation (new, attach, detach,
  resize, move halted and live, delete, a full SR), DVD drives, ISOs and
  the tools ISO, and RBAC; in the window: the New VM wizard end to end,
  the Snapshots tab and its dialogs, Copy / Convert / Delete from the
  menus, the Storage tab's disk buttons and DVD drives, Install Tools,
  and role elevation;
- storage repositories against the mock's simulated storage (NFS, SMB
  and iSCSI targets with SRs on them, CHAP, local devices, ISO shares):
  the probes and the iSCSI IQN and LUN scans (and the answers the client
  cannot use), creating every SR type (passwords as secrets, the first
  shared SR as default), introducing SRs the scan found, reattaching a
  detached SR, the rollbacks of a create whose PBD does not plug and of a
  failed reattach, repair (plugging and re-creating PBDs), detach,
  forget, destroy, set as default, rescan, trim (supported, unsupported,
  detached), properties and RBAC; in the window: the wizard for every
  type with its scans, LUN choice, warnings and errors, the Storage menu
  and context menu with their confirmations, the Repair and Properties
  dialogs, Rescan, and role elevation;
- networking against the mock's networks, VLANs, bonds, tunnels and PIF
  configuration (`xapi_mock::networking`, with
  `networking::bond_lab_records` adding NICs for bonds): every network
  type, the rollbacks of a half-made VLAN network, cross-server network
  and bond, bonds over management and secondary interfaces, removing
  networks and bonds, the network properties (NIC and VLAN changes, MTU
  replug, bond mode), NIC rescans, IP configuration of one host and of a
  pool (secondary interfaces, the management interface's address and its
  move) with failures, a VM's interfaces on halted, running and
  driverless VMs, and RBAC; in the window: a VM's Networking tab, the
  wizard for every type with its checks, the network Properties and
  Remove Network, the NICs tab (Create Bond, Delete Bond, Rescan), the
  Configure IP Addresses dialog, and role elevation;
- pools against two mock servers in one process (`MockServer::start_lab`
  with `xapi_mock::lab_records`, standalone XCP-ng 8.3 servers that can
  join each other's pool, `xapi_mock::pool`): New Pool, Remove Server and
  the server connected again, Add Server, the coordinator handing over the
  pool; failed joins (refused by the joining server, by the coordinator,
  shared storage) that change nothing, a failed New Pool undone; the join
  rules; every Properties page saved (and failures: a power-on secret
  destroyed again, PBDs replugged after a multipath failure); Control
  Domain Memory, Change Server Password, Rotate Pool Secret, certificate
  verification, Install / Reset Certificate, Back Up / Restore; RBAC; in
  the window: the Pool menu, the New Pool dialog, Remove and Add Server,
  the new coordinator choice, every Properties page with its checks, and
  the server dialogs;
- high availability and Active Directory against the mock
  (`xapi_mock::ha`, `xapi_mock::ad`: a planner, statefiles, agility, a
  simulated domain `lab.example` with users and groups, domain logins with
  their roles): HA turned on and off on the fixture's 2-host pool, its
  settings changed, the plan refusing a VM start and a server leaving and
  the lowered or raised tolerance, failures (SR not shared, the HA daemon,
  a missing statefile disk, a non-agile VM, a tolerance above the plan);
  joining and leaving the domain (wrong account, unknown domain), users
  and groups added, roles changed, sessions logged out and access removed,
  a domain user with the VM Operator role offered role elevation, and Add
  Server joining the domain first; in the window: the wizard, the HA tab,
  the settings dialog and Disable HA, the questions of other operations,
  the Users tab and its dialogs, and role elevation for a domain VM
  Operator;
- XVA export and import against the mock (`xapi_mock::xva`: streamed
  `GET /export` and `PUT /import` that answers before reading the body as
  XAPI does, task progress, the VM's and disks' objects made from
  `ova.xml`, every block's checksum checked): a VM and a template exported
  and imported back with a 4 KiB buffer (the disk's content checked, the
  name, home server and interfaces as the wizard asked, start after
  import); cancelled transfers, a server error, a disk in use, a full disk,
  a file that ends early, a dropped link and a wrong block checksum, each
  leaving no file and no VM (also when the server does not clean up); the
  upload read no more than one buffer at a time; in the window: the Export
  wizard and its checks, Export to File of a template, the Import wizard
  from an `.xva.gz`, and a transfer cancelled from the wizard;
- OVF/OVA and disk images against the mock (`xapi_mock::raw_vdi` and
  `xapi_mock::vhd`: `GET /export_raw_vdi` as a dynamic VHD or raw bytes,
  `PUT /import_raw_vdi` read as it arrives, each disk's content kept and
  hashed; `VM.create`): a VM exported as an OVA and as a compressed OVF
  folder with a 4 KiB buffer and imported back (the disk's content, the
  memory, vCPUs, boot settings, the interface and its MAC checked); a raw
  image and a fixed VHD imported as VMs, the raw image's VM exported again
  with the image's bytes; cancelled transfers, server errors, a dropped
  link, a full disk and a file that ends early leaving no file, VM or
  disk; a corrupt manifest, a changed disk, an unlisted file and a bad
  signature found before anything is made; a signed package accepted; a
  VMDK, a VHDX and a qcow2 imported with the source's content, and a package
  as vSphere writes them; in the window: the Export wizard's OVF pages, the Import
  wizard on that OVA and on a disk image, and the formats it refuses;
- the disk formats (`crates/xen-core/src/disk`), against small images made
  with `qemu-img` and by a script (`tests/fixtures/disks/README.md`), each
  with the SHA-256 of its content; random allocation patterns written and
  read back; damaged and truncated files, which must fail with a message;
- Import from VMware (`crates/vmware-import/tests`,
  `crates/xen-core/tests/vmware.rs` and `crates/xenadmin/src/app/tests/vmware.rs`
  in the window) from a mock vSphere server (`vmware_import::mock`, feature
  `testing`) into the mock pool: the certificate, a wrong password, the VMs
  that cannot be imported, two VMs with their disks' content, a failure and
  the question after it, cancelling, a VM started meanwhile, a link that
  breaks, and that every session is logged out and no call changes anything;
- migrations and vApps against two mock pools (`xapi_mock::migrate`:
  `host.migrate_receive`, `VM.assert_can_migrate` and `VM.migrate_send`
  between mock servers in one process; `xapi_mock::appliance`: vApps that
  start their VMs by order with their delays): a running VM migrated to
  another pool with a disk per SR and its interface on another network,
  a halted VM copied there, each refused check (current server, older
  server, the server's errors, a role that may not, too little memory),
  a migration failing in the middle and one cancelled leaving everything
  as it was, Move VM and storage motion within a pool; vApps made, started
  in order, shut down in reverse order, edited, assigned and deleted; in
  the window: Move VM through the wizard to another pool, a refused
  destination with the server's reason, Copy VM within the pool and to
  another pool, and Manage vApps with the New vApp wizard and Properties;
- scheduled snapshots and disaster recovery against the mock
  (`xapi_mock::vmss`: policies, a clock that runs the enabled ones on
  schedule with their retention and history messages; `xapi_mock::dr`:
  metadata replicated to a shared SR that two mock pools see, `DR_task`,
  metadata sessions and `VM.recover` / `VM_appliance.recover`): a
  schedule made, run three times keeping two snapshots, failing for a VM,
  run now, disabled (no more runs), edited, assigned and deleted; DR
  configured on one pool, a test failover on the other listing the
  recoverable VMs and vApps, each failing pre-check and its fix (HA on, a
  VM running in the source pool, a newer VM here, local storage, a missing
  shared SR attached with a `DR_task`), a recovery failing in the middle
  and one cancelled leaving nothing, a failover and a failback; in the
  window: the New Snapshot Schedule wizard, the schedule's history,
  Disable, Properties and Delete, Configure, and the Disaster Recovery
  wizard's test failover through an iSCSI scan to its report, and a
  cancelled wizard cleaning up;
- folders, tags, custom fields and searches against the mock
  (`xapi_mock::org`: `add_tags` / `remove_tags`, the pool's
  `add_to_gui_config` / `remove_from_gui_config`): the exact keys,
  values and calls XenCenter makes (an emptied folder kept in
  `EMPTY_FOLDERS`, New Folder, Rename, Delete, tags added and removed one
  by one, custom field definitions as XML and values with dates in UTC),
  saved searches on the pool, every view and the built-in searches over
  the live cache, the `.xensearch` format, and the Search tab's figures;
  in the window: every navigation view, the Search tab's filters,
  grouping, sorting, Save, Export and Import, the Properties dialogs and
  tree menus, and drag and drop into a folder, onto a tag and onto a
  server;
- GPUs, USB, vTPMs, memory and the external consoles against the mock
  with its device fixture (`xapi_mock::devices`, `tests/fixtures/devices.json`:
  three GRID K2 GPUs with four vGPU types and a running vGPU, an
  integrated GPU, four USB devices): the GPU tab's rows, bars and types,
  the allowed types, placement policy and integrated GPU calls, a VM's
  vGPUs added and removed, USB pass-through and devices attached and
  detached, vTPMs added and removed, memory changed live, on a halted VM
  and around a reboot, Remote Desktop turned on and its address probed,
  and every refusal; in the window: both tabs, the Properties pages and
  dialogs, the vTPM manager, the memory dialog and wizard, and the SSH
  and Remote Desktop command lines (recorded, never started; a unit test
  starts a harmless local program through the launcher);
- the MCP server (`crates/xen-mcp/tests`, a scripted client over the same
  line protocol as stdio): the handshake and version negotiation, the tool
  and resource lists, every read tool and resource checked against the
  fixture, pinned certificates only, every write tool refused when writes
  are disabled, without `confirm: true`, outside the allow-list (by name,
  UUID, a shared name, a server without a list), when not offered, for a
  read-only user and for an HA-protected VM, each time with no call reaching
  the server; an allowed VM started, rebooted, suspended, resumed, shut
  down and snapshotted (taken, reverted, deleted); the audit log's line for
  every call; and no password or session reference in any response, the
  audit log or the trace log. For the groups: a tool listed only with its
  group and the destructive ones only with their switch; every new tool
  refused without confirmation, for a VM no list names, for an SR, network
  or host that is not an allowed target, when the window would not offer
  it and for a read-only user, with no call reaching the server; every
  new tool run against the mock with the server's state checked
  afterwards; `dry_run` making no call; tags that allow a VM and cannot be
  handed out. For plans: verdicts, the order of execution, a refused
  step, a VM changed behind the plan, the stop at the first failure,
  expiry; approval by `confirm`, by the client (accepted, declined, a
  client that cannot ask) and by the window (approved, rejected, no
  window, a request rewritten on the way), and the audit lines of each.
  Over HTTP (`http.rs`, the same scripted client through `POST`s): a read,
  a refused and an allowed write; each status (`400` to `503`); sessions
  that are limited and do not see each other's plans; the approval asked on
  the stream of the call, declined, accepted, answered by another session
  and by nobody; a slow result, and one whose connection was lost; a
  replaced token; TLS, and the addresses refused without it; and no token
  or session id in a log, the audit log or a response (`http_secrets.rs`).
  `app/tests/mcp_approval.rs` runs the real MCP server and the window
  together: a plan approved and a call rejected in the dialog, and a
  changed request that cannot be approved. `crates/xenadmin/tests/mcp_stdio.rs` runs
  `rexencenter --mcp` itself over real stdin and stdout and checks that the
  configuration folder is only read, and `mcp_http.rs` that `--http` does not
  start on an address that is not allowed or without a keyring;
- the move from the former name (`crates/xen-core/src/migration.rs`, and
  `crates/xenadmin/tests/migration.rs` end to end with the real program):
  only the old folder (copied with its saved passwords, logs left out, the
  old folder and keyring entries untouched), both folders, only the new one
  and none; a second start that neither migrates again nor overwrites newer
  settings; a locked keyring; and the product's name and subtitle in the
  window title, the About box, the home page, `--help` and the MCP server's
  `serverInfo`;
- the backups (`crates/xen-core/src/backup_tests.rs`,
  `crates/xen-core/tests/backup.rs`, `crates/xen-core/tests/backup_headless.rs`,
  `crates/xenadmin/src/app/tests/backup.rs` in the window and
  `crates/xenadmin/tests/backup_cli.rs`, which runs the program itself): full
  and incremental runs, retention, damaged files, a full disk, cancelling,
  restore and restore tests, against the mock's disks with changed blocks;
- the updates (`crates/xen-update`, and `crates/xenadmin/src/app/tests/updates.rs`
  in the window), against a fake release server on the local machine, never
  the real one: version order (never a downgrade or a pre-release), the
  install method of each platform's layout from a fake probe (so the macOS,
  Windows and Linux rules all run everywhere), the package for each method and
  architecture, `SHA256SUMS` parsing and the refusal of a mismatch, a missing
  file or a missing entry, the release signature (files written by the real
  `minisign` accepted in its legacy mode, its pre-hashed mode refused with what
  to do; a missing signature, another key, a changed checksum file, signature
  or trusted comment refused; a list of trusted keys for rotation; the tests'
  key never trusted by a real build), the daily throttle and the skipped version, a
  check that sends no identifying header, the download's progress and cancel,
  the unpacking of zips and tarballs (paths outside the package and links
  refused), the in-place swap that keeps the `portable` marker and `settings/`
  and rolls back, a new version that reports its start, one that exits and
  one that hangs (both rolled back and the old one started again), the
  macOS bundle out of a real `hdiutil` disk image (on macOS), and in the
  window the button, the release notes, Later, Skip This Version, Check for
  Updates…, the Options setting, Restart Now closing the window as Quit
  does, and an unsigned or badly signed release offering only its page with
  the reason;
- the server updates (`crates/xen-core/src/host_updates.rs`,
  `crates/xen-core/tests/host_updates.rs` and
  `crates/xenadmin/src/app/tests/host_updates.rs` in the window), against the
  mock's `updater.py` plugin (pending packages per server, a busy plugin, a
  failing `yum`) and its restarts (new clocks, a coordinator whose restart
  forgets every session, a server that stays down): the plugin's answer
  read and a busy plugin asked again; a role that is not asked; "restart
  required"; an install without restarts; a rolling update of three
  servers with every install before any restart, the coordinator first,
  each server restarted once, no VM stopped and each back on its server,
  the connection surviving the coordinator's restart; HA turned off and
  put back with its tolerance; a VM that cannot move stopping the run with
  the server enabled again, then shut down and started as the wizard
  chose; a failed install before any restart; Cancel between steps
  without cancelling the task under way; a server that does not come back
  in time, then Resume from another console doing only what is left; a
  record of a newer format refused, Discard removing it; the check after
  connecting and its preference; and in the window the Updates view, the
  General tab's row, the wizard through a rolling update, a precheck that
  blocks until answered, and an interrupted run offered again and
  discarded;
- that the committed generated code matches the pinned datamodel.

A read-only check of the real window code against a real host (it types the
credentials into the connect dialog, trusts only the expected certificate,
waits for the tree and clicks nothing else):

```sh
XENADMIN_REAL_HOST=192.0.2.10 XENADMIN_REAL_USER=root XENADMIN_REAL_PASSWORD=... \
XENADMIN_REAL_FINGERPRINT=AA:BB:... cargo test -p xenadmin real_host -- --ignored --nocapture
```

The tests below that act on a VM act on **one named VM only**: its exact name
label comes from `XENADMIN_REAL_NAMED_VM` (default `rexen-test-vm`), and each
refuses to act unless exactly one VM has that name and it is halted. The
mock rehearsals rename a mock guest to the same name. With the variables
above plus `XENADMIN_REAL_LOG=<file>` (outside the repository),
`real_host_named_vm_lifecycle` runs every VM operation on it through the
window and leaves it halted, and `real_host_named_vm_friendly_error` sends
it one call the server refuses (Unpause while halted) to check the
friendly error message:

```sh
XENADMIN_REAL_NAMED_VM="my test VM" XENADMIN_REAL_LOG=/path/outside/repo.txt \
  cargo test -p xenadmin real_host_named_vm -- --ignored --nocapture
```

With the same variables, `real_host_tabs_read_only` also draws every tab of
the pool, its coordinator, one VM (`XENADMIN_REAL_VM=<uuid>`, else the first
running guest) and one SR (`XENADMIN_REAL_SR=<uuid>`, else the default SR),
and writes what they show to `XENADMIN_REAL_DUMP` (a JSON file) for
comparison with `xe vm-param-list` and friends. It only reads.

The console on a real host, through the real window (same variables, plus
`XENADMIN_REAL_LOG=<file>` and `XENADMIN_REAL_SHOTS=<folder>` for the log and
framebuffer snapshots, both outside the repository):

- `real_console_dom0` opens the server's console view-only (it sends no key,
  mouse, Ctrl+Alt+Del or clipboard input, and checks so);
- `real_console_named_vm` acts on the VM named exactly by
  `XENADMIN_REAL_NAMED_VM` only (refused unless exactly one VM has that name and it is halted): it
  starts it from the toolbar, checks the switch to the Console tab, watches
  the boot, types a test text at the login prompt without Enter and erases
  it, moves the mouse, reboots it (the console must reconnect) and shuts it
  down, leaving it halted.

```sh
cargo test -p xenadmin real_console_dom0 -- --ignored --nocapture
```

`real_performance_host` (same variables plus `XENADMIN_REAL_LOG`) only
reads: it follows the server's Performance tab for a minute.

The performance graphs, alerts and alert settings on a real host
(`real_performance_named_vm`, same variables plus `XENADMIN_REAL_LOG`): it
reads the server's graphs, then acts on the VM named exactly by
`XENADMIN_REAL_NAMED_VM` only (refused unless exactly one VM has that name and it is
halted): starts it and watches its graphs move during the boot, creates a
test message on it and dismisses that one alert alone from the Alerts
view (checking every other message is still there), turns its CPU alert
on and off again (the `perfmon` key ends as found; the perfmon refresh is
not called), and shuts it down.

VM creation, snapshots and disks on a real host
(`app/tests/provisioning_real.rs`, same variables plus `XENADMIN_REAL_LOG`
and `XENADMIN_REAL_SHOTS`):

- `real_f7_named_vm` acts on the VM named exactly by `XENADMIN_REAL_NAMED_VM`
  only (refused unless exactly one VM has that name and it is halted): it
  takes a snapshot, loads an ISO into its DVD drive and ejects it,
  reverts to the snapshot it took and deletes it, leaving the VM halted
  with no new snapshot or disk;
- `real_f7_test_vm_create` makes one disposable test VM
  (`xenadmin-rs-test-f7`, refused if one exists) with the New VM wizard,
  its disk on the SR named "Local storage"; `real_f7_console_driver`
  types into that VM's console from command files
  (`XENADMIN_REAL_DRIVER`); `real_f7_test_vm_operations` runs the disk,
  DVD, tools, snapshot, copy and template operations on it and then
  deletes everything named after it.

Storage repositories on a real host, read only
(`app/tests/storage_real.rs`, same variables plus `XENADMIN_REAL_LOG`):
`real_f8_srs_read_only` draws every SR's General and Storage tabs, its
Storage menu (only to read what it offers) and its Properties dialog
(cancelled), checks them against the cache, opens the New SR wizard's
type page and cancels; it never presses an operation's button, and the
history must hold the connection only at the end.

Networking on a real host (`app/tests/network_real.rs`, same variables
plus `XENADMIN_REAL_LOG`): `real_f9_networking` checks the pool's and the
host's Networking tabs and the NICs tab against the cache, opens each
network's Properties, the Configure IP Addresses dialog, the Create Bond
dialog and the New Network wizard and cancels them (no network, VLAN,
bond, tunnel or PIF is ever changed); then, on the halted VM named
exactly by `XENADMIN_REAL_NAMED_VM` only, it adds an interface on the network
of its first interface, changes its QoS limit and removes it, and checks
the VM ends with exactly the interfaces it had. `f9_real_run_on_the_mock`
rehearses the same run on the capture.

Pools and server settings on a real host, strictly read only
(`app/tests/pool_real.rs`, same variables plus `XENADMIN_REAL_LOG`):
`real_f10a_properties_read_only` opens the pool and server Properties
dialogs (every page; NRPE, the cluster network and power-on passwords are
read as the dialogs do), compares their values with the cache and
cancels; opens and cancels New Pool, Change Server Password, Control
Domain Memory, Install Certificate, Back Up and Restore. No operation
runs. `f10a_real_run_on_the_mock` rehearses it on the capture and checks
every call made is a read.

High availability and users on a real host, strictly read only
(`app/tests/ha_real.rs`, same variables plus `XENADMIN_REAL_LOG`):
`real_f10b_ha_and_users_read_only` checks the pool's HA tab and Pool menu
against the cache, opens the Configure HA wizard as far as its priorities
page (the heartbeat SR, agility and planner checks change nothing) and
cancels it, checks the Users tab and opens and cancels the Join (or Leave)
Domain prompt. No operation runs. `f10b_real_run_on_the_mock` rehearses it
on the capture and checks every call made is a read or one of those checks.

XVA on a real host (`app/tests/xva_real.rs`, same variables plus
`XENADMIN_REAL_LOG` and `XENADMIN_REAL_XVA_DIR`, a folder outside the
repository): `real_f11a_xva_round_trip` makes one disposable VM
(`xenadmin-rs-test-f11a`, a 100 MiB disk on "Local storage", never
started, refused if one exists), exports it with the Export wizard into
that folder, deletes it, imports it back with the Import wizard, checks
it and deletes it. Nothing else is acted on. `f11a_real_run_on_the_mock`
rehearses it on the lab pool and checks no other object changes and only
the calls it needs are made.

OVF/OVA and disk images on a real host (`app/tests/ovf_real.rs`, same
variables plus `XENADMIN_REAL_LOG` and `XENADMIN_REAL_OVF_DIR`):
`real_f11b_ova_and_image` makes one disposable VM at a time, all named
`xenadmin-rs-test-f11b*` with their disks on "Local storage" and never
started: the test VM (100 MiB disk) exported as an OVA with the wizard,
deleted, imported back, checked and deleted; then a 16 MiB raw image
imported as a VM, checked, exported as an OVA (its disk's content checked
against the image), deleted, imported back, checked and deleted.
`f11b_real_run_on_the_mock` rehearses it and checks no other object
changes and only the calls it needs are made.

vApps on a real host (`app/tests/migrate_real.rs`, same variables plus
`XENADMIN_REAL_LOG`): `real_f12a_vapp_and_copy_wizard` makes the
disposable VM `xenadmin-rs-test-f12a` (64 MiB disk on "Local storage",
never started), opens Copy VM... on it and cancels on the Name and
Storage page (nothing is asked of the server), makes the vApp
`xenadmin-rs-test-f12a-vapp` with that VM only, edits its start order,
delay and description, and deletes the vApp and the VM. It never calls a
migration or feasibility call, nor starts or shuts down a vApp;
`f12a_real_run_on_the_mock` rehearses it and checks exactly that.

Scheduled snapshots on a real host (`app/tests/vmss_dr_real.rs`, same
variables): `real_f12b_snapshot_schedule_and_dr_read_only` makes the
disposable VM `xenadmin-rs-test-f12b` (64 MiB disk on "Local storage",
never started), makes the schedule `xenadmin-rs-test-f12b-schedule`
without VMs (so disabled), assigns the VM to it, edits it and deletes it,
then the VM. The schedule is never enabled or run. Disaster recovery is
only looked at: Configure and the wizard (up to its Storage page) are
opened and cancelled; no replication, `DR_task`, recovery or SR change is
made. `f12b_real_run_on_the_mock` rehearses it and checks exactly that.

Search, views, folders and tags on a real host (`app/tests/org_real.rs`,
same variables): `real_f13_views_search_and_test_vm_folder_tags` builds
every view and runs every built-in search and the Search tab read only,
then makes the disposable VM `xenadmin-rs-test-f13`, gives it the folder
`/xenadmin-rs-test-f13` and the tag `xenadmin-rs-test-f13` through its
Properties dialog (checked to write only the VM), clears the tag there
and the folder with the VM's own call (the product's Remove from folder
would also list the emptied folder on the pool), then deletes the VM. The
pool record must not change. `f13_real_run_on_the_mock` rehearses it.

GPUs, USB, memory and vTPM on a real host (`app/tests/devices_real.rs`,
same variables): `real_f14a_devices_memory_vtpm_and_consoles` reads the GPU
tab, the USB tab, the integrated GPU and the Memory tab's figures, opens
and cancels the server Properties' GPU page, then makes the disposable VM
`xenadmin-rs-test-f14a` (UEFI), changes its memory limits through the
Memory tab's Edit..., adds and removes a vTPM, shows the external console
command lines as dry runs, and deletes the VM. No GPU, USB, server or pool
record may change. `f14a_real_run_on_the_mock` rehearses it and checks
that no other call is made.

A view-only snapshot of a console from the command line (no input is ever
sent): `XAPI_HOST=… XAPI_USER=root XAPI_PASSWORD=… XAPI_FINGERPRINT=AA:BB:…
CONSOLE_HOST=1 CONSOLE_OUT=/tmp/dom0.ppm cargo run -p xen-core --example
console_snapshot` (or `CONSOLE_VM=<exact name>` for a VM).

A round trip through the real OS keyring, under a test service name, with
the entry removed again: `cargo test -p xen-core os_keyring -- --ignored`.

To watch a reconnection by hand, run the mock on a fixed port, connect, stop
it with Ctrl+C and start it again:

```sh
cargo run -p xapi-mock --example serve -- --port 47123
```

The screenshots in this README (`docs/screenshots/`) are drawn by the real
window code against the mock server's hand-written pool (made-up names and
documentation addresses only), rendered through wgpu by an ignored test
behind the `readme-screenshots` feature (off by default, so the usual
builds do not compile wgpu):

```sh
REXEN_SCREENSHOTS_DIR=/some/folder cargo test --release -p xenadmin \
  --features readme-screenshots readme_screenshots -- --ignored --nocapture
```

It writes the main window (light and dark), a host's Performance tab, a
VM console, the New VM wizard and the About window as PNGs; the copies in
`docs/screenshots/` are quantised to 256 colours and the About window is
cropped to the dialog.

</details>

<details>
<summary><b>Generated XenAPI bindings</b></summary>

`crates/xapi/src/generated/` is generated; do not edit it. To regenerate it
after changing the generator or the pinned datamodel:

```sh
cargo run -p xapi-codegen              # rewrite the generated files
cargo run -p xapi-codegen -- --check   # only check they are up to date
```

The datamodel is `crates/xapi-codegen/data/xenapi.json`, produced by xen-api's
`gen_json` at tag v25.27.0 (the XAPI of XCP-ng 8.3) and pinned by sha256. The
same directory explains how to rebuild it with opam.

</details>

<details>
<summary><b>Repository layout</b></summary>

| Crate | Role |
|---|---|
| `crates/xapi` | XAPI client. Its hand-written core covers the transport, session, `event.from`, errors, dates, lenient decoding, TLS certificate pinning and the streamed file transfers of the HTTP handlers (`http`: downloads read piece by piece; uploads written by hand on their own connection, read from the file one buffer at a time while the server's answer is read, the connection closed at once on any failure or cancel). `src/generated/` holds every API class, record, enum and call, generated from the pinned datamodel. |
| `crates/xapi-codegen` | The generator for `crates/xapi/src/generated/`, and the pinned datamodel in `data/`. |
| `crates/xen-core` | UI-independent backend: the connection manager and per-connection actors (login, TOFU, redirect, heartbeat, reconnection), the live object cache (one map per class), its tree and the facts derived from it (VM home, SR state, host memory, NIC and network names), the VM and host operations (when each is offered, how each runs as XAPI tasks), VM creation, templates, snapshots and disks (`provisioning`, `provision_run`), storage (`storage`, `storage_run`), networking (`network`, `network_run`), pools and pool and server settings (`pool`, `properties`, `pool_run`), high availability and Active Directory (`ha`, `ad`, `ha_run`), XVA files and the import and export wizards' rules (`xva`: the streaming verifier, XXH64, `ova.xml`, `.gz`) and the transfers (`xva_run`), OVF/OVA packages and disk images (`ovf`: the descriptor read with roxmltree and written with quick-xml; `ovf_package`: folders and OVAs, manifests and signatures; `ova`: tar; `disk_image`: VHD, raw, ISO and the formats refused; `ovf_rules`: the wizards' rules) and their transfers (`ovf_run`), the Migrate / Move / Copy wizard's rules and runs (`migrate`, `migrate_run`), vApps (`vapp`, `vapp_run`), scheduled snapshots (`vmss`, `vmss_run`), backups (`backup`: the jobs, schedules, chains and retention; `backup_files`: hashing, checking and locking; `backup_run`; `backup_headless`: `--backup`) and disaster recovery (`dr`, `dr_run`), folders, tags and custom fields (`org`, `org_run`), GPUs, USB, vTPMs and memory settings (`devices`, `memory`, `devices_run`), the external SSH and Remote Desktop consoles (`consoles`) and searches (`search`: the model and the `.xensearch` XML; `search_eval`: properties, filters, grouping, views and built-in searches; `search_metrics`: the Search tab's figures), the consoles (finding a VM's console, opening it, reconnecting), the performance feeds and default graphs, alerts and the perfmon settings, the RBAC check, the operation history, settings, known servers and the keyring store. |
| `crates/xen-rrd` | XAPI performance data: the `rrd_updates`, `host_rrds` and `vm_rrds` client (JSON or XML, the session reference kept out of logs and errors), their parsers, and the four archives the graphs draw from. |
| `crates/xen-vnc` | VNC client for XAPI consoles: the `CONNECT` tunnel, the RFB protocol and decoders, the framebuffer, XT scancodes, and a fake guest console for tests (feature `testing`). Its ZRLE decoder derives from [vnc-rs](https://github.com/HsuJv/vnc-rs) 0.6.1 (MIT, see `crates/xen-vnc/LICENSE-vnc-rs`). |
| `crates/xen-mcp` | The MCP server (`rexencenter --mcp`): the JSON-RPC handler with its stdio and HTTP transports, the HTTP token, the tools and resources over `xen-core`'s cache and operations, `mcp.toml`, the write rules and the audit log. |
| `crates/vmware-import` | A small read-only vSphere client for Import from VMware: login, the list of VMs and their devices, why one cannot be imported, datastore files read by ranges over HTTPS with retries, logout; and a mock vSphere server for tests (feature `testing`). |
| `crates/xen-update` | The updates: the GitHub release check and download (reqwest over rustls, the system's certificate authorities and proxy), semantic version comparison, how the running copy was installed (`method`: a platform-neutral core over a probe of the system), the package for that method and architecture, the SHA-256 check against `SHA256SUMS` and the release key's minisign signature of it (`signature`), the daily throttle and skipped version (`update.toml`), the in-place swap with rollback and the installer hand-over (`apply`), the flow the window drives (`updater`), and a fake release server for tests (feature `testing`). |
| `crates/xenadmin` | The egui/eframe desktop app, built as the `rexencenter` program; its message catalogue's English export and translation guide are in `locales/`. |
| `packaging/` | The release package scripts and the icon: SVG sources, the eight concepts, rendered sizes and the renderer (not a crate). |
| `.github/workflows/` | CI (format, clippy, tests on Linux) and the release builds for macOS, Windows and Linux. |
| `crates/xapi-mock` | Test-only mock XAPI server. |
| `docs/screenshots/` | The README's screenshots, rendered from the mock server (see "Development and tests"). |

`xapi`, `xen-rrd`, `xen-vnc`, `vmware-import`, `xen-core`, `xen-mcp` and `xen-update` do not depend on egui. The app runs a tokio runtime on
background threads and keeps eframe on the main thread. It sends `Command`s to
the backend over an mpsc channel and reads an immutable `Arc<AppState>`
snapshot each frame (every connection, the operation history and the
settings). The backend calls `request_repaint` after each batch of events,
publishing at most about 10 snapshots per second per connection.

</details>

## Credits and licence

<details>
<summary><b>BSD-2-Clause, and the projects this work derives from</b></summary>

ReXen Center is released under the BSD-2-Clause licence; see [LICENSE](LICENSE).

It is a rewrite of **XCP-ng Center**, maintained by the XCP-ng community, which derives
from **XenAdmin** (Citrix XenCenter) by Citrix Systems, Inc. and Cloud Software Group,
Inc. Thanks to the XenCenter and XCP-ng Center contributors listed in the original
project's `CREDITS.md`. The ZRLE decoder and zlib reader in `crates/xen-vnc` derive
from [vnc-rs](https://github.com/HsuJv/vnc-rs) 0.6.1 and are used under its MIT
licence (`crates/xen-vnc/LICENSE-vnc-rs`).

</details>
