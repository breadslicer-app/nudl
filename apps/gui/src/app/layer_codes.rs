//! G-code by layer on the layer slider (issue #48): Bambu's IMSlider ticks
//! (`GUI/IMSlider.cpp`, `TickCode.cpp`) kept in the active plate's
//! [`nudl_model::custom_gcode::Info`] (saved as Bambu's
//! `custom_gcode_per_layer.xml`), each a step of the scene's undo.
//!
//! Where the printer runs a mark, from Bambu's code: the slider stores the
//! top Z of the layer the handle is on (`m_values[tick]`);
//! `ToolOrdering::assign_custom_gcodes` puts it on the layer with that top
//! and `GCode::process_layer` writes it after that layer's layer change
//! (retract, `M73 L`/`M991`), before its first travel and lift: the layer
//! below is finished, the marked one not started. Every text here says it
//! that way, in the slider's own layer numbers; the view on a mark shows
//! what is printed when it runs.

use std::rc::Rc;

use nudl_model::custom_gcode::{Info, Item, Kind, Mode, Skipped, tool_change_slot};
use slint::{Model as _, ModelRc, SharedString, VecModel};

use super::{App, State, slint_colour, slot_colour};
use crate::i18n::{fill, tr};
use crate::ui::{CodeMark, CodeMenu, CodeSlot};

/// Bambu's `EPSILON`.
const EPSILON: f64 = 1e-4;

/// The slider's layer of `item` among the layer tops `layer_z`: the nearest
/// (`assign_custom_gcodes`), or for a filament change the first layer it
/// prints (`custom_tool_changes`); `None` above the last layer.
fn layer_of(item: &Item, layer_z: &[f64]) -> Option<usize> {
    let n = layer_z.len();
    if n == 0 {
        return None;
    }
    let z = item.print_z;
    if item.kind == Kind::ToolChange {
        return layer_z.iter().position(|&lz| lz > z - EPSILON);
    }
    let upper = layer_z.partition_point(|&lz| lz <= z);
    if upper == 0 {
        Some(0)
    } else if upper == n {
        (z <= layer_z[n - 1] + EPSILON).then_some(n - 1)
    } else {
        let lower = upper - 1;
        Some(if (z - layer_z[lower]).abs() < (z - layer_z[upper]).abs() { lower } else { upper })
    }
}

/// The plate's objects' one filament (0-based), if they print with one
/// (Bambu's `m_only_extruder`; `m_can_change_color`).
fn only_slot(st: &State, plate: usize) -> Option<usize> {
    let mut slots: Vec<usize> = st.printed_on(plate).iter().flat_map(|&i| st.objects[i].slots()).collect();
    slots.sort_unstable();
    slots.dedup();
    match slots.as_slice() {
        [one] => Some(*one),
        [] => Some(0),
        _ => None,
    }
}

/// How many filaments objects `on` print with (Bambu's
/// `object_extruders().size()`, what makes a print `MultiAsSingle`).
pub(super) fn object_filaments(st: &State, on: &[usize]) -> usize {
    let mut slots: Vec<usize> = on.iter().flat_map(|&i| st.objects[i].slots()).collect();
    slots.sort_unstable();
    slots.dedup();
    slots.len()
}

/// The filament changes that print, as their first layer and 0-based
/// filament (`Info::tool_changes`, Bambu's rule), by layer.
fn applied_changes(info: &Info, layer_z: &[f64], filaments: usize, object_filaments: usize) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = info
        .tool_changes(filaments, object_filaments)
        .into_iter()
        .filter_map(|(z, slot)| layer_of(&Item { print_z: z, kind: Kind::ToolChange, ..Item::default() }, layer_z).map(|l| (l, slot)))
        .collect();
    out.sort_unstable();
    out
}

/// The filament (0-based) printing layer `layer` with the changes `applied`
/// in force.
fn slot_at(applied: &[(usize, usize)], layer: usize, base: usize) -> usize {
    applied.iter().take_while(|(l, _)| *l <= layer).last().map_or(base, |c| c.1)
}

/// What a filament change does: from which filament, to which (or why it
/// does not apply), among how many.
struct Change {
    from: usize,
    to: Result<usize, Skipped>,
    filaments: usize,
}

fn mm(z: f64) -> String {
    format!("{z:.2}")
}

/// What the printer does at a mark: a first line, a few short points, and a
/// custom mark's own G-code last.
struct Said {
    head: String,
    points: Vec<String>,
    code: Vec<String>,
}

impl Said {
    /// The text, with `more` points after the mark's own and its G-code
    /// (what the view shows).
    fn text(&self, more: &[String]) -> String {
        let mut out = self.head.clone();
        let point = |out: &mut String, p: &str| {
            out.push_str("\n• ");
            out.push_str(p);
        };
        for p in &self.points {
            point(&mut out, p);
        }
        if !self.code.is_empty() {
            point(&mut out, tr("G-code:"));
            for line in &self.code {
                out.push_str("\n    ");
                out.push_str(line);
            }
        }
        for p in more {
            point(&mut out, p);
        }
        out
    }
}

/// What the printer does at `item`, on layer `layer` of `count` (the
/// slider's numbers): the mark's tooltip and the panel on the handle.
fn describe(item: &Item, layer: usize, count: usize, z: f64, change: &Change, template: &str) -> Said {
    let below = layer.saturating_sub(1);
    let z = mm(z);
    let mut code = Vec::new();
    let (head, points) = match item.kind {
        Kind::PausePrint => {
            let stops = if layer == 0 {
                fill(tr("Stops before printing anything; the screen shows {}/{}"), &[&1, &count])
            } else {
                fill(tr("Stops after layer {}; the screen shows {}/{}"), &[&below, &(layer + 1), &count])
            };
            let mut points = vec![stops];
            match item.remembered_filament() {
                // The print goes on with the settings of the filament
                // printing (temperature, flow), whatever is loaded.
                Some(f) => {
                    points.push(fill(tr("Load filament {} by hand, then press resume"), &[&f]));
                    points.push(fill(tr("Filament {}'s temperature and flow stay"), &[&item.extruder.max(1)]));
                }
                None => points.push(tr("Press resume on the printer to go on").to_owned()),
            }
            (fill(tr("Pause at layer {} (Z {} mm)"), &[&layer, &z]), points)
        }
        Kind::ToolChange => match change.to {
            Ok(to) => {
                let mut points = Vec::new();
                // Bambu's `custom_tool_changes`: a filament the print lacks
                // is the first.
                if item.extruder != to + 1 {
                    points.push(fill(
                        tr("The mark asks for filament {}, not among your {}: prints filament {}"),
                        &[&item.extruder, &change.filaments, &(to + 1)],
                    ));
                }
                if layer > 0 {
                    points.push(fill(
                        tr("Filament {} up to layer {}, filament {} from layer {}"),
                        &[&(change.from + 1), &below, &(to + 1), &layer],
                    ));
                }
                // The A1's change block is `M620 S[n]A`: "only if an AMS
                // is there" (#48).
                points.push(tr("The AMS swaps it without stopping").to_owned());
                points.push(tr("No AMS: skipped, the same filament goes on. Make it a pause to swap by hand").to_owned());
                (fill(tr("AMS change to filament {} at layer {} (Z {} mm)"), &[&(to + 1), &layer, &z]), points)
            }
            Err(why) => {
                let points = match why {
                    Skipped::OneFilament => {
                        vec![tr("The plate prints with one filament").to_owned(), tr("Add filaments, or make it a pause").to_owned()]
                    }
                    Skipped::ObjectsOnSeveral => vec![tr("The objects use several filaments").to_owned()],
                    Skipped::OtherMode => vec![tr("It was made for objects on several filaments").to_owned()],
                };
                (fill(tr("AMS change to filament {} at layer {} (Z {} mm): not applied"), &[&item.extruder, &layer, &z]), points)
            }
        },
        Kind::ColorChange => (
            fill(tr("Color change at layer {} (Z {} mm), from another slicer"), &[&layer, &z]),
            vec![tr("Bambu Studio writes no M600 for it: the printer does not stop").to_owned()],
        ),
        Kind::Custom | Kind::Template | Kind::Unknown => {
            let head = if item.kind == Kind::Template {
                fill(tr("Template G-code at layer {} (Z {} mm)"), &[&layer, &z])
            } else {
                fill(tr("Custom G-code at layer {} (Z {} mm)"), &[&layer, &z])
            };
            let runs = if layer == 0 {
                tr("Runs before anything is printed").to_owned()
            } else {
                fill(tr("Runs after layer {}, before layer {}"), &[&below, &layer])
            };
            let text = if item.kind == Kind::Template { template } else { item.extra.as_str() };
            code = text.lines().take(6).map(str::to_owned).collect();
            if text.lines().count() > 6 {
                code.push("…".to_owned());
            }
            (head, vec![runs])
        }
    };
    Said { head, points, code }
}

/// Bambu's label block (`draw_custom_label_block`), in capitals as nudl's
/// tags.
fn label(kind: Kind) -> &'static str {
    match kind {
        Kind::PausePrint => tr("PAUSE"),
        // An AMS filament change, not a stop: "COLOR" read as a pause.
        Kind::ToolChange => tr("AMS"),
        Kind::ColorChange => tr("COLOR"),
        Kind::Template => tr("TEMPLATE"),
        Kind::Custom | Kind::Unknown => tr("CUSTOM"),
    }
}

fn kind_number(kind: Kind) -> i32 {
    match kind {
        Kind::PausePrint => 0,
        Kind::ToolChange => 1,
        Kind::Custom | Kind::Unknown => 2,
        Kind::Template => 3,
        Kind::ColorChange => 4,
    }
}

impl App {
    /// The machine's `template_custom_gcode` (Bambu offers "Add Custom
    /// Template" only when it has one).
    fn template_gcode(&self) -> String {
        self.st.borrow().profiles[0].str("template_custom_gcode").unwrap_or("").to_owned()
    }

    /// The active plate's marks on the slider, the menu at the handle's
    /// layer, the view's chip when the handle is on a mark.
    pub(super) fn codes_refresh(&self) {
        let template = self.template_gcode();
        let editable = self.st.borrow().sliced.is_none() && !self.all_on();
        self.ui.set_code_editable(editable);
        let st = self.st.borrow();
        let p = st.plates.active;
        let Some(info) = st.plates.list.get(p).map(|i| &i.custom_gcodes) else { return };
        // "All plates": the slider goes by height over every plate, not by
        // this plate's layers; its marks are not shown there.
        let layer_z: &[f64] = if self.all_on() { &[] } else { &st.layer_z };
        let n = layer_z.len();
        let hi = usize::try_from(self.ui.get_layer_hi()).unwrap_or(0).min(n.saturating_sub(1));
        let base = only_slot(&st, p).unwrap_or(0);
        let filaments = st.extra_slots.len() + 1;
        let object_filaments = object_filaments(&st, &st.printed_on(p));
        let skipped = info.tool_changes_skipped(filaments, object_filaments);
        let applied = applied_changes(info, layer_z, filaments, object_filaments);
        let mut marks = Vec::new();
        let mut said = Vec::new();
        let mut here: Option<(usize, &Item)> = None;
        for item in &info.items {
            let Some(layer) = layer_of(item, layer_z) else { continue };
            let from = if layer == 0 { base } else { slot_at(&applied, layer - 1, base) };
            let change = Change {
                from,
                to: skipped.map_or_else(|| Ok(tool_change_slot(item, filaments)), Err),
                filaments,
            };
            let muted = item.kind == Kind::ToolChange && skipped.is_some();
            let colour = match change.to {
                Ok(to) if item.kind == Kind::ToolChange => slint_colour(&slot_colour(&st, to)),
                _ => slint::Color::default(),
            };
            if layer == hi && here.is_none() {
                here = Some((marks.len(), item));
            }
            let text = describe(item, layer, n, layer_z[layer], &change, &template);
            marks.push(CodeMark {
                layer: i32::try_from(layer).unwrap_or(0),
                kind: kind_number(item.kind),
                label: label(item.kind).into(),
                tip: text.text(&[]).into(),
                colour,
                muted,
            });
            said.push(text);
        }
        let slots = st.extra_slots.len() + 1;
        let menu = CodeMenu {
            here: here.map_or(-1, |(k, _)| i32::try_from(k).unwrap_or(-1)),
            here_kind: here.map_or(-1, |(_, i)| kind_number(i.kind)),
            add_pause: fill(tr("Add pause before layer {}"), &[&hi]).into(),
            add_custom: fill(tr("Add custom G-code before layer {}…"), &[&hi]).into(),
            add_template: if template.trim().is_empty() {
                SharedString::new()
            } else {
                fill(tr("Add template G-code before layer {}"), &[&hi]).into()
            },
            change_filament: if slots > 1 { fill(tr("AMS filament change from layer {}"), &[&hi]).into() } else { SharedString::new() },
            can_change: only_slot(&st, p).is_some(),
            to_pause: tr("Make it a pause (change the filament by hand, no AMS)").into(),
            to_change: match here.map(|(_, i)| i.remembered_filament()) {
                _ if slots < 2 || only_slot(&st, p).is_none() => SharedString::new(),
                Some(Some(f)) if f <= slots => fill(tr("Make it an AMS filament change to filament {}"), &[&f]).into(),
                _ => tr("Make it an AMS filament change").into(),
            },
            to_change_slot: here
                .and_then(|(_, i)| i.remembered_filament())
                .filter(|&f| f <= slots)
                .map_or(-1, |f| i32::try_from(f - 1).unwrap_or(-1)),
        };
        let code_slots: Vec<CodeSlot> = (0..slots)
            .map(|s| CodeSlot { name: fill(tr("Filament {}"), &[&(s + 1)]).into(), colour: slint_colour(&slot_colour(&st, s)) })
            .collect();
        // The mark on the handle: said once, in the panel over the view (its
        // tooltip is not shown on the slider, nor a notice when it is put).
        let here_text = match here {
            Some((k, item)) => {
                let view = match item.kind {
                    Kind::ToolChange if marks[k].muted => None,
                    Kind::ToolChange => Some(fill(tr("View: up to layer {}, the first in the new filament"), &[&hi])),
                    Kind::ColorChange => None,
                    _ if hi == 0 => Some(tr("View: nothing yet, as printed when it runs").to_owned()),
                    _ => Some(fill(tr("View: layers 0–{}, as printed when it runs"), &[&(hi - 1)])),
                };
                said[k].text(view.as_slice())
            }
            None => String::new(),
        };
        drop(st);
        // Set only when changed: a new model rebuilds the marks (and their
        // hover) on every move of the slider.
        if !self.ui.get_code_marks().iter().eq(marks.iter().cloned()) {
            self.ui.set_code_marks(ModelRc::new(VecModel::from(marks)));
        }
        if !self.ui.get_code_slots().iter().eq(code_slots.iter().cloned()) {
            self.ui.set_code_slots(ModelRc::new(VecModel::from(code_slots)));
        }
        self.ui.set_code_menu(menu);
        self.ui.set_code_here_text(here_text.into());
    }

    /// The top layer the view draws with the handle on `hi`: on a pause or
    /// G-code mark, the layer below (what is printed when it runs).
    pub(super) fn codes_shown_top(&self, hi: usize) -> usize {
        if self.all_on() {
            return hi;
        }
        let st = self.st.borrow();
        let Some(info) = st.plates.list.get(st.plates.active).map(|i| &i.custom_gcodes) else { return hi };
        let stops = info.items.iter().any(|i| {
            matches!(i.kind, Kind::PausePrint | Kind::Custom | Kind::Template) && layer_of(i, &st.layer_z) == Some(hi)
        });
        if stops && hi > 0 { hi - 1 } else { hi }
    }

    /// The handle's layer and its top Z, when there is a preview.
    fn code_layer(&self) -> Option<(usize, f64)> {
        // "All plates": the slider's steps are heights over every plate.
        if self.all_on() {
            return None;
        }
        let st = self.st.borrow();
        let n = st.layer_z.len();
        if n == 0 || st.sliced.is_some() {
            return None;
        }
        let hi = usize::try_from(self.ui.get_layer_hi()).unwrap_or(0).min(n - 1);
        Some((hi, st.layer_z[hi]))
    }

    /// The index of the active plate's mark on layer `layer`.
    fn code_here(&self, layer: usize) -> Option<usize> {
        let st = self.st.borrow();
        let info = &st.plates.list.get(st.plates.active)?.custom_gcodes;
        info.items.iter().position(|i| layer_of(i, &st.layer_z) == Some(layer))
    }

    /// A mark changed: one undo step was taken before; the plate's G-code
    /// is written again at once (a single action: no debounce) on its kept
    /// slice, as Bambu redoes only its export (`slicer::Stages`), and the
    /// slider shows it.
    fn codes_changed(self: &Rc<Self>) {
        self.refresh_plate_rows();
        self.codes_refresh();
        if self.st.borrow().sliced.is_none() {
            self.submit_slices();
        }
        self.request_render();
    }

    /// The menu's add (Bambu's `add_code_as_tick`): `kind` 0 pause, 1
    /// filament change to slot `slot`, 2 custom G-code (the editor first),
    /// 3 the machine's template.
    pub(super) fn code_add(self: &Rc<Self>, kind: i32, slot: i32) {
        let Some((layer, z)) = self.code_layer() else { return };
        if kind == 2 {
            self.code_open_editor(layer, z, String::new());
            return;
        }
        let kind = match kind {
            0 => Kind::PausePrint,
            1 => Kind::ToolChange,
            3 => Kind::Template,
            _ => return,
        };
        let here = self.code_here(layer);
        // A layer holds one mark; a filament change there may switch to
        // another filament (`switch_code_for_tick`).
        if here.is_some() && kind != Kind::ToolChange {
            return;
        }
        let slot = usize::try_from(slot).unwrap_or(0);
        let (colour, extruder) = {
            let st = self.st.borrow();
            let only = only_slot(&st, st.plates.active);
            if kind == Kind::ToolChange && only.is_none() {
                return;
            }
            let colour = if kind == Kind::ToolChange { slot_colour(&st, slot) } else { String::new() };
            (colour, if kind == Kind::ToolChange { slot + 1 } else { only.unwrap_or(0) + 1 })
        };
        let item = Item { print_z: z, kind, extruder, color: colour, ..Item::default() };
        self.code_put(here, item);
        if kind == Kind::ToolChange && !self.st.borrow().by_filament {
            // The layers from the change up in the new filament's colour.
            self.st.borrow_mut().by_filament = true;
            self.ui.set_colour_by_filament(true);
        }
    }

    /// Puts `item` on its layer (replacing mark `here`), one undo step. Where
    /// the printer runs it is the panel over the view (the handle is on it),
    /// not a notice as well.
    fn code_put(self: &Rc<Self>, here: Option<usize>, item: Item) {
        self.checkpoint();
        let slots = self.st.borrow().extra_slots.len() + 1;
        {
            let mut st = self.st.borrow_mut();
            let p = st.plates.active;
            let Some(info) = st.plates.list.get_mut(p).map(|i| &mut i.custom_gcodes) else { return };
            match here {
                Some(k) => info.items[k] = item,
                None => {
                    info.items.push(item);
                    // Bambu keeps its ticks by layer.
                    info.items.sort_by(|a, b| a.print_z.total_cmp(&b.print_z));
                }
            }
            // Bambu's slider mode: one filament, or one per object.
            info.mode = if slots > 1 { Mode::MultiAsSingle } else { Mode::SingleExtruder };
        }
        self.codes_changed();
    }

    /// The menu's delete: the mark on the handle's layer.
    pub(super) fn code_delete(self: &Rc<Self>) {
        let Some((layer, _)) = self.code_layer() else { return };
        let Some(k) = self.code_here(layer) else { return };
        self.checkpoint();
        {
            let mut st = self.st.borrow_mut();
            let p = st.plates.active;
            if let Some(info) = st.plates.list.get_mut(p).map(|i| &mut i.custom_gcodes) {
                info.items.remove(k);
            }
        }
        self.ui.set_hint(fill(tr("Mark of layer {} deleted"), &[&layer]).into());
        self.clear_hint_later();
        self.codes_changed();
    }

    /// The mark on the handle's layer, its index, and that layer's top
    /// (where a switched mark goes, so it stays on the layer it is shown
    /// on: a filament change and a pause between two layer tops land on
    /// different layers, `layer_of`).
    fn code_switch_target(&self) -> Option<(usize, Item)> {
        let (layer, z) = self.code_layer()?;
        let k = self.code_here(layer)?;
        let st = self.st.borrow();
        let mut item = st.plates.list[st.plates.active].custom_gcodes.items[k].clone();
        if (item.print_z - z).abs() >= EPSILON {
            item.print_z = z;
        }
        Some((k, item))
    }

    /// The menu's "Make it a pause": the AMS filament change on the
    /// handle's layer becomes a pause there, the filament changed by hand
    /// (a printer without AMS skips the change). It keeps the filament it
    /// changed to, so it can turn back. nudl's own: Bambu's slider only
    /// switches a change to another filament.
    pub(super) fn code_to_pause(self: &Rc<Self>) {
        let Some((k, item)) = self.code_switch_target() else { return };
        if item.kind != Kind::ToolChange {
            return;
        }
        // The filament printing there once this change is gone: the plate's,
        // or an earlier change's.
        let printing = {
            let st = self.st.borrow();
            let p = st.plates.active;
            let mut info = st.plates.list[p].custom_gcodes.clone();
            info.items.remove(k);
            let base = only_slot(&st, p).unwrap_or(0);
            let filaments = st.extra_slots.len() + 1;
            let applied = applied_changes(&info, &st.layer_z, filaments, object_filaments(&st, &st.printed_on(p)));
            match layer_of(&item, &st.layer_z) {
                Some(layer) if layer > 0 => slot_at(&applied, layer - 1, base),
                _ => base,
            }
        };
        self.code_put(Some(k), item.as_pause(printing + 1));
    }

    /// The menu's "Make it an AMS filament change": the pause on the
    /// handle's layer becomes a change to filament `slot` (0-based), as
    /// "Change filament" would add it (`add_code_as_tick`).
    pub(super) fn code_to_change(self: &Rc<Self>, slot: i32) {
        let Some((k, item)) = self.code_switch_target() else { return };
        let Ok(slot) = usize::try_from(slot) else { return };
        if item.kind != Kind::PausePrint {
            return;
        }
        let colour = {
            let st = self.st.borrow();
            if slot > st.extra_slots.len() || only_slot(&st, st.plates.active).is_none() {
                return;
            }
            slot_colour(&st, slot)
        };
        self.code_put(Some(k), item.as_tool_change(slot + 1, colour));
        if !self.st.borrow().by_filament {
            self.st.borrow_mut().by_filament = true;
            self.ui.set_colour_by_filament(true);
        }
    }

    /// The menu's "Edit custom G-code": the editor with its text.
    pub(super) fn code_edit(self: &Rc<Self>) {
        let Some((layer, z)) = self.code_layer() else { return };
        let Some(k) = self.code_here(layer) else { return };
        let text = {
            let st = self.st.borrow();
            st.plates.list[st.plates.active].custom_gcodes.items[k].extra.clone()
        };
        self.code_open_editor(layer, z, text);
    }

    fn code_open_editor(&self, layer: usize, z: f64, text: String) {
        self.st.borrow_mut().code_edit = Some(z);
        let where_text = if layer == 0 {
            fill(tr("Runs before layer 0 (Z {} mm), before anything is printed."), &[&mm(z)])
        } else {
            fill(tr("Runs before layer {} (Z {} mm), once layer {} is finished."), &[&layer, &mm(z), &(layer - 1)])
        };
        self.ui.set_code_edit_where(where_text.into());
        self.ui.set_code_edit_text(text.into());
        self.ui.invoke_show_code_edit();
    }

    /// The editor closed: `ok` keeps its text as the layer's custom G-code.
    pub(super) fn code_edit_done(self: &Rc<Self>, ok: bool) {
        let Some(z) = self.st.borrow_mut().code_edit.take() else { return };
        let text = self.ui.get_code_edit_text().to_string();
        if !ok || text.trim().is_empty() {
            return;
        }
        let here = {
            let st = self.st.borrow();
            let info = &st.plates.list[st.plates.active].custom_gcodes;
            let layer = layer_of(&Item { print_z: z, ..Item::default() }, &st.layer_z);
            info.items.iter().position(|i| layer.is_some() && layer_of(i, &st.layer_z) == layer)
        };
        // Only a custom mark is edited in place; another kind keeps its layer.
        if let Some(k) = here {
            let kind = self.st.borrow().plates.list[self.st.borrow().plates.active].custom_gcodes.items[k].kind;
            if kind != Kind::Custom {
                return;
            }
        }
        let extruder = {
            let st = self.st.borrow();
            only_slot(&st, st.plates.active).unwrap_or(0) + 1
        };
        self.code_put(here, Item { print_z: z, kind: Kind::Custom, extruder, extra: text, ..Item::default() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_land_on_their_layer() {
        let z: Vec<f64> = (1..=10).map(|i| f64::from(i) * 0.2).collect();
        let at = |print_z: f64, kind: Kind| layer_of(&Item { print_z, kind, ..Item::default() }, &z);
        assert_eq!(at(1.0, Kind::PausePrint), Some(4));
        assert_eq!(at(1.0, Kind::ToolChange), Some(4));
        // Nearer 1.0: a pause goes there; a filament change prints from the
        // first layer above it.
        assert_eq!(at(1.05, Kind::PausePrint), Some(4));
        assert_eq!(at(1.05, Kind::ToolChange), Some(5));
        assert_eq!(at(0.01, Kind::Custom), Some(0));
        assert_eq!(at(2.5, Kind::Custom), None);
    }

    #[test]
    fn a_filament_change_says_what_prints() {
        let z: Vec<f64> = (1..=10).map(|i| f64::from(i) * 0.2).collect();
        let change = |z: f64, extruder: usize| Item { print_z: z, kind: Kind::ToolChange, extruder, ..Item::default() };
        let info = Info { mode: Mode::MultiAsSingle, items: vec![change(1.0, 4), change(1.6, 2)] };
        // Filament 4 of 2: Bambu prints filament 1.
        let applied = applied_changes(&info, &z, 2, 1);
        assert_eq!(applied, vec![(4, 0), (7, 1)]);
        assert_eq!(slot_at(&applied, 5, 1), 0);
        let text = describe(&info.items[0], 4, 10, 1.0, &Change { from: 1, to: Ok(0), filaments: 2 }, "").text(&[]);
        assert!(text.starts_with("AMS change to filament 1 at layer 4 (Z 1.00 mm)\n"), "{text}");
        assert!(text.contains("prints filament 1") && text.contains("asks for filament 4"), "{text}");
        assert!(text.contains("\n• Filament 2 up to layer 3, filament 1 from layer 4"), "{text}");
        // Objects on two filaments: nothing applies, and it says so.
        assert!(applied_changes(&info, &z, 2, 2).is_empty());
        let text = describe(&info.items[1], 7, 10, 1.6, &Change { from: 0, to: Err(Skipped::ObjectsOnSeveral), filaments: 2 }, "").text(&[]);
        assert!(text.contains("not applied"), "{text}");
    }

    #[test]
    fn a_pause_says_which_layer_is_done() {
        let item = Item { print_z: 8.4, kind: Kind::PausePrint, ..Item::default() };
        let text = describe(&item, 42, 100, 8.4, &Change { from: 0, to: Ok(0), filaments: 1 }, "").text(&["View: x".into()]);
        assert_eq!(
            text,
            "Pause at layer 42 (Z 8.40 mm)\n• Stops after layer 41; the screen shows 43/100\n• Press resume on the printer to go on\n• View: x"
        );
        // Made from a filament change: what to load, once.
        let made = Item { extruder: 1, target: 2, ..item };
        let text = describe(&made, 10, 15, 2.2, &Change { from: 0, to: Ok(0), filaments: 2 }, "").text(&[]);
        assert_eq!(
            text,
            "Pause at layer 10 (Z 2.20 mm)\n• Stops after layer 9; the screen shows 11/15\n• Load filament 2 by hand, then press resume\n• Filament 1's temperature and flow stay"
        );
    }

    #[test]
    fn a_custom_mark_says_its_code_before_the_view() {
        let item = Item { print_z: 1.0, kind: Kind::Custom, extra: "M117 Hi\nG4 S1".into(), ..Item::default() };
        let text = describe(&item, 5, 10, 1.0, &Change { from: 0, to: Ok(0), filaments: 1 }, "").text(&["View: x".into()]);
        assert_eq!(
            text,
            "Custom G-code at layer 5 (Z 1.00 mm)\n• Runs after layer 4, before layer 5\n• G-code:\n    M117 Hi\n    G4 S1\n• View: x"
        );
    }
}
