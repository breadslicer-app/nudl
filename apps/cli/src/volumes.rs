//! The engine's volumes from a 3MF's (`nudl_model::BedVolume`): Bambu's
//! modifiers, negative volumes and support volumes. Shared by `nudl slice`
//! and the app (`apps/gui/src/slicer.rs` includes this file with `#[path]`),
//! so both slice a project's volumes the same way.

use nudl_model::{BedShape, BedVolume, VolumeKind};
use nudl_profile::{BedType, RawConfig};

/// The engine's volumes from a 3MF's (bed space): modifiers (with `raw`,
/// the configuration the plate's `PrintConfig` was made from, for their
/// regions) and negative volumes, and the support volumes when `supports`.
pub(crate) fn engine_volumes<'a>(
    volumes: impl IntoIterator<Item = &'a BedVolume>,
    raw: &RawConfig,
    bed: BedType,
    supports: bool,
) -> nudl_engine::Volumes {
    let mut out = nudl_engine::Volumes {
        base: Some((raw.clone(), bed)),
        ..nudl_engine::Volumes::default()
    };
    for v in volumes {
        match (&v.shape, v.kind) {
            (shape, VolumeKind::Modifier) => out.modifiers.push(nudl_engine::Modifier {
                shape: match shape {
                    BedShape::Mesh(m) => nudl_engine::VolumeShape::Mesh(m.clone()),
                    BedShape::Prism { hull, min_z, max_z } => nudl_engine::VolumeShape::Prism {
                        footprint: hull.clone(),
                        min_z: *min_z,
                        max_z: *max_z,
                    },
                },
                settings: v.settings.as_ref().clone(),
            }),
            (BedShape::Mesh(m), VolumeKind::Negative) => out.negatives.push(m.clone()),
            (BedShape::Mesh(m), VolumeKind::SupportEnforcer) if supports => out.enforcers.push(m.clone()),
            (BedShape::Mesh(m), VolumeKind::SupportBlocker) if supports => out.blockers.push(m.clone()),
            _ => {}
        }
    }
    out
}

/// Each slot's volumes when the plate's filaments are sliced apart
/// (`slots`, in the order they are sliced), from each object's slot and
/// bed volumes: modifiers and negative volumes act on every slot's parts
/// they meet; an object's support volumes go with its own slot.
pub(crate) fn slot_volumes(
    objects: &[(usize, Vec<BedVolume>)],
    slots: impl IntoIterator<Item = usize>,
    raw: &RawConfig,
    bed: BedType,
) -> Vec<nudl_engine::Volumes> {
    slots
        .into_iter()
        .map(|slot| {
            let mut v = engine_volumes(objects.iter().flat_map(|(_, v)| v.iter()), raw, bed, false);
            let own = engine_volumes(objects.iter().filter(|(s, _)| *s == slot).flat_map(|(_, v)| v.iter()), raw, bed, true);
            v.enforcers = own.enforcers;
            v.blockers = own.blockers;
            v
        })
        .collect()
}
