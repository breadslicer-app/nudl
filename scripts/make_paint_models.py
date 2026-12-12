"""Writes 3MF projects with painted supports (Bambu Studio's per-triangle
`paint_supports` attribute) into a folder (default .local/models), for the
painted-support oracles in scripts/oracle_suite.sh.

- paint-slope-enforcer.3mf: a block with a 45 degree sloped underside (more
  than `support_threshold_angle` 30, so `tree(auto)` leaves it alone); the
  slope is painted as an enforcer.
- paint-shelf-blocker.3mf: a T (slab over a column, both sides overhang);
  the left underside is painted as a blocker.
- paint-shelf-enforcer.3mf: the same T, the left underside painted as an
  enforcer (for the `(manual)` support types).
- paint-shelf-split.3mf: the same T, its left underside painted by split
  triangles (TriangleSelector sub-triangles): one corner of each of the
  two underside triangles, two levels deep.
- fuzzy-side.3mf: a 20 x 40 x 20 mm block whose +X side is painted with
  fuzzy skin (Bambu's `paint_fuzzy_skin`), for the painted fuzzy skin
  oracles (fuzzy_skin=none: only that side is fuzzy).
- fuzzy-split.3mf: the same block, its +X side painted by split triangles
  (one corner of each side triangle, two levels deep).
- fuzzy-two.3mf: two objects, that block with its +X side painted and,
  beside it, the sloped block unpainted (its overhang walls slow down by
  degree); fuzzy-two-none.3mf: the same without paint. The sloped block's
  walls must be the same in both.

Each model is one welded mesh in one object, laid along Y (Bambu's CLI
arrange turns long parts to Y on the A1). Strings: "4" is a whole enforcer
triangle, "8" a whole blocker; "400030003" splits a triangle in four,
then its first child in four, and enforces that child's first child.

Usage: python scripts/make_paint_models.py [out dir]
"""

import os
import sys
import zipfile

C = 128.0
ENFORCER, BLOCKER = "4", "8"
# Root 3-split (nibble 3); children stored last first: 0, 0, 0, then child 0
# split again (3) whose children are 0, 0, 0, enforcer (4). Hex digits are
# written last nibble first.
SPLIT_CORNER = "400030003"


def ccw(poly):
    a = sum(poly[i][0] * poly[(i + 1) % len(poly)][1] - poly[(i + 1) % len(poly)][0] * poly[i][1] for i in range(len(poly)))
    return poly if a > 0 else poly[::-1]


def ear_clip(poly):
    idx = list(range(len(poly)))
    out = []

    def sign(p1, p2, p3):
        return (p1[0] - p3[0]) * (p2[1] - p3[1]) - (p2[0] - p3[0]) * (p1[1] - p3[1])

    while len(idx) > 3:
        for k in range(len(idx)):
            i0, i1, i2 = idx[k - 1], idx[k], idx[(k + 1) % len(idx)]
            a, b, c = poly[i0], poly[i1], poly[i2]
            if (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]) <= 0:
                continue
            if any(sign(poly[j], a, b) >= 0 and sign(poly[j], b, c) >= 0 and sign(poly[j], c, a) >= 0
                   for j in idx if j not in (i0, i1, i2)):
                continue
            out.append((i0, i1, i2))
            idx.pop(k)
            break
    out.append(tuple(idx))
    return out


def extrude_xz(profile, y0, y1):
    """A welded prism: `profile` (x, z) extruded along Y. Returns vertices,
    triangles and, for each profile edge i (from point i to i+1), its two
    side triangles' indices."""
    p = ccw(profile)
    n = len(p)
    v = [(x, y0, z) for x, z in p] + [(x, y1, z) for x, z in p]
    t, sides = [], {}
    for a, b, c in ear_clip(p):
        t.append((a, b, c))  # front (y0), facing -Y
    for a, b, c in ear_clip(p):
        t.append((a + n, c + n, b + n))  # back (y1)
    for i in range(n):
        j = (i + 1) % n
        sides[i] = (len(t), len(t) + 1)
        t.append((i, j + n, j))
        t.append((i, i + n, j + n))
    return p, v, t, sides


def object_name(i, objects):
    return "painted" if len(objects) == 1 else f"painted{i}"


def model_xml(objects, attr="paint_supports"):
    """`objects`: (vertices, triangles, paint) of each object."""
    res, build = "", ""
    for i, (v, t, paint) in enumerate(objects, 1):
        name = object_name(i, objects)
        vs = "".join(f'<vertex x="{x:g}" y="{y:g}" z="{z:g}"/>' for x, y, z in v)
        ts = "".join(
            f'<triangle v1="{a}" v2="{b}" v3="{c}"' + (f' {attr}="{paint[k]}"' if k in paint else "") + "/>"
            for k, (a, b, c) in enumerate(t)
        )
        res += f'<object id="{i}" name="{name}" type="model"><mesh><vertices>{vs}</vertices><triangles>{ts}</triangles></mesh></object>'
        build += f'<item objectid="{i}" transform="1 0 0 0 1 0 0 0 1 0 0 0" printable="1"/>'
    return (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">'
        '<metadata name="Application">nudl paint test</metadata>'
        f"<resources>{res}</resources><build>{build}</build></model>"
    )


def write_3mf(path, v, t, paint, attr="paint_supports"):
    write_3mf_objects(path, [(v, t, paint)], attr)


def write_3mf_objects(path, objects, attr="paint_supports"):
    settings = '<?xml version="1.0" encoding="UTF-8"?><config>'
    for i, (_, t, _) in enumerate(objects, 1):
        name = object_name(i, objects)
        settings += (
            f'<object id="{i}"><metadata key="name" value="{name}"/><metadata key="extruder" value="1"/>'
            f'<part id="1" subtype="normal_part" firstid="0" lastid="{len(t) - 1}">'
            f'<metadata key="name" value="{name}"/></part></object>'
        )
    settings += "</config>"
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
        z.writestr("3D/3dmodel.model", model_xml(objects, attr))
        z.writestr("Metadata/model_settings.config", settings)


def edge_of(p, a, b):
    """Index of the profile edge from point a to point b (either way)."""
    for i in range(len(p)):
        j = (i + 1) % len(p)
        if {p[i], p[j]} == {a, b}:
            return i
    raise ValueError((a, b))


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(".local", "models")
    os.makedirs(out, exist_ok=True)

    # A 45 degree sloped underside reaching 15 mm out, 40 mm along Y.
    slope = [(-10, 0), (10, 0), (10, 10), (25, 25), (25, 30), (-10, 30)]
    slope = [(x + C, z) for x, z in slope]
    p, v, t, sides = extrude_xz(slope, C - 20, C + 20)
    e = edge_of(p, (10 + C, 10), (25 + C, 25))
    write_3mf(os.path.join(out, "paint-slope-enforcer.3mf"), v, t, {k: ENFORCER for k in sides[e]})

    # The T: column 10 wide, slab 40 wide and 3 thick at z 20, 50 along Y.
    shelf = [(-5, 0), (5, 0), (5, 20), (20, 20), (20, 23), (-20, 23), (-20, 20), (-5, 20)]
    shelf = [(x + C, z) for x, z in shelf]
    p, v, t, sides = extrude_xz(shelf, C - 25, C + 25)
    left = sides[edge_of(p, (-20 + C, 20), (-5 + C, 20))]
    write_3mf(os.path.join(out, "paint-shelf-blocker.3mf"), v, t, {k: BLOCKER for k in left})
    write_3mf(os.path.join(out, "paint-shelf-enforcer.3mf"), v, t, {k: ENFORCER for k in left})
    write_3mf(os.path.join(out, "paint-shelf-split.3mf"), v, t, {k: SPLIT_CORNER for k in left})

    # A block with its +X side painted with fuzzy skin.
    block = [(-10, 0), (10, 0), (10, 20), (-10, 20)]
    block = [(x + C, z) for x, z in block]
    p, v, t, sides = extrude_xz(block, C - 20, C + 20)
    side = sides[edge_of(p, (10 + C, 0), (10 + C, 20))]
    write_3mf(os.path.join(out, "fuzzy-side.3mf"), v, t, {k: ENFORCER for k in side}, "paint_fuzzy_skin")
    write_3mf(os.path.join(out, "fuzzy-split.3mf"), v, t, {k: SPLIT_CORNER for k in side}, "paint_fuzzy_skin")

    # Two objects: the painted block at -X, the unpainted sloped block at +X.
    painted = ([(x - 25, y, z) for x, y, z in v], t, {k: ENFORCER for k in side})
    _, sv, st, _ = extrude_xz([(x + C + 15, z) for x, z in [(-10, 0), (10, 0), (10, 10), (25, 25), (25, 30), (-10, 30)]], C - 20, C + 20)
    slope_obj = (sv, st, {})
    write_3mf_objects(os.path.join(out, "fuzzy-two.3mf"), [painted, slope_obj], "paint_fuzzy_skin")
    write_3mf_objects(os.path.join(out, "fuzzy-two-none.3mf"), [(painted[0], t, {}), slope_obj], "paint_fuzzy_skin")


if __name__ == "__main__":
    main()
