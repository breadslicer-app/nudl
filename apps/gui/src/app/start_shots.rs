//! `--only start`: the start dialog as a hand would meet it, in turn, with a
//! made-up list of recent files (`<dir>/start-home`, the files made there,
//! one of them gone). The list goes through a state file of its own
//! (`<dir>/start-appdata/nudl/state.json`, never the user's) and back first.
//! Shots: `start.png` (pictures, a missing file), `start-dont-show.png`
//! (the checkbox and its note), `start-settings.png` (Settings' switch, the
//! desktop), `start-empty.png` (no recent files), `start-small.png` (the
//! smallest window, the desktop), `start-again.png` (the plate emptied);
//! `--phone` names them `phone-start*.png`. `start shot:` lines say what
//! each step checked (ok/WRONG): it is modal (Escape, a click outside, the
//! phone's back button leave it up), a file dropped on it opens, and every
//! way the scene empties brings it back (Delete all, an undo, Delete of the
//! last object), after a job running if one runs; a failed open leaves it
//! up, its error above it (`start-failed-open.png`). Ctrl+Z, Ctrl+Y and
//! Ctrl+Shift+Z pressed while it shows reach the window's undo and redo.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use slint::ComponentHandle as _;

use super::App;
use crate::recent::{self, RecentFile};
use crate::state::Saved;
use crate::ui::Start;

/// The made-up list: folder under the home, name, age in seconds, what to
/// make there (`None`: nothing, the file is gone).
const FILES: &[(&str, &str, u64, Option<Made>)] = &[
    ("Proyectos/Benchy", "benchy-pla-0.20mm.3mf", 600, Some(Made::Picture([215, 167, 90]))),
    ("Proyectos/Benchy", "benchy-pla-0.20mm.gcode.3mf", 5_400, Some(Made::Picture([90, 170, 215]))),
    ("Descargas", "soporte-auriculares-con-base-redonda-v3-final.stl", 90_000, Some(Made::Stl)),
    ("Miniaturas/Dragones", "dragon-rojo-pose-final.bread", 200_000, None),
    ("Proyectos/Clientes/Mesa de ajedrez", "torre-blanca.3mf", 260_000, Some(Made::Plain3mf)),
    ("Escritorio", "caja.obj", 400_000, Some(Made::Obj)),
    ("Descargas", "cubo-de-calibracion.stl", 900_000, Some(Made::Stl)),
    ("Proyectos/Llaveros", "llavero-nombre.3mf", 3_000_000, Some(Made::Picture([120, 200, 120]))),
];

/// The row opened by the run (the first STL).
const OPENED: usize = 2;
/// The row whose file is gone.
const GONE: usize = 3;

#[derive(Clone, Copy)]
enum Made {
    /// A 3MF with a first plate's picture in this colour.
    Picture([u8; 3]),
    /// A 3MF with no picture.
    Plain3mf,
    Stl,
    Obj,
}

impl App {
    pub(super) fn start_shot(self: &Rc<Self>, step: u32, dir: &Path, save: &dyn Fn(&str)) {
        use slint::platform::{Key, PointerEventButton, WindowEvent};
        let phone = self.ui.get_phone();
        let name = |n: &str| if phone { format!("phone-{n}") } else { n.to_owned() };
        let win = self.ui.window();
        let size = win.size().to_logical(win.scale_factor());
        let g = self.ui.global::<Start>();
        let ok = |good: bool| if good { "ok" } else { "WRONG" };
        let home = dir.join("start-home");
        let mut wait = Duration::from_millis(400);
        match step {
            0 => {
                let list = make_files(&home);
                // Through a state file of the run's own and back.
                let state = dir.join("start-appdata").join("nudl").join("state.json");
                let _ = std::fs::remove_file(&state);
                let mut saved = Saved::default();
                saved.recent.clone_from(&list);
                saved.save_to(&state);
                let back = Saved::load_from(&state).recent;
                eprintln!("[nudl-gui] start shot: {} recent files read back from state.json ({})", back.len(), ok(back == list));
                self.start_shot_list(back, home);
                // As the launch does once the backup question is answered.
                self.start_at_launch();
            }
            1 => {
                // The worker's answer, then the pictures drawn.
                if !self.start_scanned() {
                    self.next_shot(Duration::from_millis(100));
                    return;
                }
                let rows = g.get_recent();
                let missing: Vec<usize> = (0..slint::Model::row_count(&rows))
                    .filter(|&i| slint::Model::row_data(&rows, i).is_some_and(|r| r.missing))
                    .collect();
                let pictures = (0..slint::Model::row_count(&rows))
                    .filter(|&i| slint::Model::row_data(&rows, i).is_some_and(|r| r.has_thumbnail))
                    .count();
                eprintln!(
                    "[nudl-gui] start shot: shown {} ({}), rows missing {missing:?} ({}), {pictures} with a picture ({})",
                    if g.get_open() { "open" } else { "closed" },
                    ok(g.get_open()),
                    ok(missing == [GONE]),
                    ok(pictures == 3),
                );
            }
            2 => {
                save(&name("start.png"));
                // A click on the gone file opens nothing.
                g.invoke_open_recent(i32::try_from(GONE).unwrap_or(0));
                let idle = self.st.borrow().loads.idle();
                eprintln!("[nudl-gui] start shot: a click on a missing file opened nothing ({})", ok(idle));
                // Modal: Escape (and the phone's back button, which goes on
                // to Android) leave it up.
                let keys: &[Key] = if phone { &[Key::Escape, Key::Back] } else { &[Key::Escape] };
                for key in keys {
                    let text: slint::SharedString = (*key).into();
                    win.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                    win.dispatch_event(WindowEvent::KeyReleased { text });
                }
                eprintln!("[nudl-gui] start shot: Escape{} left it open ({})", if phone { " and Back" } else { "" }, ok(g.get_open()));
            }
            3 => {
                // A click outside the card (its margin on the phone); on
                // the desktop past the app's own frame's edge (#90), where
                // a press resizes the window.
                let x = if phone { 4.0 } else { 12.0 };
                let position = slint::LogicalPosition::new(x, size.height / 2.0);
                win.dispatch_event(WindowEvent::PointerMoved { position });
                win.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
                win.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
                eprintln!("[nudl-gui] start shot: a click outside left it open ({})", ok(g.get_open()));
            }
            4 => {
                self.start_show();
                // The × of the last row, then "Don't show at startup".
                let before = self.st.borrow().saved.recent.len();
                g.invoke_remove_recent(i32::try_from(before - 1).unwrap_or(0));
                let after = self.st.borrow().saved.recent.len();
                let rows = slint::Model::row_count(&g.get_recent());
                eprintln!("[nudl-gui] start shot: the x took a file off, {before} -> {after} ({})", ok(after + 1 == before && rows == after));
                g.set_dont_show(true);
                g.invoke_dont_show_changed(true);
                let off = !self.st.borrow().saved.start_dialog && !g.get_show_at_startup();
                eprintln!("[nudl-gui] start shot: \"Don't show at startup\" turned it off in Settings ({})", ok(off));
            }
            5 => {
                save(&name("start-dont-show.png"));
                g.set_open(false);
                if phone {
                    // The phone's switch is at the end of the Profiles tab.
                    self.ui.set_phone_tab(1);
                } else {
                    self.ui.invoke_show_settings();
                }
            }
            6 => {
                if phone {
                    let span = self.ui.get_phone_page_span();
                    self.ui.set_phone_page_y(-span);
                } else {
                    save("start-settings.png");
                }
            }
            7 => {
                if phone {
                    save(&name("start-settings.png"));
                    self.ui.set_phone_page_y(0.0);
                    self.ui.set_phone_tab(0);
                } else {
                    self.ui.invoke_close_settings();
                }
                // Back on from Settings.
                g.set_show_at_startup(true);
                g.invoke_show_at_startup_toggled(true);
                eprintln!("[nudl-gui] start shot: Settings' switch turned it back on ({})", ok(self.st.borrow().saved.start_dialog));
                // No recent files.
                let list = self.st.borrow().saved.recent.clone();
                self.start_shot_list(Vec::new(), home.clone());
                self.start_show();
                self.st.borrow_mut().saved.recent = list;
            }
            8 => {
                save(&name("start-empty.png"));
                self.start_show();
                if !phone {
                    win.set_size(slint::LogicalSize::new(960.0, 600.0));
                }
                wait = Duration::from_millis(800);
            }
            9 => {
                if !phone {
                    save("start-small.png");
                    win.set_size(slint::LogicalSize::new(1600.0, 960.0));
                }
                // A recent file opened: the dialog hides while it loads and
                // closes once it is on the plate.
                g.invoke_open_recent(i32::try_from(OPENED).unwrap_or(0));
                let loading = !self.st.borrow().loads.idle();
                eprintln!("[nudl-gui] start shot: a recent file opening, the dialog hidden meanwhile ({})", ok(loading && g.get_loading()));
            }
            10 => {
                if !self.st.borrow().loads.idle() || self.st.borrow().arranging {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                let first = self.st.borrow().saved.recent.first().map(|f| recent::name_label(&f.path)).unwrap_or_default();
                let landed = !self.st.borrow().objects.is_empty();
                eprintln!(
                    "[nudl-gui] start shot: it landed and the dialog closed ({}); first in the list now: {first} ({})",
                    ok(landed && !g.get_open()),
                    ok(first == FILES[OPENED].1),
                );
                // "Delete all": the plate empties, the dialog comes back.
                self.clear_plate();
                eprintln!("[nudl-gui] start shot: the plate emptied brought it back ({})", ok(g.get_open()));
                wait = Duration::from_millis(800);
            }
            11 => {
                save(&name("start-again.png"));
                // A file dropped on the window while it shows: winit's drop
                // goes to `App::dropped` (the scripted drop calls it, as
                // `platform::on_window_events` does), as on the plate.
                self.dropped(home.join(FILES[5].0).join(FILES[5].1));
            }
            12 => {
                if !self.dropped.borrow().is_empty() || !self.st.borrow().loads.idle() || self.st.borrow().arranging {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                let landed = !self.st.borrow().objects.is_empty();
                eprintln!("[nudl-gui] start shot: a file dropped on it opened and closed it ({})", ok(landed && !g.get_open()));
                // An undo of that drop empties the scene: it comes back.
                self.scene_undo(false);
                eprintln!("[nudl-gui] start shot: an undo to an empty scene brought it back ({})", ok(g.get_open()));
            }
            13 => {
                // A redo brings the model back: it closes (Slint's `changed
                // has-model`, run before the next frame).
                self.scene_undo(true);
            }
            14 => {
                let back = !self.st.borrow().objects.is_empty();
                eprintln!("[nudl-gui] start shot: a redo brought the model back and closed it ({})", ok(back && !g.get_open()));
                // Delete of the last object.
                self.select_all();
                self.delete_selected();
                eprintln!("[nudl-gui] start shot: Delete of the last object brought it back ({})", ok(g.get_open()));
                self.scene_undo(false);
            }
            15 => {
                // A job running when the scene empties: it waits for it.
                let back = !self.st.borrow().objects.is_empty() && !g.get_open();
                self.st.borrow_mut().arranging = true;
                self.clear_plate();
                eprintln!("[nudl-gui] start shot: emptied during a job, it waits ({})", ok(back && !g.get_open()));
                wait = Duration::from_millis(700);
            }
            16 => {
                let held = !g.get_open();
                // Ended as an arrange ends (the slice it held goes out).
                self.st.borrow_mut().arranging = false;
                self.arrange_ended();
                eprintln!("[nudl-gui] start shot: still waiting while the job runs ({})", ok(held));
                wait = Duration::from_millis(700);
            }
            17 => {
                eprintln!("[nudl-gui] start shot: the job ended with the scene empty, it showed ({})", ok(g.get_open()));
                // A file that does not open, from the dialog: it stays up.
                self.open(home.join("Descargas").join("no-esta.stl"), true);
            }
            18 => {
                if !self.st.borrow().loads.idle() {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                eprintln!("[nudl-gui] start shot: a failed open left it up ({})", ok(g.get_open() && !g.get_loading()));
                wait = Duration::from_millis(600);
            }
            19 => {
                // Why it did not open, told above the dialog, not under its
                // dimmed layer: the error notice is in the stack drawn over
                // it (and that stack is the one showing).
                let rows = self.ui.get_notices();
                let error = (0..slint::Model::row_count(&rows)).filter_map(|i| slint::Model::row_data(&rows, i)).any(|r| {
                    r.level == crate::notices::Level::Error.index() && r.details.contains("no-esta.stl")
                });
                let over = self.ui.get_notices_over_start();
                eprintln!(
                    "[nudl-gui] start shot: the failed open's error shows above the dialog ({})",
                    ok(error && over && g.get_open())
                );
                save(&name("start-failed-open.png"));
                // A model on the plate again, for the undo by keys: added
                // (as Import or a drop), so the empty plate before it is an
                // undo step (an open in place starts a new history).
                self.open_many(vec![home.join(FILES[OPENED].0).join(FILES[OPENED].1)], false);
            }
            20 => {
                if !self.st.borrow().loads.idle() || self.st.borrow().arranging {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                // "Delete all" by mistake: the dialog comes up.
                self.clear_plate();
                eprintln!("[nudl-gui] start shot: Delete all brought it up for the keys ({})", ok(g.get_open()));
            }
            21 => {
                // Ctrl+Z on the keyboard, as pressed (the dialog has the
                // keyboard): the window's undo.
                press(win, &[Key::Control], "z");
            }
            22 => {
                let back = !self.st.borrow().objects.is_empty();
                eprintln!("[nudl-gui] start shot: Ctrl+Z from the dialog brought the objects back and closed it ({})", ok(back && !g.get_open()));
                // Undone back to empty (the setup, not what is checked).
                self.undo_redo(false);
                eprintln!("[nudl-gui] start shot: undone to empty, it is up again ({})", ok(g.get_open()));
            }
            23 => press(win, &[Key::Control], "y"),
            24 => {
                let back = !self.st.borrow().objects.is_empty();
                eprintln!("[nudl-gui] start shot: Ctrl+Y from the dialog redid it and closed it ({})", ok(back && !g.get_open()));
                self.undo_redo(false);
            }
            25 => press(win, &[Key::Control, Key::Shift], "Z"),
            26 => {
                let back = !self.st.borrow().objects.is_empty();
                eprintln!("[nudl-gui] start shot: Ctrl+Shift+Z from the dialog redid it and closed it ({})", ok(back && !g.get_open()));
            }
            _ => {
                let _ = slint::quit_event_loop();
                return;
            }
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.step += 1;
        }
        self.next_shot(wait);
    }
}

/// Makes the list's files under `home` (the gone one left out) and returns
/// the list, newest first.
fn make_files(home: &Path) -> Vec<RecentFile> {
    let _ = std::fs::remove_dir_all(home);
    let now = recent::unix_seconds(SystemTime::now());
    FILES
        .iter()
        .map(|(folder, file, age, made)| {
            let path: PathBuf = home.join(folder).join(file);
            if let Some(made) = made {
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                if let Err(e) = make(&path, *made) {
                    eprintln!("[nudl-gui] start shot: cannot make {} ({e})", path.display());
                }
            }
            RecentFile { path, opened: now.saturating_sub(*age) }
        })
        .collect()
}

fn make(path: &Path, made: Made) -> std::io::Result<()> {
    match made {
        Made::Picture(colour) => write_3mf(path, Some(&picture(colour))),
        Made::Plain3mf => write_3mf(path, None),
        Made::Stl => std::fs::write(path, cube_stl(20.0)),
        Made::Obj => std::fs::write(
            path,
            "v 0 0 0\nv 20 0 0\nv 20 20 0\nv 0 20 0\nv 0 0 20\nv 20 0 20\nv 20 20 20\nv 0 20 20\n\
             f 1 3 2\nf 1 4 3\nf 5 6 7\nf 5 7 8\nf 1 2 6\nf 1 6 5\nf 2 3 7\nf 2 7 6\nf 3 4 8\nf 3 8 7\nf 4 1 5\nf 4 5 8\n",
        ),
    }
}

/// A 3MF that opens, holding a 20 mm cube and, when given, a first plate's
/// picture.
fn write_3mf(path: &Path, picture: Option<&[u8]>) -> std::io::Result<()> {
    use std::io::Write as _;
    const MODEL: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
 <resources><object id="1" type="model"><mesh><vertices>
  <vertex x="0" y="0" z="0"/><vertex x="20" y="0" z="0"/><vertex x="20" y="20" z="0"/><vertex x="0" y="20" z="0"/>
  <vertex x="0" y="0" z="20"/><vertex x="20" y="0" z="20"/><vertex x="20" y="20" z="20"/><vertex x="0" y="20" z="20"/>
 </vertices><triangles>
  <triangle v1="0" v2="2" v3="1"/><triangle v1="0" v2="3" v3="2"/><triangle v1="4" v2="5" v3="6"/><triangle v1="4" v2="6" v3="7"/>
  <triangle v1="0" v2="1" v3="5"/><triangle v1="0" v2="5" v3="4"/><triangle v1="1" v2="2" v3="6"/><triangle v1="1" v2="6" v3="5"/>
  <triangle v1="2" v2="3" v3="7"/><triangle v1="2" v2="7" v3="6"/><triangle v1="3" v2="0" v3="4"/><triangle v1="3" v2="4" v3="7"/>
 </triangles></mesh></object></resources>
 <build><item objectid="1"/></build>
</model>"#;
    const TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/><Default Extension="png" ContentType="image/png"/></Types>"#;
    const RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>"#;
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path)?);
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("[Content_Types].xml", options)?;
    zip.write_all(TYPES.as_bytes())?;
    zip.start_file("_rels/.rels", options)?;
    zip.write_all(RELS.as_bytes())?;
    zip.start_file("3D/3dmodel.model", options)?;
    zip.write_all(MODEL.as_bytes())?;
    if let Some(png) = picture {
        zip.start_file("Metadata/plate_1.png", options)?;
        zip.write_all(png)?;
    }
    zip.finish()?;
    Ok(())
}

/// A stand-in plate picture: a part in `colour` on a dark plate (Bambu's
/// are 512 px; this one 128).
fn picture(colour: [u8; 3]) -> Vec<u8> {
    let side = 128u32;
    let mut rgba = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            let (fx, fy) = (x as f32 - 64.0, y as f32 - 70.0);
            let body = fx.abs() < 40.0 && fy.abs() < 22.0 || (fx * fx + (fy + 22.0) * (fy + 22.0)).sqrt() < 18.0;
            let shade = if fy < -4.0 { 1.0 } else { 0.8 };
            let px = if body {
                [(f32::from(colour[0]) * shade) as u8, (f32::from(colour[1]) * shade) as u8, (f32::from(colour[2]) * shade) as u8, 255]
            } else {
                [38, 42, 46, 255]
            };
            rgba.extend(px);
        }
    }
    nudl_gcode::thumbnail::encode_png(&nudl_gcode::thumbnail::Image { width: side, height: side, rgba })
}

/// A binary STL of a cube of `size` mm.
fn cube_stl(size: f64) -> Vec<u8> {
    let mesh = crate::geometry::cuboid([0.0; 3], [size; 3]);
    let mut bytes = vec![0u8; 80];
    bytes.extend(u32::try_from(mesh.faces().len()).unwrap_or(0).to_le_bytes());
    for f in mesh.faces() {
        bytes.extend([0u8; 12]);
        for &v in &f.vertices {
            for c in mesh.vertices[usize::from(v)].as_array() {
                bytes.extend(c.to_le_bytes());
            }
        }
        bytes.extend([0u8; 2]);
    }
    bytes
}

/// Presses `text` with `held` held down, as a keyboard would: the keys
/// down, `text` down and up, the keys up.
fn press(win: &slint::Window, held: &[slint::platform::Key], text: &str) {
    use slint::platform::WindowEvent;
    for key in held {
        win.dispatch_event(WindowEvent::KeyPressed { text: (*key).into() });
    }
    win.dispatch_event(WindowEvent::KeyPressed { text: text.into() });
    win.dispatch_event(WindowEvent::KeyReleased { text: text.into() });
    for key in held.iter().rev() {
        win.dispatch_event(WindowEvent::KeyReleased { text: (*key).into() });
    }
}
