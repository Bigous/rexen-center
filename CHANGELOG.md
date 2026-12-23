# Changelog

All notable changes to ReXen Center. Versions follow the workspace version in
`Cargo.toml`; each is released from the tag `v<version>`.

## Unreleased

- **MCP: more write tools, dry run and plans you approve**
  (for [#17](https://github.com/carcamano/rexen-center/issues/17)): the
  MCP server could read everything but only start, stop and snapshot the
  allowed VMs. Write tools now come in groups switched on by name in
  `mcp.toml` (`groups`): `lifecycle` (plus pause and unpause),
  `snapshots`, `config` (memory, name and description, DVD drive,
  interfaces), `disks` (add, attach, detach, grow, move, delete),
  `migration` (to another server of the pool, or a halted VM's disks to
  another SR), `provisioning` (new VM from a template, copy, convert to
  template, delete), `organization` (tags, folder, custom fields) and
  `alerts` (dismiss). The tools that destroy a VM or a disk exist only
  with `destructive = true`. VMs can also be allowed by tag
  (`allow_tags`), every SR, network or host used as a target must be
  listed (`allow_targets`), and each tool runs the request the window
  runs, so its checks, rollbacks and history entry are the window's.
  Every write tool takes `dry_run: true` and says what it would do
  without doing it. `plan_propose` checks several steps as one plan and
  `plan_execute` runs it once approved, stopping at the first failure; a
  plan expires, and is void when a VM it touches changed. `approval`
  chooses who agrees: `confirm: true` as before, a question in the MCP
  client (elicitation), or a dialog in the running window that lists the
  steps, bound to a hash of what it showed. New read tools for planning:
  `list_templates`, `list_isos`, `list_tasks`, `get_vm_metrics_summary`.
  A configuration written before this lists the same tools and behaves as
  it did. Not in this change: a tool to change vCPUs (the window has no
  such operation to reuse).
- **MCP over HTTP**
  (for [#26](https://github.com/carcamano/rexen-center/issues/26)):
  `rexencenter --mcp --http [<address>:<port>]` serves the same tools,
  rules and audit log over MCP's Streamable HTTP, for a client that cannot
  start the program or runs on another machine. Every request needs a
  bearer token, made on the first start and kept in the system's keyring;
  `--mcp-token` prints it and `--mcp-token --rotate` replaces it, also for
  a server already running. Only this machine can connect unless
  `[http]` in `mcp.toml` has `allow_remote = true` and a certificate, and
  no browser page unless its origin is listed. Each session has its own
  plans and VMs, and `approval = "client"` asks on the stream of the call
  that waits. stdio stays the default and is unchanged.
- **Health checks, a load balancing advisor and an inventory export**
  (for [#20](https://github.com/carcamano/rexen-center/issues/20)): a
  **Health** tab on a pool and on a standalone server, and a **Health**
  page over every connected pool, say what is wrong, why it matters and
  offer the console's own actions that fix it. The checks cover servers,
  storage, networks, VMs, high availability and alerts, with thresholds
  in **Options > Health**, findings that can be ignored per object, a
  badge on the pool's icon and a report in Markdown. **Pool > Balance
  Load** proposes the VM migrations that even out the servers' CPU and
  memory, each checked with the server, and runs the ticked ones one at a
  time once confirmed; it honours the tags `no-balance` and
  `anti-affinity:<group>` and keeps an HA pool able to survive its
  failures. **File > Export Inventory** writes the pools as CSV files, in
  a folder or a ZIP file, and the Search tab exports the grid it shows.
  The MCP server has two more read tools, `get_health` and
  `get_balance_recommendations`. Not in this change: automatic balancing
  and packing VMs onto fewer servers.
- **Scheduled backups and restore**
  (for [#18](https://github.com/carcamano/rexen-center/issues/18)):
  **Tools > Backups** makes backup jobs that write VMs, chosen by name or
  tag, to a folder or a mounted share, whole (XVA) or incrementally (a full
  backup, then VHD files with the changed blocks), with retention that never
  breaks a chain. `rexencenter --backup` runs the jobs that are due without
  a window, for systemd, cron, launchd or Task Scheduler, and the window
  shows the entry to install. Files are hashed and checked as they are
  written, a restore point appears only once complete, and it can be
  verified again or test-restored: started without a network, then
  destroyed. **File > Restore from Backup** restores a point as a new VM
  from any backup folder. The health checks list the running VMs that no
  snapshot schedule and no job covers. Not in this change: encrypted backups, S3 and other remote
  destinations (mount them), restoring single files, and the contents of
  virtual TPMs.
- **Import from VMware, and VMDK, VHDX and qcow2 disks**
  (for [#19](https://github.com/carcamano/rexen-center/issues/19)): the
  Import wizard refused these disks, so an OVA exported from vSphere could
  not be imported. It now takes them alone or in an OVF/OVA package and
  converts them while they upload, without an external converter or a
  temporary file, and leaves out what is empty. A vSphere package keeps its
  firmware, Secure Boot, cores per socket, network adapters and disk order.
  **File > Import from VMware** connects to an ESXi host or a vCenter
  (vSphere 6.7 to 8), lists its VMs, says why one cannot be imported, and
  copies the chosen ones into a pool with their networks, MAC addresses and
  boot modes; a VM that fails leaves nothing behind and the others can go
  on. It is read-only on the VMware side and takes only VMs that are powered
  off and have no snapshots. Not in this change: running VMs, snapshots,
  vSAN and vVols datastores, and changes inside the guests (drivers, VMware
  Tools).

## 0.5.0 — 2026-12-13

Server updates with a rolling pool update, and a VM console that keeps up
over a slow link.

- **Server updates and rolling pool update**
  ([#21](https://github.com/carcamano/rexen-center/pull/21), by
  [@Bigous](https://github.com/Bigous), for
  [#16](https://github.com/carcamano/rexen-center/issues/16)): the
  console had no way to update the servers themselves. It now asks each
  XCP-ng server which packages have an update (the `updater.py` host
  plugin), after connecting and daily (Options › Check servers for
  updates) or with Check Now, and shows it in a new **Updates** view of the
  notifications area and an Updates row on the General tab, with "restart
  required" for a server updated but not restarted (the same
  `rpm_patch_installation_time` key as Xen Orchestra). **Install
  Updates...** (Tools, Pool and Server menus) opens a wizard: the pool or
  server, the mode, prechecks with their answers, the progress and a
  summary. A **rolling pool update** installs on every server, then
  empties, restarts and enables one server at a time, the coordinator
  first, with HA turned off for the duration and put back, VMs that cannot
  move shut down or suspended and brought back as chosen, and the VMs
  migrated back to their servers at the end; the connection follows the
  coordinator's restart. Each step is recorded on the pool, so an
  interrupted run is offered again (**Resume...**) or undone
  (**Discard**); Cancel stops between steps only. "Install only, restart
  later" and a standalone server's install-and-restart are the other
  modes. The mock server gained the plugin and restarts that move a
  server's clocks; a stale "API restart" of the mock that could forget the
  sessions of a server ejected from a pool right after it joined is gone.
- **A console that keeps up over a slow link**
  ([#23](https://github.com/carcamano/rexen-center/pull/23), by
  [@Bigous](https://github.com/Bigous), for
  [#22](https://github.com/carcamano/rexen-center/issues/22)). QEMU's VNC
  server sends updates only from a timer and only to a client whose update
  request arrived before the tick; a tick with changes and no request makes
  the timer slower. The console asked for the next update after decoding
  the last one, so over a VPN every update was followed by ticks without a
  request. It now asks as soon as an update's header is read and, while the
  console is in use and drawn, every 20 ms as well; a quiet or hidden
  console, and the text consoles of dom0 and PV guests, send nothing by
  themselves. Against a fake console pacing itself as QEMU does, with 15 ms
  of delay each way, a changing screen went from 12.8 to 31.6 updates per
  second (the server's timer allows 33); nothing was measured on a real
  host yet.
- **View > Console Statistics**
  ([#23](https://github.com/carcamano/rexen-center/pull/23), by
  [@Bigous](https://github.com/Bigous)): updates and kilobytes per second, the
  interval between updates, decoding and drawing time and the encoding, in
  the console's corner; also logged at `debug` level (target `xen_vnc`)
  every 5 seconds and when a session ends. `REXEN_CONSOLE_PACING` set to
  `after-decode` or `on-header` brings back the earlier ways of asking, to
  measure one against another.
- **Less work per update**
  ([#23](https://github.com/carcamano/rexen-center/pull/23), by
  [@Bigous](https://github.com/Bigous)): a ZRLE rectangle is inflated once and read as a
  slice instead of one small read per pixel (a 1280x800 update: 26 ms to
  4 ms for raw tiles, 7 ms to 3.5 ms for text), pixels are converted once
  on the way to the screen instead of twice, separate changes are uploaded
  as separate rectangles (a clock in one corner and a window in another are
  no longer the whole screen), and the decoder no longer waits while the
  view builds its texture.

## 0.4.1 — 2026-12-04

Menus take their style from one place; nothing changes on screen.

- **One menu style**
  ([#14](https://github.com/carcamano/rexen-center/pull/14), by
  [@FnnDK](https://github.com/FnnDK)): egui gives each menu its own style,
  with 2 points around an item's label whatever the window's spacing, so
  every menu had to add the app's padding itself, and one that didn't came
  out cramped. Menus, submenus, context menus and pull-downs now open through
  the app's own helpers (`controls::menu_button`, `context_menu`,
  `menu_popup`, `context_menu_popup`), which give them the app's menu style;
  a submenu takes its menu's. Clippy rejects egui's own menu calls in the
  app, naming the helper to use. Menus draw exactly as in 0.4.0.

## 0.4.0 — 2026-12-02

A dashboard Performance tab, CPU averages and heat maps, storage usage
bars, spacing after macOS 26, and dialogs that never outgrow the main
window.

- **Dialogs never bigger than the main window**
  ([#12](https://github.com/carcamano/rexen-center/pull/12), by
  [@FnnDK](https://github.com/FnnDK)): a dialog bigger than the main window
  was cut off at its edges, its buttons out of reach. A dialog now stops 16
  points from the main window's edges, and its contents scroll beyond that;
  one that fits looks as before. A wizard's fixed size and the widths a dialog
  asks for shrink to fit too, and a resizable dialog can't be made bigger than
  the main window.
- **Configure IP Addresses and narrow fields**
  ([#11](https://github.com/carcamano/rexen-center/pull/11) and
  [#12](https://github.com/carcamano/rexen-center/pull/12), by
  [@FnnDK](https://github.com/FnnDK)): the dialog no longer grows to the
  screen's height (a separator beside its interface list did), its list is a
  page list like the Properties dialogs', and its address fields are 140
  points wide again. Text fields in a grid's middle column (the IP fields, a
  custom field's value, the alert thresholds, an imported VM's MAC, the new
  network's VLAN) kept egui's 40-point minimum width; they now have a width of
  their own.
- **One-row details header, its buttons in the toolbar**
  ([#11](https://github.com/carcamano/rexen-center/pull/11), by
  [@FnnDK](https://github.com/FnnDK)): the details pane's header repeated the
  toolbar's operations (both built the same buttons) on a second row. It is
  now one row: the object, what it is and its state, and a spinner while an
  operation runs. What only the header had moves to the toolbar after the
  object's operations: a VM's Properties, an SR's Alert Settings… and
  Properties, a pool's connection buttons.
- **Console state off the toolbar**
  ([#11](https://github.com/carcamano/rexen-center/pull/11), by
  [@FnnDK](https://github.com/FnnDK)): a VM's console state (suspended,
  halted, looking for the console…) no longer shares a row with the console's
  controls, where a long line ran under them. With no screen to show it sits
  in the middle of the console's place, with its link (Click here to resume
  it); while a console reconnects it is on its own line over the last screen.
- **Spacing after macOS 26**
  ([#11](https://github.com/carcamano/rexen-center/pull/11), by
  [@FnnDK](https://github.com/FnnDK)): buttons get 12 points on either side of
  their label and are 22 points tall (egui's are 8 and 20), with 4 points
  between rows; small text goes from 9 to 10 points, the HIG's minimum for
  macOS (body text stays 13); controls get 6-point corners; the details pane
  keeps 24 points from its sides and 20 above and below, the tree and the
  notifications 12; a tab view's content starts 16 points under its tabs;
  scroll bars keep a lane of their own 10 points from the content instead of
  covering its edge; egui-look windows have 20-point margins; dialogs keep 12
  points above their buttons. Menus draw their items as the Mac's: the label
  10 points inside its highlight, the rows next to each other, the highlight 5
  points from the menu's edge (egui gave menu items 2 points whatever the
  window's spacing). The Performance tab's period pull-down sits on the left
  and Alert Settings on the right.
- **Performance tab as a dashboard**
  ([#11](https://github.com/carcamano/rexen-center/pull/11), by
  [@FnnDK](https://github.com/FnnDK)): the tab opens with a row of tiles (the
  newest CPU use with its line over the window, memory used of the total,
  network sent and received, disk read and written for a VM), then each graph
  in a card with its newest value, two cards a row when the tab is wide. The
  graphs lose their black background and vertical grid lines, fill the area
  under one or two lines, and label times without seconds from a two-minute
  window. Zoom stays the original's levels, as a pull-down naming the period
  (Last 10 Minutes…).
- **CPU graphs of many CPUs**
  ([#11](https://github.com/carcamano/rexen-center/pull/11), by
  [@FnnDK](https://github.com/FnnDK)): a host's or VM's CPU graph shows its
  CPUs' average with a band from the least to the most used CPU and the
  busiest CPU of the period dashed, instead of one tangled line per CPU. A
  switch in the graph's title shows one small graph per CPU (with its current
  use) or a heat map (a row per CPU, coloured by use, on the other graphs'
  time axis).
- **Graph keys under the graphs**
  ([#11](https://github.com/carcamano/rexen-center/pull/11), by
  [@FnnDK](https://github.com/FnnDK)): each graph's key moves from a scrolling
  200-point column on the right to columns under the graph as wide as it, with
  each series' newest value; the pointer on an entry brings its line forward
  and a click hides or shows it. The graphs share the tab's height instead of
  a fixed 150 points.
- **Storage usage bars**
  ([#11](https://github.com/carcamano/rexen-center/pull/11), by
  [@FnnDK](https://github.com/FnnDK)): an SR's Storage tab starts with what is
  used of its size, what is free and what its disks are allocated, over a bar
  split by its biggest disks, the other disks together, the space no disk
  accounts for and the free space, with their sizes. The SR lists of a
  server's and a pool's Storage tabs draw the usage as a bar beside its text,
  amber above 80% and red above 90% (not for DVD drives and removable storage,
  which are always full).

## 0.3.0 — 2026-11-30

Dialog buttons where each desktop puts them, tabs drawn as tabs, and the
system clipboard.

- **Dialog buttons at the bottom right**
  ([#9](https://github.com/carcamano/rexen-center/pull/9), by
  [@FnnDK](https://github.com/FnnDK)): every dialog's and wizard's buttons
  (OK, Cancel, Yes, No, Previous, Next, Finish…) sit at the dialog's bottom
  right instead of the left, in the platform's order: Cancel and then the main
  action at the right end on macOS, GNOME and the other Linux desktops, as
  Apple's and GNOME's guidelines ask; the main action and then Cancel on
  Windows and KDE Plasma (a forced `REXENCENTER_TITLE_BAR` look brings its
  desktop's order). Path fields fill their row with the Browse... button at
  its right end, so those buttons line up with each other and with the
  dialog's (Tools > Options > External Tools among others).
- **Tabs that look like tabs**
  ([#9](https://github.com/carcamano/rexen-center/pull/9), by
  [@FnnDK](https://github.com/FnnDK)): the detail tabs (General, Memory,
  Storage…) are drawn as macOS draws a tab view: a segmented control centred
  on the line at the top of the pane, the selected tab raised, instead of
  buttons like the toolbar's. The Alerts and Events switch uses the same
  segmented control.
- **Navigation tabs at the top of the tree**
  ([#9](https://github.com/carcamano/rexen-center/pull/9), by
  [@FnnDK](https://github.com/FnnDK)): the navigation pane under the tree is
  gone. Infrastructure and Objects are tabs at the top of the tree, where the
  "Infrastructure" heading was, followed by More, a menu of the organization
  views (Objects by Tag, by Folder, by Custom Field, vApps) and the saved
  searches, lit while one of them shows (as vSphere's and Xcode's navigators).
  The Alerts and Events area puts its actions (Dismiss Selected, Dismiss All,
  Clear Finished) at the right end of its tab row instead of a row of their
  own.
- **Context menus in the organization views**
  ([#9](https://github.com/carcamano/rexen-center/pull/9), by
  [@FnnDK](https://github.com/FnnDK)): right-clicking a pool, a server, a VM,
  a template or an SR in Objects, the organization views or a saved search
  offers the same operations as in the Infrastructure tree, after the view's
  own (Remove from Folder, Untag) and before Properties. Both trees build them
  in one place (`ops_ui::object_entries`). Rows with nothing to offer (the
  type groups, disks, networks) no longer open an empty menu.
- **Dialogs without a line over their buttons**
  ([#9](https://github.com/carcamano/rexen-center/pull/9), by
  [@FnnDK](https://github.com/FnnDK)): as on macOS and GNOME, space separates
  a dialog's buttons from its contents.
- **Properties page lists**
  ([#9](https://github.com/carcamano/rexen-center/pull/9), by
  [@FnnDK](https://github.com/FnnDK)): the pages of the Properties dialogs
  (pool, server, VM, SR, network, vApp, snapshot policy) are a sidebar list as
  in macOS' System Settings: rows as wide as the list, the title over a dimmer
  summary, the selected row filled. The line between the list and the page is
  as tall as the page; the SR, network, vApp and policy dialogs no longer grow
  to the screen's height (and get cut off) because of it.
- **Table headings** ([#9](https://github.com/carcamano/rexen-center/pull/9),
  by [@FnnDK](https://github.com/FnnDK)): the Search tab's column headings are
  plain text over a line, as in a macOS table, with a chevron on the sorted
  column, instead of buttons; names no longer wrap inside the Name column.
- **Clipboard** ([#8](https://github.com/carcamano/rexen-center/pull/8), by
  [@FnnDK](https://github.com/FnnDK)): pasting text copied in another app
  (Ctrl+V or Edit > Paste) into the app's fields, and copying text out of
  them, now works. The app was built without eframe's `clipboard` feature, so
  it only kept its own clipboard and never reached the system's (Wayland, X11,
  Windows, macOS).

## 0.2.1 — 2026-11-27

The macOS app opens again: the disk images carry a properly signed bundle.

- **macOS: "is damaged and can't be opened"**: the disk images up to 0.2.0
  held an app whose executable kept only the linker's ad-hoc signature, which
  seals neither `Info.plist` nor `Resources`, so the bundle's signature did
  not verify and macOS refused the downloaded (quarantined) app as damaged,
  with no Open Anyway (the Intel build was not signed at all).
  `packaging/macos/build.sh` now signs the assembled bundle ad hoc
  (`codesign --force --sign -`; the signing identifier becomes the bundle
  identifier `local.rexen-center.console` instead of `rexencenter`) and fails
  unless `codesign --verify --deep --strict` accepts the app, both as built
  and inside the disk image. macOS now shows its usual warning that Apple
  could not verify the app, which System Settings › Privacy & Security ›
  Open Anyway passes; only a Developer ID signature with notarization would
  remove it. The README's macOS install notes say so, and keep the
  `xattr -dr com.apple.quarantine` command for the older packages.

## 0.2.0 — 2026-11-27

Automatic updates with signed releases, and each desktop's own title bar,
menus and dialogs.

- **Updates** ([#1](https://github.com/carcamano/rexen-center/issues/1)): the
  app looks for a newer stable release on GitHub shortly after it starts, at
  most once a day (Options › Updates turns this off for isolated networks),
  and Help › Check for Updates… (ReXen Center › Check for Updates… on macOS)
  checks at once. A newer version puts an **Update to _version_** button at
  the top of the window, with the release notes, Skip This Version and Later.
  The update follows the way the app was installed: the macOS app bundle, the
  Windows portable zip and the Linux tarball are replaced in place and the
  app restarts (connections closed as Quit does; the old copy is kept, and put
  back, until the new version has opened its window); the Windows installer
  is run after the app quits; for the .deb and .rpm the exact install command
  is shown and the package can be opened with the software installer, never
  installed with root rights behind the user's back; anything else opens the
  release page. Every download is checked against the release's
  `SHA256SUMS` and refused if it does not match or is not listed. The check
  sends no identifier, uses the system's proxy settings and certificate
  authorities, and keeps its state in `update.toml`. New crate
  `crates/xen-update`; new dependencies `semver`, `tar`, `zip` (8, the last
  for Rust 1.88) and `rustls-platform-verifier` (reqwest's own), and
  reqwest's `system-proxy` feature.
- **Release workflow**: `SHA256SUMS` must list every package, and the
  release job checks the packages against it before publishing.
- **Signed releases**: the updater installs a release only when its
  `SHA256SUMS` carries a valid signature by the project's release key
  (`SHA256SUMS.minisig`, minisign's Ed25519 format, checked with `ring`
  against the public key built into the app; a list of keys, so the key can
  be rotated). A missing or invalid signature, or one by an unknown key,
  leaves only Open the Release Page, with the reason. This is not code
  signing: Gatekeeper and SmartScreen behave as before. New
  `packaging/sign-release.sh` checks the release's files against
  `SHA256SUMS` and signs it offline; the release workflow signs when the
  `RELEASE_SIGNING_KEY` secret is set and otherwise creates the release as a
  draft to be signed and published by hand (`packaging/release-signing/`).
- **GNOME and KDE Plasma title bar**
  ([#3](https://github.com/carcamano/rexen-center/pull/3), by
  [@FnnDK](https://github.com/FnnDK)): on these desktops the main window and
  the undocked consoles no longer show winit's plain frame. The window draws
  its own title bar with the menus, the title and the window buttons in
  Adwaita's or Breeze's look, in the order the desktop's settings give
  (`button-layout`, `kwinrc`), rounded corners, and resizing at the edges.
  `REXENCENTER_TITLE_BAR=system` brings the system's frame back.
- **Windows title bar**
  ([#4](https://github.com/carcamano/rexen-center/pull/4), by
  [@FnnDK](https://github.com/FnnDK)): the main window and the undocked
  consoles put the menus in the title bar, with the title and Windows 11's
  caption buttons (Minimize, Maximize or Restore, Close; light and dark; faded
  while the window is inactive), instead of the system's frame above an
  in-window menu row. Dragging the bar uses the system's move loop (Snap still
  works), double-click maximizes or restores, and the system keeps the shadow
  and the rounded corners. Snap Layouts on hovering Maximize is not available
  (winit cannot answer `WM_NCHITTEST` without unsafe code).
  `REXENCENTER_TITLE_BAR=system` brings the system's frame back; `windows`
  forces this look elsewhere.
- **Dialogs in the desktop's look**
  ([#6](https://github.com/carcamano/rexen-center/pull/6), by
  [@FnnDK](https://github.com/FnnDK)): with that title bar, every dialog
  (Connect, Options, About, the wizards, the confirmations and the other
  dialogs) gets the same desktop's look: libadwaita's rounded card with a flat
  header and Adwaita's round close button on GNOME, Breeze's title bar and
  close glyph on KDE Plasma, the title on the left and Windows 11's Close
  button on Windows, with the close button at the window's close button's end.
  The window behind an open dialog is dimmed and takes no input; its title bar
  still moves it. The dialogs keep their sizes, buttons and keys, and keep
  egui's look on other desktops and platforms.
- **macOS menu bar and unified title bar**
  ([#5](https://github.com/carcamano/rexen-center/pull/5), by
  [@FnnDK](https://github.com/FnnDK)): on macOS the menus move from the window
  to the system's menu bar (through `muda`, a macOS-only dependency): a ReXen
  Center menu with About, Settings… (⌘,; Tools > Options elsewhere), Services,
  Hide, Hide Others, Show All and Quit (⌘Q), then File, Edit (Cut, Copy,
  Paste, Select All), View (with Enter Full Screen), Pool, VM, Server and
  Storage (following the selection and carrying out the same operations and
  dialogs), Window (Minimize, Zoom, Bring All to Front) and Help. The toolbar
  moves into the title bar beside the window buttons; its empty space moves
  the window and a double-click zooms or minimizes it as System Settings say.
  `REXENCENTER_TITLE_BAR=system` keeps the system's title bar. Linux and
  Windows are unchanged.

## 0.1.1 — 2026-11-27

A documentation and housekeeping release: the app behaves as in 0.1.0.

- **README**: rebuilt as a landing page with the icon, badges, screenshots, a
  download table per platform, install steps for each platform (including how to
  start the unsigned builds on macOS and Windows), the features by area, the MCP
  server, building from source, and credits, in collapsible sections.
- **Screenshots**: rendered by the app's test harness against the mock XAPI
  server (made-up hosts, VMs and documentation addresses only), stored in
  `docs/screenshots/`. An ignored test behind the new `readme-screenshots`
  feature regenerates them.
- **Clean-up**: removed a stray file from `crates/xenadmin`; tests no longer name
  the maintainer's lab objects. The real-host tests that act on one VM take its
  name from `XENADMIN_REAL_NAMED_VM` (default `rexen-test-vm`) and are renamed
  `real_host_named_vm_lifecycle`, `real_host_named_vm_friendly_error`,
  `real_console_named_vm`, `real_performance_named_vm` and `real_f7_named_vm`.

## 0.1.0 — 2026-11-27

The first release of ReXen Center, a Rust rewrite of XCP-ng Center / XenAdmin
25.04 for macOS, Windows and Linux.

- Connections to XCP-ng 8.2+ over JSON-RPC/HTTPS with certificate pinning,
  saved servers, passwords in the OS keyring and automatic reconnection.
- The infrastructure tree, detail tabs, views, search, folders, tags and custom
  fields.
- VM and host operations, the VNC console, performance graphs and alerts.
- The New VM, New SR, New Network, HA, import/export (XVA, OVF/OVA, disk
  images), Migrate/Move/Copy, vApp, scheduled snapshot and disaster recovery
  wizards; pools, Active Directory, GPUs, USB, vTPMs and memory settings.
- An MCP server (`rexencenter --mcp`) with read tools and allow-listed VM
  lifecycle and snapshot tools.
- Packages: macOS `.dmg` (Apple Silicon and Intel), Windows `.msi` and portable
  `.zip`, Debian/Ubuntu `.deb`, Fedora `.rpm` and a Linux `.tar.gz`, built by
  GitHub Actions and not signed.
