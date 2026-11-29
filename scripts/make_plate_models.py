"""Writes the multi-plate test projects nudl compares against Bambu Studio
into a folder (default .local/models): 3MF projects laid out on Bambu's plate
grid (`PartPlateList::compute_origin`: ceil(sqrt(n)) columns, a fifth of the
256 mm A1 bed between plates, rows towards -Y) with their `<plate>` blocks in
Metadata/model_settings.config, as Bambu Studio saves them.

- two-plates.3mf: plate 1 "Cube" a 20 mm cube, plate 2 "Brick" a
  30 x 20 x 10 mm box.
- three-plates.3mf: plate 1 two 20 mm cubes, plate 2 a 40 x 15 x 6 mm bar,
  plate 3 a 12 x 12 x 30 mm post.

Whole-mm meshes, so the app and the CLI slice them alike (#41). Each is a
Bambu project (Application BambuStudio, project_settings.config from the
bundled A1 set), or Bambu's CLI takes it for bare models and arranges them all
onto one plate.

Usage: python -I scripts/make_plate_models.py [out dir]
"""

import json
import math
import os
import sys
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))

BED = 256.0
GAP = 1.0 / 5.0


def columns(count):
    value = math.sqrt(count)
    rounded = round(value)
    return rounded + 1 if value > rounded else rounded


def origin(index, count):
    cols = columns(count)
    return ((index % cols) * BED * (1 + GAP), -(index // cols) * BED * (1 + GAP))


def box(sx, sy, sz):
    """A box centred on the origin in X and Y, standing on Z = 0."""
    x0, y0, x1, y1 = -sx / 2, -sy / 2, sx / 2, sy / 2
    v = [(x, y, z) for z in (0, sz) for y in (y0, y1) for x in (x0, x1)]
    t = [
        (0, 2, 3), (0, 3, 1),
        (4, 5, 7), (4, 7, 6),
        (0, 1, 5), (0, 5, 4),
        (2, 6, 7), (2, 7, 3),
        (0, 4, 6), (0, 6, 2),
        (1, 3, 7), (1, 7, 5),
    ]
    return v, t


def mesh_xml(v, t):
    vs = "".join(f'<vertex x="{x:g}" y="{y:g}" z="{z:g}"/>' for x, y, z in v)
    ts = "".join(f'<triangle v1="{a}" v2="{b}" v3="{c}"/>' for a, b, c in t)
    return f"<mesh><vertices>{vs}</vertices><triangles>{ts}</triangles></mesh>"


def project_settings():
    """The bundled A1 set merged as Bambu's project_settings.config."""
    merged = {}
    for f in ("machine.json", "process.json", "filament.json"):
        d = json.load(open(os.path.join(HERE, "..", "profiles", "bbl-a1-0.4", f), encoding="utf-8"))
        for k, v in d.items():
            if k not in ("name", "inherits", "from", "type", "instantiation", "setting_id"):
                merged[k] = v
    merged.update({"from": "project", "name": "project_settings", "version": "02.07.01.62"})
    return json.dumps(merged, indent=4)


def write_3mf(path, plates):
    """`plates`: [(plate name, [(object name, (v, t), (dx, dy))...])], each
    object at (dx, dy) from its plate's centre."""
    res, items, settings, blocks = [], [], [], []
    oid = 0
    count = len(plates)
    for p, (pname, objects) in enumerate(plates):
        ox, oy = origin(p, count)
        instances = []
        for name, (v, t), (dx, dy) in objects:
            oid += 1
            tx, ty = ox + BED / 2 + dx, oy + BED / 2 + dy
            res.append(f'<object id="{oid}" name="{name}" type="model">{mesh_xml(v, t)}</object>')
            items.append(f'<item objectid="{oid}" transform="1 0 0 0 1 0 0 0 1 {tx:g} {ty:g} 0" printable="1"/>')
            settings.append(
                f'<object id="{oid}"><metadata key="name" value="{name}"/><metadata key="extruder" value="1"/>'
                f'<part id="{oid}" subtype="normal_part"><metadata key="name" value="{name}"/></part></object>'
            )
            instances.append(
                f'<model_instance><metadata key="object_id" value="{oid}"/>'
                f'<metadata key="instance_id" value="0"/><metadata key="identify_id" value="{100 + oid}"/></model_instance>'
            )
        blocks.append(
            f'<plate><metadata key="plater_id" value="{p + 1}"/><metadata key="plater_name" value="{pname}"/>'
            f'<metadata key="locked" value="false"/>' + "".join(instances) + "</plate>"
        )
    model = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">'
        '<metadata name="Application">BambuStudio-02.07.01.62</metadata>'
        '<metadata name="BambuStudio:3mfVersion">1</metadata>'
        f'<resources>{"".join(res)}</resources><build>{"".join(items)}</build></model>'
    )
    config = '<?xml version="1.0" encoding="UTF-8"?><config>' + "".join(settings) + "".join(blocks) + "</config>"
    ctypes = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        '<Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>'
        "</Types>"
    )
    rels = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        '<Relationship Target="/3D/3dmodel.model" Id="rel-1" '
        'Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>'
    )
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("[Content_Types].xml", ctypes)
        z.writestr("_rels/.rels", rels)
        z.writestr("3D/3dmodel.model", model)
        z.writestr("Metadata/model_settings.config", config)
        z.writestr("Metadata/project_settings.config", project_settings())


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(".local", "models")
    os.makedirs(out, exist_ok=True)
    write_3mf(os.path.join(out, "two-plates.3mf"), [
        ("Cube", [("cube", box(20, 20, 20), (0, 0))]),
        ("Brick", [("brick", box(30, 20, 10), (0, 0))]),
    ])
    write_3mf(os.path.join(out, "three-plates.3mf"), [
        ("Cubes", [("cube_a", box(20, 20, 20), (-25, 0)), ("cube_b", box(20, 20, 20), (25, 0))]),
        ("Bar", [("bar", box(40, 15, 6), (0, 0))]),
        ("Post", [("post", box(12, 12, 30), (0, 0))]),
    ])


if __name__ == "__main__":
    main()
