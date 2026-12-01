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
        // The prime tower, where it stands on every plate.
        let obstacles: Vec<Vec<[f64; 2]>> =
            self.tower_item_on(&st, 0).map(|t| t.footprint.iter().map(|p| [p[0] - lo[0], p[1] - lo[1]]).collect()).into_iter().collect();
        let settings = PackSettings {
            plate: [hi[0] - lo[0], hi[1] - lo[1]],
            gap: self.arrange_gap(),
            turns: if turn { TURNS } else { 1 },
            max_plates: MAX_PLATES - locked.iter().filter(|l| **l).count(),
            obstacles,
            ..PackSettings::default()
        };
        let objects: Vec<Object> = movable.iter().map(|&i| st.objects[i].clone()).collect();
        let worlds: Vec<Arc<WorldMesh>> = movable.iter().map(|&i| st.world[i].clone()).collect();
        let before_plates = st.plates.count();
        drop(st);

        let before = self.snapshot();
        let starts: Vec<[f64; 2]> = self.st.borrow().objects.iter().map(|o| o.placement.position).collect();
        let generation = {
            let mut st = self.st.borrow_mut();
            st.arranging = true;
            st.arrange_run += 1;
            st.pending = Some(before);
            (st.plate_gen, st.arrange_run, st.objects.len())
        };
        self.ui.set_busy(true);
        let done = Arc::new(AtomicUsize::new(0));
        let total = nudl_model::variant_count(movable.len(), settings.turns);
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
            let out = nudl_model::pack(&meshes, &settings, &AtomicBool::new(false), &done);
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
                            o.placement.position = [lo[0] + p.centre[0], lo[1] + p.centre[1]];
                            Some((i, o.placement, Arc::new(o.world_mesh())))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let left: Vec<usize> = out.as_ref().map_or_else(Vec::new, |o| movable.iter().zip(&o.placed).filter(|(_, p)| p.is_none()).map(|(&i, _)| i).collect());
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
        {
            let mut st = self.st.borrow_mut();
            st.arranging = false;
            st.pending = None;
        }
        self.pack_timer.stop();
        self.ui.set_hint(slint::SharedString::new());
        self.ui.set_busy(false);
        self.notify(Level::Error, tr("Arranging stopped unexpectedly: nothing was moved."));
        self.arrange_ended();
    }

    /// While a pack runs: after 300 ms, how far it is.
    fn show_pack_progress(self: &Rc<Self>, done: Arc<AtomicUsize>, total: usize, run: u64) {
        let weak = Rc::downgrade(self);
        let started = Instant::now();
        self.pack_timer.start(slint::TimerMode::Repeated, Duration::from_millis(100), move || {
            let Some(app) = weak.upgrade() else { return };
            let st = app.st.borrow();
            if !st.arranging || st.arrange_run != run {
                drop(st);
                app.pack_timer.stop();
                return;
            }
            drop(st);
            if started.elapsed() < Duration::from_millis(300) {
                return;
            }
            let pct = (done.load(Ordering::Relaxed) * 100 / total.max(1)).min(99);
            app.ui.set_hint(fill(tr("Packing into fewest plates… {}%"), &[&pct]).into());
        });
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
        self.pack_timer.stop();
        self.ui.set_hint(slint::SharedString::new());
        let before = self.st.borrow_mut().pending.take();
        {
            let mut st = self.st.borrow_mut();
            st.arranging = false;
            if st.plate_gen != generation.0 || st.objects.len() != generation.2 {
                drop(st);
                self.ui.set_busy(false);
                self.notify(Level::Info, tr("Not arranged: the plate changed while arranging."));
                self.arrange_ended();
                return;
            }
        }
        let Some((plates, at_least, variants, footprints, search)) = report.filter(|_| !moved.is_empty()) else {
            // Nothing fits any plate: everything stays.
            self.ui.set_busy(false);
            self.tell_no_room(left.iter().copied());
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
            let active = st.plates.active;
            let old = std::mem::take(&mut st.plates.list);
            st.plates.list = kept.iter().map(|k| k.map_or_else(PlateInfo::default, |p| old[p].clone())).collect();
            st.plates.active = kept.iter().position(|k| *k == Some(active)).unwrap_or(0);
            st.selection.clear();
            st.multi = false;
        }
        eprintln!(
            "[nudl-gui] pack {} object(s): {plates} plate(s) (at least {at_least}, {variants} variant(s); footprints {:.0} ms, search {:.0} ms), {} plate(s) in all, in {ms:.0} ms",
            moved.len(),
            footprints.as_secs_f64() * 1000.0,
            search.as_secs_f64() * 1000.0,
            self.st.borrow().plates.count(),
        );
        if let Some(before) = before {
            self.record_step(before);
        }
        let now = self.st.borrow().plates.count();
        self.tell_no_room(left.iter().copied());
        self.slide_from(starts, None);
        self.ui.set_hint(fill(tr("Packed {} object(s) onto {} plate(s) (there were {})"), &[&moved.len(), &now, &before_plates]).into());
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
}
