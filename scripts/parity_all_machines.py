"""Measured parity with Bambu Studio for every machine preset nudl bundles.

Usage: python -I scripts/parity_all_machines.py [--nudl <nudl.exe>] [--workers N]
           [--only <regex>] [--out <dir>] [--fresh]

For each instantiated machine of every vendor (`nudl profiles list machine`),
with the process and filament it starts with (`nudl profiles defaults`), it
slices each reference case with Bambu Studio's CLI (scripts/bambu_oracle.sh,
the oracle) and with nudl from the oracle's own package (same placement:
Bambu's CLI arranges), then `nudl compare`s them. A machine passes when, on
every case: nudl's output passes `nudl check`, the layer count, the start
and end G-code (templates expanded) are identical, filament grams and the
estimated time are within the tolerances below, and few layers differ in
material by more than 15%. Machines with two extruders are skipped (nudl has
one).

Bambu's CLI clamps some printers' accelerations (resources/profiles/BBL/
cli_config.json, the A1's to 6000); nudl is sliced with the same clamps so
times compare like with like.

Writes <out>/results.json, <out>/table.md (one row per machine and case) and
<out>/summary.md (per vendor), and prints the summary. Oracles are cached per
machine and case (re-made when the flattened profiles change, or --fresh).
Default out: .local/parity (git-ignored). A run over every machine (no --only)
also rewrites profiles/offered.txt, the machines the app offers: exactly those
that pass. --offered-from <results.json> rewrites it from a finished run.
"""
import argparse, concurrent.futures as cf, hashlib, json, os, re, shutil, subprocess, sys, threading

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CASES = [
    # name, model (in .local/models), overrides for both slicers, grams tolerance, share of layers that may
    # differ in material by more than 15%. The support case uses tree supports (the A1's default): nudl's
    # normal supports lack Bambu's own support layer heights on every printer (an engine gap, the A1's
    # too), and its trees are ~7% heavier than Bambu's on this model even on the A1, hence its tolerances.
    ("benchy", "3DBenchy.stl", [], 0.01, 0.02),
    ("shelf-sup", "shelf.stl", ["enable_support=1", "support_type=tree(auto)"], 0.085, 0.15),
]
TIME_TOL = 0.05
# On the support case the time also passes when it is within TIME_TOL once the material gap is taken out
# (time delta minus grams delta): nudl's trees print more material than Bambu's on every printer (an engine
# gap), and on a slow printer that material takes its time.
# Start and end G-code lines may differ in their numbers by this much (mm): the A1's own leveling area and
# park move come out a fraction of a millimetre off Bambu's.
ROUNDING = 0.5
BEDS = {"Cool Plate": "cool", "Textured PEI Plate": "textured", "High Temp Plate": "smooth",
        "Engineering Plate": "engineering"}
LOCK = threading.Lock()


def run(cmd, **kw):
    return subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace", **kw)


def machines(nudl):
    out = run([nudl, "profiles", "list", "machine"]).stdout.splitlines()
    return [l.strip() for l in out if l.strip() and not l.endswith(")")]


def cli_clamps():
    path = os.path.join(os.environ.get("ProgramFiles", r"C:\Program Files"), "Bambu Studio", "resources",
                        "profiles", "BBL", "cli_config.json")
    try:
        printers = json.load(open(path, encoding="utf-8"))["printer"]
    except OSError:
        return {}
    out = {}
    for model, v in printers.items():
        sets = []
        for k, val in v.get("machine_limits", {}).items():
            first = float(val.split(",")[0])
            if first > 0:
                sets.append(k.replace("cli_safe_", "machine_max_") + "=" + str(int(first)))
        out[model] = sets
    return out


def parse_compare(text):
    r = {"raw": text}
    def metric(name):
        m = re.search(rf"^{re.escape(name)}\s+(\S+)\s+(\S+)\s+(\S+)", text, re.M)
        if not m:
            return None
        try:
            ref, cand = float(m.group(1)), float(m.group(2))
        except ValueError:
            return None
        return (ref, cand, (cand - ref) / ref if ref else None)
    r["time"] = metric("estimated time s")
    r["grams"] = metric("filament g")
    r["retractions"] = metric("retractions")
    for item in ("layer count", "start G-code", "end G-code", "bed type", "first layer height", "printer model"):
        m = re.search(rf"^  {re.escape(item)}\s+(same|DIFFERENT)(.*)$", text, re.M)
        r[item] = (m.group(1) == "same", m.group(2).strip(" :")) if m else (False, "missing")
    m = re.search(r"Layers whose material differs by more than 15% \((\d+) layers", text)
    r["layer_diffs"] = int(m.group(1)) if m else 0
    m = re.search(r"^  layer count\s+\S+.*?(\d+)\s*$", text, re.M)
    r["layers"] = int(m.group(1)) if m else 0
    m = re.search(r"verdict for the candidate: (.*)", text)
    r["verdict"] = m.group(1).strip() if m else "?"
    m = re.search(r"commands only the candidate sends.*?: (.*)", text)
    r["new_commands"] = m.group(1).strip() if m else ""
    return r


def judge(r, grams_tol, layers_share, net_time):
    why = []
    if not r["verdict"].startswith("OK"):
        why.append(f"check: {r['verdict']}")
    for item in ("layer count", "start G-code", "end G-code"):
        if not r[item][0]:
            why.append(f"{item}: {r[item][1][:160]}")
    for key, tol in (("grams", grams_tol), ("time", TIME_TOL)):
        v = r[key]
        if v is None or v[2] is None:
            why.append(f"{key}: not read")
            continue
        d = v[2]
        net = d - r["grams"][2] if key == "time" and net_time and r["grams"] and r["grams"][2] is not None else d
        if abs(d) > tol and abs(net) > tol:
            why.append(f"{key} {d * 100:+.1f}%" + (f" (net {net * 100:+.1f}%)" if net != d else ""))
    limit = max(3, round(layers_share * max(r["layers"], 1)))
    if r["layer_diffs"] > limit:
        why.append(f"{r['layer_diffs']} layers differ >15% in material")
    return why


def sha(paths, extra):
    h = hashlib.sha256()
    for p in paths:
        h.update(open(p, "rb").read())
    h.update(json.dumps(extra).encode())
    return h.hexdigest()


def one_machine(nudl, machine, out, clamps, fresh):
    safe = re.sub(r"[^A-Za-z0-9.+-]+", "_", machine)
    d = os.path.join(out, "machines", safe)
    os.makedirs(d, exist_ok=True)
    res = {"machine": machine, "cases": {}}
    p = run([nudl, "profiles", "defaults", machine])
    if p.returncode != 0:
        res["status"] = "skip"
        res["why"] = ["no process or filament fits it"]
        return res
    process, filament = p.stdout.splitlines()[:2]
    res["process"], res["filament"] = process, filament
    setdir = os.path.join(d, "set")
    p = run([nudl, "profiles", "import", "bundled", setdir, machine, process, filament])
    if p.returncode != 0:
        res["status"] = "fail"
        res["why"] = ["flatten: " + (p.stderr or p.stdout).strip()[-200:]]
        return res
    mach = json.load(open(os.path.join(setdir, "machine.json"), encoding="utf-8"))
    res["vendor"] = run([nudl, "profiles", "vendor", machine]).stdout.strip() or "?"
    res["flavor"] = mach.get("gcode_flavor", "marlin")
    if len(mach.get("nozzle_diameter", ["0.4"])) > 1:
        res["status"] = "skip"
        res["why"] = ["two extruders (nudl slices for one)"]
        return res
    sets = clamps.get(mach.get("printer_model", ""), [])
    # The plate: Bambu's CLI default (Cool Plate) unless the printer does not take it, then Textured PEI on both.
    plate = []
    model_file = os.path.join(os.environ.get("ProgramFiles", r"C:\Program Files"), "Bambu Studio", "resources",
                              "profiles", "BBL", "machine", mach.get("printer_model", "") + ".json")
    if os.path.isfile(model_file):
        not_bed = json.load(open(model_file, encoding="utf-8")).get("not_support_bed_type", "")
        if "Cool Plate" in [b.strip() for b in not_bed.split(";")]:
            plate = ["curr_bed_type=Textured PEI Plate"]
    files = [os.path.join(setdir, f) for f in ("machine.json", "process.json", "filament.json")]
    why_all = []
    for name, model, overrides, grams_tol, layers_share in CASES:
        cd = os.path.join(d, name)
        key = sha(files, overrides + plate)
        stamp = os.path.join(cd, "set.sha")
        oracle = os.path.join(cd, "oracle.gcode.3mf")
        if fresh or not (os.path.isfile(oracle) and os.path.isfile(stamp) and open(stamp).read() == key):
            shutil.rmtree(cd, ignore_errors=True)
            os.makedirs(cd)
            env = dict(os.environ, PROFILES=setdir)
            run(["bash", os.path.join(HERE, "scripts", "bambu_oracle.sh"),
                 os.path.join(HERE, ".local", "models", model), cd, *overrides, *plate], env=env)
            if os.path.isfile(oracle):
                open(stamp, "w").write(key)
        if not os.path.isfile(oracle):
            why_all.append(f"{name}: Bambu's CLI made no oracle ({open(os.path.join(cd, 'cli.log'), errors='replace').read()[-200:] if os.path.isfile(os.path.join(cd, 'cli.log')) else 'no log'})")
            res["cases"][name] = {"why": ["no oracle"]}
            continue
        ps = json.load(open(os.path.join(cd, "unpacked", "Metadata", "project_settings.config"), encoding="utf-8"))
        bed = BEDS.get(ps.get("curr_bed_type", "Cool Plate"))
        cand = os.path.join(cd, "nudl.gcode.3mf")
        args = [nudl, "slice", oracle, "-o", cand, "--machine", machine, "--process", process,
                "--filament", filament]
        if bed:
            args += ["--bed", bed]
        for kv in overrides + sets:
            args += ["--set", kv]
        s = run(args)
        if not os.path.isfile(cand) or s.returncode not in (0, 1):
            why = [f"nudl slice failed: {(s.stderr or s.stdout).strip()[-200:]}"]
            res["cases"][name] = {"why": why}
            why_all += [f"{name}: {w}" for w in why]
            continue
        c = run([nudl, "compare", oracle, cand, "--rounding", str(ROUNDING)])
        r = parse_compare(c.stdout)
        if not bed:
            r.setdefault("notes", []).append(f"plate {ps.get('curr_bed_type')!r} not in nudl")
        why = judge(r, grams_tol, layers_share, name != "benchy")
        r["why"] = why
        r.pop("raw", None)
        res["cases"][name] = r
        why_all += [f"{name}: {w}" for w in why]
    res["status"] = "pass" if not why_all else "fail"
    res["why"] = why_all
    with LOCK:
        print(f"{res['status']:5} {machine}" + ("" if not why_all else "  <- " + "; ".join(why_all)[:300]), flush=True)
    return res


def pct(v):
    return "" if v is None or v[2] is None else f"{v[2] * 100:+.1f}%"


def rejudge(results):
    """The machines of a finished run judged again with the rules above."""
    cases = {c[0]: c for c in CASES}
    for m in results:
        if m["status"] == "skip":
            continue
        why_all = []
        for name, r in m.get("cases", {}).items():
            if "verdict" not in r:
                why_all += [f"{name}: {w}" for w in r.get("why", [])]
                continue
            _, _, _, grams_tol, layers_share = cases[name]
            r["why"] = judge(r, grams_tol, layers_share, name != "benchy")
            why_all += [f"{name}: {w}" for w in r["why"]]
        if not m.get("cases"):
            why_all = m.get("why", [])
        m["status"] = "pass" if not why_all else "fail"
        m["why"] = why_all
    return results


def write_offered(results):
    names = [r["machine"] for r in results if r["status"] == "pass"]
    path = os.path.join(HERE, "profiles", "offered.txt")
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write("# Machine presets the app offers: those that pass scripts/parity_all_machines.py "
                "(it rewrites this file).\n")
        for n in names:
            f.write(n + "\n")
    print(f"{path}: {len(names)} machines")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--nudl", default=os.path.join(os.environ.get("CARGO_TARGET_DIR", os.path.join(HERE, "target")),
                                                  "quick-release", "nudl.exe"))
    ap.add_argument("--workers", type=int, default=2)
    ap.add_argument("--only", default="")
    ap.add_argument("--out", default=os.path.join(HERE, ".local", "parity"))
    ap.add_argument("--fresh", action="store_true")
    ap.add_argument("--offered-from", default="")
    ap.add_argument("--rejudge", action="store_true", help="judge <out>/results.json again (no slicing)")
    a = ap.parse_args()
    if a.offered_from:
        write_offered(json.load(open(a.offered_from, encoding="utf-8")))
        return
    os.makedirs(a.out, exist_ok=True)
    clamps = cli_clamps()
    names = [m for m in machines(a.nudl) if re.search(a.only, m)]
    print(f"{len(names)} machines, {a.workers} workers", flush=True)
    with cf.ThreadPoolExecutor(a.workers) as ex:
        results = (rejudge(json.load(open(os.path.join(a.out, "results.json"), encoding="utf-8"))) if a.rejudge
                   else list(ex.map(lambda m: one_machine(a.nudl, m, a.out, clamps, a.fresh), names)))
    results.sort(key=lambda r: (r.get("vendor", "?") != "BBL", r.get("vendor", "?"), r["machine"]))
    json.dump(results, open(os.path.join(a.out, "results.json"), "w", encoding="utf-8"), indent=1)
    rows = ["| vendor | machine | flavor | process / filament | case | layers | grams | time | layers >15% | status |",
            "|---|---|---|---|---|---|---|---|---|---|"]
    for r in results:
        for name, c in (r.get("cases") or {"-": {}}).items():
            rows.append("| {} | {} | {} | {} / {} | {} | {} | {} | {} | {} | {} |".format(
                r.get("vendor", "?"), r["machine"], r.get("flavor", ""), r.get("process", ""), r.get("filament", ""),
                name, c.get("layers", ""), pct(c.get("grams")), pct(c.get("time")), c.get("layer_diffs", ""),
                r["status"] if not c.get("why") else "; ".join(c["why"])[:200]))
    open(os.path.join(a.out, "table.md"), "w", encoding="utf-8").write("\n".join(rows) + "\n")
    by = {}
    for r in results:
        v = by.setdefault(r.get("vendor", "?"), {"pass": [], "fail": [], "skip": []})
        v[r["status"]].append(r)
    lines = ["# Parity with Bambu Studio, per machine", "",
             f"Cases: {', '.join(c[0] for c in CASES)}; grams within " +
             ", ".join(f"{c[0]} {c[3] * 100:.0f}%" for c in CASES) + f", time within {TIME_TOL * 100:.0f}%.", "",
             "| vendor | pass | fail | skip |", "|---|---|---|---|"]
    for v, s in by.items():
        lines.append(f"| {v} | {len(s['pass'])} | {len(s['fail'])} | {len(s['skip'])} |")
    lines += ["", "## Passing", ""]
    lines += [f"- {r['machine']}" for r in results if r["status"] == "pass"]
    lines += ["", "## Failing or skipped", ""]
    lines += [f"- {r['machine']} ({r['status']}): {'; '.join(r['why'])}" for r in results if r["status"] != "pass"]
    text = "\n".join(lines) + "\n"
    open(os.path.join(a.out, "summary.md"), "w", encoding="utf-8").write(text)
    print(text)
    if not a.only:
        write_offered(results)


if __name__ == "__main__":
    main()
