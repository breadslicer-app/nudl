"""nudl vs Bambu Studio's command line on the same models and profiles, for the web corpus (web/data/bench.json).

For each model: `nudl bench <model> --runs N` (slice + export inside one process), the wall time of N whole
`nudl slice` runs, the wall time of N runs of Bambu Studio's CLI with nudl's flattened A1 profiles (as
scripts/bambu_oracle.sh) plus the stage timings it reports in result.json, and a `nudl compare` of the two packages
(nudl with Bambu CLI's 6000 mm/s² x/y clamp). Last, the Benchy on one thread (RAYON_NUM_THREADS=1).
Run it on an idle PC; it writes <out dir>/bench.json.

Usage: python -I scripts/web_bench.py <nudl repo> <nudl.exe> <out dir> [runs] [models dir]
"""
import json, os, re, shutil, statistics, subprocess, sys, time

repo, nudl, out = sys.argv[1], sys.argv[2], sys.argv[3]
runs = int(sys.argv[4]) if len(sys.argv) > 4 else 7
bambu = r"C:\Program Files\Bambu Studio\bambu-studio.exe"
M = sys.argv[5] if len(sys.argv) > 5 else os.path.join(repo, ".local", "models")
models = [
    ("benchy", "3DBenchy.stl", []),
    ("benchy-sup", "3DBenchy.stl", ["enable_support=1"]),
    ("pin", "pin.stl", []),
    ("arch", "arch.stl", []),
    ("shelf-sup", "shelf.stl", ["enable_support=1"]),
    ("arch-sup", "arch.stl", ["enable_support=1"]),
    ("mushroom-sup", "mushroom.stl", ["enable_support=1"]),
    ("benchy-arachne", "3DBenchy.stl", ["wall_generator=arachne"]),
]
os.makedirs(out, exist_ok=True)
result = {"runs": runs, "models": {}}


def bambu_profiles(d, sets):
    src = os.path.join(repo, "profiles", "bbl-a1-0.4")
    os.makedirs(os.path.join(d, "profiles"), exist_ok=True)
    kv = dict(s.split("=", 1) for s in sets)
    for f, t in (("machine.json", "machine"), ("process.json", "process"), ("filament.json", "filament")):
        j = json.load(open(os.path.join(src, f), encoding="utf-8"))
        if f == "process.json":
            j.update(kv)
        j["from"] = "system"
        j["type"] = t
        json.dump(j, open(os.path.join(d, "profiles", f), "w", encoding="utf-8"), indent=1)


for name, model, sets in models:
    path = os.path.join(M, model)
    if not os.path.exists(path):
        print("skip", name)
        continue
    entry = {"model": model, "overrides": sets}
    setargs = [a for s in sets for a in ("--set", s)]
    # nudl bench: slice + export in one process, N runs
    p = subprocess.run([nudl, "bench", path, "--runs", str(runs), "--bed", "cool", *setargs],
                       capture_output=True, text=True)
    txt = p.stdout + p.stderr
    m = re.search(r"best ([0-9.]+) ms\s+median ([0-9.]+) ms", txt)
    entry["nudl_bench_stdout"] = txt.strip().splitlines()
    if m:
        entry["nudl_bench_best_ms"] = float(m.group(1))
        entry["nudl_bench_median_ms"] = float(m.group(2))
    # nudl slice: the whole process, wall time
    walls = []
    for i in range(runs):
        o = os.path.join(out, f"{name}.gcode.3mf")
        t = time.perf_counter()
        subprocess.run([nudl, "slice", path, "-o", o, "--bed", "cool", *setargs], capture_output=True)
        walls.append(round((time.perf_counter() - t) * 1000, 1))
    entry["nudl_wall_ms"] = walls
    # Bambu Studio CLI
    d = os.path.join(out, "bambu-" + name)
    shutil.rmtree(d, ignore_errors=True)
    bambu_profiles(d, sets)
    ext = model.rsplit(".", 1)[1]
    shutil.copy(path, os.path.join(d, "model." + ext))
    bw, internal = [], []
    for i in range(runs):
        t = time.perf_counter()
        subprocess.run([bambu, "--slice", "0", "--load-settings", "profiles/machine.json;profiles/process.json",
                        "--load-filaments", "profiles/filament.json", "--export-3mf", "oracle.gcode.3mf",
                        "--outputdir", ".", "model." + ext], cwd=d, capture_output=True)
        bw.append(round((time.perf_counter() - t) * 1000, 1))
        r = json.load(open(os.path.join(d, "result.json")))
        pl = r.get("sliced_plates", [{}])[0]
        internal.append({k: pl.get(k) for k in ("sliced_time", "make_perimeters_time", "infill_time",
                                                "generate_support_material_time")} | {"export_time": r.get("export_time"),
                                                                                       "error": r.get("error_string")})
    entry["bambu_wall_ms"] = bw
    # parity: nudl with Bambu's CLI acceleration clamp, compared with Bambu's package (not timed)
    cmp_out = os.path.join(out, f"{name}.cmp.gcode.3mf")
    subprocess.run([nudl, "slice", path, "-o", cmp_out, "--bed", "cool", *setargs,
                    "--set", "machine_max_acceleration_x=6000", "--set", "machine_max_acceleration_y=6000"],
                   capture_output=True)
    c = subprocess.run([nudl, "compare", os.path.join(d, "oracle.gcode.3mf"), cmp_out], capture_output=True, text=True)
    entry["compare_stdout"] = [l for l in c.stdout.splitlines() if not l.startswith(("reference:", "candidate:"))]
    entry["bambu_internal_ms"] = internal
    shutil.copy(os.path.join(d, "oracle.gcode.3mf"), os.path.join(out, f"{name}.bambu.gcode.3mf"))
    result["models"][name] = entry
    print(name, entry.get("nudl_bench_best_ms"), statistics.median(walls), statistics.median(bw), flush=True)
    json.dump(result, open(os.path.join(out, "bench.json"), "w"), indent=1)
# single thread, Benchy: what a browser build without threads would start from
p = subprocess.run([nudl, "bench", os.path.join(M, "3DBenchy.stl"), "--runs", str(runs), "--bed", "cool"],
                   capture_output=True, text=True, env=dict(os.environ, RAYON_NUM_THREADS="1"))
m = re.search(r"best ([0-9.]+) ms\s+median ([0-9.]+) ms", p.stdout + p.stderr)
result["benchy_single_thread"] = {"stdout": (p.stdout + p.stderr).strip().splitlines(),
                                  "best_ms": float(m.group(1)) if m else None, "median_ms": float(m.group(2)) if m else None}
json.dump(result, open(os.path.join(out, "bench.json"), "w"), indent=1)
print("done")
