---
title: Install and updates
status: stable
updated: 2026-11-27
---

Both builds are on GitHub's release page (`[project] download`), nowhere else.

## Windows

- **`nudl-<version>-windows-x64-setup.exe`** (`installer_mb` MB for 0.2.1), an Inno Setup installer in Spanish.
- **Per user, no admin rights:** it installs into the user's programs folder (`PrivilegesRequired=lowest`), and
  everything it registers is under the user's own registry keys. Installed size: `install_mb` MB (the app, the
  command line, the daemon and the Visual C++ runtime beside them).
- **Options:** a desktop icon (off by default), "open with nudl" for STL and 3MF files, and "Instalar nudl daemon"
  (the bridge, started at login from the user's `Run` key, with its tray icon).
- **Updating over an older version:** the installer first stops the daemon running from its folder (asking it to
  quit cleanly, so its tray icon goes), copies the new files and starts it again.
- **Silent install:** `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /TASKS="desktopicon,openwith,bridge"`.
- **Uninstall** from Windows' apps list; it removes the daemon's login entry.
- The installer is not code-signed: Windows SmartScreen may ask for confirmation the first time.

## Android

- **`nudl-<version>-android-arm64.apk`** (`apk_mb` MB for 0.2.1), signed with nudl's release key, Android 10 or
  later, arm64.
- Installed by opening the APK; Android asks to allow installing from the browser or file manager used.

## Updates, on both

- 4 seconds after the app starts it asks GitHub's API for the repository's latest releases (a switch turns this off;
  "Buscar actualizaciones" checks by hand).
- A newer release is offered only if it has this platform's file (`…-windows-x64-setup.exe` or
  `…-android-arm64.apk`).
- The download is checked before anything runs: its size, and its SHA-256 against the `digest` GitHub publishes for
  that release asset. A file that does not match is discarded.
- On Windows the new installer runs and replaces the app; on Android the APK goes to Android's installer (nudl asks
  once for "install unknown apps").
- Only HTTPS is used, with Mozilla's root certificates built into the app (rustls), not the system's.

## 0.2.1's files

| File | Size | SHA-256 |
| --- | --- | --- |
| `nudl-0.2.1-windows-x64-setup.exe` | 37,832,622 bytes | `3b45abbe7df43af894ce9481cc15eb30d545b93f011f6095927b416d153431ec` |
| `nudl-0.2.1-android-arm64.apk` | 21,402,218 bytes | `11f884a3a35b3ea84ea2f98cecf4024299848970b3f97ddea3417a87da3e3715` |

## Building from source

Rust (edition 2024): `cargo build --release -p nudl-gui`, then `-p nudl-cli` (built apart, so the daemon's tray
does not carry the app's renderer), on Windows; `scripts/build_android.sh` with the Android NDK for the APK;
`scripts/release.sh` for both release files. AGPL-3.0-or-later: anyone can rebuild what they run.
