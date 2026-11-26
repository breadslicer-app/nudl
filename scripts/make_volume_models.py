"""Writes 3MF projects with Bambu Studio's non-printing parts (modifier,
negative volume, support enforcer and blocker volumes) into a folder
(default .local/models), for the vol-* oracles in scripts/oracle_suite.sh.

- vol-infill.3mf: a 30 x 30 x 20 mm cube with a 14 x 14 mm modifier box
  over z 4..16 off its centre, `sparse_infill_density` 50%.
- vol-walls.3mf: the same cube and box, `wall_loops` 4 and
  `outer_wall_speed` 60 (as the user's project that motivated #7).
- vol-negative.3mf: the cube with a 10 x 10 mm negative box through its
  centre (a square hole) and a second one cut into its top corner.
- vol-enforcer.3mf: a T (slab over a column, both ends overhang) with a
  support enforcer box under its front end (for `support_type=*(manual)`).
- vol-blocker.3mf: the T with a support blocker box under its front end.

The files are laid out as Bambu writes them (`3D/3dmodel.model` holds the
object as components of `3D/Objects/object_1.model`, the parts' types and
settings are in `Metadata/model_settings.config`), so Bambu's CLI reads
the parts as volumes. The Application is not Bambu Studio's: Bambu's CLI
crashes on a "Bambu" project without `project_settings.config`. Long
parts run along Y: Bambu's CLI arrange turns them that way on the A1.

Usage: python scripts/make_volume_models.py [out dir]
"""

import os
import sys
import uuid
import zipfile

C = 128.0


def box(x0, y0, z0, x1, y1, z1):
    v = [(x, y, z) for z in (z0, z1) for y in (y0, y1) for x in (x0, x1)]
    # Outward (counter-clockwise seen from outside).
    t = [
        (0, 2, 1), (1, 2, 3),  # bottom
        (4, 5, 6), (5, 7, 6),  # top
        (0, 1, 4), (1, 5, 4),  # front (y0)
        (2, 6, 3), (3, 6, 7),  # back (y1)
        (0, 4, 2), (2, 4, 6),  # left (x0)
        (1, 3, 5), (3, 7, 5),  # right (x1)
    ]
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


NS = (
    'unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" '
    'xmlns:BambuStudio="http://schemas.bambulab.com/package/2021" '
    'xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06" requiredextensions="p"'
)


def write_3mf(path, name, parts):
    """`parts`: (subtype, mesh, settings dict) in order; the first is the
    printed part."""
    ids = list(range(1, len(parts) + 1))
    obj = len(parts) + 1
    sub = "".join(
        f'<object id="{i}" p:UUID="{uuid.uuid4()}" type="{"model" if st == "normal_part" else "other"}">'
        f"{mesh_xml(*m)}</object>"
        for i, (st, m, _) in zip(ids, parts)
    )
    sub_model = (
        f'<?xml version="1.0" encoding="UTF-8"?><model {NS}>'
        '<metadata name="BambuStudio:3mfVersion">1</metadata>'
        f"<resources>{sub}</resources><build/></model>"
    )
    comps = "".join(
        f'<component p:path="/3D/Objects/object_1.model" objectid="{i}" p:UUID="{uuid.uuid4()}" '
        'transform="1 0 0 0 1 0 0 0 1 0 0 0"/>'
        for i in ids
    )
    main_model = (
        f'<?xml version="1.0" encoding="UTF-8"?><model {NS}>'
        '<metadata name="Application">nudl volume test</metadata>'
        '<metadata name="BambuStudio:3mfVersion">1</metadata>'
        f'<resources><object id="{obj}" p:UUID="{uuid.uuid4()}" type="model"><components>{comps}</components></object></resources>'
        f'<build p:UUID="{uuid.uuid4()}"><item objectid="{obj}" p:UUID="{uuid.uuid4()}" '
        'transform="1 0 0 0 1 0 0 0 1 0 0 0" printable="1"/></build></model>'
    )
    cfg_parts = ""
    for i, (st, m, settings) in zip(ids, parts):
        meta = "".join(f'<metadata key="{k}" value="{val}"/>' for k, val in settings.items())
        cfg_parts += (
            f'<part id="{i}" subtype="{st}"><metadata key="name" value="{name}-{i}"/>'
            '<metadata key="matrix" value="1 0 0 0 0 1 0 0 0 0 1 0 0 0 0 1"/>'
            f'{meta}<mesh_stat face_count="{len(m[1])}" edges_fixed="0" degenerate_facets="0" '
            'facets_removed="0" facets_reversed="0" backwards_edges="0"/></part>'
        )
    settings = (
        '<?xml version="1.0" encoding="UTF-8"?><config>'
        f'<object id="{obj}"><metadata key="name" value="{name}"/><metadata key="extruder" value="1"/>'
        f"{cfg_parts}</object></config>"
    )
    ctypes = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        '<Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>'
        '<Default Extension="config" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>'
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
        z.writestr("Metadata/model_settings.config", settings)


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(".local", "models")
    os.makedirs(out, exist_ok=True)

    cube = box(C - 15, C - 15, 0, C + 15, C + 15, 20)
    modifier = box(C - 1, C - 7, 4, C + 13, C + 7, 16)
    write_3mf(os.path.join(out, "vol-infill.3mf"), "vol-infill",
              [("normal_part", cube, {}), ("modifier_part", modifier, {"sparse_infill_density": "50%"})])
    write_3mf(os.path.join(out, "vol-walls.3mf"), "vol-walls",
              [("normal_part", cube, {}),
               ("modifier_part", modifier, {"wall_loops": "4", "outer_wall_speed": "60,nil"})])

    hole = box(C - 5, C - 5, -1, C + 5, C + 5, 21)
    corner = box(C + 8, C + 8, 14, C + 16, C + 16, 21)
    write_3mf(os.path.join(out, "vol-negative.3mf"), "vol-negative",
              [("normal_part", cube, {}), ("negative_part", hole, {}), ("negative_part", corner, {})])

    # The T, along Y: column 10 x 10 wide, slab 10 x 40 and 3 thick at z 20.
    column = box(C - 5, C - 5, 0, C + 5, C + 5, 20)
    slab = box(C - 5, C - 20, 20, C + 5, C + 20, 23)
    shelf = merge(column, slab)
    under_front = box(C - 4, C - 19, 10, C + 4, C - 6, 21)
    write_3mf(os.path.join(out, "vol-enforcer.3mf"), "vol-enforcer",
              [("normal_part", shelf, {}), ("support_enforcer", under_front, {})])
    write_3mf(os.path.join(out, "vol-blocker.3mf"), "vol-blocker",
              [("normal_part", shelf, {}), ("support_blocker", under_front, {})])


if __name__ == "__main__":
    main()
