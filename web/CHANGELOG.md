# Changes to nudl's corpus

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
