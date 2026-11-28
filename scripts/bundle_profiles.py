"""Bundles Bambu Studio's system profiles, every vendor's, into nudl (profiles/system.gz).

Usage: python -I scripts/bundle_profiles.py [<profiles dir>] [<out file>]
Defaults: Bambu Studio's resources/profiles (%ProgramFiles%/Bambu Studio) and
profiles/system.gz. A vendor Bambu Studio has updated in
%APPDATA%/BambuStudio/system (it keeps BBL there) is read from there instead,
as Bambu Studio does.

Each vendor (BBL first, then the others by name) is a folder with its index
<Vendor>.json beside it. Every profile the index lists (machine models,
machines with their G-code templates, processes, filaments) goes in,
minified, in the index's order; cover images, bed models and filament maps
do not. A profile is named by the "name" inside its file, as Bambu Studio
names it (a few differ from the index). The file is a gzip (no timestamp,
so the same input gives the same bytes) of UTF-8 text:

    nudl-profiles 2\n
    vendor\t<vendor>\t<version>\n                    (its profiles follow)
    <kind>\t<name>\t<length in bytes>\n<JSON>\n      (one per profile)

with kind machine_model, machine, process or filament. `inherits` and
`include` resolve within the vendor. nudl_profile::system reads it.
"""
import gzip, io, json, os, sys

KINDS = (("machine_model_list", "machine_model"), ("machine_list", "machine"),
         ("process_list", "process"), ("filament_list", "filament"))


def vendor_dirs(root):
    names = sorted(f[:-5] for f in os.listdir(root)
                   if f.endswith(".json") and os.path.isdir(os.path.join(root, f[:-5])))
    names.sort(key=lambda n: n != "BBL")
    updated = os.path.join(os.environ.get("APPDATA", ""), "BambuStudio", "system")
    for n in names:
        if os.path.isfile(os.path.join(updated, n + ".json")) and os.path.isdir(os.path.join(updated, n)):
            yield n, updated
        else:
            yield n, root


def main():
    here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    default = os.path.join(os.environ.get("ProgramFiles", r"C:\Program Files"), "Bambu Studio", "resources", "profiles")
    root = sys.argv[1] if len(sys.argv) > 1 else default
    dst = sys.argv[2] if len(sys.argv) > 2 else os.path.join(here, "profiles", "system.gz")
    out = io.BytesIO()
    out.write(b"nudl-profiles 2\n")
    total = {}
    for vendor, base in vendor_dirs(root):
        with open(os.path.join(base, vendor + ".json"), encoding="utf-8") as f:
            index = json.load(f)
        out.write(f"vendor\t{vendor}\t{index['version']}\n".encode())
        counts, seen = {}, set()
        for key, kind in KINDS:
            for entry in index.get(key, []):
                with open(os.path.join(base, vendor, entry["sub_path"]), encoding="utf-8") as f:
                    doc = json.load(f)
                name = doc.get("name", entry["name"])
                if "\t" in name or "\n" in name or (kind, name) in seen:
                    raise SystemExit(f"{vendor}/{entry['sub_path']}: bad or repeated name {name!r}")
                if name != entry["name"]:
                    print(f"  {vendor}: {entry['sub_path']} is named {name!r} (index: {entry['name']!r})")
                seen.add((kind, name))
                body = json.dumps(doc, ensure_ascii=False, separators=(",", ":")).encode()
                out.write(f"{kind}\t{name}\t{len(body)}\n".encode() + body + b"\n")
                counts[kind] = counts.get(kind, 0) + 1
        print(f"{vendor} {index['version']}: " + ", ".join(f"{n} {k}" for k, n in counts.items()))
        for k, n in counts.items():
            total[k] = total.get(k, 0) + n
    raw = out.getvalue()
    with open(dst, "wb") as f:
        with gzip.GzipFile(filename="", mode="wb", fileobj=f, compresslevel=9, mtime=0) as z:
            z.write(raw)
    print(f"{dst}: " + ", ".join(f"{n} {k}" for k, n in total.items())
          + f"; {len(raw) // 1024} KB, {os.path.getsize(dst) // 1024} KB gzipped")


if __name__ == "__main__":
    main()
