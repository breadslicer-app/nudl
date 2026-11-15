"""Writes the multi-filament test projects nudl compares against Bambu Studio
into a folder (default .local/models): 3MF files whose objects (or parts)
carry Bambu's `extruder` metadata in Metadata/model_settings.config, the way
Bambu Studio saves a painted-by-object plate.

- two-cubes.3mf: two 20 mm cubes side by side, filament 1 and filament 2.
- capped-cube.3mf: one object of two parts (triangle ranges, `firstid` /
  `lastid`), a 20 x 20 x 10 mm base on filament 1 under a 20 x 20 x 10 mm cap
  on filament 2: one filament change, where the cap starts.
- four-cubes.3mf: four 15 mm cubes on filaments 1-4 (every slot of an AMS Lite).

Usage: python scripts/make_multi_models.py [out dir]
"""

import os
import sys
import zipfile


def box(x0, y0, z0, x1, y1, z1):
    """Vertices and triangles (outward) of an axis-aligned box."""
    v = [(x, y, z) for z in (z0, z1) for y in (y0, y1) for x in (x0, x1)]
    # 0:(x0,y0,z0) 1:(x1,y0,z0) 2:(x0,y1,z0) 3:(x1,y1,z0) 4..7 the same at z1
    t = [
        (0, 2, 3), (0, 3, 1),  # bottom
        (4, 5, 7), (4, 7, 6),  # top
        (0, 1, 5), (0, 5, 4),  # front (y0)
        (2, 6, 7), (2, 7, 3),  # back (y1)
        (0, 4, 6), (0, 6, 2),  # left (x0)
        (1, 3, 7), (1, 7, 5),  # right (x1)
    ]
    return v, t


def mesh_xml(v, t):
    vs = "".join(f'<vertex x="{x:g}" y="{y:g}" z="{z:g}"/>' for x, y, z in v)
    ts = "".join(f'<triangle v1="{a}" v2="{b}" v3="{c}"/>' for a, b, c in t)
    return f"<mesh><vertices>{vs}</vertices><triangles>{ts}</triangles></mesh>"


def write_3mf(path, objects):
    """`objects`: [(name, [(part name, extruder, (v, t))...], (tx, ty))]. Each
    object is one 3MF object holding all its parts' triangles; the parts are
    its triangle ranges, as Bambu writes them."""
    res, items, settings = [], [], []
    for oid, (name, parts, (tx, ty)) in enumerate(objects, start=1):
        vs, ts, ranges = [], [], []
        for _pname, _ext, (v, t) in parts:
            base = len(vs)
            first = len(ts)
            vs += v
            ts += [(a + base, b + base, c + base) for a, b, c in t]
            ranges.append((first, len(ts) - 1))
        res.append(f'<object id="{oid}" name="{name}" type="model">{mesh_xml(vs, ts)}</object>')
        items.append(f'<item objectid="{oid}" transform="1 0 0 0 1 0 0 0 1 {tx:g} {ty:g} 0" printable="1"/>')
        ps = []
        for pid, ((pname, ext, _), (a, b)) in enumerate(zip(parts, ranges), start=1):
            ps.append(
                f'<part id="{pid}" subtype="normal_part" firstid="{a}" lastid="{b}">'
                f'<metadata key="name" value="{pname}"/>'
                f'<metadata key="extruder" value="{ext}"/>'
                f'<mesh_stat edges_fixed="0" degenerate_facets="0" facets_removed="0" facets_reversed="0" backwards_edges="0"/>'
                f"</part>"
            )
        settings.append(
            f'<object id="{oid}"><metadata key="name" value="{name}"/>'
            f'<metadata key="extruder" value="{parts[0][1]}"/>' + "".join(ps) + "</object>"
        )
    model = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">'
        f'<resources>{"".join(res)}</resources><build>{"".join(items)}</build></model>'
    )
    config = '<?xml version="1.0" encoding="UTF-8"?><config>' + "".join(settings) + "</config>"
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


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(".local", "models")
    os.makedirs(out, exist_ok=True)
    cube = box(-10, -10, 0, 10, 10, 20)
    write_3mf(os.path.join(out, "two-cubes.3mf"), [
        ("cube_a", [("cube_a", 1, cube)], (103, 128)),
        ("cube_b", [("cube_b", 2, cube)], (153, 128)),
    ])
    write_3mf(os.path.join(out, "capped-cube.3mf"), [
        ("capped", [("base", 1, box(-10, -10, 0, 10, 10, 10)), ("cap", 2, box(-10, -10, 10, 10, 10, 20))], (128, 128)),
    ])
    small = box(-7.5, -7.5, 0, 7.5, 7.5, 15)
    write_3mf(os.path.join(out, "four-cubes.3mf"), [
        (f"cube_{i + 1}", [(f"cube_{i + 1}", i + 1, small)], (98 + 30 * (i % 3), 113 + 30 * (i // 3)))
        for i in range(4)
    ])


if __name__ == "__main__":
    main()
