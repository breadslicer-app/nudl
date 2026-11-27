"""Bundles Bambu Studio's BBL system profiles into nudl (profiles/bbl-system.gz).

Usage: python -I scripts/bundle_bbl_profiles.py [<BBL vendor dir>] [<out file>]
Defaults: %APPDATA%/BambuStudio/system/BBL (next to it, BBL.json gives the version
and the list of profiles) and profiles/bbl-system.gz.

Every profile BBL.json lists (machine models, machines with their G-code
templates, processes, filaments) goes in, minified, in BBL.json's order; the
cover images and the filament maps do not. The file is a gzip (no timestamp,
so the same input gives the same bytes) of UTF-8 text:

    nudl-bbl-profiles 1 <version>\n
    <kind>\t<name>\t<length in bytes>\n<JSON>\n      (one per profile)

with kind machine_model, machine, process or filament. nudl_profile::system
reads it.
"""
import gzip, io, json, os, sys

KINDS = (("machine_model_list", "machine_model"), ("machine_list", "machine"),
         ("process_list", "process"), ("filament_list", "filament"))


def main():
    here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    src = sys.argv[1] if len(sys.argv) > 1 else os.path.join(os.environ["APPDATA"], "BambuStudio", "system", "BBL")
    dst = sys.argv[2] if len(sys.argv) > 2 else os.path.join(here, "profiles", "bbl-system.gz")
    with open(os.path.join(os.path.dirname(os.path.normpath(src)), "BBL.json"), encoding="utf-8") as f:
        vendor = json.load(f)
    out = io.BytesIO()
    out.write(f"nudl-bbl-profiles 1 {vendor['version']}\n".encode())
    counts = {}
    for key, kind in KINDS:
        for entry in vendor[key]:
            with open(os.path.join(src, entry["sub_path"]), encoding="utf-8") as f:
                doc = json.load(f)
            name = doc.get("name", entry["name"])
            if name != entry["name"] or "\t" in name or "\n" in name:
                raise SystemExit(f"{entry['sub_path']}: name {name!r} does not match BBL.json's {entry['name']!r}")
            body = json.dumps(doc, ensure_ascii=False, separators=(",", ":")).encode()
            out.write(f"{kind}\t{name}\t{len(body)}\n".encode() + body + b"\n")
            counts[kind] = counts.get(kind, 0) + 1
    raw = out.getvalue()
    with open(dst, "wb") as f:
        with gzip.GzipFile(filename="", mode="wb", fileobj=f, compresslevel=9, mtime=0) as z:
            z.write(raw)
    print(f"{dst}: BBL {vendor['version']}, " + ", ".join(f"{n} {k}" for k, n in counts.items())
          + f"; {len(raw) // 1024} KB, {os.path.getsize(dst) // 1024} KB gzipped")


if __name__ == "__main__":
    main()
