//! "Pack all into fewest plates" (Shift+A): every object of the plates not
//! locked, wherever it stands, packed again from nothing onto as few plates
//! as it takes ([`nudl_model::pack`]: each object's real shadow, turned to
//! any angle unless turning is off). The plates left empty go; locked
//! plates and their objects stay as they are (moving to their new slot
//! when a plate before them goes). On a thread, with its progress shown
//! after 300 ms; one undo step.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use nudl_model::plates::{MAX_PLATES, PlateInfo};
use nudl_model::{Object, PackSettings, Placement, WorldMesh};

use super::{App, with_app};
use crate::i18n::{fill, tr};
use crate::notices::Level;

/// The angles an object may take when turning is on (every 5°).
const TURNS: u32 = 72;

/// What a pack moves: per object, its new placement and mesh.
type Moved = Vec<(usize, Placement, Arc<WorldMesh>)>;

/// The plates after a pack, from those before (`locked`), when `used`
/// plates hold what was packed: each plate's slot before (`None`: a new
/// one), and the slot each packed plate takes. Locked plates stay, in
/// their order; unlocked ones are used in order, then new ones added; the
/// unlocked plates left over go.
pub(super) fn plates_after(locked: &[bool], used: usize) -> (Vec<Option<usize>>, Vec<usize>) {
    let mut kept: Vec<Option<usize>> = Vec::new();
    let mut packed: Vec<usize> = Vec::new();
    for (p, &l) in locked.iter().enumerate() {
        if l {
            kept.push(Some(p));
        } else if packed.len() < used {
            packed.push(kept.len());
            kept.push(Some(p));
        }
    }
    while packed.len() < used {
        packed.push(kept.len());
        kept.push(None);
    }
    if kept.is_empty() {
        kept.push(None);
    }
    (kept, packed)
}

/// Where objects that fit no plate go: in rows in front of the first row of
/// plates (-Y, where no plate ever is, however many are added), from plate
/// 1's left edge, 10 mm apart; one place per size (footprint, mm) in `sizes`.
pub(super) fn parking(layout: &nudl_model::plates::PlateLayout, sizes: impl Iterator<Item = [f64; 3]>) -> Vec<[f64; 2]> {
    const APART: f64 = 10.0;
    let (lo, _) = layout.rect(0);
    // The first row's right end: four plates.
    let right = (0..4).map(|p| layout.rect(p).1[0]).fold(f64::MIN, f64::max);
    let (mut x, mut top, mut row) = (lo[0], lo[1] - 2.0 * APART, 0.0_f64);
    sizes
        .map(|s| {
            if x > lo[0] && x + s[0] > right {
                top -= row + APART;
                x = lo[0];
                row = 0.0;
            }
            let at = [x + s[0] / 2.0, top - s[1] / 2.0];
            x += s[0] + APART;
            row = row.max(s[1]);
            at
        })
        .collect()
}

/// How many objects a pack placed on plates, of the `moved` (those it
/// parked, `parked`, are moved too).
fn packed_count(moved: usize, parked: usize) -> usize {
    moved.saturating_sub(parked)
}

impl App {
    /// Packs every object not on a locked plate into as few plates as it
    /// takes (Shift+A).
    pub(super) fn repack(self: &Rc<Self>) {
        let st = self.st.borrow();
        if st.objects.is_empty() || st.arranging || st.filling || st.sliced.is_some() {
            return;
        }
        let locked: Vec<bool> = st.plates.list.iter().map(|p| p.locked).collect();
        let members = st.members();
        let movable: Vec<usize> = (0..st.objects.len()).filter(|&i| members[i].is_none_or(|p| !locked[p])).collect();
        if movable.is_empty() {
            drop(st);
            self.notify(Level::Info, tr("Every object is on a locked plate: nothing to pack."));
            return;
        }
        let layout = st.layout();
        let (lo, hi) = layout.rect(0);
        let turn = st.saved.pack_turn;
        // Bambu's margin for supports at the bed's edge: the plate packed
        // is that much smaller, its corner that much in.
        let edge = self.arrange_edge();
        // The prime tower, where it stands on every plate.
        let obstacles: Vec<Vec<[f64; 2]>> = self
            .tower_item_on(&st, 0)
            .map(|t| t.footprint.iter().map(|p| [p[0] - lo[0] - edge, p[1] - lo[1] - edge]).collect())
            .into_iter()
            .collect();
        let settings = PackSettings {
            plate: [hi[0] - lo[0] - 2.0 * edge, hi[1] - lo[1] - 2.0 * edge],
            gap: self.arrange_gap(),
            turns: if turn { TURNS } else { 1 },
            max_plates: MAX_PLATES - locked.iter().filter(|l| **l).count(),
            obstacles,
            // Bambu's align_to_y_axis on a bed slinger (the A1 is "i3").
            prefer_y: st.profiles[0].str("printer_structure") == Some("i3"),
            ..PackSettings::default()
        };
        let objects: Vec<Object> = movable.iter().map(|&i| st.objects[i].clone()).collect();
        let worlds: Vec<Arc<WorldMesh>> = movable.iter().map(|&i| st.world[i].clone()).collect();
        let before_plates = st.plates.count();
        drop(st);

        let before = self.snapshot();
        let starts: Vec<[f64; 2]> = self.st.borrow().objects.iter().map(|o| o.placement.position).collect();
        let stop = Arc::new(AtomicBool::new(false));
        let generation = {
            let mut st = self.st.borrow_mut();
            st.arranging = true;
            st.arrange_run += 1;
            st.pending = Some(before);
            st.pack_cancel = Some(stop.clone());
            st.repack_again = false;
            (st.plate_gen, st.arrange_run, st.objects.len())
        };
        self.ui.set_busy(true);
        let done = Arc::new(AtomicUsize::new(0));
        let total = nudl_model::variant_count(movable.len(), &settings);
        self.show_pack_progress(done.clone(), total, generation.1);
        let t = Instant::now();
        let run = generation.1;
        std::thread::spawn(move || {
            use rayon::prelude::*;
            // A panic here must still end the pack (else `arranging` stays set
            // and undo, arrange and pack wait forever).
            let mut answer = crate::guard::Answer::new(move || {
                let _ = slint::invoke_from_event_loop(move || with_app(|app| app.arrange_failed(run)));
            });
            let meshes: Vec<&sc_mesh_core::IndexedMesh> = worlds.iter().map(|w| &w.mesh).collect();
            let out = nudl_model::pack(&meshes, &settings, &stop, &done);
            let (kept, slots) = plates_after(&locked, out.as_ref().map_or(0, |o| o.plates));
            let moved: Moved = out
                .as_ref()
                .map(|out| {
                    objects
                        .par_iter()
                        .zip(&out.placed)
                        .zip(&movable)
                        .filter_map(|((o, p), &i)| {
                            let p = (*p)?;
                            let mut o = o.clone();
                            let (s, c) = p.turn.sin_cos();
                            if p.turn != 0.0 {
                                o.placement.rotate(&[[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]);
                            }
                            let (lo, _) = layout.rect(slots[p.plate]);
                            o.placement.position = [lo[0] + edge + p.centre[0], lo[1] + edge + p.centre[1]];
                            Some((i, o.placement, Arc::new(o.world_mesh())))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let left: Vec<usize> = out.as_ref().map_or_else(Vec::new, |o| movable.iter().zip(&o.placed).filter(|(_, p)| p.is_none()).map(|(&i, _)| i).collect());
            // What fits no plate goes beside them, off every plate (where it
            // stood may now be another plate's, a locked one's, or packed).
            let mut moved = moved;
            if !moved.is_empty() {
                let spots = parking(&layout, left.iter().map(|&i| objects[movable.iter().position(|&m| m == i).unwrap_or(0)].size()));
                for (&i, at) in left.iter().zip(spots) {
                    let k = movable.iter().position(|&m| m == i).unwrap_or(0);
                    let mut o = objects[k].clone();
                    o.placement.position = at;
                    moved.push((i, o.placement, Arc::new(o.world_mesh())));
                }
            }
            let report = out.map(|o| (o.plates, o.at_least, o.variants, o.footprints, o.search));
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            answer.disarm();
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| app.repack_done(generation, kept, &moved, &starts, &left, before_plates, report, ms));
            });
        });
    }

    /// An arrange's or a pack's thread stopped before it answered (a
    /// panic): nothing moved, and arranging, undo and pack work again.
    pub(super) fn arrange_failed(self: &Rc<Self>, run: u64) {
        if self.st.borrow().arrange_run != run {
            return;
        }
        let scope = {
            let mut st = self.st.borrow_mut();
            st.arranging = false;
            st.pending = None;
            // New objects it was placing are no longer waiting: the next
            // load's arrange places only its own.
            st.arranging_new = None;
            st.pack_cancel = None;
            st.repack_again = false;
            st.arrange_scope.take()
        };
        self.settle_bread();
        self.end_pack_ui();
        self.ui.set_busy(false);
        self.notify(Level::Error, super::failed_text(scope));
        self.arrange_ended();
    }

    /// While a pack runs: after 300 ms, how far it is, and Cancel. Gone
    /// when the pack ends, whatever ends it.
    fn show_pack_progress(self: &Rc<Self>, done: Arc<AtomicUsize>, total: usize, run: u64) {
        let weak = Rc::downgrade(self);
        let started = Instant::now();
        self.pack_timer.start(slint::TimerMode::Repeated, Duration::from_millis(100), move || {
            let Some(app) = weak.upgrade() else { return };
            let st = app.st.borrow();
            if !st.arranging || st.arrange_run != run {
                drop(st);
                app.end_pack_ui();
                return;
            }
            drop(st);
            if started.elapsed() < Duration::from_millis(300) {
                return;
            }
            let pct = (done.load(Ordering::Relaxed) * 100 / total.max(1)).min(99);
            app.ui.set_pack_progress(fill(tr("Packing into fewest plates… {}%"), &[&pct]).into());
            app.ui.set_packing(true);
        });
    }

    /// The pack's progress and Cancel go.
    pub(super) fn end_pack_ui(&self) {
        self.pack_timer.stop();
        self.ui.set_packing(false);
        self.ui.set_pack_progress(slint::SharedString::new());
    }

    /// Cancel: the pack in flight stops; nothing moves.
    pub(super) fn cancel_pack(&self) {
        if let Some(stop) = self.st.borrow().pack_cancel.as_ref() {
            stop.store(true, Ordering::Relaxed);
        }
        self.st.borrow_mut().repack_again = false;
    }

    /// A pack is back: the plates become what it made, the objects slide
    /// to their places; one undo step.
    #[allow(clippy::too_many_arguments)]
    fn repack_done(
        self: &Rc<Self>,
        generation: (u64, u64, usize),
        kept: Vec<Option<usize>>,
        moved: &Moved,
        starts: &[[f64; 2]],
        left: &[usize],
        before_plates: usize,
        report: Option<(usize, usize, usize, Duration, Duration)>,
        ms: f64,
    ) {
        if self.st.borrow().arrange_run != generation.1 {
            return;
        }
        self.end_pack_ui();
        let before = self.st.borrow_mut().pending.take();
        let again = std::mem::take(&mut self.st.borrow_mut().repack_again);
        {
            let mut st = self.st.borrow_mut();
            st.arranging = false;
            st.pack_cancel = None;
            let changed = st.plate_gen != generation.0 || st.objects.len() != generation.2;
            if changed || report.is_none() {
                drop(st);
                self.ui.set_busy(false);
                if again {
                    // Files opened meanwhile: pack again, with them.
                    self.repack();
                    return;
                }
                self.notify(
                    Level::Info,
                    if changed { tr("Not packed: the plate changed while packing.") } else { tr("Packing cancelled: nothing was moved.") },
                );
                self.arrange_ended();
                return;
            }
        }
        let Some((plates, at_least, variants, footprints, search)) = report.filter(|_| !moved.is_empty()) else {
            // Nothing fits any plate: everything stays.
            self.ui.set_busy(false);
            self.tell_no_room(left.iter().copied(), false);
            self.arrange_ended();
            return;
        };
        {
            let mut guard = self.st.borrow_mut();
            let st = &mut *guard;
            let layout = st.layout();
            // Locked plates keep their objects where they stand on them,
            // in their new slot.
            let members = st.members();
            for (slot, from) in kept.iter().enumerate() {
                let Some(p) = *from else { continue };
                if p == slot || !st.plates.list[p].locked {
                    continue;
                }
                let (a, b) = (layout.offset(p), layout.offset(slot));
                for (i, _) in members.iter().enumerate().filter(|(_, m)| **m == Some(p)) {
                    st.objects[i].placement.position[0] += b[0] - a[0];
                    st.objects[i].placement.position[1] += b[1] - a[1];
                    st.world[i] = Arc::new(st.objects[i].world_mesh());
                }
            }
            for (i, placement, world) in moved {
                st.objects[*i].placement = *placement;
                st.world[*i] = world.clone();
            }
            // A load that landed during the pack is placed now.
            for o in &mut st.objects {
                o.settle_bread();
            }
            let active = st.plates.active;
            let old = std::mem::take(&mut st.plates.list);
            st.plates.list = kept.iter().map(|k| k.map_or_else(PlateInfo::default, |p| old[p].clone())).collect();
            st.plates.active = kept.iter().position(|k| *k == Some(active)).unwrap_or(0);
            st.selection.clear();
            st.multi = false;
        }
        eprintln!(
            "[nudl-gui] pack {} object(s): {plates} plate(s) (at least {at_least}, {variants} variant(s); footprints {:.0} ms, search {:.0} ms), {} plate(s) in all, in {ms:.0} ms",
            packed_count(moved.len(), left.len()),
            footprints.as_secs_f64() * 1000.0,
            search.as_secs_f64() * 1000.0,
            self.st.borrow().plates.count(),
        );
        if let Some(before) = before {
            self.record_step(before);
        }
        let now = self.st.borrow().plates.count();
        self.tell_no_room(left.iter().copied(), true);
        self.slide_from(starts, None);
        let packed = packed_count(moved.len(), left.len());
        self.ui.set_hint(fill(tr("Packed {} object(s) onto {} plate(s) (there were {})"), &[&packed, &now, &before_plates]).into());
        self.clear_hint_later();
        self.frame_plates(true);
        self.plate_changed();
    }

    /// Turning objects to pack tighter, on or off (kept for next time).
    pub(super) fn set_pack_turn(&self, on: bool) {
        self.st.borrow_mut().saved.pack_turn = on;
        self.ui.set_pack_turn(on);
        self.persist();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locked_plates_stay_and_empty_unlocked_ones_go() {
        // Plates 1, 2, 4 unlocked, 3 locked; the pack takes 2 plates:
        // plates 1 and 2 hold it, 3 (locked) moves to slot 3, 4 goes.
        let (kept, slots) = plates_after(&[false, false, true, false], 2);
        assert_eq!(kept, vec![Some(0), Some(1), Some(2)]);
        assert_eq!(slots, vec![0, 1]);
        // One plate used: plate 2 goes, the locked one moves to slot 2.
        let (kept, slots) = plates_after(&[false, false, true, false], 1);
        assert_eq!(kept, vec![Some(0), Some(2)]);
        assert_eq!(slots, vec![0]);
        // A locked plate first: the pack starts after it.
        let (kept, slots) = plates_after(&[true, false], 3);
        assert_eq!(kept, vec![Some(0), Some(1), None, None]);
        assert_eq!(slots, vec![1, 2, 3]);
        // Nothing packed and nothing locked: one empty plate stays.
        assert_eq!(plates_after(&[false, false], 0).0, vec![None]);
    }

    /// "Packed N objects" counts what went on plates, not what was parked.
    #[test]
    fn parked_objects_are_not_counted_as_packed() {
        assert_eq!(packed_count(14, 2), 12);
        assert_eq!(packed_count(14, 0), 14);
    }

    /// What fits no plate is parked in front of the plates, never on one
    /// (nor where a plate added later would be).
    #[test]
    fn what_fits_no_plate_is_parked_off_the_plates() {
        let layout = nudl_model::plates::PlateLayout::new([0.0, 0.0], [256.0, 256.0]);
        let sizes = [[300.0, 300.0, 2.0], [40.0, 100.0, 5.0], [40.0, 200.0, 5.0], [20.0, 20.0, 5.0]];
        let spots = parking(&layout, sizes.iter().copied());
        let front = layout.rect(0).0[1];
        let boxes: Vec<([f64; 2], [f64; 2])> =
            spots.iter().zip(&sizes).map(|(c, s)| ([c[0] - s[0] / 2.0, c[1] - s[1] / 2.0], [c[0] + s[0] / 2.0, c[1] + s[1] / 2.0])).collect();
        for (k, (lo, hi)) in boxes.iter().enumerate() {
            assert!(hi[1] < front, "{k} not in front of the plates");
            assert_eq!(layout.plate_at(36, [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]), None, "{k}");
            for (j, (a, b)) in boxes.iter().enumerate().skip(k + 1) {
                let apart = hi[0] <= a[0] || b[0] <= lo[0] || hi[1] <= a[1] || b[1] <= lo[1];
                assert!(apart, "{k} and {j} overlap");
            }
        }
    }
}
