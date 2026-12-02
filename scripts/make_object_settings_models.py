"""Writes 3MF projects whose objects carry settings of their own (Bambu's
per-object `PrintObjectConfig` and layer ranges) into a folder (default
.local/models), for the obj-* oracles in scripts/oracle_suite.sh (#60).

- obj-mixed.3mf: four objects on one plate:
  - "fine shelf": a T (slab over a column, both ends overhang) at
    `layer_height` 0.12 with `enable_support` 1;
  - "coarse shelf": the same T at `layer_height` 0.28, no supports;
  - "pin": a 6 mm pin 40 mm tall with its own `brim_type` outer_only and
    `brim_width` 6;
  - "plain": a 20 mm cube with no settings of its own.
- obj-heights.3mf: obj-mixed without supports, the fine shelf with `wall_loops` 3
  (a region option of an object that also slices apart) and the coarse one
  with `seam_position` back.
- obj-ranges.3mf: a 20 x 20 x 24 mm block whose layers 6..14 mm print at
  `layer_height` 0.08 (`layer_config_ranges.xml`) with `sparse_infill_density`
  40% there, beside a cube with no settings.

The layout is Bambu's (`3D/3dmodel.model` objects as components of
`3D/Objects/object_1.model`, settings in `Metadata/model_settings.config`);
objects stand where Bambu's CLI leaves them (`--slice 0` keeps the file's
places). The Application is not Bambu Studio's (its CLI crashes on a "Bambu"
project without `project_settings.config`). Long parts run along Y.

Usage: python -I scripts/make_object_settings_models.py [out dir]
"""

import os
import sys
import uuid
import zipfile

C = 128.0

NS = (
    'unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" '
    'xmlns:BambuStudio="http://schemas.bambulab.com/package/2021" '
    'xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06" requiredextensions="p"'
)


def box(x0, y0, z0, x1, y1, z1):
    v = [(x, y, z) for z in (z0, z1) for y in (y0, y1) for x in (x0, x1)]
    t = [
        (0, 2, 1), (1, 2, 3),
        (4, 5, 6), (5, 7, 6),
        (0, 1, 4), (1, 5, 4),
        (2, 6, 3), (3, 6, 7),
        (0, 4, 2), (2, 4, 6),
        (1, 3, 5), (3, 7, 5),
    ]
    return v, t


def cylinder(cx, cy, r, h, n=48):
    import math
    v = [(cx, cy, 0.0), (cx, cy, h)]
    for k in range(n):
        a = 2 * math.pi * k / n
        v.append((cx + r * math.cos(a), cy + r * math.sin(a), 0.0))
        v.append((cx + r * math.cos(a), cy + r * math.sin(a), h))
    t = []
    for k in range(n):
        b0, t0 = 2 + 2 * k, 3 + 2 * k
        b1, t1 = 2 + 2 * ((k + 1) % n), 3 + 2 * ((k + 1) % n)
        t += [(0, b1, b0), (1, t0, t1), (b0, b1, t1), (b0, t1, t0)]
    return v, t


def merge(*meshes):
    v, t = [], []
    for mv, mt in meshes:
        n = len(v)
        v += mv
        t += [(a + n, b + n, c + n) for a, b, c in mt]
    return v, t


def mesh_xml(v, t):
    vs = "".join(f'<vertex x="{x:g}" y="{y:g}" z="{z:g}"/>' for x, y, z in v)
    ts = "".join(f'<triangle v1="{a}" v2="{b}" v3="{c}"/>' for a, b, c in t)
    return f"<mesh><vertices>{vs}</vertices><triangles>{ts}</triangles></mesh>"


def shelf(cx, cy):
    column = box(cx - 5, cy - 5, 0, cx + 5, cy + 5, 20)
    slab = box(cx - 5, cy - 20, 20, cx + 5, cy + 20, 23)
    return merge(column, slab)


def write_3mf(path, objects, ranges=None):
    """`objects`: (name, mesh, settings dict); `ranges`: {object index:
    [(min_z, max_z, settings dict)]}."""
    ranges = ranges or {}
    n = len(objects)
    parts = "".join(
        f'<object id="{i + 1}" p:UUID="{uuid.uuid4()}" type="model">{mesh_xml(*m)}</object>'
        for i, (_, m, _) in enumerate(objects)
    )
    sub_model = (
        f'<?xml version="1.0" encoding="UTF-8"?><model {NS}>'
        '<metadata name="BambuStudio:3mfVersion">1</metadata>'
        f"<resources>{parts}</resources><build/></model>"
    )
    res, items = "", ""
    for i in range(n):
        oid = n + 1 + i
        res += (
            f'<object id="{oid}" p:UUID="{uuid.uuid4()}" type="model"><components>'
            f'<component p:path="/3D/Objects/object_1.model" objectid="{i + 1}" p:UUID="{uuid.uuid4()}" '
            'transform="1 0 0 0 1 0 0 0 1 0 0 0"/></components></object>'
        )
        items += (
            f'<item objectid="{oid}" p:UUID="{uuid.uuid4()}" transform="1 0 0 0 1 0 0 0 1 0 0 0" printable="1"/>'
        )
    main_model = (
        f'<?xml version="1.0" encoding="UTF-8"?><model {NS}>'
        '<metadata name="Application">nudl object settings test</metadata>'
        '<metadata name="BambuStudio:3mfVersion">1</metadata>'
        f'<resources>{res}</resources><build p:UUID="{uuid.uuid4()}">{items}</build></model>'
    )
    cfg = '<?xml version="1.0" encoding="UTF-8"?><config>'
    for i, (name, m, settings) in enumerate(objects):
        oid = n + 1 + i
        meta = "".join(f'<metadata key="{k}" value="{val}"/>' for k, val in settings.items())
        cfg += (
            f'<object id="{oid}"><metadata key="name" value="{name}"/><metadata key="extruder" value="1"/>{meta}'
            f'<part id="{i + 1}" subtype="normal_part"><metadata key="name" value="{name}"/>'
            '<metadata key="matrix" value="1 0 0 0 0 1 0 0 0 0 1 0 0 0 0 1"/>'
            f'<mesh_stat face_count="{len(m[1])}" edges_fixed="0" degenerate_facets="0" '
            'facets_removed="0" facets_reversed="0" backwards_edges="0"/></part></object>'
        )
    cfg += "</config>"
    ctypes = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        '<Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>'
        '<Default Extension="config" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>'
        '<Default Extension="xml" ContentType="application/xml"/>'
        "</Types>"
    )
    rels = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        '<Relationship Target="/3D/3dmodel.model" Id="rel-1" '
        'Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>'
    )
    model_rels = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        '<Relationship Target="/3D/Objects/object_1.model" Id="rel-1" '
        'Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>'
    )
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("[Content_Types].xml", ctypes)
        z.writestr("_rels/.rels", rels)
        z.writestr("3D/3dmodel.model", main_model)
        z.writestr("3D/_rels/3dmodel.model.rels", model_rels)
        z.writestr("3D/Objects/object_1.model", sub_model)
        z.writestr("Metadata/model_settings.config", cfg)
        if ranges:
            # Keyed by the 1-based index of the object among the model's
            # objects (Bambu's `bbs_3mf.cpp`).
            xml = '<?xml version="1.0" encoding="utf-8"?>\n<objects>\n'
            for i, rs in sorted(ranges.items()):
                xml += f' <object id="{i + 1}">\n'
                for lo, hi, s in rs:
                    xml += f'  <range min_z="{lo:g}" max_z="{hi:g}">\n'
                    xml += "".join(f'   <option opt_key="{k}">{v}</option>\n' for k, v in s.items())
                    xml += "  </range>\n"
                xml += " </object>\n"
            xml += "</objects>\n"
            z.writestr("Metadata/layer_config_ranges.xml", xml)


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(".local", "models")
    os.makedirs(out, exist_ok=True)
    write_3mf(
        os.path.join(out, "obj-mixed.3mf"),
        [
            ("fine shelf", shelf(C - 45, C), {"layer_height": "0.12", "enable_support": "1"}),
            ("coarse shelf", shelf(C - 15, C), {"layer_height": "0.28"}),
            ("pin", cylinder(C + 15, C, 3.0, 40.0), {"brim_type": "outer_only", "brim_width": "6"}),
            ("plain", box(C + 30, C - 10, 0, C + 50, C + 10, 20), {}),
        ],
    )
    write_3mf(
        os.path.join(out, "obj-heights.3mf"),
        [
            ("fine shelf", shelf(C - 45, C), {"layer_height": "0.12", "wall_loops": "3"}),
            ("coarse shelf", shelf(C - 15, C), {"layer_height": "0.28", "seam_position": "back"}),
            ("pin", cylinder(C + 15, C, 3.0, 40.0), {"brim_type": "outer_only", "brim_width": "6"}),
            ("plain", box(C + 30, C - 10, 0, C + 50, C + 10, 20), {}),
        ],
    )
    write_3mf(
        os.path.join(out, "obj-ranges.3mf"),
        [
            ("ranged block", box(C - 30, C - 10, 0, C - 10, C + 10, 24), {}),
            ("plain", box(C + 10, C - 10, 0, C + 30, C + 10, 20), {}),
        ],
        ranges={0: [(6.0, 14.0, {"layer_height": "0.08", "sparse_infill_density": "40%"})]},
    )


if __name__ == "__main__":
    main()
