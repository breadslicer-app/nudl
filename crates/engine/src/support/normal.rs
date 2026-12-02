//! Normal (grid) supports: Bambu's `PrintObjectSupportMaterial` in its
//! plainest form. Each overhang is projected straight down, one support
//! layer under a gap of `support_top_z_distance`, until it reaches the bed or
//! the part; it keeps `support_object_xy_distance` from the part. The top
//! `support_interface_top_layers` are dense (roof), so are the bottom ones
//! where it stands on the part (floor).

use nudl_geom::{ExPolygons, Join, Paths, scaled};
use nudl_profile::PrintConfig;

use super::{Layer, SupportLayer};

/// `enforced` are the painted enforcers' overhangs (empty if none): they
/// join the automatic ones, except that "on build plate only" does not stop
/// them (Bambu projects enforcers separately, untrimmed).
pub(crate) fn generate(
    outlines: &[ExPolygons],
    _layers: &[Layer],
    overhangs: &[Paths],
    enforced: &[Paths],
    cfg: &PrintConfig,
) -> Vec<SupportLayer> {
    if enforced.iter().all(Vec::is_empty) {
        return columns(outlines, overhangs, cfg, cfg.support.on_build_plate_only);
    }
    let n = outlines.len();
    let at = |v: &[Paths], l: usize| v.get(l).cloned().unwrap_or_default();
    if !cfg.support.on_build_plate_only {
        let merged: Vec<Paths> = (0..n)
            .map(|l| {
                let (a, b) = (at(overhangs, l), at(enforced, l));
                if b.is_empty() { a } else { nudl_geom::union(&[a, b].concat()) }
            })
            .collect();
        return columns(outlines, &merged, cfg, false);
    }
    let auto = columns(outlines, overhangs, cfg, true);
    let forced = columns(outlines, enforced, cfg, false);
    auto.into_iter()
        .zip(forced)
        .map(|(a, b)| {
            if b.is_empty() {
                return a;
            }
            let roof = nudl_geom::union(&[a.roof, b.roof].concat());
            let floor = nudl_geom::union(&[a.floor, b.floor].concat());
            let mut base = nudl_geom::union(&[a.base, b.base].concat());
            let dense = [roof.clone(), floor.clone()].concat();
            if !dense.is_empty() {
                base = nudl_geom::difference(&base, &dense);
            }
            SupportLayer { base, roof, floor, cooldown: Paths::new() }
        })
        .collect()
}

/// The columns under `overhangs`; `plate_only` stops them where they land
/// on the part.
fn columns(outlines: &[ExPolygons], overhangs: &[Paths], cfg: &PrintConfig, plate_only: bool) -> Vec<SupportLayer> {
    let s = &cfg.support;
    let n = outlines.len();
    let layer_h = cfg.layer_height;
    let z_top = (s.top_z_distance / layer_h).round() as usize;
    let z_bottom = (s.bottom_z_distance / layer_h).round() as usize;
    let xy = scaled(s.object_xy_distance) as f64;
    let roof_layers = s.interface_top_layers as usize;
    let floor_layers = if s.interface_bottom_layers < 0 { roof_layers } else { s.interface_bottom_layers as usize };
    let parts: Vec<Paths> = outlines.iter().map(|e| nudl_geom::to_paths(e)).collect();
    let mut out: Vec<SupportLayer> = vec![SupportLayer::default(); n];
    // Contact areas per support layer, and the column carried down.
    let mut column = Paths::new();
    // For each layer, the contact areas that started at most `roof_layers`
    // above it (the roof).
    let mut recent: Vec<(usize, Paths)> = Vec::new();
    for l in (0..n).rev() {
        if let Some(o) = overhangs.get(l + z_top + 1)
            && !o.is_empty()
        {
            let contact = nudl_geom::offset(o, scaled(s.expansion) as f64, Join::Miter);
            column.extend(contact.iter().cloned());
            column = nudl_geom::union(&column);
            recent.push((l, contact));
        }
        if column.is_empty() {
            continue;
        }
        // Keep clear of the part on this layer and the gap layers above.
        let mut keep_out = Paths::new();
        for part in &parts[l..=(l + z_top).min(n - 1)] {
            keep_out.extend(nudl_geom::offset(part, xy, Join::Miter));
        }
        let here = nudl_geom::difference(&column, &nudl_geom::union(&keep_out));
        // Where the column lands on the part (the layer under the bottom
        // gap is part), it stops; or everything stops for plate-only.
        if l > z_bottom {
            let under = &parts[l - z_bottom - 1];
            let landing = nudl_geom::intersection(&column, under);
            if !landing.is_empty() {
                if plate_only {
                    column.clear();
                } else {
                    column = nudl_geom::difference(&column, under);
                    // Floor: the last layers before the part.
                    for f in 0..floor_layers {
                        let fl = l + f;
                        if fl < n {
                            let floor = nudl_geom::intersection(&landing, &out[fl].base);
                            out[fl].floor.extend(floor);
                        }
                    }
                }
            }
        }
        recent.retain(|(top, _)| *top < l + roof_layers);
        let roof: Paths = recent.iter().flat_map(|(_, c)| c.iter().cloned()).collect();
        let roof = if roof.is_empty() { roof } else { nudl_geom::intersection(&here, &nudl_geom::union(&roof)) };
        out[l].base = if roof.is_empty() { here } else { nudl_geom::difference(&here, &roof) };
        out[l].roof = roof;
    }
    for layer in &mut out {
        if !layer.floor.is_empty() {
            layer.floor = nudl_geom::union(&layer.floor);
            layer.base = nudl_geom::difference(&layer.base, &layer.floor);
        }
    }
    out
}
