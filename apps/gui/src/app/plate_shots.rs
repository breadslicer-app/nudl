//! The plates' screenshots and measurements (`--screenshot <dir>`, at the end
//! of the run or alone with `--only plates`): three plates with objects on
//! each, the active one in amber, the list grouped by plate, the toolpaths
//! with the plate switcher, a move onto another plate and its undo, "Export
//! all" read back, the project saved with its plates and read back, the
//! frame time from 1 to 32 plates of 10 objects, the package of several
//! plates opened as it is; on the phone the plate strip, the plate's sheet
//! and the toolpaths of a plate.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use nudl_model::Object;
use nudl_model::plates::PlateInfo;

use super::App;

impl App {
    /// Three plates of the opened model: two copies on plate 1, one turned on
    /// plate 2 (the active one), three on plate 3, named; every plate sliced.
    pub(super) fn shot_three_plates(self: &Rc<Self>) {
        // A project of its own plates opened for the run: those, sliced.
        if self.st.borrow().plates.count() >= 3 && self.st.borrow().sliced.is_none() {
            let t = Instant::now();
            if let Some(s) = self.shots.borrow_mut().as_mut() {
                s.slice_all_at = Some(t);
            }
            self.slice_all();
            self.frame_plates(true);
            eprintln!("[nudl-gui] plates: slicing the project's {} plates (asked in {:.1} ms)", self.st.borrow().plates.count(), t.elapsed().as_secs_f64() * 1000.0);
            return;
        }
        // The opened model; after a sliced file, a 20 mm cube.
        let model = self.st.borrow().objects.first().cloned().unwrap_or_else(|| {
            Object::new("cube".into(), crate::geometry::cuboid([0.0; 3], [20.0; 3]), [0.0, 0.0])
        });
        self.leave_sliced();
        let layout = self.st.borrow().layout();
        self.checkpoint();
        {
            let mut st = self.st.borrow_mut();
            st.objects.clear();
            st.world.clear();
            st.selection.clear();
            st.plates.list = vec![
                PlateInfo { name: "Pair".into(), ..PlateInfo::default() },
                PlateInfo { name: "Turned".into(), ..PlateInfo::default() },
                PlateInfo { name: "Batch".into(), ..PlateInfo::default() },
            ];
            st.plates.active = 1;
        }
        let place = |p: usize, d: [f64; 2], turn: f64| {
            let mut o = model.clone();
            if turn != 0.0 {
                o.placement.rotate(&nudl_model::rotation_from_euler_deg([0.0, 0.0, turn]));
            }
            let c = layout.centre(p);
            o.placement.position = [c[0] + d[0], c[1] + d[1]];
            o
        };
        let objects: Vec<Object> = vec![
            place(0, [-40.0, 0.0], 0.0),
            place(0, [40.0, 0.0], 0.0),
            place(1, [0.0, 0.0], 30.0),
            place(2, [-60.0, 0.0], 0.0),
            place(2, [0.0, 0.0], 0.0),
            place(2, [60.0, 0.0], 0.0),
        ];
        {
            let mut st = self.st.borrow_mut();
            for o in objects {
                st.world.push(Arc::new(o.world_mesh()));
                st.objects.push(o);
            }
        }
        // Whatever does not fit where it was put goes where there is room.
        if !self.all_on_bed(0) {
            let t = Instant::now();
            let items = self.arrange_items(&|_| true, &[0, 1, 2]);
            let plan = nudl_model::PlatePlan { order: vec![0, 1, 2], new_from: 3, max_plates: 3 };
            let placed = nudl_model::arrange_plates(&items, |p| self.plate_params(p), &plan, true);
            let n = self.st.borrow().objects.len();
            self.apply_arrange(&placed, n);
            eprintln!("[nudl-gui] plates: arranged the shot's objects in {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
        }
        self.plate_changed();
        self.slice_all();
        self.frame_plates(true);
        let st = self.st.borrow();
        let per: Vec<usize> = (0..st.plates.count()).map(|p| st.objects_on(p).len()).collect();
        eprintln!("[nudl-gui] plates: {} plates, objects per plate {per:?}, active {}", st.plates.count(), st.plates.active + 1);
    }

    /// A move onto another plate by the transform fields (the object list
    /// follows), then its undo.
    pub(super) fn shot_move_across(self: &Rc<Self>) {
        let Some(i) = self.st.borrow().objects_on(2).first().copied() else { return };
        let from = self.st.borrow().plate_of(i);
        self.select(Some(i));
        // Plate 1's centre, from plate 3: the X field is on the object's
        // plate, so a move to another plate is a move past its edge.
        let (layout, pos) = {
            let st = self.st.borrow();
            (st.layout(), st.objects[i].placement.position)
        };
        let to = layout.centre(0);
        let at = layout.offset(2);
        self.transform_edited("x", to[0] - at[0]);
        self.transform_edited("y", to[1] + 60.0 - at[1]);
        let now = self.st.borrow().plate_of(i);
        let keys = self.plate_keys();
        let statuses = self.plate_statuses(&keys);
        eprintln!(
            "[nudl-gui] plates: object {i} moved from plate {:?} to plate {:?} (it was at {:.0}, {:.0}); plate states {statuses:?}",
            from.map(|p| p + 1),
            now.map(|p| p + 1),
            pos[0],
            pos[1]
        );
        self.scene_undo(false);
        self.scene_undo(false);
        let back = self.st.borrow().plate_of(i);
        let keys = self.plate_keys();
        let statuses = self.plate_statuses(&keys);
        eprintln!("[nudl-gui] plates: undone twice: object {i} on plate {:?} again; plate states {statuses:?}", back.map(|p| p + 1));
        self.select(None);
    }

    /// "Export all" written to `path` (no dialog), checked and read back.
    pub(super) fn shot_export_all(self: &Rc<Self>, path: &std::path::Path) {
        self.st.borrow_mut().export_all_path = Some(path.to_path_buf());
        self.export_all();
    }

    /// The project saved with its plates and read back.
    pub(super) fn shot_save_plates(&self, path: std::path::PathBuf) {
        let (objects, plates, plate_of, layout) = {
            let st = self.st.borrow();
            (
                st.objects.clone(),
                st.plates.list.clone(),
                (0..st.objects.len()).map(|i| st.plate_of(i)).collect::<Vec<_>>(),
                st.layout(),
            )
        };
        let t = Instant::now();
        let save = nudl_model::plates::SavePlates { layout, plates: &plates, plate_of: &plate_of };
        let res = nudl_model::save_project_plates(&objects, Some(&save), &path);
        let saved = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        let back = res.as_ref().ok().and_then(|()| nudl_model::plates::load_project(&path, &layout).ok());
        let read = t.elapsed().as_secs_f64() * 1000.0;
        let same = back.as_ref().is_some_and(|b| {
            b.plates == plates
                && b.objects.len() == objects.len()
                && b.objects.iter().zip(&objects).all(|(x, y)| {
                    let (a, c) = (x.world_bounds(), y.world_bounds());
                    (0..3).all(|k| (a.0[k] - c.0[k]).abs() < 1e-3 && (a.1[k] - c.1[k]).abs() < 1e-3)
                })
        });
        eprintln!(
            "[nudl-gui] plates: project saved in {saved:.0} ms, read back in {read:.0} ms: {}",
            if same { "same plates, names and places" } else { "DIFFERS" }
        );
    }

    /// Frame time with `plates` plates of `per` objects each (copies of the
    /// first object), the camera turning: CPU and GPU, each frame waited for.
    pub(super) fn shot_bench_view(self: &Rc<Self>, plates: usize, per: usize) {
        let Some(model) = self.st.borrow().objects.first().cloned() else { return };
        let layout = self.st.borrow().layout();
        {
            let mut st = self.st.borrow_mut();
            st.objects.clear();
            st.world.clear();
            st.selection.clear();
            st.tower = None;
            st.plates.list = vec![PlateInfo::default(); plates];
            st.plates.active = 0;
            let (w, d) = (model.size()[0].max(1.0), model.size()[1].max(1.0));
            let cols = (per as f64).sqrt().ceil() as usize;
            for p in 0..plates {
                let c = layout.centre(p);
                for k in 0..per {
                    let mut o = model.clone();
                    let (cx, cy) = ((k % cols) as f64, (k / cols) as f64);
                    o.placement.position = [c[0] + (cx - (cols as f64 - 1.0) / 2.0) * (w + 4.0), c[1] + (cy - (cols as f64 - 1.0) / 2.0) * (d + 4.0)];
                    st.world.push(Arc::new(o.world_mesh()));
                    st.objects.push(o);
                }
            }
        }
        self.ui.set_show_paths(false);
        self.refresh_scene();
        let t = Instant::now();
        self.upload_model();
        let first_upload = t.elapsed().as_secs_f64() * 1000.0;
        // A placement change: what the view uploads now, and what it
        // uploaded before plates (every object's bed-space mesh merged into
        // one vertex and index buffer).
        let t = Instant::now();
        {
            let mut st = self.st.borrow_mut();
            st.objects[0].placement.position[0] += 1.0;
            st.world[0] = Arc::new(st.objects[0].world_mesh());
        }
        self.upload_model();
        let move_upload = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        let merged = {
            let st = self.st.borrow();
            let (vertices, indices) = crate::geometry::merged_for_bench(&st.world);
            let fits = self.renderer.borrow().bench_upload(&vertices, &indices);
            (vertices.len(), fits)
        };
        let (merged, fits) = merged;
        let old_upload = t.elapsed().as_secs_f64() * 1000.0;
        self.frame_plates(true);
        let mut times = Vec::with_capacity(60);
        for k in 0..60 {
            self.camera.borrow_mut().orbit(6.0, if k % 20 < 10 { 0.5 } else { -0.5 });
            let t = Instant::now();
            self.render_now();
            self.renderer.borrow().wait_idle();
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        let avg = times.iter().sum::<f64>() / times.len() as f64;
        eprintln!(
            "[nudl-gui] bench view: {plates} plate(s) x {per} objects ({} objects, {} triangles each): frame avg {avg:.2} ms, median {:.2} ms, p95 {:.2} ms; first upload {first_upload:.1} ms; one object moved: {move_upload:.2} ms (before plates: merge + upload {old_upload:.1} ms of {merged} vertices{})",
            plates * per,
            model.mesh.faces().len(),
            times[times.len() / 2],
            times[times.len() * 95 / 100],
            if fits { "" } else { ", over the GPU's buffer limit: the view could not show it" },
        );
    }
}
