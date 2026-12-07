"""Writes the test projects for custom G-code by layer (issue #48) into a
folder (default .local/models): a 20 mm cube with Bambu's
Metadata/custom_gcode_per_layer.xml, the way Bambu Studio saves the layer
slider's marks.

- codes-single.3mf: one filament (mode SingleExtruder): a pause at 5 mm,
  a colour change (M600 item, type 0) at 7 mm, custom G-code at 9 mm.
- codes-two.3mf: two filaments (mode MultiAsSingle): a pause at 5 mm, a
  filament change to filament 2 (type 2) at 7 mm, custom G-code at 9 mm.
  Slice its oracle with FILAMENTS="#FFFFFF,#E02020".

Usage: python -I scripts/make_custom_gcode_models.py [out dir] [project_settings.config]
Bambu's CLI reads the marks only from a Bambu project: pass a
project_settings.config (any Bambu export's, e.g. an oracle's
unpacked/Metadata one) to make the files Bambu projects.
"""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import zipfile  # noqa: E402

from make_multi_models import box, write_3mf  # noqa: E402

CUSTOM = "M117 nudl custom\nG4 S2"


def codes_xml(layers, mode):
    """`layers`: [(top_z, type, extruder, color, extra, gcode)]."""
    rows = "".join(
        f'<layer top_z="{z:g}" type="{t}" extruder="{e}" color="{c}" extra="{x}" gcode="{g}"/>'
        for z, t, e, c, x, g in layers
    )
    rows = rows.replace("\n", "&#10;")
    return (
        '<?xml version="1.0" encoding="utf-8"?>\n<custom_gcodes_per_layer>\n<plate>\n<plate_info id="1"/>\n'
        + rows.replace("><", ">\n<")
        + f'\n<mode value="{mode}"/>\n</plate>\n</custom_gcodes_per_layer>\n'
    )


def add(path, name, text):
    with zipfile.ZipFile(path, "a", zipfile.ZIP_DEFLATED) as z:
        z.writestr(name, text)


def as_bambu(path, settings):
    """Makes the file a Bambu project, the only kind whose custom G-code
    Bambu reads (`_BBS_3MF_Importer`: `Application` BambuStudio-..., and a
    `project_settings.config`, without which its CLI crashes)."""
    with zipfile.ZipFile(path) as z:
        entries = {n: z.read(n) for n in z.namelist()}
    model = entries["3D/3dmodel.model"].decode()
    model = model.replace(
        "<resources>",
        '<metadata name="Application">BambuStudio-02.07.01.62</metadata>'
        '<metadata name="BambuStudio:3mfVersion">1</metadata><resources>',
        1,
    )
    entries["3D/3dmodel.model"] = model.encode()
    with open(settings, "rb") as f:
        entries["Metadata/project_settings.config"] = f.read()
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for n, b in entries.items():
            z.writestr(n, b)


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(".local", "models")
    settings = sys.argv[2] if len(sys.argv) > 2 else None
    os.makedirs(out, exist_ok=True)
    cube = box(-10, -10, 0, 10, 10, 20)
    single = os.path.join(out, "codes-single.3mf")
    write_3mf(single, [("cube", [("cube", 1, cube)], (128, 128))])
    add(single, "Metadata/custom_gcode_per_layer.xml", codes_xml([
        (5, 1, 1, "", "", "M400 U1"),
        (7, 0, 1, "#E02020", "", ""),
        (9, 4, 1, "", CUSTOM, CUSTOM),
    ], "SingleExtruder"))
    two = os.path.join(out, "codes-two.3mf")
    write_3mf(two, [("cube", [("cube", 1, cube)], (128, 128))])
    add(two, "Metadata/custom_gcode_per_layer.xml", codes_xml([
        (5, 1, 1, "", "", "M400 U1"),
        (7, 2, 2, "#E02020", "", "tool_change"),
        (9, 4, 1, "", CUSTOM, CUSTOM),
    ], "MultiAsSingle"))
    if settings:
        as_bambu(single, settings)
        as_bambu(two, settings)


if __name__ == "__main__":
    main()
