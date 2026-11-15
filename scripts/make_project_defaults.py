"""Writes the options Bambu Studio puts in project_settings.config that nudl's
bundled profile does not have, with Bambu's values: nudl's package starts from
them so its project_settings.config has every key, typed as Bambu writes it
(Bambu Connect refuses a package without them).

python -I scripts/make_project_defaults.py <Bambu project_settings.config> <profile dir> <out.json>
e.g. .local/oracle/benchy/unpacked/Metadata/project_settings.config profiles/bbl-a1-0.4 crates/bambu/data/project_defaults.json
(the oracle must be a plain single-filament A1 0.4 slice from scripts/bambu_oracle.sh)
"""
import json
import os
import sys

bambu = json.load(open(sys.argv[1], encoding="utf-8"))
ours = {}
for f in ("machine.json", "process.json", "filament.json"):
    ours.update(json.load(open(os.path.join(sys.argv[2], f), encoding="utf-8")))
# Set by nudl for each print, not defaults.
per_print = {"curr_bed_type", "from", "name", "version", "printer_settings_id", "print_settings_id",
             "filament_settings_id", "inherits", "inherits_group", "different_settings_to_system"}
out = {k: v for k, v in sorted(bambu.items()) if k not in ours and k not in per_print}
json.dump(out, open(sys.argv[3], "w", encoding="utf-8", newline="\n"), indent=1, ensure_ascii=False)
print(f"{len(out)} options -> {sys.argv[3]}")
