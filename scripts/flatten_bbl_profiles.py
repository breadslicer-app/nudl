"""Flattens Bambu Studio profiles (inherits + include) into nudl's bundled set.

Usage: python -I scripts/flatten_bbl_profiles.py <BBL vendor dir> <out dir> \
           [machine] [process] [filament]
Defaults: the A1 0.4 nozzle, 0.20mm Standard, Bambu PLA Basic.
Same rules as nudl_profile::VendorDir::flatten.
"""
import json, os, sys

META = ("inherits", "include", "instantiation", "setting_id", "from", "type")

def read(root, kind, name):
    with open(os.path.join(root, kind, name + ".json"), encoding="utf-8") as f:
        return json.load(f)

def flatten(root, kind, name, depth=0):
    if depth > 32:
        raise SystemExit(f"inheritance cycle at {name}")
    own = read(root, kind, name)
    out = flatten(root, kind, own["inherits"], depth + 1) if own.get("inherits") else {}
    for inc in own.get("include") or []:
        part = read(root, kind, inc)
        part.pop("name", None)
        out.update(part)
    out.update(own)
    for k in META:
        out.pop(k, None)
    return out

def main():
    root, dst = sys.argv[1], sys.argv[2]
    names = sys.argv[3:6] or ["Bambu Lab A1 0.4 nozzle", "0.20mm Standard @BBL A1", "Bambu PLA Basic @BBL A1"]
    os.makedirs(dst, exist_ok=True)
    for kind, name in zip(("machine", "process", "filament"), names):
        d = flatten(root, kind, name)
        with open(os.path.join(dst, kind + ".json"), "w", encoding="utf-8", newline="\n") as f:
            json.dump(d, f, indent=2, ensure_ascii=False, sort_keys=True)
            f.write("\n")
        print(f"{kind}: {name} -> {len(d)} options")

main()
