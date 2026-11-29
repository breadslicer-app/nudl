# nudl

Fast FDM slicer for Bambu Lab printers, and for the other vendors' printers Bambu Studio has profiles for (only those
whose output passes the parity gate are offered). Rust 2024, AGPL-3.0-or-later.

## Commands

- Build the CLI: `cargo build --profile quick-release -p nudl-cli` (release-speed, fast to compile).
- Tests: `cargo test --workspace`; lint: `cargo clippy --workspace --all-targets` (clippy::all is deny).
- Reference output from Bambu Studio: `scripts/bambu_oracle.sh <model.stl> <out dir>` (needs Bambu Studio installed;
  unpacks to `<out dir>/unpacked`). The Benchy oracle lives in `.local/oracle/benchy` (git-ignored).
  Extra `key=value` args override the process for both sides (e.g. `enable_support=1 brim_type=outer_only`).
- Whole suite (Benchy, auto brim, brim+skirt, supports on 5 models) vs Bambu:
  `scripts/oracle_suite.sh [nudl.exe] [--make-oracles]`; test models come from `scripts/make_test_models.py`.
- Bambu's source (02.07.01.62, the installed version) for porting: `.local/BambuStudio/src` (sparse clone of `src/`).
- Arachne (`--set wall_generator=arachne`; classic is the A1 default): `crates/engine/src/arachne/`, declared from
  `perimeters.rs`. Thin-wall test models: `scripts/make_arachne_models.py` (wedge 0.2→3 mm, strokes); their oracles
  are in `oracle_suite.sh`. Keep it a line-by-line port: several passes depend on libslic3r's `std::list` order
  (`emplace_front`) and `ankerl` set order, which the arenas mirror; don't "simplify" those away. The Voronoi is
  `boostvoronoi` (Boost.Polygon port) with Bambu's repair by rotation; an island it can't build falls back to classic.
- Support debug timings: `NUDL_SUPPORT_DEBUG=1 nudl slice ... --set enable_support=1`.
- Several filaments (AMS): `nudl slice model.3mf --filaments "#FFFFFF,#E02020" [--object-filaments 1,2]` (a slot is a
  colour, a filament .json or `file.json@#RRGGBB`). Multi-filament oracles: `FILAMENTS="#FFFFFF,#E02020"
  scripts/bambu_oracle.sh model.3mf <out>`; test projects from `scripts/make_multi_models.py` (Bambu's CLI ignores the
  triangle-range parts of `capped-cube.3mf`: no oracle for per-part filaments yet).
- Slice: `target/quick-release/nudl slice <model> [-o out.gcode.3mf] [--gcode out.gcode] [--bed textured|smooth|cool|engineering] [--set key=value]`.
  A project's plates: `--plate N` (Bambu's export of plate n) or `--all-plates` (one package; also what a project of
  several plates slices with neither, as Bambu's CLI `--slice 0`), through `apps/cli/src/plate_job.rs`, the app's own
  steps (`#[path]` in `apps/gui/src/slicer.rs`), so CLI and app give the same package; `nudl send --plate N`.
  2- and 3-plate Bambu projects: `python -I scripts/make_plate_models.py` (2-plate oracle: `.local/oracle/two-plates`).
- GUI: `cargo build --profile quick-release -p nudl-gui`, then `target/quick-release/nudl-gui [--open <model>]...
  [--set key=value]...`; `--screenshot <dir> [--layer <n>]` saves Lite, the settings menu, Avanzado, toolpaths, browse, a 3-object plate (`plate.png`: two picked by mouse, the
  gizmo on them, `select:` log line; `plate-rotate.png`: a Z-ring drag held, `gizmo:` line; `plate-paths.png`) and
  the printer dialog, then support painting (`paint.png`, `paint-fill.png`, `paint-supports.png`, `painted.3mf` read
  back), logs open/change→preview and paint stroke timings, and quits (look at them after UI changes). `--only paint`
  takes only the paint shots, painting the whole plate (use it on big projects). It ignores the
  saved state. The app remembers mode, plate type, window size and per-process overrides in `%APPDATA%\nudl\state.json`.
  `--export <file.gcode.3mf>` slices as the app does (default profiles, their names logged), writes it and quits:
  compare with `nudl slice --end-lift 15 --machine/--process/--filament <those names>`. A `.gcode.3mf` opens read-only
  (`apps/gui/src/sliced.rs`: its G-code back as paths, header time/weight) and is exported or sent as it is.
  UI texts are English: `apps/gui/ui/strings.slint` (`@tr()`; a `{{}}` there is a `{}` Rust fills) and, for texts made
  in Rust, `crate::i18n::{tr, fill}` (`tr("literal")`, never `format!` a shown text). Tray: `crates/tray/ui/strings.slint`.
  Spanish is `translations/es/LC_MESSAGES/<package>.po` in each crate (Slint bundles it, `i18n.rs` reads the GUI's):
  after adding or changing a text run `python -I scripts/translations.py` and fill its `msgstr` (a test fails on an
  untranslated one); a new language is `--new <code>` plus a row in `i18n::LANGUAGES`. English is the default; the
  choice is `%APPDATA%\nudl\language.json` (the top bar's settings menu, the phone's Profiles tab; `--lang es` for a
  run). Slint's generated code sits in `mod ui` with lint allows.
  `--phone` shows the Android layout in a 412×892 window (`--phone --screenshot <dir>`: `phone-*.png` shots, also an
  object selected, its sheet, 4 copies, several selected (`phone-multi`, `phone-all`, `phone-all-sheet`), the bed
  filled, the panel folded, the Impresoras tab with made-up states; the `touch:` log line drives tap, drag, the gizmo's Z
  ring and ball, an undo and a two-finger twist as fingers would, `touch multi:` double tap, taps, the XY square, the Z
  ring, a group twist, "Centrar" and an undo). Both runs end with the plate shots (`--only plates` alone):
  `plates.png`, `plates-paths*.png`, `plates-sliced*.png`, `phone-plates*.png`, `phone-plate-sheet.png`, and log a move across plates and its undo, export all read back, the
  project's plates read back, and `bench view:` frame and upload times from 1 to 32 plates of 10 objects. adb can't
  multi-touch: test twists on the phone by hand.
- Selection (`apps/gui/src/app/selection.rs`): `State::selection` (indices into `State::objects`, last = main object,
  what the inspector/sheet show); desktop Shift/Ctrl+click toggles, Shift+drag is a box (`app/box_select.rs`, touching is
  enough), the list is `explorer_click` (anchor `State::anchor`); the phone's double tap starts multi-select
  (`State::multi`). Highlight: `FLAG_SELECTED` in the vertex alpha, `fs_lit`'s amber. Arrange with a selection moves
  only it (the rest `fixed` in nudl's Bambu arrange), fill bed with several models adds an even mix; both on a thread,
  then the objects slide in (`State::anim`, offsets in `geometry::plate_mesh`).
- Gizmo: Breadslicer's, copied into `apps/gui/src/gizmo/` (keep its SPDX headers; resync by hand from
  SoulCrafted-Slicer `crates/render/src/gizmo/` + `mesh_render/gizmo_*`); drawn by `render.rs` as a second MSAA pass.
  `gizmo/drag.rs` turns a drag into an `Edit` applied to each object's press `Placement` about the selection's box
  centre (`placed`); objects rest on the bed, so no Z arrow / XZ-YZ squares (`lock_z`). App side `app/gizmo_input.rs`
  (desktop outline style, phone focused style + Move/Rotate/Scale chips, larger, wider grabs). Mirror is baked into
  the mesh (`app/transform.rs`), scale along a world axis is the object axis lying on it.
- Scene undo (`app/history.rs`): a step is a `Snapshot` (objects + selection, `Arc`-cheap) taken by `App::checkpoint`
  before every plate edit, or at a gesture's press and pushed with `record_step` on release (one step per drag,
  twist, arrange, fill); restore rebuilds only changed world meshes. Ctrl+Z in paint mode is the painter's own
  `paint::History`; a painting session is one scene step. Any new plate edit must call `checkpoint`.
- Android APK: `CARGO_TARGET_DIR=C:/nudl-build/android scripts/build_android.sh [--abi arm64|x86_64|all] [--release]
  [--install]` → `$CARGO_TARGET_DIR/apk/nudl-<abi>.apk` (debug key and debuggable; `--release`: release
  profile, not debuggable, signed with the release key below). Toolchain in `D:\android` (SDK with NDK 29, build-tools
  35.0.1, platform 35, emulator; `debug.keystore`); JDK 17 from `~/.jdks`. Emulator: set `ANDROID_AVD_HOME=D:\android\avd
  ANDROID_USER_HOME=D:\android\user`, `emulator -avd nudl -no-window -gpu host` (x86_64 Android 15, WHPX). App log:
  `adb logcat -s nudl`; a model into a debug build: `adb push m.stl /data/local/tmp/` then `adb shell run-as
  com.synrgstudio.nudl cp /data/local/tmp/m.stl files/inbox/` (`apps/gui/src/android.rs` doc). In Git Bash set
  `MSYS_NO_PATHCONV=1` for `adb shell am start -n com.synrgstudio.nudl/.NudlActivity`; `sdkmanager`/`avdmanager` are
  .bat files that split `;` package names: use `build-tools/35.0.1` or call them from `cmd /c` with quotes.
- Release: the version is `[workspace.package] version` in `Cargo.toml` (`X.Y.Z`; `X.Y.Z-dev.N` is the dev channel);
  `scripts/release.sh [--publish]` builds `nudl-<v>-windows-x64-setup.exe` (Inno Setup 6, per-user;
  `packaging/windows/nudl.iss`) and `nudl-<v>-android-arm64.apk` and prints their SHA-256; `--publish` is `gh
  release create v<v> ... --repo breadslicer-app/nudl` (push `main` first). It builds `nudl-cli` apart from `nudl-gui`:
  together cargo unifies Slint's features and the bridge's tray would link the app's Skia. The installer stops the
  bridge run from its folder (by path, PowerShell; asked first with `nudl bridge stop` when `bridge.json` names it, so
  its tray icon goes) before copying, then `nudl bridge install` (task "puente", Run key) or restarts it. Silent
  install: `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /TASKS="desktopicon,openwith,bridge"` (not PowerShell's
  `Start-Process -Wait`: it waits for the bridge it starts). Icon: `python -I scripts/make_icon.py` →
  `packaging/windows/nudl.ico` (every size; the tray picks 16 px × scale).
  Try an installer without touching yours: `setup.exe /VERYSILENT /DIR=<tmp> /MERGETASKS="!openwith"` with `APPDATA`
  set to a temp dir (the bridge it starts reads no printers), then `<tmp>\unins000.exe /VERYSILENT`.
- Releases and the web page (PORTFOLIO is the T3 thread `545a06be-c770-47b9-9e5f-6b5adcd774b7`; send with
  `t3_thread_send`, `mode: "queue"`):
  - Before publishing: a short notice to PORTFOLIO, so nudl.synrgs.tech and the Discord post go out together (and,
    when the release brings `.bread`, portfolioweb's `ecosystem-nudl` page).
  - In the release itself, update the web corpus (`web/`) for whatever the release changes, so the page switches in
    the same deploy: `web/facts.toml` (the page shows only figures from it) and the `web/notes/*.md` it touches.
    Pending for the next one: the English UI (`da0d490`) → `ui_language`, `notes/desktop.md`, `notes/limits.md`
    (`notes/install-and-updates.md` if the installer changed); plates, `.bread` and anything else new.
  - After publishing, on your own, every stable release, and a pre-release only if it changes something the page shows:
    send PORTFOLIO `release nudl <version>`, the date, the release link, the full notes as published, whether it is a
    pre-release, the corpus commit if updated, and anything the page says that stops being true.
  - Notes in English, no mention of AI, with `## What's new` / `## Improvements` / `## Fixes` (`release.sh --notes`).
    Publishing announces it in #nudl-news (a test build between versions is `X.Y.Z-dev.N`, published as a
    pre-release: announced in violet as a dev build) through `.github/workflows/discord.yml` (shared script from
    Breadslicer's `dev`; secrets `NUDLNEWS`/`NUDLISSUES`, loaded by Damian); opening, closing or reopening a GitHub
    issue posts in #nudl-issues. Preview: `python .github/scripts/discord_notify.py --print release <event.json>`.
- Updater (`apps/gui/src/update.rs`, Breadslicer's; UI `ui/update.slint`): asks `breadslicer-app/nudl`'s releases 4 s
  after start (switch in `%APPDATA%\nudl\update.json`), downloads the asset ending `-windows-x64-setup.exe` /
  `-android-arm64.apk`, checks its size and GitHub's `digest` SHA-256. `NUDL_RELEASES_REPO=owner/repo` at build time
  points elsewhere (empty: never asks). Debug builds take `NUDL_UPDATE_TEST_ENDPOINT=http://127.0.0.1:<port>`; any
  build `NUDL_UPDATE_DEMO=<version>` shows the button (screenshots). Android installs with `ACTION_VIEW` on
  `UpdateFiles`' `content://` URI (needs "install unknown apps", `REQUEST_INSTALL_PACKAGES`).
- The Android release key: `%APPDATA%\nudl\release\nudl-release.jks` (alias `nudl`, password in
  `nudl-release.pass` beside it; user-only ACL), never in the repo. Back it up: an APK signed with another key does
  not install over the app, so losing it means every user must uninstall nudl to update. A phone with a debug build
  needs one uninstall before the first release APK.
- The app is the `nudl_gui` library (`apps/gui/src/lib.rs`): the desktop binary calls `run_desktop`, Android loads it
  as `libnudl_gui.so` (`android.rs`, Java side in `apps/gui/android/`). What differs lives in `platform.rs` (files,
  dialogs) and `printer.rs`/`printer_off.rs` (no `nudl-send` on Android: its printers are the bridge's, below). The phone layout is the `if root.phone`
  tree at the end of `main.slint` (touch controls in `ui/phone.slint`). Never put an enabled `SwipeGestureHandler`
  over a scrolling `Flickable`: it holds the press back 100 ms and a finger that moves sooner loses it, so the page
  only scrolls from a slow touch; the desktop tree only hides, so `MainWindow`'s
  min size follows `keys` (else a phone window could not be narrower than the desktop's). On Android mimalloc needs
  `local_dynamic_tls` (Android refuses initial-exec TLS in a dlopened library), and Skia draws through the app's wgpu
  device on Vulkan only (Slint's Skia-on-wgpu has no GLES path): minSdk 29.
- Plates (`nudl_model::plates`, app `apps/gui/src/app/plates.rs`): Breadslicer's layout, plate 1 the machine's bed,
  the others in rows of 4 to +X then +Y, 40 mm apart, at most 36 (Bambu's). No assignment: an object belongs to the
  plate whose cell holds its footprint's centre; off its plate (or on none) it is flagged and never sliced. The app's
  `bed_rect` is the active plate's. A plate's slice is kept under a content key (its printed objects' mesh/paint/volume
  `Arc`s, kept allocated by the result, their place minus the plate's offset, and the settings' inputs), so only
  edited plates go stale and undo brings slices back; jobs go to `slicer::Slicer` (a few plates at once, the active one
  first, a job stops when its key is no longer wanted). A plate is sliced on plate 1 (`plate_job::on_plate_one`,
  positions rounded to the nm) and its preview drawn with its offset. 3MF: Bambu lays plates on its own grid
  (`ceil(sqrt(n))` columns, a fifth of the bed apart, rows to -Y) and rebuilds membership from positions;
  `load_project`/`save_project_plates` convert both ways and keep `<plate>` names and settings (for #74; not applied).
  A package of several plates: `plate_<n>.*` per plate, a `<plate>` block per plate in `model_settings.config` and
  `slice_info.config` (`merge_packages` copies each plate's entries compressed). See what nudl opens: `cargo run
  --profile quick-release -p nudl-model --example plates -- <file.3mf>`.
- The plate (`crates/model`): objects keep their mesh centred and a `Placement`; they always rest on the bed. Arrange
  is Bambu's `Arrange.cpp` + libnest2d NFP placer, auto-orient is `Orient.cpp` with `OrientParamsArea` (what Bambu's
  Orient button uses); keep their constants as in Bambu. The GUI merges the objects for the engine on the slicing
  thread; sending goes through `apps/gui/src/printer.rs` (the only place that knows `nudl-send`). Copies are objects
  sharing the mesh `Arc` (Bambu's instances: "Cantidad de copias", fill bed). "Llenar la cama" is Bambu's
  `FillBedJob` (`nudl_model::plan_fill_bed`: grid of free cells over 50 cells, else the arrange without final
  centring); its arrange runs off the UI thread (Android kills an app blocked ~5 s). The arrange's `nfp` merges edges
  and must equal the hull of all differences (`nfp_by_edges_is_the_full_hull`). The bed's front is −Y (Bambu's bed
  origin is the front left): amber edge + arrow in `fs_bed`, "FRENTE" label projected in `phone_edit::update_overlays`.
- The GUI looks like Breadslicer: `apps/gui/ui/kit/` is Breadslicer's kit copied as-is (never edit it here; resync with
  `scripts/sync_breadslicer_kit.sh [SoulCrafted-Slicer dir]`). Use its `Theme` tokens, never raw colours; the 3D view's
  clear colour, plate and model colour in `apps/gui/src/render.rs` / `geometry.rs` mirror Breadslicer's `plate.wgsl`
  and `mesh_render.wgsl`. Don't name a root callback `pointer`-like words used as enum shorthands (`mouse-cursor:
  pointer` then fails): write `MouseCursor.pointer` in `main.slint`.
- Printer-safety check (exit 1 = do not print): `nudl check <file.gcode.3mf|.gcode>...`; `nudl slice` runs it on its
  own output (skip with `--no-check`).
- Compare with Bambu Studio: `nudl compare <bambu.gcode.3mf> <nudl.gcode.3mf> [--strict] [--rounding MM]` (must-match
  items, metrics, per-layer material; `--rounding` lets start/end lines differ in their numbers by MM, and Klipper's
  `EXCLUDE_OBJECT_DEFINE` by its centre only). Slice nudl with the same plate (`--bed cool` for the CLI oracle).
- Parity gate, every machine preset of every vendor vs Bambu's CLI (Benchy + tree-supported shelf, each with the
  machine's default process and filament): `python -I scripts/parity_all_machines.py [--workers N] [--only RE]` →
  `.local/parity/{table,summary}.md`; a full run rewrites `profiles/offered.txt`, the machines the app offers (only
  those that pass). Bambu Studio 02.07 slices only `marlin` and `klipper` flavors (its own RepRapFirmware profile is
  refused). Debug the estimate with `NUDL_PLANNER=nudl` (nudl's own planner), `NUDL_TIMES=1 nudl slice` (per feature) and
  `ESTIMATE_PROGRESS=1` on `crates/gcode/examples/estimate.rs` (our time at the file's own `M73` marks).
- Benchmark (slice + export, best/median of N): `nudl bench <model> --runs 7`. Benchy reference: ~240 ms vs Bambu Studio ~3.8 s.
- Seams vs Bambu: `python -I scripts/seam_points.py <bambu.gcode> <nudl.gcode> [--png out.png] [--rot DEG]` (share of
  seams within 1 mm of Bambu's); where each file retracts: `python -I scripts/retraction_contexts.py <a.gcode> <b.gcode>`.
- Compare layers with Bambu visually: `python -I scripts/compare_layers.py <a.gcode> <b.gcode> <out.png> <layer> ...`
  (draws Bambu's G2/G3 arcs; Bambu has arc fitting on).
- Per-feature volume vs the oracle: `cargo run --profile quick-release -p nudl-engine --example bench`;
  full export vs oracle numbers: `cargo run --profile quick-release -p nudl-gcode --example benchy`.
- LAN printing (`crates/send`): `nudl printers discover|add|list|remove`, `nudl send <file.gcode.3mf>`, `nudl status
  [--watch]`; saved printers in `%APPDATA%\nudl\printers.json` (set `APPDATA` to a temp dir to try the CLI without
  touching yours). Its tests run the whole path against stand-in FTPS/MQTT servers (`crates/send/tests/support`); no
  real printer is needed, but nothing there proves what the A1 accepts.
- Profiles: every vendor of Bambu Studio's `resources/profiles` is built in (`profiles/system.gz`,
  `nudl_profile::system`; each name's `inherits`/`include` resolve within its vendor, BBL first for a bare name;
  resolved by `VendorDir::standard()`: the bundle always, the user's Bambu Studio presets on top, the installed BBL
  folder only for a name the bundle lacks), so every PC and the phone slice alike. Refresh it from a newer Bambu Studio
  with `python -I scripts/bundle_profiles.py` (a vendor updated in `%APPDATA%/BambuStudio/system` wins), then re-flatten
  the A1 set the oracle scripts use: `nudl profiles import bundled profiles/bbl-a1-0.4` (a test keeps the two equal;
  another checks the bundle against the installed folders; update NOTICE's versions). `nudl profiles list|defaults|
  vendor` list them, give a machine's default process and filament (Bambu's rule) and its vendor.
- Missing options take Bambu's built-in defaults (`profiles/bambu-defaults.json`, `nudl_profile::bambu_defaults`, under
  `ProfileSet::merged`): only options the A1 set defines, so A1 output cannot change. Regenerate with
  `python -I scripts/make_bambu_defaults.py` when Bambu Studio changes. A role's line width 0 is `line_width`, 0 there
  is 1.125 x nozzle (Bambu's `auto_extrusion_width`).
- The user's own presets: `nudl profiles import-file <.json|.bbscfg|.bbsflmt|.zip>...` (`nudl_profile::import`, Bambu's
  import rules) into `%APPDATA%/nudl/presets` (phone: the app's files), read before Bambu Studio's user presets;
  `nudl profiles delete-imported <kind> <name>`. The app imports through "Importar perfiles…", a drop, the phone's
  picker or "Abrir con"/"Compartir" (`App::open` routes those extensions); "Ver todos…" deletes them.
- Printers offered: `profiles/offered.txt` (`nudl_profile::offered_machines`, written by the parity gate) is what the
  pickers list, by vendor → model → nozzle (`Catalog::machines`). `nudl_profile::PRINTERS` is the one table of Bambu
  Lab's printers (model, `@BBL` tag, LAN code, serial prefix, `jpeg_camera`: X1's RTSP camera is "sin cámara"); every
  offered Bambu preset must be in it. Two-extruder printers are left out. Plates follow the model's
  `not_support_bed_type` (`BedType::supported_by`); other vendors have one bed (Bambu's Cool Plate temperatures).
  `nudl_send` refuses a package whose `printer_model` is not the printer's (`Printer::check_package`). A1 mini oracle:
  `PROFILES=<flattened A1 mini set> scripts/bambu_oracle.sh`; slice nudl with `--machine "Bambu Lab A1 mini 0.4 nozzle"`.
- Other vendors' printers (`!is_bambu_machine`: `printer_model` not "Bambu Lab…", Bambu's `is_BBL_Printer`) get a
  plain `.gcode` (thumbnail as `; THUMBNAIL_BLOCK`, Bambu's non-BBL header), never the `.gcode.3mf`, and no sending:
  the app saves/shares it and greys out "Enviar". What differs per printer is `crates/gcode/src/flavor.rs` (Bambu's
  `GCodeWriter` per flavor: no M981/M1003, `M201`-`M205` only on Marlin, accelerations clamped to the machine's,
  per-feature jerk, lift window `retract_lift_above/below`, `retract_before_wipe`, first-layer temperatures when the
  start G-code lacks them, Klipper's `EXCLUDE_OBJECT_*` for a one-object plate, the timelapse at the layer change on a
  non-i3 printer). Every printer is timed as Bambu's `GCodeProcessor` (`planner::plan_bambu`, its
  `process_G1`/`process_G2_G3`: exact on a printer without z-hops) and counts layers with Bambu's running sum. A
  change that must leave the A1 output alone: `scripts/pinned_md5.sh > before`, change, `scripts/pinned_md5.sh | diff before -`.
- Bridge daemon (`crates/bridge`, one MQTT connection per saved printer, shared by every client): `nudl bridge
  [--port N] [--relay URL|none] [--no-remote] [--no-tray]` (console), `nudl bridge install|uninstall|stop|status|pair|
  devices|revoke|relay|remote on|off`, `nudl remote [--via iroh] status|watch|send|pause|resume|stop|control|files|download|
  delete|reprint|camera` (`nudl bridge help`). `cargo build -p nudl-cli` also builds `nudl-bridge.exe` (same daemon,
  no console window: what login starts). Protocol: `crates/bridge/src/protocol.rs` (versioned JSON; additive changes
  only within a version) in `frame.rs` frames; a transport is a listener calling `session::serve`. Local transport:
  `127.0.0.1:47118` only, port and token in `%APPDATA%\nudl\bridge.json`; log `%APPDATA%\nudl\bridge.log` (rotated,
  codes redacted). Remote transport: iroh (`crates/bridge/src/remote/`), see the rules below. Who is connected:
  `sessions` request (local clients past `hello`, each device's iroh connection with relay/rtt); `nudl bridge status`.
- The bridge's tray (`crates/tray`, Windows only; `nudl-bridge.exe` and `nudl bridge` unless `--no-tray`): a client of
  the daemon's local API on its own thread (a failure there is logged, the daemon goes on). Icon and menu: `tray-icon`;
  panel: Slint's software renderer, window made on open and dropped on close, the app's kit imported from
  `apps/gui/ui/kit/`, texts in `crates/tray/ui/strings.slint`. Pairing logic shared with the app's dialog:
  `nudl_bridge::pairing`. Screenshot: `NUDL_TRAY_SHOT=<dir>` opens the panel and saves `tray-panel.png`
  (`SLINT_SCALE_FACTOR=1.5` for 150 %). Try it on a dev bridge: `APPDATA=<tmp>` and `--port 47119`. New icons land
  in Windows 11's tray overflow (^) until the user drags them out.
- The phone's side of the bridge must keep building for Android: `cargo check -p nudl-bridge --no-default-features
  --features remote --target aarch64-linux-android` (NDK env as `scripts/build_android.sh`). Features: none =
  protocol + `Client`, `remote` = iroh client + pairing, `daemon` (default) = everything; gate daemon-only code.
- Try the remote path from this PC as a phone would: `nudl remote pair --local` (pairs a key kept in
  `%APPDATA%\nudl\remote-device.json`), then `nudl remote --via iroh status|camera --seconds 10|files`.
- The phone's Impresoras tab (`apps/gui/src/remote.rs`: one worker thread owns the `RemoteClient`; `ui/remote.slint`)
  runs on the desktop too: `nudl-gui --pair <ticket>` (phone layout, key in `%APPDATA%\nudl\remote-phone.json`);
  with `--screenshot <dir>` it takes live `phone-live-*.png` shots (read-only; send, pause and stop only when
  `NUDL_REMOTE_SHOT_SEND=<serial>`). Without a printer: `cargo run -p nudl-bridge --example standin_bridge` prints a
  stand-in's ticket (run the GUI with `APPDATA` set to a temp dir). The desktop pairs phones from the printer dialog
  ("Vincular celular", `src/pairing.rs`; its `pair.png` shot asks the running bridge with `NUDL_PAIR_SHOT_LIVE=1`). On the phone the QR's `nudl://pair` link reaches Rust through
  `files/pair-ticket`; try it with `adb shell am start -a android.intent.action.VIEW -d '<ticket>'`. "Leer QR" is the
  app's own scanner (`src/scan.rs`, `ui/scan.slint`): Camera2 in `QrScanner.java`, frames into Rust through natives that
  `android.rs` registers (NativeActivity never calls `System.loadLibrary`, so name lookup fails), decoded with `quircs`
  (rqrr misses blurred frames); the desktop's `--phone` decodes a picked PNG/JPG; shots `phone-scan-*.png`. With the screen
  off Android cuts the app's network (Doze): test pairing and the live tab with the phone awake and nudl in front.
- How many MQTT clients a printer takes: `cargo run -p nudl-send --example mqtt_clients -- [N] [seconds]` (read-only).
- Web corpus for nudl.synrgs.tech: `web/` (format: synrgs-web's CORPUS.md; `web/rules.md` rules over everything,
  everything there is public). Speed vs Bambu: `python -I scripts/web_bench.py <repo> <nudl.exe> <out> 7 [models dir]`
  on an idle PC (→ `web/data/bench.json`); replay data: `scripts/web_toolpaths.py <benchy.gcode> <out.json>`.
  Screenshots for it: run the app with `APPDATA` set to an empty temp dir (no saved printers or presets show).
- Roadmap: one Markdown issue per file in `docs/issues/` (index and the LAN send test guide in its README); close one by
  deleting its file in the fixing commit. To GitHub: `python -I scripts/issues_to_github.py --repo OWNER/REPO [--yes]`.

## Rules

- Geometry is integer nanometres (`nudl_geom::SCALE`); convert to mm only at the G-code writer.
- Clipper2's `offset` takes its orientation from the lowest ring: a zero-area sliver there (intersections leave them)
  turns an opening inside out and empties it. Drop tiny rings before offsetting a boolean's result.
- Compare against the Bambu oracle (filament grams, estimated time, per-layer paths) before calling a change done.
- `libs/` are Breadslicer crates: change them freely, and list each change in `libs/README.md`.
- Bambu Studio's CLI accepts our flattened profiles only with `"from": "system"` and `"type"` set (the oracle script does it).
- The user's own Bambu Studio presets live in `%APPDATA%/BambuStudio/user/<account id>/{machine,process,filament}`;
  `VendorDir::standard()` reads them before the system profiles (a user preset `inherits` a system one, never another
  preset) and compatibility follows the inherited system profile. Slice with them: `nudl slice <model> --process "<name>"
  --filament "<name>" [--machine "<name>"]`; the GUI pickers list the compatible ones from the start.
- Machine limits: Bambu's GUI writes the profile's (A1: `M201 X12000 Y12000`, `GCode.cpp` `print_machine_envelope`);
  its CLI clamps x/y/travel to 6000 from `resources/profiles/BBL/cli_config.json` (`cli_safe_acceleration_*`), so every
  `bambu_oracle.sh` oracle has 6000 by design. nudl follows the GUI; to compare times with a CLI oracle slice with
  `--set machine_max_acceleration_x=6000 --set machine_max_acceleration_y=6000` (Benchy oracle: also `--bed cool`).
- `--set` and the GUI's overrides go through `RawConfig::set_text`: on an array option `a,b` is one entry each, one
  value fills every entry. `nudl check` errors on zero/absurd `M201`/`M203`/`M204`/`M205` (`bad-machine-limit`).
- Gap fill's medial axis is the chordal axis of a constrained Delaunay triangulation (`spade`), not Voronoi:
  `boostvoronoi` matched Bambu but cost ~435 ms CPU per Benchy. Keep new geometry within a few ms per stage.
- Seams are Bambu's SeamPlacer (`crates/engine/src/seam.rs`): visibility by ray casting on the decimated mesh, run
  beside slicing (`rayon::join` in `slice`). Walls print in Bambu's `traverse_loops` nesting order (`ordering.rs`).
- `wall_sequence` (legacy `wall_infill_order` mapped in `crates/profile/src/walls.rs`): classic reorders the
  `traverse_loops` list (`Walls::print_order`; also outer first on layer 0 under an outer-only brim), Arachne in
  `island_walls`. Bambu's seam placer ignores it. Outer first exposes gaps the default hides: corner gap fill is one
  piece where Bambu splits it (more retractions after the inner wall), and with 3+ Arachne walls ~40% of open lines
  run the other way.
- Fuzzy skin (`crates/engine/src/fuzzy.rs`) runs on the walls right after they are made (classic loops and Arachne
  walls) and is seeded, so slices repeat; with fuzzy on, walls get no overhang degrees (Bambu's rule).
- Fill patterns are a line-by-line port of Bambu's `Fill/` in `crates/engine/src/fill/` (`rectilinear.rs` is
  FillRectilinear: monotonic + ant colony, zig-zag graph, multilines; keep its quirks). Patterns are anchored at each
  object's bbox centre (`fill_origins`), never the bed origin. `infill.rs` picks the pattern per surface kind as
  Bambu's `group_fills`; each region is a `FillGroup` (monotonic/concentric keep their order). Gap fill is chained with
  the infill (Bambu's `thin_fills`). A pattern nudl lacks is never silent: `nudl_engine::substitutions` warns (CLI,
  app note) and `record_substitutions` writes the pattern used into the package. Check patterns against the oracles
  in `.local/research/infill/oracle/box80-<pattern>-15` with `nudl slice ... --set sparse_infill_pattern=<p>`.
- Lightning (`fill/lightning/`) is Bambu's generator, one per object in object-centred coordinates, built inside
  `bridge_over_infill` (it needs the bridge candidates; the bridges anchor on its lines). Keep its quirks: the
  argument-swapped `lineSegmentPolygonsIntersection`, MSVC's `stable_sort` of the samples (non-strict comparator; Rust's
  sort may panic on it), `rand()` as MSVC's LCG from seed 1 per filled region. The hybrid tree's lightning base is the
  same generator (`Generator::for_support`). Oracles: `box80/cyl/lid/tee-lightning-*`, `.local/oracle/benchy-lightning`,
  `benchy-lightning-user` (the user's 5% preset), `{mushroom,shelf}-hybrid-lightning`; sparse within about ±12%.
- `sparse_infill_pattern=zonal` is nudl's own pattern (no Bambu oracle; design in
  `.local/research/infill-perfecto/REPORT.md` §4): `crates/engine/src/fill/zonal.rs`. Kagome core (tri-hexagon's lines,
  same trace every layer) + pre-roof: T-1 (solid 1 layer up) only lines every 2 mm at 150 mm/s, T-2 core + lines every
  4 mm at 100 mm/s, both along the layer's internal solid direction, so the bridge above runs across them. Zones are
  `LayerSurfaces::preroof_t1/t2` (`surfaces::classify`); `internal_bridges` anchors on the real zonal lines. Its speed
  limit rides `ExtrusionPath::speed_cap` into `speed_caps`; the package writes it as `tri-hexagon` for Bambu. Other
  patterns must stay byte-identical (`--gcode` cmp on Benchy + suite). Measure with
  `.local/research/infill-perfecto/scripts/gcode_metrics.py` (`roof_span_max_mm`, last sparse layer only).
- Ironing (`ironing.rs`) is appended to its island's fill and `order_layer` prints it last; `adaptive_layer_height=1`
  uses `layers::plan_adaptive` (Bambu's variable layer height tool) on Bambu printers only (`adaptive_layers`): Bambu
  Studio never adapts from the flag, and other vendors' stock processes set it.
- The engine works per object where Bambu does: callers that merge a plate pass its objects to
  `nudl_engine::slice_plate(mesh, &[PlateObject], cfg)` (`slice()` is the one-object case). The auto brim is sized per
  object, and `SlicedPrint::leveling_bounds` (Bambu's `first_layer_projection`) is the A1's G29 area.
- Classic outer wall = plain offset, no opening (Bambu with `detect_thin_wall` off); narrow, short islands get Bambu's
  thinner outer line. Elephant foot compensation is Bambu's width-aware port (`elephant_foot.rs`), not a uniform shrink.
- Slices are closed by `slice_closing_radius` (0.049 mm, Bambu's `make_expolygons`): the object, its negative volumes
  and modifiers, not support enforcers/blockers (`layers::close_slices`). Without it slivers beside a wall became
  islands of their own, which the trees took for sharp tails (Benchy along Y grew 2 extra trees from the bed).
- Per-path lists in `LayerToolpaths` (`speed_caps`, `overhang_degrees`) stay parallel to `paths`: pad them whenever
  paths are put in front (`pad_front` / `insert_zeros` in `crates/engine/src/lib.rs`).
- Cooling is Bambu's CoolingBuffer model (`cooling_time` in `crates/gcode/src/writer.rs`): layer time = length/feed
  with no acceleration, slowdown caps the fastest extrusions first; G-code blocks (the timelapse) are timed from where
  the head is (their first move counts). The A1 timelapse goes between the first island's walls and its infill
  (`is_island_fill`), not at the layer end; it is part of the header's model time, as in Bambu. Every layer gets one, the
  last too: the A1's end G-code waits for its frame (a print without it stalled at the last layer, heaters on;
  `nudl check` errors `timelapse-layers`).
- The app ends 15 mm above the print, then parks (`WriterOptions::end_lift`, CLI `--end-lift MM`): it rewrites the machine
  end G-code's big `max_layer_z + N` lift (A1: +100 at 10 mm/s). The CLI keeps Bambu's by default, so oracles compare.
- Wall loops split by overhang get Bambu's speed ramps (`smooth_speed_discontinuity_area`, `crates/gcode/src/smooth.rs`)
  plus nudl's own settling of pieces under 1 mm (never faster than both neighbours). The writer prints a smoothed path
  as its pieces at the same path index (multi-filament runs refer to path indices). Short travels into outer/overhang
  walls use `travel_short_distance_acceleration` (M204 S250), as Bambu.
- Arc fitting (`crates/gcode/src/arc.rs`) is Bambu's ArcFitter, quadratic (cubic when the middle circle fails) in a
  run's points: keep its output byte-identical (compare `--gcode` before/after) and its work bounded by the input's point
  count; it runs per path in parallel.
- A 3MF's filament changes by height (`custom_gcode_per_layer.xml`, `nudl_model::filaments::read_3mf_colours`) apply
  when the plate prints with one filament (`nudl_gcode::multi::split_by_height`); colour painting is not supported and
  is told.
- Painted supports: `crates/paint` is Bambu's `TriangleSelector` (strings, brushes, fills; its crate doc is the API).
  A 3MF's `paint_supports` rides `MeshMetadata::support_paint` into `Object::support_paint` (per face of the object
  mesh; mirrored parts are rewritten with `PaintData::with_reversed_winding`). Callers turn it into bed-space
  triangles (`nudl_model::support_facets_by_slot` / `mesh_support_facets`) for `nudl_engine::slice_plate_painted`;
  `support/paint.rs` slices them per layer (`PaintLayers`, what every support generator reads) and `overhangs.rs`
  applies Bambu's rules. Enforcers with supports off are told (`support_paint_note`), never silent. Test projects:
  `scripts/make_paint_models.py` (paint-* oracles in `oracle_suite.sh`); check a real project's strings with
  `cargo run --profile quick-release -p nudl-model --example paint_roundtrip -- <file.3mf>`.
- A setting nudl does not apply is never silent: one table, `nudl_profile::unsupported::UNSUPPORTED` (key, values,
  what is printed instead; implementing a feature = deleting its row). `nudl_engine::not_applied` (table + missing
  patterns) feeds the CLI's warnings, the app's notes, `record_substitutions` (the package says what was printed) and
  `WriterOptions::not_applied` (a `; not applied by nudl:` header line, which `nudl check` reports as
  `setting-not-applied`). Bambu's `Print::validate` for one extruder is `nudl_profile::validate`: a `Refusal` stops the
  slice with Bambu's reason (its CLI returns -51), a `PrintWarning` is told. The default A1 must hit no row (a test);
  rows its own profile triggers (`pre_start_fan_time`) stay out, or every slice would warn and the output change.
- Brim ears: Bambu prints them only at points placed with its gizmo (`Metadata/brim_ear_points.txt`); with none it
  prints no brim at all (checked with its CLI). nudl deliberately prints an outer brim instead, with or without points,
  and says so as a not-applied row (#56 brings real ears).
- Meshes the slicer refuses are repaired on opening (`nudl_model::repair_for_slicing`, mesh-core's repair: flips,
  holes, degenerate and repeated faces), in every loader (STL, OBJ, 3MF, `.bread`); a mesh `is_sliceable()` already
  is never touched. Bambu runs admesh on STL only and closes holes per layer instead; on the generated broken cubes
  (`crates/model/src/tests_repair.rs`, `crates/gcode/tests/import_and_settings.rs`) both give the sound cube's output.
  A repair that changes the faces (not just flips) drops the object's support paint (`Repaired::rebuilt`).
  When Caliper is installed (SynrgStudio's repairer; never shipped or installed by nudl), the mesh goes to its
  `caliper-cli repair` first (`crates/model/src/caliper.rs`, Breadslicer's port) and its mesh is kept only if it
  slices. Off in the library (tests never see it); the app and `nudl slice` turn it on (`--no-caliper`); not on
  Android. Try the installed one: `cargo test -p nudl-model caliper -- --ignored --nocapture`.
- `.bread` (Breadslicer's format; crates.io `bread-format` 0.5 = spec v2) opens through `nudl_model::bread`, which
  `load_objects_noted` and `load_on_bed_volumes` pick by extension: one object per model leaf; resin supports and rafts
  (`SUPP`, `ROLE`, or Breadslicer's legacy mesh names when there is no `ROLE`), `SPRV` and `PROJ` are dropped and told;
  `HOLW` prints the solid original; `SURF` kinds 1/2 become whole-triangle enforcer/blocker paint (value >= 128).
  Spec v3 (`SURF` kind 3, `VOLM`, nudl's private chunk) slots in where the module doc says. See what nudl takes:
  `cargo run --profile quick-release -p nudl-model --example bread -- <file.bread>`. Breadslicer's sample files are the
  user's: test with them, never commit them; fixtures come from the crate's writer (`crates/model/src/tests_bread.rs`).
- Bambu's modifier parts, negative volumes and support enforcer/blocker volumes: `nudl_model::volumes` reads part
  types and settings from `model_settings.config` (+ `layer_config_ranges.xml`); only printed parts go into the mesh
  (`load_on_bed_volumes`, `Object::volumes` / `bed_volumes`). The engine's `slice_plate_volumes` (`volumes.rs`) ports
  Bambu's regions: `generate_print_object_regions` (only `nudl_profile::REGION_KEYS` apply; `"60,nil"` keeps the base
  entry), `slices_to_regions`, `Layer::make_perimeters` grouping, `surfaces::classify_regions` (multi-region shells only
  on objects a modifier reaches, as Bambu decides per object) and `infill::make_region_fills` (`group_fills` merge).
  No volumes: the old path runs untouched (`--gcode` md5s must stay identical). A region slower than the plate gets
  `speed_cap`s (a faster one is not applied). Objects' own settings and layer ranges are prism modifiers; object-only
  keys are told, not applied. Test projects: `scripts/make_volume_models.py` (vol-* in `oracle_suite.sh`; their
  Application must not be Bambu's: its CLI crashes on a "Bambu" 3MF without `project_settings.config`). See what nudl
  reads: `cargo run --profile quick-release -p nudl-model --example volumes -- <file.3mf>`.
  The app slices them with the CLI's `apps/cli/src/volumes.rs` (`#[path]` in `apps/gui/src/slicer.rs`, no new crate
  dependency), draws them in Bambu's translucent colours, and `save_project` writes them back (an object of
  components + `Metadata/model_settings.config` subtypes). App = CLI byte for byte only on whole-mm meshes (#41).
- Known normal-support gap with enforcers (painted or volume): Bambu's support reaches ~1.5 mm past the enforced area
  and adds layers of its own (vol-enforcer-normal: body -47%, 171 vs 115 layers); the tree support has no such gap.
- The GUI's support brush (L) is Bambu's painter gizmo: `apps/gui/src/paint.rs` (welded mesh + BVH per mesh, overlay
  in chunks of `CHUNK` faces rebuilt from `TriangleSelector::take_touched`, undo `History`) and `app/paint_mode.rs`
  (mouse, panel). `Object::support_paint` is written on mouse up only; that is what slices again. Ctrl+S saves the
  plate as a 3MF (`nudl_model::save_project`, `paint_supports` per triangle); Bambu reads those from any 3MF.
- Multi-filament (`crates/gcode/src/{multi,toolchange,tower}.rs`, `writer/multi_state.rs`): each slot's meshes are
  sliced alone and merged in Bambu's order (`solve_extruder_order_with_forcast`, first layer in slot order); the change
  is the machine's `change_filament_gcode` (flush = matrix x multiplier - `grab_length` x 2.4, >= 100 mm³, split in
  135 mm³ `flush_length_N`). Used filament and time follow Bambu's estimator: only `FLUSH_START`..`FLUSH_END`
  extrusion counts (its first `nozzle_volume` to the old filament), heating waits are not timed, load+unload time is.
  The flush matrix is Bambu's (`crates/profile/src/flush.rs` + `profiles/flush/flush_data_standard.txt`). The tower is
  a plain square (no rib walls), sized like `plan_tower_new`; the A1 purges the colour into the chute.
- Custom G-code is timed as Bambu's `GCodeProcessor` (`estimate_text` in `writer.rs`): moves and dwells, `G28` as a
  move to 0, `G29` inside `M622 J1` = `machine_prepare_compensation_time` (A1: 260 s of leveling), a `T<n>` = load
  (+ unload after the first) time, never heating waits. `M73 R` is Bambu's `int((t + 0.5) / 60)`, and progress lines run
  through the start and end G-code. Cube oracle: 8m 43s vs Bambu 8m 40s (the A1 took ~6 min to prepare).
- Retraction follows Bambu's `GCode::needs_retraction` (`crates/gcode/src/travel.rs`); remaining extra retractions
  come from path structure (sparse lines not linked along walls), not from the rule.
- The binaries use mimalloc (`#[global_allocator]` in apps/*/src/main.rs, `apps/gui/src/android.rs` for the APK):
  ~15% faster slicing; keep it in new binaries.
- Overhang speed limits travel to the writer in `LayerToolpaths.speed_caps`. The A1 profile has one wall on top
  (`only_one_wall_top`): the topmost layer is outer wall only, so a cube test expects no inner wall there.
- A new failure mode the printer could hit gets a check in `crates/check` (and a test in `gcode.rs`), not just a fix.
- LAN protocol facts (from Bambu Studio's source and printer config, ha-bambulab, OpenBambuAPI): A1 upload to the FTP
  root (= SD card, `ftp_folder: "sdcard/"`), start with `project_file` and `url: file:///sdcard/<file>`, bed type from
  `Metadata/plate_<n>.json`, reports are deltas after `pushall`, HMS code = Bambu Studio's `get_long_error_code`.
  Starting prints from third-party software needs LAN Only + Developer Mode on the printer (A1 firmware >= 01.05).
  Never log or print the access code (`Printer`'s `Debug` hides it). The FTP data connection does TLS after `STOR`'s
  150 reply and resumes the control session (one `TlsClient` per server); keep that order.
  The A1's certificates (FTPS and MQTT) are X.509 v1, which webpki refuses (`UnsupportedCertVersion`): `tls.rs` pins
  the leaf and checks handshake signatures against its SubjectPublicKeyInfo alone; never hand the leaf to webpki.
  The A1's FTP server takes each TLS record as one command: write a command and its CRLF in one write, or it answers
  the lone CRLF with a 332 and every later reply shifts. It never sends close_notify on the data connection: end it
  with `tls::finish_sending` (no read) and drop it only after the 226. `tests/support` mimics both, over TLS 1.2 as the A1.
  Send defaults: leveling and vibration calibration on, timelapse and flow dynamics calibration off (Bambu's A1 dialog,
  except vibration, which Bambu always sends off)
  (`--timelapse`, `--flow-cali`; the app's flow switch turns itself off after a send: it is for a new filament).
- Without Developer Mode, prints go through Bambu Connect (`nudl send --connect`, GUI "Enviar con Bambu Connect",
  `crates/send/src/connect.rs`): its only third-party entry is the `bambu-connect://import-file` URL (Bambu wiki,
  "third-party integration"), which opens its window with the file; the user presses Print there (no headless mode).
  Connect refuses printers in Developer Mode. Never sign printer commands ourselves (Bambu's key is not ours to use).
  Connect silently refuses ("Import" does nothing) a package whose `project_settings.config` lacks Bambu's options or
  types a list option as text: the package starts from `crates/bambu/data/project_defaults.json` (regenerate with
  `scripts/make_project_defaults.py` from a fresh single-filament oracle when the Bambu version changes).
- The A1 takes 4 LAN MQTT clients at once (measured, firmware 01.07.02.00); a fifth gets TCP but never a TLS
  handshake answer (a timeout, not a refusal), and connections already open stay. Bambu Studio and Handy count. The
  bridge holds 1 per printer and sends every command and print start over it (`Monitor::control`/`start_print`;
  `--start-separately` brings back a short 2nd session per print); the app goes through the bridge when
  `bridge.json` answers, else directly. An idle A1 sends a delta every ~2 s; the monitor pings every 20 s and drops a
  connection silent for 60 s (a Wi-Fi drop leaves it open), then reconnects 1 s → 60 s.
- The A1's LAN camera (TLS on 6000, `nudl_send::camera`) works with no setting changed (fw 01.07.02.00): ~0.4 fps
  of 1536×1080 JPEG, ~100 KB each, while idle (`cargo run -p nudl-send --example camera_rate`, read-only). The bridge
  opens one per printer for all viewers and caps relayed viewers at `RELAY_MAX_FPS`.
- Printer commands (#18) are Bambu Studio's payloads (`DeviceManager.cpp`, `DeviceCore/`): MQTT commands only where
  the printer's `fun` bits offer them (32 homing, 38 axes, 39 bed temp), else `gcode_line`; the A1 is `printer_arch:
  i3`, so Y/Z jog inverted. The daemon refuses moves and filament changes while printing.
- The bridge never gives clients an access code or a printer's IP, its TCP port binds only `127.0.0.1` and needs
  `bridge.json`'s token in `hello`. The outside comes only through iroh (1.5, ring): paired keys only
  (`bridge-peers.json`, refused in an `after_handshake` hook; the file is watched, revoking closes the device),
  pairing on its own ALPN with a single-use 10-min secret from `nudl bridge pair` (QR, never printed as text). No
  discovery: one pinned relay (`remote::DEFAULT_RELAY`, n0's us-east; `bridge-settings.json`) travels in the ticket.
  The daemon's iroh key is `bridge-key`, user-only (`secret_file`: icacls). The core is blocking threads (no Tokio);
  iroh runs on its own runtime and each QUIC stream is a blocking session (`StreamReader/Writer`: build
  `tokio::time::timeout` inside `block_on(async {..})`, it panics outside a runtime).
  Login start is the `HKCU\...\Run` value `nudl-bridge` (`reg.exe`, no admin) running `nudl-bridge.exe`, not a Task
  Scheduler task (by default it is killed after 72 h and does not start on battery).
- Bambu's CLI arrange turns long parts so they run along Y on the A1 (`align_to_y_axis` for bed slingers): test models
  are generated already along Y, or the oracle and nudl see different orientations.
- `support_style` resolves as Bambu's `SupportParameters` (`support::generator`): `default` + tree is the *organic*
  tree (`TreeSupport3D.cpp`, `support/tree.rs`), but hybrid with `adaptive_layer_height` or `support_top_z_distance=0`;
  `tree_slim`/`tree_strong`/`tree_hybrid` are `TreeSupport.cpp`, ported line by line in `support/hybrid/`. Those print
  on support layers of their own height (`independent_support_layer_height`, up to the nozzle's max layer height),
  merged with the object's by `print_z` (`merge_tree_layers` in `lib.rs`). The port runs in object-centred
  coordinates as Bambu (its integer rounding, e.g. `smooth_filter`, depends on them), and its offsets drop vertices
  closer than 0.5% of |delta| first (Bambu's Clipper `ShortestEdgeLength`), or repeated round offsets blow up.
- Benchy oracles run along Y (CLI arrange) while the STL runs along X: to compare supports, slice the oracle package
  itself (`nudl slice .local/oracle/<name>/oracle.gcode.3mf ...`).
- Support speed work must not change output: compare `md5sum` of `nudl slice ... --gcode` before/after on the
  support models, built from the same base commit. Volumes are precalculated per radius only up to Bambu's
  `radius_until_layer`; anything else is built lazily per layer (`OnceLock`), so results never depend on what was
  precalculated.
- Known tree-support gap (body +13–33% vs Bambu, all above layer 1): Bambu's top support layer already holds ~3–5×
  fewer, merged islands (shelf: 39 vs ~180 tips). The organic smoothing is a line-by-line port and is not the cause;
  look at tip sampling / the first propagation step.
- `nudl-check` flags `support-floating` (support with nothing within 2 mm on the 2 layers below; G2/G3 sampled along the
  arc). Bambu's own trees pass it; keep it that way when changing the check.
- Several agents may share this checkout: a plain `git commit` takes whatever is staged, others' files included. Commit
  right after staging; for a file someone else is also editing, stage only your version (`git hash-object -w` of HEAD
  plus your edits, then `git update-index --cacheinfo`). When their work in progress breaks the build or clippy, check
  yours in a detached worktree of HEAD (`git worktree add --detach <dir> HEAD`, copy your files in).
- `.local/` is private scratch (models, oracles, benchmarks); never commit it.
