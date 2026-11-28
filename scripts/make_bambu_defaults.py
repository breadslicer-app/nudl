"""Writes profiles/bambu-defaults.json: Bambu Studio's built-in option defaults.

Usage: python -I scripts/make_bambu_defaults.py [<work dir>]

Bambu Studio fills every option a profile leaves out with its PrintConfig
default; third-party vendors' profiles leave out hundreds (Creality's has no
`wall_generator`, so Bambu slices it with Arachne). This slices a tiny model
with Bambu's CLI (scripts/bambu_oracle.sh) from near-empty profiles and keeps
the options of its project_settings.config that nudl's flattened A1 set
defines too: options the A1 set lacks keep nudl's own fallbacks (which the A1
oracles already check), so the defaults never change an A1 slice.
nudl_profile::ProfileSet::merged lays the profiles on top of them.
"""
import json, os, subprocess, sys, tempfile

META = {"name", "inherits", "from", "type", "version", "setting_id", "instantiation", "inherits_group",
        "different_settings_to_system", "print_settings_id", "printer_settings_id", "filament_settings_id",
        "compatible_printers", "compatible_prints", "printer_model", "printer_variant", "default_print_profile",
        "default_filament_profile", "upward_compatible_machine", "print_compatible_printers"}


def main():
    here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    work = sys.argv[1] if len(sys.argv) > 1 else tempfile.mkdtemp(prefix="nudl-defaults-")
    sets = os.path.join(work, "set")
    os.makedirs(sets, exist_ok=True)
    for kind, doc in (("machine", {"printer_model": "Empty"}), ("process", {}), ("filament", {})):
        doc = dict(doc, name=f"Empty {kind}", type=kind, **{"from": "system"})
        if kind != "machine":
            doc["compatible_printers"] = ["Empty machine"]
        with open(os.path.join(sets, f"{kind}.json"), "w", encoding="utf-8") as f:
            json.dump(doc, f)
    model = os.path.join(work, "cube.stl")
    with open(model, "w") as f:  # a 10 mm cube
        f.write("solid c\n")
        v = [(x, y, z) for x in (0, 10) for y in (0, 10) for z in (0, 10)]
        for a, b, c in ((0, 2, 3), (0, 3, 1), (4, 5, 7), (4, 7, 6), (0, 1, 5), (0, 5, 4),
                        (2, 6, 7), (2, 7, 3), (0, 4, 6), (0, 6, 2), (1, 3, 7), (1, 7, 5)):
            f.write("facet normal 0 0 0\nouter loop\n" + "".join(
                "vertex %d %d %d\n" % v[i] for i in (a, b, c)) + "endloop\nendfacet\n")
        f.write("endsolid c\n")
    env = dict(os.environ, PROFILES=sets)
    subprocess.run(["bash", os.path.join(here, "scripts", "bambu_oracle.sh"), model, os.path.join(work, "oracle")],
                   env=env, check=True)
    with open(os.path.join(work, "oracle", "unpacked", "Metadata", "project_settings.config"), encoding="utf-8") as f:
        defaults = json.load(f)
    a1 = {}
    for kind in ("machine", "process", "filament"):
        with open(os.path.join(here, "profiles", "bbl-a1-0.4", f"{kind}.json"), encoding="utf-8") as f:
            a1.update(json.load(f))
    keep = {k: v for k, v in sorted(defaults.items()) if k in a1 and k not in META}
    dst = os.path.join(here, "profiles", "bambu-defaults.json")
    with open(dst, "w", encoding="utf-8", newline="\n") as f:
        json.dump(keep, f, ensure_ascii=False, indent=1)
        f.write("\n")
    print(f"{dst}: {len(keep)} options (of {len(defaults)})")


if __name__ == "__main__":
    main()
