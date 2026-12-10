# Changes to nudl's corpus

## 2026-12-09

- For nudl 0.3.0. `rules.md` rule 3 now says v0.3.0; the printers nudl does not offer replace "other printers", the
  P1 and X1 come with "sending not tested on a real printer", and the 0.2.1 screenshots are marked as such; rule 5
  says the `parity_*` numbers are 0.2.1's.
- `facts.toml`: `[project]` version 0.3.0, released 2026-12-09, English interface (Spanish second), the Bambu printers
  offered and `printers_other_vendors`; `releases` 4; the profile bundle of every vendor Bambu Studio installs
  (`profiles_*`, `profile_bundle_*`, new `profiles_vendors`); new `machines_offered` and `machines_offered_bambu`;
  `printer_nozzles` 3 (the A1 0.2 and the 0.8 nozzles held back). `installer_mb`, `apk_mb` and `install_mb` from
  0.3.0's files. The code facts and the media are still 0.2.1's (TODO for the screenshots).
- `notes/`: desktop, android, overview, limits, install-and-updates (English installer, the uninstaller gives
  MakerWorld links back, 0.3.0's files), privacy (MakerWorld downloads, the app's local files), profiles (every
  vendor, the parity gate, what the pickers offer), parity (0.2.1's table labelled, the gate), engine (per-object
  settings, variable layer height, layer pauses, other printers, the tower-less filament change), print-job, bridge,
  decisions (offer only what matches Bambu Studio; opening a file never changes the profiles).

## 2026-11-27

- First corpus, for nudl 0.2.1.
- `facts.toml`: `[project]`, `[phone]`, `[pc]`, `[brand]`; facts for the release files, the code, Bambu's bundled
  profiles, the daemon (pairing, relay, ports, camera), the phone's logged timings, parity with Bambu Studio on the
  Benchy and the recorded slice. The speed benchmark against Bambu Studio (`bench_*`, `data/bench.json`) is
  pending: `notes/performance.md` has the method.
- `notes/`: overview, print-job (the path of a job, hop by hop), desktop, android, bridge, engine, parity,
  performance, profiles, privacy, limits, install-and-updates, decisions, and wasm (draft).
- `data/`: `compare-benchy.json`, `benchy-toolpaths.json` (a real slice for the page to
  replay), `phone-log.csv`.
- `media/`: the icon and mark, five desktop screenshots, eight phone-layout screenshots, the tray panel.
- `rules.md`: the rules for the page: not Bambu Lab's (with the credits), only what 0.2.1 has, no personal data, only
  measured numbers, not on any store, the Benchy's credit and the made-up printer states.
