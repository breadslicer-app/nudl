---
title: Why it is built the way it is
status: stable
updated: 2026-12-09
---

Each choice that shaped nudl, why, and what was turned down. Numbers in backticks are facts in `facts.toml`.

## A port of Bambu Studio, not a new engine

nudl's engine is Bambu Studio's (02.07.01.62), ported to Rust function by function: slicing, walls (classic and
Arachne), seams, fills, supports, brims, the G-code writer, the cooling model and the time estimate, and Bambu's
printer profiles and G-code templates as they are.

- **Why:** A1 owners already trust what Bambu Studio prints. A new engine would have to earn that trust print by print;
  a port can be checked against the original before anything reaches a printer.
- **The method is the oracle.** `scripts/bambu_oracle.sh` slices a model with the installed Bambu Studio's own command
  line and the same profiles; `nudl compare` lines the two packages up: what must match (printer, nozzle, filament,
  plate, layer count, start and end G-code) and what changed (time, grams, travel, retractions, volume per feature,
  material per layer). `scripts/oracle_suite.sh` runs it over `oracle_cases` cases (Benchy, brims, every support
  style, Arachne, painted supports, modifiers). A change is not done until the oracle says so.
- **Quirks are kept on purpose.** Several of Bambu's passes depend on the order of a C++ `std::list`, on a hash set's
  iteration order, on MSVC's `rand()` sequence or on MSVC's `stable_sort` with a non-strict comparator. The port
  mirrors them, because "cleaner" code would print something else.
- **Turned down:** writing a slicer from scratch (no reference to be checked against); calling Bambu's C++ library
  from Rust (it brings Boost, TBB, CGAL and OpenVDB, a large C++ build to carry to Android, and keeps C++'s memory
  bugs).
- **Where nudl departs, it says so:** gap fill's medial axis is a constrained Delaunay triangulation (`spade`) instead
  of Bambu's Voronoi diagram, because the Voronoi version matched Bambu but cost about `voronoi_gap_fill_ms` ms of CPU
  per Benchy; and the app ends a print 15 mm above the part before parking, where Bambu's A1 end G-code climbs 100 mm
  at 10 mm/s (the command line keeps Bambu's, so oracles compare).

## Rust

- **Why:** speed close to C++ without its memory bugs; one language from the geometry kernel to the phone's
  interface; Cargo builds the same code for Windows and Android (`aarch64-linux-android`) with no second toolchain
  for the engine.
- **Geometry in integer nanometres.** Coordinates are integers (as in libslic3r), converted to millimetres only when
  the G-code is written, so offsets and booleans are exact and repeatable.
- **Clipper2 in Rust** (`clipper2-rust`), not the C++ library: no C++ in the engine.
- **mimalloc** as the allocator: about 15% faster slicing.
- **Turned down:** C++ (Bambu's own language; the port would have been shorter, the Android build and memory safety
  much harder).

## Slint and wgpu for the interface

One interface codebase (`.slint` files) for the desktop and the phone, drawn by Skia on the app's own wgpu device,
which also draws the 3D plate and the toolpaths.

- **Why:** one Rust program for both platforms, no bridge to another language, the GPU for both the interface and the
  preview (Direct3D 12 on Windows, Vulkan on Android), and an installed app of `install_mb` MB.
- **Turned down:**
  - Qt: C++ and its own build, with Rust behind a binding layer;
  - Electron or a web view: a browser per app, no Android build, and the 3D view in WebGL far from the engine's data;
  - Flutter: Dart plus a foreign-function layer to the Rust engine, two languages for one app;
  - wxWidgets, Bambu Studio's toolkit: no Android.
- **Its cost:** Skia-on-wgpu has no OpenGL ES path on Android, so the app needs Vulkan (Android 10 and later).

## Slicing on the phone, with no cloud

The APK carries the whole engine and every Bambu system profile; a model is sliced on the phone in the same code as on
the PC.

- **Why:** the model never leaves the phone to be sliced (privacy), it works offline and on a phone with no PC nearby,
  and there is no server to pay for or to keep running.
- **Turned down:** slicing on a server (a cost per slice, an account, the user's models on someone else's machine);
  slicing only on the PC and remote-controlling it (the phone would be useless without the PC).

## A daemon on the PC between the phone and the printer

- **Why:**
  - Bambu's LAN mode needs a peer on the printer's network; a phone away from home is not on it, a PC is.
  - The A1 takes only `a1_mqtt_clients` LAN MQTT clients at once; one shared connection per printer serves every
    client.
  - The printer's access code and IP never leave the PC; the phone holds only its own key.
  - The PC checks every job before it reaches the printer.
- **Turned down:** the phone talking to the printer directly (only works at home, every phone holds the access code,
  more MQTT clients); Bambu's cloud (the printer's data and jobs go through Bambu's servers, and LAN-only printers
  are not reachable at all).

## iroh for remote access

QUIC between two keys, a direct path punched through the NATs when possible, and a relay when not.

- **Why:**
  - nothing to configure on the router, nothing to install besides nudl;
  - end-to-end encryption between the phone's key and the PC's key: the relay forwards encrypted packets it cannot
    read;
  - a relay fallback, so the phone always gets through (mobile data, hotel Wi-Fi, carrier NAT);
  - a Rust library that builds for Android and Windows.
- **One pinned relay and no discovery.** The daemon registers at one of n0's public relays (`relay_host`) and the
  ticket carries it, so the ticket alone finds the PC: no DNS or discovery service is involved.
- **Turned down:**
  - a central server or cloud of nudl's own: someone else's computer in the middle, an account, a running cost;
  - port forwarding: router settings, an open port on the internet, breaks behind carrier NAT;
  - a VPN such as Tailscale or ZeroTier: a second app and account to install and configure on both sides, and the
    phone on the user's whole network instead of on one daemon.

## Pairing with a QR code and a single-use ticket

- **Why:** pairing happens once, in front of the PC: scan, done. The ticket is `pairing_secret_bits` random bits, good
  for `pairing_ttl_min` minutes, once, and `pairing_max_failures` wrong tries cancel it; after that the phone is known
  by its key and there is no password.
- **The secret is never shown as text** and never logged: only the QR's pixels go to the window.
- **Turned down:** typed codes or passwords (short ones can be guessed, long ones are not typed on a phone); accounts.

## The daemon's details

- **Blocking threads, not async:** the daemon's own code is plain threads; iroh runs on its own runtime behind a
  blocking stream. Easier to reason about, and nothing else needs async.
- **Start at login from the user's `Run` registry key:** no admin rights. A Task Scheduler task was turned down:
  by default it is stopped after 72 hours and does not start on battery.
- **The printer's certificate pinned on first use:** the A1's TLS certificates are self-signed X.509 v1, which the
  usual verifier refuses. nudl pins the leaf's SHA-256 and still checks each handshake's signature against it, rather
  than turning verification off.
- **Never sign printer commands with Bambu's key.** Without Developer Mode, nudl hands the file to Bambu Connect (the
  route Bambu documents for third-party software) instead.

## All of Bambu's profiles, bundled

Bambu's whole BBL system set, `profiles_total` printer, process and filament profiles, minified and gzipped into
`profile_bundle_kb` KB inside every binary.

- **Why:** these are the profiles Bambu tuned and its users know by name; they are AGPL-3.0 like nudl; and every PC
  and phone then slices the same way, with or without Bambu Studio installed.
- **Turned down:** nudl's own profiles (untested on real printers, unfamiliar names); reading them only from an
  installed Bambu Studio (no phone has one).

## Offer only what matches Bambu Studio

Every system profile is bundled, but the pickers offer only the printer + nozzle combinations whose output passes a
parity gate against Bambu Studio's own command line (`machines_offered`, `notes/parity.md`).

- **Why:** the promise is Bambu Studio's output; a printer that is in the bundle but prints differently would break
  it quietly. A combination that fails is held back (0.3.0 holds back the A1 0.2 mm and the 0.8 mm nozzles that 0.2.1
  offered) until it passes.
- **Other vendors' printers get one filament and a plain `.gcode`:** filament changes are the A1's logic and were not
  measured elsewhere, and nudl sends only to Bambu printers.

## Opening a file never changes the user's profiles

A 3MF's printer, filament and process (a MakerWorld project's, for example) are never loaded, and nudl does not ask:
the plates, objects, painting, modifiers and per-object settings are read, the user's own choice of profiles stays.

## A safety check on every output

`nudl check` reads the finished package as the printer would and refuses what could fail or damage a print (extrusion
outside the bed or in the air, cold extrusion, absurd machine limits, a missing timelapse frame the A1 waits for at
the last layer). The app, the command line and the daemon all run it; a new failure mode gets a check, not just a fix.

## AGPL-3.0-or-later

- **Why:** Bambu Studio is AGPL-3.0, so a port of it is too; Breadslicer's crates and kit are AGPL as well. The source
  is public and every user can rebuild what they run.

## Installed from GitHub releases

- **Windows:** an Inno Setup installer, per user, no admin rights (`PrivilegesRequired=lowest`), with the daemon, the
  command line and the Visual C++ runtime.
- **Updates:** the app asks GitHub's releases API, downloads the asset for its platform and installs it only if its
  size and SHA-256 match the digest GitHub publishes for that asset.
- **Not on any store:** the release page is the one place to get nudl, for both platforms.

## Only the A1 and A1 mini

- **Why:** they are the printers nudl was built and tested on. Bambu's other printers differ in motion (CoreXY,
  enclosure), camera (a different stream), AMS models and start G-code, and each needs its own oracle and real prints
  before nudl can claim to support it.
- **One list:** the printers nudl offers are one table in the code (model, profile tag, LAN code, serial prefix); the
  pickers, profile matching and the send check follow it.
