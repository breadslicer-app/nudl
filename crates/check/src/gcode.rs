//! One pass over the G-code: what could fail on the printer, and the
//! numbers used to compare files.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::{Issue, Severity};

/// The printer and filament limits a file is checked against. Read from the
/// package's `project_settings.config`, or from the G-code's own
/// `; CONFIG_BLOCK`, falling back to the Bambu Lab A1.
#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    pub printable_area: Vec<(f64, f64)>,
    pub printable_height: f64,
    pub bed_exclude_area: Vec<(f64, f64)>,
    pub nozzle_diameter: f64,
    pub filament_diameter: f64,
    pub filament_density: f64,
    pub filament_type: String,
    /// mm³/s; 0 when unknown.
    pub max_volumetric_speed: f64,
    pub nozzle_temp_low: f64,
    pub nozzle_temp_high: f64,
    pub first_layer_height: f64,
    pub printer_model: String,
    pub bed_type: String,
    /// `gcode_flavor`: Klipper also takes its extended commands
    /// (`PRINT_START`, `SET_VELOCITY_LIMIT`, `EXCLUDE_OBJECT_START`...).
    pub gcode_flavor: String,
}

/// Below this nozzle target (°C) firmware refuses to extrude, or the
/// filament grinds.
pub const MIN_EXTRUDE_TEMP: f64 = 170.0;

impl Default for Limits {
    fn default() -> Self {
        Self {
            printable_area: vec![(0.0, 0.0), (256.0, 0.0), (256.0, 256.0), (0.0, 256.0)],
            printable_height: 256.0,
            bed_exclude_area: Vec::new(),
            nozzle_diameter: 0.4,
            filament_diameter: 1.75,
            filament_density: 1.24,
            filament_type: "PLA".into(),
            max_volumetric_speed: 0.0,
            nozzle_temp_low: 190.0,
            nozzle_temp_high: 240.0,
            first_layer_height: 0.2,
            printer_model: String::new(),
            bed_type: String::new(),
            gcode_flavor: "marlin".into(),
        }
    }
}

impl Limits {
    /// From Bambu's `project_settings.config` (a JSON object whose values are
    /// strings or arrays of strings).
    #[must_use]
    pub fn from_settings(v: &Value) -> Self {
        let lookup = |key: &str| -> Option<String> {
            match v.get(key)? {
                Value::String(s) => Some(s.clone()),
                Value::Array(a) => Some(
                    a.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(","),
                ),
                other => Some(other.to_string()),
            }
        };
        Self::from_lookup(lookup)
    }

    /// From a `key = value` map such as the G-code's `; CONFIG_BLOCK`.
    #[must_use]
    pub fn from_config_block(map: &BTreeMap<String, String>) -> Self {
        Self::from_lookup(|k| map.get(k).cloned())
    }

    fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let d = Self::default();
        let first_num = |key: &str, default: f64| {
            get(key)
                .and_then(|s| {
                    s.split(',')
                        .next()
                        .and_then(|t| t.trim().trim_end_matches('%').parse().ok())
                })
                .unwrap_or(default)
        };
        let points = |key: &str| -> Vec<(f64, f64)> {
            get(key)
                .map(|s| {
                    s.split(',')
                        .filter_map(|p| {
                            let (x, y) = p.trim().split_once('x')?;
                            Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        let first_str = |key: &str, default: &str| {
            get(key)
                .and_then(|s| s.split(',').next().map(|t| t.trim().to_owned()))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| default.to_owned())
        };
        let area = points("printable_area");
        Self {
            printable_area: if area.len() >= 3 {
                area
            } else {
                d.printable_area
            },
            printable_height: first_num("printable_height", d.printable_height),
            bed_exclude_area: points("bed_exclude_area"),
            nozzle_diameter: first_num("nozzle_diameter", d.nozzle_diameter),
            filament_diameter: first_num("filament_diameter", d.filament_diameter),
            filament_density: first_num("filament_density", d.filament_density),
            filament_type: first_str("filament_type", &d.filament_type),
            max_volumetric_speed: first_num("filament_max_volumetric_speed", 0.0),
            nozzle_temp_low: first_num("nozzle_temperature_range_low", d.nozzle_temp_low),
            nozzle_temp_high: first_num("nozzle_temperature_range_high", d.nozzle_temp_high),
            first_layer_height: first_num("initial_layer_print_height", d.first_layer_height),
            printer_model: first_str("printer_model", ""),
            bed_type: first_str("curr_bed_type", ""),
            gcode_flavor: first_str("gcode_flavor", "marlin"),
        }
    }

    fn filament_area(&self) -> f64 {
        let r = self.filament_diameter / 2.0;
        std::f64::consts::PI * r * r
    }
}

/// The `; HEADER_BLOCK` values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Header {
    pub generator: Option<String>,
    pub model_time_s: Option<f64>,
    pub total_time_s: Option<f64>,
    pub total_layers: Option<usize>,
    pub length_mm: Option<f64>,
    pub weight_g: Option<f64>,
    pub max_z: Option<f64>,
    /// `; filament: 1,2`: the filaments the print uses (1-based).
    pub filaments: Vec<usize>,
}

/// Per printed layer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayerStat {
    pub z: f64,
    /// Plastic laid down, mm³.
    pub volume_mm3: f64,
    pub extrude_mm: f64,
    pub travel_mm: f64,
    pub retractions: u32,
}

/// Everything the pass learned.
#[derive(Clone, Debug, Default)]
pub struct Analysis {
    pub header: Header,
    /// The `; CONFIG_BLOCK` as written.
    pub config: BTreeMap<String, String>,
    pub limits: Limits,
    pub lines: usize,
    pub bytes: usize,
    /// The machine start G-code as executed, without `M73` progress lines.
    pub start_block: Vec<String>,
    /// The machine end G-code, without `M73` progress lines.
    pub end_block: Vec<String>,
    pub layers: Vec<LayerStat>,
    /// Plastic per `; FEATURE:`, mm³.
    pub feature_volume: BTreeMap<String, f64>,
    /// Filament pushed into the part (extruding moves of the print body), mm.
    pub filament_mm: f64,
    pub filament_weight_g: f64,
    /// Filament flushed at filament changes (between `; FLUSH_START` and
    /// `; FLUSH_END`), mm; part of `filament_mm`, as Bambu counts it.
    pub flush_mm: f64,
    /// Filament changes (`M620 S<n>A` in the body).
    pub tool_changes: usize,
    pub travel_mm: f64,
    pub extrude_mm: f64,
    pub retractions: u32,
    pub z_hops: u32,
    pub arcs: u32,
    /// Highest flow on a move longer than 0.5 mm, mm³/s.
    pub max_flow_mm3s: f64,
    /// Bounds of every extruding move of the body: `((min x, min y), (max x, max y))`.
    pub extrusion_bounds: ((f64, f64), (f64, f64)),
    pub max_extrusion_z: f64,
    /// How often each command (`G1`, `M1002`, ...) appears.
    pub commands: BTreeMap<String, usize>,
    pub m73_layer_max: usize,
    pub change_layer_count: usize,
    /// Timelapse frames in the print body (`M1004 S5`, the A1's shutter),
    /// one per layer when the file has them.
    pub timelapse_frames: usize,
    /// Where the body extrudes: cells of [`EXTRUDED_CELL`] mm holding an
    /// extruding move's end.
    pub extruded_cells: std::collections::HashSet<(i32, i32)>,
    /// Settings the slicer says it did not apply (nudl's header lines
    /// `; not applied by nudl: key = asked (printed: used)`), as written
    /// after the prefix.
    pub not_applied: Vec<String>,
    pub issues: Vec<Issue>,
}

/// Side of [`Analysis::extruded_cells`], mm.
pub const EXTRUDED_CELL: f64 = 2.0;

impl Analysis {
    /// Whether the body extrudes anywhere in `b` (`[min x, min y, max x,
    /// max y]`, mm; cells it touches count).
    #[must_use]
    pub fn extruded_in(&self, b: [f64; 4]) -> bool {
        let c = |v: f64| (v / EXTRUDED_CELL).floor() as i32;
        let (x0, y0, x1, y1) = (c(b[0]), c(b[1]), c(b[2]), c(b[3]));
        if (i64::from(x1 - x0) + 1) * (i64::from(y1 - y0) + 1) > self.extruded_cells.len() as i64 {
            return self.extruded_cells.iter().any(|&(x, y)| (x0..=x1).contains(&x) && (y0..=y1).contains(&y));
        }
        (x0..=x1).any(|x| (y0..=y1).any(|y| self.extruded_cells.contains(&(x, y))))
    }
}

/// nudl's comment naming the group of objects a shared layer's part
/// belongs to (`nudl_engine::toolpath::GROUP_MARK`, without its `; `).
const GROUP_MARK: &str = "nudl group: ";

/// What Bambu's conflict check compares: the objects' walls, fills and
/// support; not the skirt, the brim or the prime tower.
fn conflict_feature(feature: &str) -> bool {
    !(feature.contains("Skirt") || feature.contains("Brim") || feature.contains("tower") || feature.contains("Wipe"))
}

/// How nudl's header names a setting it did not apply
/// (`nudl_profile::unsupported::HEADER_PREFIX`, without its `; `).
const NOT_APPLIED: &str = "not applied by nudl: ";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Before,
    Start,
    Body,
    End,
}

/// Groups repeated findings so a broken file reports each problem once,
/// with a count and the first place it happened.
#[derive(Default)]
struct Findings {
    by_code: BTreeMap<&'static str, (Severity, usize, String)>,
}

impl Findings {
    fn add(&mut self, severity: Severity, code: &'static str, first: impl FnOnce() -> String) {
        self.by_code
            .entry(code)
            .and_modify(|e| e.1 += 1)
            .or_insert_with(|| (severity, 1, first()));
    }

    fn into_issues(self) -> Vec<Issue> {
        self.by_code
            .into_iter()
            .map(|(code, (sev, n, first))| {
                let msg = if n > 1 {
                    format!("{first} (and {} more)", n - 1)
                } else {
                    first
                };
                Issue::new(sev, code, msg)
            })
            .collect()
    }
}

/// Analyses `text`. `settings` are the package's limits; without them the
/// G-code's own config block is used.
#[must_use]
pub fn analyze(text: &str, settings: Option<&Limits>) -> Analysis {
    let mut a = Analysis {
        bytes: text.len(),
        extrusion_bounds: ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN)),
        ..Analysis::default()
    };
    read_header_and_config(text, &mut a);
    a.limits = settings
        .cloned()
        .unwrap_or_else(|| Limits::from_config_block(&a.config));
    let lim = a.limits.clone();
    let area = lim.filament_area();
    let klipper = lim.gcode_flavor == "klipper";

    let mut f = Findings::default();
    let mut part = Part::Before;
    let (mut x, mut y, mut z) = (0.0_f64, 0.0_f64, 0.0_f64);
    let mut feed = 0.0_f64;
    let mut absolute_xyz = true;
    let mut relative_e: Option<bool> = None;
    let mut e_abs = 0.0_f64;
    let mut nozzle_target = 0.0_f64;
    let mut bed_target = 0.0_f64;
    let mut feature = String::from("(none)");
    let mut layer_z: Option<f64> = None;
    let mut last_m73_p = -1.0_f64;
    let mut last_m73_p_line = 0;
    let mut retracting = false;
    let mut hopped = false;
    let mut body_checked = false;
    let mut floating = FloatingSupport {
        bottom_z: a.config.get("support_bottom_z_distance").and_then(|v| v.trim().parse().ok()).unwrap_or(0.0),
        ..FloatingSupport::default()
    };
    // Bambu's conflict check: whose part of the layer prints (`; nudl
    // group: <n>`, on a plate of objects at their own settings) and how
    // thick, so each line goes with its layer's bottom.
    let mut conflicts = crate::conflict::Conflicts::default();
    let mut owner: Option<usize> = None;
    let mut part_height = 0.0_f64;
    let mut below_z = 0.0_f64;
    let mut flushing = false;
    // The filament change being framed (`M620 S<n>A` .. `M621 S<n>A`).
    let mut frame: Option<(u32, usize)> = None;

    for (idx, raw) in text.lines().enumerate() {
        let lineno = idx + 1;
        a.lines += 1;
        let line = raw.trim_end();
        if let Some(comment) = line.strip_prefix(';') {
            let c = comment.trim_start();
            if c.starts_with("EXECUTABLE_BLOCK_START") {
                part = Part::Start;
            } else if c.starts_with("MACHINE_START_GCODE_END") {
                part = Part::Body;
            } else if c.starts_with("MACHINE_END_GCODE_START") {
                part = Part::End;
            } else if c.starts_with("EXECUTABLE_BLOCK_END") {
                part = Part::Before;
            } else if c.starts_with("FLUSH_START") {
                flushing = true;
            } else if c.starts_with("FLUSH_END") {
                flushing = false;
            } else if let Some(v) = c.strip_prefix("FEATURE:") {
                v.trim().clone_into(&mut feature);
            } else if c.starts_with("CHANGE_LAYER") {
                floating.end_layer(a.change_layer_count, &mut f);
                owner = None;
                a.change_layer_count += 1;
                a.layers.push(LayerStat::default());
            } else if let Some(v) = c.strip_prefix("LAYER_HEIGHT:")
                && let Ok(h) = v.trim().parse::<f64>()
            {
                floating.layer_height(h);
                part_height = h;
            } else if let Some(v) = c.strip_prefix(GROUP_MARK)
                && let Ok(n) = v.trim().parse::<usize>()
            {
                owner = Some(n);
            } else if let Some(v) = c.strip_prefix("Z_HEIGHT:")
                && let Ok(nz) = v.trim().parse::<f64>()
            {
                {
                    floating.layer_z(nz);
                    if nz > below_z {
                        part_height = nz - below_z;
                        below_z = nz;
                    }
                    if let Some(prev) = layer_z
                        && nz <= prev + 1e-6
                    {
                        f.add(Severity::Error, "layer-z-not-increasing", || {
                            format!("line {lineno}: layer at Z {nz} after Z {prev}")
                        });
                    }
                    if layer_z.is_none() && (nz - lim.first_layer_height).abs() > 0.011 {
                        f.add(Severity::Warning, "first-layer-height", || {
                            format!(
                                "first layer at Z {nz}, the profile says {}",
                                lim.first_layer_height
                            )
                        });
                    }
                    layer_z = Some(nz);
                    if let Some(l) = a.layers.last_mut() {
                        l.z = nz;
                    }
                }
            }
            continue;
        }
        let code_part = line.split(';').next().unwrap_or("").trim();
        if code_part.is_empty() {
            continue;
        }
        let mut words = code_part.split_ascii_whitespace();
        let cmd = words.next().unwrap_or("");
        if !valid_command(cmd) && !(klipper && klipper_command(cmd)) {
            f.add(Severity::Error, "bad-command", || {
                format!("line {lineno}: {code_part:?} is not a G-code command")
            });
            continue;
        }
        *a.commands.entry(cmd.to_owned()).or_insert(0) += 1;
        if part == Part::Body {
            check_toolchange_frame(cmd, code_part, lineno, &a.header.filaments, &mut frame, &mut a.tool_changes, &mut f);
        }
        if matches!(part, Part::Start | Part::End) && !cmd.starts_with("M73") {
            let block = if part == Part::Start {
                &mut a.start_block
            } else {
                &mut a.end_block
            };
            block.push(code_part.to_owned());
        }

        match cmd {
            "G0" | "G1" | "G2" | "G3" => {
                let mut p = MoveParams::default();
                for w in words {
                    let (k, v) = w.split_at(1);
                    let Ok(n) = v.parse::<f64>() else {
                        f.add(Severity::Error, "bad-number", || {
                            format!("line {lineno}: {w:?} is not a number")
                        });
                        continue;
                    };
                    if !n.is_finite() {
                        f.add(Severity::Error, "bad-number", || {
                            format!("line {lineno}: {w:?} is not finite")
                        });
                        continue;
                    }
                    match k {
                        "X" => p.x = Some(n),
                        "Y" => p.y = Some(n),
                        "Z" => p.z = Some(n),
                        "E" => p.e = Some(n),
                        "F" => p.f = Some(n),
                        "I" => p.i = n,
                        "J" => p.j = n,
                        "R" => p.r = Some(n),
                        _ => {}
                    }
                }
                if let Some(nf) = p.f {
                    if nf <= 0.0 {
                        f.add(Severity::Error, "bad-feedrate", || {
                            format!("line {lineno}: feedrate F{nf}")
                        });
                    }
                    feed = nf;
                }
                let (nx, ny, nz) = if absolute_xyz {
                    (p.x.unwrap_or(x), p.y.unwrap_or(y), p.z.unwrap_or(z))
                } else {
                    (
                        x + p.x.unwrap_or(0.0),
                        y + p.y.unwrap_or(0.0),
                        z + p.z.unwrap_or(0.0),
                    )
                };
                let de = match (p.e, relative_e) {
                    (Some(e), Some(false)) => {
                        let d = e - e_abs;
                        e_abs = e;
                        d
                    }
                    (Some(e), _) => e,
                    (None, _) => 0.0,
                };
                let arc = cmd == "G2" || cmd == "G3";
                let xy = if arc {
                    a.arcs += 1;
                    arc_length(x, y, nx, ny, p.i, p.j, p.r, cmd == "G3")
                } else {
                    (nx - x).hypot(ny - y)
                };

                // The vendor's start and end G-code have their own heating
                // tricks (the A1 pushes filament at 140 °C with `M109 S25
                // H140`); they are checked by comparing with the reference.
                if part == Part::Body && de > 0.0 && nozzle_target < MIN_EXTRUDE_TEMP {
                    f.add(Severity::Error, "cold-extrusion", || {
                        format!("line {lineno}: extrudes with the nozzle set to {nozzle_target} °C")
                    });
                }

                if part == Part::Body {
                    if !body_checked {
                        body_checked = true;
                        check_body_start(relative_e, nozzle_target, bed_target, lineno, &mut f);
                    }
                    if flushing && de > 0.0 && xy == 0.0 {
                        a.filament_mm += de;
                        a.flush_mm += de;
                    }
                    let layer = a.layers.last_mut();
                    if de > 0.0 && xy > 0.0 {
                        // An extruding move.
                        let vol = de * area;
                        a.filament_mm += de;
                        a.extrude_mm += xy;
                        *a.feature_volume.entry(feature.clone()).or_insert(0.0) += vol;
                        if let Some(l) = layer {
                            l.volume_mm3 += vol;
                            l.extrude_mm += xy;
                        }
                        retracting = false;
                        hopped = false;
                        check_extrusion(&lim, (x, y), (nx, ny), nz, layer_z, lineno, &mut f);
                        let sup = feature.starts_with("Support");
                        if arc && p.r.is_none() {
                            // Along the arc, a chord at a time.
                            let (cx, cy) = (x + p.i, y + p.j);
                            let rad = p.i.hypot(p.j);
                            let a0 = (y - cy).atan2(x - cx);
                            let sweep = xy / rad.max(1e-9) * if cmd == "G3" { 1.0 } else { -1.0 };
                            let n = ((xy / 0.5).ceil() as usize).max(1);
                            let mut prev = (x, y);
                            for k in 1..=n {
                                let a = a0 + sweep * k as f64 / n as f64;
                                let q = (cx + rad * a.cos(), cy + rad * a.sin());
                                floating.extrude(prev, q, sup);
                                if let (Some(o), Some(lz)) = (owner, layer_z)
                                    && conflict_feature(&feature)
                                {
                                    conflicts.add(lz - part_height, o, sup, prev, q);
                                }
                                prev = q;
                            }
                        } else {
                            floating.extrude((x, y), (nx, ny), sup);
                            if let (Some(o), Some(lz)) = (owner, layer_z)
                                && conflict_feature(&feature)
                            {
                                conflicts.add(lz - part_height, o, sup, (x, y), (nx, ny));
                            }
                        }
                        a.extruded_cells.insert(((nx / EXTRUDED_CELL).floor() as i32, (ny / EXTRUDED_CELL).floor() as i32));
                        let ((lx, ly), (hx, hy)) = a.extrusion_bounds;
                        a.extrusion_bounds = (
                            (lx.min(nx).min(x), ly.min(ny).min(y)),
                            (hx.max(nx).max(x), hy.max(ny).max(y)),
                        );
                        a.max_extrusion_z = a.max_extrusion_z.max(nz);
                        if xy > 0.5 && feed > 0.0 {
                            let flow = vol / xy * feed / 60.0;
                            a.max_flow_mm3s = a.max_flow_mm3s.max(flow);
                            if lim.max_volumetric_speed > 0.0 {
                                if flow > lim.max_volumetric_speed * 1.5 {
                                    f.add(Severity::Error, "flow-far-over-limit", || {
                                        format!(
                                            "line {lineno}: {flow:.1} mm³/s, the filament's limit is {}",
                                            lim.max_volumetric_speed
                                        )
                                    });
                                } else if flow > lim.max_volumetric_speed * 1.05 {
                                    f.add(Severity::Warning, "flow-over-limit", || {
                                        format!(
                                            "line {lineno}: {flow:.1} mm³/s, the filament's limit is {}",
                                            lim.max_volumetric_speed
                                        )
                                    });
                                }
                            }
                        }
                    } else {
                        if xy > 0.0 {
                            a.travel_mm += xy;
                            if let Some(l) = layer {
                                l.travel_mm += xy;
                            }
                        }
                        if de < 0.0 && !retracting {
                            retracting = true;
                            a.retractions += 1;
                            if let Some(l) = a.layers.last_mut() {
                                l.retractions += 1;
                            }
                        } else if de > 0.0 {
                            retracting = false;
                        }
                        if let Some(lz) = layer_z
                            && nz > lz + 1e-4
                            && !hopped
                        {
                            hopped = true;
                            a.z_hops += 1;
                        }
                    }
                }
                x = nx;
                y = ny;
                z = nz;
            }
            "G90" => absolute_xyz = true,
            "G91" => absolute_xyz = false,
            "M82" => relative_e = Some(false),
            "M83" => relative_e = Some(true),
            "G92" => {
                for w in words {
                    if let Some(v) = w.strip_prefix('E') {
                        e_abs = v.parse().unwrap_or(0.0);
                    }
                }
            }
            "M104" | "M109" => {
                // Bambu firmware: `H` is the temperature actually reached.
                let ws: Vec<&str> = words.collect();
                let target =
                    param(ws.iter().copied(), 'H').or_else(|| param(ws.iter().copied(), 'S'));
                if let Some(s) = target {
                    nozzle_target = s;
                    if part == Part::Body
                        && s > 0.0
                        && (s < lim.nozzle_temp_low - 0.5 || s > lim.nozzle_temp_high + 0.5)
                    {
                        f.add(Severity::Warning, "nozzle-temp-range", || {
                            format!(
                                "line {lineno}: nozzle {s} °C, {} wants {}-{} °C",
                                lim.filament_type, lim.nozzle_temp_low, lim.nozzle_temp_high
                            )
                        });
                    }
                }
            }
            "M140" | "M190" => {
                if let Some(s) = param(words, 'S') {
                    bed_target = s;
                }
            }
            // A Klipper macro or extended command: the temperatures it passes
            // (`PRINT_START EXTRUDER=220 BED=60`, `SET_HEATER_TEMPERATURE
            // HEATER=extruder TARGET=220`). A start macro that passes none
            // heats from its own config: taken as hot.
            _ if klipper && !valid_command(cmd) => {
                let mut heater = "";
                for w in words {
                    let Some((k, v)) = w.split_once('=') else { continue };
                    let k = k.to_ascii_uppercase();
                    if k == "HEATER" {
                        heater = if v.eq_ignore_ascii_case("extruder") { "nozzle" } else if v.to_ascii_lowercase().contains("bed") { "bed" } else { "" };
                        continue;
                    }
                    let Ok(t) = v.parse::<f64>() else { continue };
                    match k.as_str() {
                        "EXTRUDER" | "EXTRUDER_TEMP" | "EXTRUDER_TEMPERATURE" | "HOTEND" | "HOTEND_TEMP" | "NOZZLE" | "NOZZLE_TEMP" | "TOOL_TEMP" => nozzle_target = t,
                        "BED" | "BED_TEMP" | "BED_TEMPERATURE" => bed_target = t,
                        "TARGET" if heater == "nozzle" => nozzle_target = t,
                        "TARGET" if heater == "bed" => bed_target = t,
                        _ => {}
                    }
                }
                if part == Part::Start && nozzle_target < MIN_EXTRUDE_TEMP && cmd.contains("START") {
                    nozzle_target = MIN_EXTRUDE_TEMP;
                }
            }
            "M201" | "M203" | "M204" | "M205" => check_machine_limit(cmd, words, lineno, &mut f),
            "M1004" if part == Part::Body && param(words.clone(), 'S') == Some(5.0) => a.timelapse_frames += 1,
            "M106" => {
                if let Some(s) = param(words, 'S')
                    && !(0.0..=255.0).contains(&s)
                {
                    f.add(Severity::Error, "bad-fan", || {
                        format!("line {lineno}: fan S{s} is outside 0-255")
                    });
                }
            }
            "M73" => {
                for w in words {
                    let (k, v) = w.split_at(1);
                    let Ok(n) = v.parse::<f64>() else { continue };
                    match k {
                        "P" => {
                            if n + 1e-9 < last_m73_p && part != Part::Start {
                                f.add(Severity::Warning, "progress-goes-back", || {
                                    format!(
                                        "line {lineno}: progress {n}% after {last_m73_p}% (line {last_m73_p_line})"
                                    )
                                });
                            }
                            if !(0.0..=100.0).contains(&n) {
                                f.add(Severity::Error, "bad-progress", || {
                                    format!("line {lineno}: progress {n}%")
                                });
                            }
                            last_m73_p = n;
                            last_m73_p_line = lineno;
                        }
                        "L" => a.m73_layer_max = a.m73_layer_max.max(n as usize),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    // The last layer too.
    floating.end_layer(a.change_layer_count, &mut f);
    if let Some(c) = conflicts.find() {
        f.add(Severity::Error, "objects-collide", || {
            format!(
                "two objects' paths cross on the layer from Z {:.2} near X{:.1} Y{:.1} (groups {} and {}): separate the objects farther",
                c.bottom_z, c.at.0, c.at.1, c.owners.0, c.owners.1
            )
        });
    }
    let fd = lim.filament_area() * lim.filament_density / 1000.0;
    a.filament_weight_g = a.filament_mm * fd;
    if let Some((n, line)) = frame {
        f.add(Severity::Error, "toolchange-unframed", || {
            format!("line {line}: the change to filament {} (M620 S{n}A) is never closed by M621 S{n}A", n + 1)
        });
    }
    if a.extrusion_bounds.0.0 == f64::MAX {
        a.extrusion_bounds = ((0.0, 0.0), (0.0, 0.0));
    }
    final_checks(&mut a, last_m73_p, &mut f);
    a.issues = f.into_issues();
    // What the slicer printed other than asked: printable, but not the
    // print the settings describe.
    for n in &a.not_applied {
        a.issues.push(Issue::new(
            Severity::Warning,
            "setting-not-applied",
            format!("the slicer did not apply {n}"),
        ));
    }
    a
}

/// Support printed over nothing: extrusions on a 1 mm grid, each cell
/// keeping the highest Z of the part printed there and the last two Zs of
/// support. Support must stand within 2 mm of something below it:
/// - the part, at most two of the support's own layers down (the height its
///   `; LAYER_HEIGHT:` marker gives; support standing on the part leaves a
///   Z gap layer), or
/// - support, at most two of its layers down, in step with that support:
///   a step more than 1.5 times the cell's previous support step is a
///   layer of support missing, unless the layer one step below has support
///   within 10 mm (a sparse interface layer bridged).
///
/// So an object's support is judged by its own layers, not by another
/// object's thinner layers in between, nor by the object's layers between
/// support layers of their own height. Tree branches lean and shift where
/// they merge, but not that far; Bambu's own trees pass.
#[derive(Default)]
struct FloatingSupport {
    /// Each cell on the layers done: the part's highest Z, the last support
    /// Z and the one before.
    top: std::collections::HashMap<(i32, i32), (f64, f64, f64)>,
    /// This layer's: the part's and the support's Z.
    here: std::collections::HashMap<(i32, i32), (f64, f64)>,
    /// The layer being printed: its Z and the height of what prints now.
    z: f64,
    height: f64,
    /// A layer is done (the first stands on the bed).
    above_first: bool,
    /// Support length over nothing on this layer, mm, and where.
    floating_mm: f64,
    at: Option<(f64, f64)>,
    /// The print's `support_bottom_z_distance`, mm (0: not given).
    bottom_z: f64,
}

/// Grid cell, mm.
const FLOAT_CELL: f64 = 1.0;
/// Support over nothing on one layer above this length is reported, mm.
const FLOAT_LIMIT_MM: f64 = 5.0;
/// How many cells around count as "under it".
const FLOAT_REACH: i32 = 2;
/// How far a sparse support layer below may be (cells) for the support
/// above to bridge it.
const FLOAT_BRIDGE: i32 = 10;
/// The largest bottom Z gap between the part and support standing on it
/// taken for granted, mm.
const BOTTOM_GAP: f64 = 0.35;

impl FloatingSupport {
    fn cell(x: f64, y: f64) -> (i32, i32) {
        ((x / FLOAT_CELL).floor() as i32, (y / FLOAT_CELL).floor() as i32)
    }

    /// A layer at `z` starts: its height is the step from the layer before
    /// until a `; LAYER_HEIGHT:` marker says otherwise (G-code without them).
    fn layer_z(&mut self, z: f64) {
        if z > self.z {
            self.height = z - self.z;
        }
        self.z = z;
    }

    /// What prints next is `h` thick.
    fn layer_height(&mut self, h: f64) {
        if h > 0.0 {
            self.height = h;
        }
    }

    fn supported(&self, c: (i32, i32)) -> bool {
        const ROUND: f64 = 0.011;
        let z = self.z;
        let two = z - 2.0 * self.height - ROUND;
        // On the part, the support's bottom Z gap (Bambu's
        // `support_bottom_z_distance`, 0.2 mm by default, up to 0.35) need
        // not be a whole number of the support's layers: on another object
        // at its own heights it seldom is.
        // A larger gap the user asked for (`support_bottom_z_distance`),
        // rounded to whole support layers as the trees do (at most half a
        // layer more), counts as well.
        let gap = BOTTOM_GAP.max(self.bottom_z + 0.5 * self.height);
        let on_part = z - (2.0 * self.height).max(self.height + gap) - ROUND;
        let around = |reach: i32| (-reach..=reach).flat_map(move |dx| (-reach..=reach).map(move |dy| (c.0 + dx, c.1 + dy)));
        let mut steps: Vec<f64> = Vec::new();
        for k in around(FLOAT_REACH) {
            let Some(&(part, last, before)) = self.top.get(&k) else { continue };
            if part >= on_part {
                return true;
            }
            if last >= two {
                // In step with the support below, or bridging a sparse layer.
                let step = z - last;
                let previous = last - before;
                if !previous.is_finite() || step <= 1.5 * previous + ROUND {
                    return true;
                }
                steps.push(previous);
            }
        }
        steps.iter().any(|&previous| {
            let below = z - previous - ROUND;
            around(FLOAT_BRIDGE).any(|k| self.top.get(&k).is_some_and(|&(_, last, _)| last >= below && last < z - ROUND))
        })
    }

    fn extrude(&mut self, from: (f64, f64), to: (f64, f64), support: bool) {
        let len = (to.0 - from.0).hypot(to.1 - from.1);
        let steps = (len / (FLOAT_CELL / 2.0)).ceil().max(1.0) as usize;
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            let (x, y) = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            let c = Self::cell(x, y);
            let z = self.z;
            let e = self.here.entry(c).or_insert((f64::NEG_INFINITY, f64::NEG_INFINITY));
            if support {
                e.1 = e.1.max(z);
            } else {
                e.0 = e.0.max(z);
            }
            if support && self.above_first && !self.supported(c) {
                self.floating_mm += len / (steps + 1) as f64;
                self.at.get_or_insert((x, y));
            }
        }
    }

    fn end_layer(&mut self, layer: usize, f: &mut Findings) {
        if self.floating_mm > FLOAT_LIMIT_MM {
            let mm = self.floating_mm;
            let (x, y) = self.at.unwrap_or_default();
            f.add(Severity::Warning, "support-floating", || {
                format!("layer {layer}: {mm:.1} mm of support over nothing (near X{x:.1} Y{y:.1})")
            });
        }
        if !self.here.is_empty() {
            self.above_first = true;
        }
        for (c, (part, sup)) in self.here.drain() {
            let e = self.top.entry(c).or_insert((f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY));
            e.0 = e.0.max(part);
            if sup > e.1 + 1e-6 {
                (e.1, e.2) = (sup, e.1);
            }
        }
        self.floating_mm = 0.0;
        self.at = None;
    }
}

#[derive(Default)]
struct MoveParams {
    x: Option<f64>,
    y: Option<f64>,
    z: Option<f64>,
    e: Option<f64>,
    f: Option<f64>,
    i: f64,
    j: f64,
    r: Option<f64>,
}

/// Machine limits and accelerations (`M201` max accelerations, `M203` max
/// speeds, `M204` accelerations, `M205` jerks): a zero, negative or absurd
/// value makes the printer crawl, stall or slam (a bad `--set` once wrote
/// `M201 X0 Y0`). Accelerations and speeds must be above 0 and below
/// 100000 mm/s² / 2000 mm/s; jerks 0-100 mm/s.
fn check_machine_limit<'a>(cmd: &str, words: impl Iterator<Item = &'a str>, lineno: usize, f: &mut Findings) {
    let (low_ok_zero, high) = match cmd {
        "M201" | "M204" => (false, 100_000.0),
        "M203" => (false, 2000.0),
        _ => (true, 100.0),
    };
    for w in words {
        let (k, v) = w.split_at(1);
        if !matches!(k, "X" | "Y" | "Z" | "E" | "S" | "P" | "R" | "T") {
            continue;
        }
        let Ok(n) = v.parse::<f64>() else {
            f.add(Severity::Error, "bad-number", || format!("line {lineno}: {w:?} is not a number"));
            continue;
        };
        let bad = !n.is_finite() || n < 0.0 || (n == 0.0 && !low_ok_zero) || n > high;
        if bad {
            f.add(Severity::Error, "bad-machine-limit", || {
                format!("line {lineno}: {cmd} {w} is not a usable value")
            });
        }
    }
}

fn param<'a>(words: impl Iterator<Item = &'a str>, key: char) -> Option<f64> {
    words
        .filter_map(|w| w.strip_prefix(key))
        .find_map(|v| v.parse().ok())
}

/// `G1`, `M1002`, `M620.1`, `T1000`: a letter and a number, optionally with
/// a sub-code.
/// A Klipper extended command or macro name (`SET_VELOCITY_LIMIT`,
/// `PRINT_START`): letters, digits and `_`, starting with a letter.
fn klipper_command(cmd: &str) -> bool {
    cmd.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && cmd.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn valid_command(cmd: &str) -> bool {
    let mut chars = cmd.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !matches!(first, 'G' | 'M' | 'T') {
        return false;
    }
    let rest = &cmd[1..];
    let (num, sub) = rest.split_once('.').unwrap_or((rest, ""));
    !num.is_empty()
        && num.bytes().all(|b| b.is_ascii_digit())
        && sub.bytes().all(|b| b.is_ascii_digit())
}

#[allow(clippy::too_many_arguments)]
fn arc_length(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    i: f64,
    j: f64,
    r: Option<f64>,
    ccw: bool,
) -> f64 {
    let chord = (x1 - x0).hypot(y1 - y0);
    let (cx, cy, radius) = match r {
        Some(r) if r.abs() > 0.0 => {
            // Radius form: the short arc; good enough for lengths.
            let half = (chord / 2.0).min(r.abs());
            let angle = 2.0 * (half / r.abs()).asin();
            return r.abs() * angle;
        }
        _ => (x0 + i, y0 + j, i.hypot(j)),
    };
    let a0 = (y0 - cy).atan2(x0 - cx);
    let a1 = (y1 - cy).atan2(x1 - cx);
    let tau = std::f64::consts::TAU;
    let mut sweep = if ccw {
        (a1 - a0).rem_euclid(tau)
    } else {
        (a0 - a1).rem_euclid(tau)
    };
    if sweep < 1e-9 {
        sweep = tau;
    }
    radius * sweep
}

fn check_body_start(
    relative_e: Option<bool>,
    nozzle: f64,
    bed: f64,
    lineno: usize,
    f: &mut Findings,
) {
    if relative_e.is_none() {
        f.add(Severity::Error, "e-mode-unknown", || {
            format!("line {lineno}: the print starts without M82/M83 (absolute or relative E)")
        });
    }
    if nozzle < MIN_EXTRUDE_TEMP {
        f.add(Severity::Error, "print-starts-cold", || {
            format!("line {lineno}: the print starts with the nozzle set to {nozzle} °C")
        });
    }
    if bed <= 0.0 {
        f.add(Severity::Warning, "bed-not-heated", || {
            format!("line {lineno}: the print starts with the bed off")
        });
    }
}

fn check_extrusion(
    lim: &Limits,
    from: (f64, f64),
    to: (f64, f64),
    z: f64,
    layer_z: Option<f64>,
    lineno: usize,
    f: &mut Findings,
) {
    for (px, py) in [from, to] {
        if !inside(&lim.printable_area, px, py, 0.05) {
            f.add(Severity::Error, "extrude-outside-bed", || {
                format!("line {lineno}: extrudes at X{px:.2} Y{py:.2}, outside the printable area")
            });
        }
        if lim.bed_exclude_area.len() >= 3 && inside(&lim.bed_exclude_area, px, py, -0.05) {
            f.add(Severity::Error, "extrude-in-excluded-area", || {
                format!("line {lineno}: extrudes at X{px:.2} Y{py:.2}, in the bed's excluded area")
            });
        }
    }
    if z > lim.printable_height + 1e-6 {
        f.add(Severity::Error, "extrude-above-height", || {
            format!(
                "line {lineno}: extrudes at Z {z}, above the printable height {}",
                lim.printable_height
            )
        });
    }
    if z < 0.0 {
        f.add(Severity::Error, "extrude-below-bed", || {
            format!("line {lineno}: extrudes at Z {z}")
        });
    }
    if let Some(lz) = layer_z
        && (z - lz).abs() > 0.0015
    {
        f.add(Severity::Error, "extrude-off-layer", || {
            format!("line {lineno}: extrudes at Z {z} while the layer is at Z {lz} (a z-hop not undone?)")
        });
    }
}

/// Point in polygon (even-odd), with `tol` mm of slack on the bounding box
/// for a rectangular bed.
fn inside(poly: &[(f64, f64)], x: f64, y: f64, tol: f64) -> bool {
    if poly.len() < 3 {
        return true;
    }
    let (mut lx, mut ly, mut hx, mut hy) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for &(px, py) in poly {
        lx = lx.min(px);
        ly = ly.min(py);
        hx = hx.max(px);
        hy = hy.max(py);
    }
    if x < lx - tol || x > hx + tol || y < ly - tol || y > hy + tol {
        return false;
    }
    if poly.len() == 4 {
        // Axis-aligned rectangles (every Bambu bed) are decided by the box.
        let axis_aligned = poly.iter().all(|&(px, py)| {
            ((px - lx).abs() < 1e-9 || (px - hx).abs() < 1e-9)
                && ((py - ly).abs() < 1e-9 || (py - hy).abs() < 1e-9)
        });
        if axis_aligned {
            return true;
        }
    }
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn read_header_and_config(text: &str, a: &mut Analysis) {
    let mut in_header = false;
    let mut in_config = false;
    for line in text.lines() {
        let Some(c) = line.strip_prefix(';') else {
            if !in_header && !in_config && !line.trim().is_empty() {
                break;
            }
            continue;
        };
        let c = c.trim();
        match c {
            "HEADER_BLOCK_START" => in_header = true,
            "HEADER_BLOCK_END" => in_header = false,
            "CONFIG_BLOCK_START" => in_config = true,
            "CONFIG_BLOCK_END" => break,
            _ if !in_config && c.starts_with(NOT_APPLIED) => {
                a.not_applied.push(c[NOT_APPLIED.len()..].to_owned());
            }
            _ if in_header => read_header_line(c, &mut a.header),
            _ if in_config => {
                if let Some((k, v)) = c.split_once(" = ") {
                    a.config.insert(k.trim().to_owned(), v.trim().to_owned());
                }
            }
            _ => {}
        }
    }
}

/// A header value, or the sum of a per-filament list (`40.07,18.91`).
fn sum(s: &str) -> Option<f64> {
    s.split(',').map(|v| v.trim().parse::<f64>().ok()).sum()
}

/// Filament changes must be framed as Bambu frames them: `M620 S<n>A`, the
/// change (`T<n>`), `M621 S<n>A`, with `n` one of the print's filaments.
/// The printer pairs them to drive the AMS; an unframed `T` or an unclosed
/// frame leaves it in the wrong state.
fn check_toolchange_frame(
    cmd: &str,
    code: &str,
    lineno: usize,
    filaments: &[usize],
    frame: &mut Option<(u32, usize)>,
    changes: &mut usize,
    f: &mut Findings,
) {
    let slot = |code: &str| -> Option<u32> {
        code.split_ascii_whitespace()
            .nth(1)?
            .strip_prefix('S')?
            .strip_suffix('A')?
            .parse()
            .ok()
    };
    let known = |n: u32| filaments.is_empty() || n == 255 || filaments.contains(&(n as usize + 1));
    match cmd {
        "M620" => {
            let Some(n) = slot(code) else { return };
            if let Some((open, _)) = *frame {
                f.add(Severity::Error, "toolchange-unframed", || {
                    format!("line {lineno}: M620 S{n}A while the change to filament {} is still open", open + 1)
                });
            }
            if !known(n) {
                f.add(Severity::Error, "unknown-filament", || {
                    format!("line {lineno}: changes to filament {}, the print lists {filaments:?}", n + 1)
                });
            }
            *frame = Some((n, lineno));
            if n != 255 {
                *changes += 1;
            }
        }
        "M621" => {
            let Some(n) = slot(code) else { return };
            match frame.take() {
                Some((open, _)) if open == n => {}
                other => f.add(Severity::Error, "toolchange-unframed", || match other {
                    Some((open, _)) => format!("line {lineno}: M621 S{n}A closes the change to filament {}", open + 1),
                    None => format!("line {lineno}: M621 S{n}A without its M620"),
                }),
            }
        }
        t if t.len() > 1 && t.starts_with('T') => {
            let Ok(n) = t[1..].parse::<u32>() else { return };
            // T1000 (no filament, the A1's park) and T255 (unload) stand alone.
            if n >= 255 {
                return;
            }
            if frame.is_none_or(|(open, _)| open != n) {
                f.add(Severity::Error, "toolchange-unframed", || {
                    format!("line {lineno}: {t} outside its M620 S{n}A / M621 S{n}A")
                });
            }
        }
        _ => {}
    }
}

fn read_header_line(c: &str, h: &mut Header) {
    let num = |s: &str| s.trim().parse::<f64>().ok();
    if let Some(rest) = c.strip_prefix("model printing time:") {
        let (model, total) = rest
            .split_once("; total estimated time:")
            .unwrap_or((rest, ""));
        h.model_time_s = parse_duration(model);
        h.total_time_s = parse_duration(total);
    } else if let Some(total) = c.strip_prefix("estimated printing time (normal mode) =") {
        // Bambu Studio's header for printers other than its own.
        h.total_time_s = parse_duration(total);
    } else if let Some(v) = c.strip_prefix("total layer number:") {
        h.total_layers = v.trim().parse().ok();
    } else if let Some(v) = c.strip_prefix("total filament length [mm] :") {
        h.length_mm = sum(v);
    } else if let Some(v) = c.strip_prefix("total filament weight [g] :") {
        h.weight_g = sum(v);
    } else if let Some(v) = c.strip_prefix("filament:") {
        h.filaments = v.split(',').filter_map(|s| s.trim().parse().ok()).collect();
    } else if let Some(v) = c.strip_prefix("max_z_height:") {
        h.max_z = num(v);
    } else if h.generator.is_none() && !c.contains(':') {
        h.generator = Some(c.to_owned());
    }
}

/// `1d 2h 3m 4s` → seconds.
fn parse_duration(s: &str) -> Option<f64> {
    let mut total = 0.0;
    let mut any = false;
    for part in s.split_ascii_whitespace() {
        let (n, unit) = part.split_at(part.len().saturating_sub(1));
        let Ok(n) = n.parse::<f64>() else { continue };
        total += n * match unit {
            "d" => 86_400.0,
            "h" => 3_600.0,
            "m" => 60.0,
            "s" => 1.0,
            _ => continue,
        };
        any = true;
    }
    any.then_some(total)
}

fn final_checks(a: &mut Analysis, last_p: f64, f: &mut Findings) {
    if a.start_block.is_empty() {
        f.add(Severity::Warning, "no-start-block", || {
            "no `; EXECUTABLE_BLOCK_START` ... `; MACHINE_START_GCODE_END` section".into()
        });
    }
    if a.end_block.is_empty() {
        f.add(Severity::Warning, "no-end-block", || {
            "no `; MACHINE_END_GCODE_START` section".into()
        });
    }
    if a.change_layer_count == 0 {
        f.add(Severity::Error, "no-layers", || {
            "no `; CHANGE_LAYER` markers: the printer cannot track layers".into()
        });
    }
    if let Some(n) = a.header.total_layers
        && n != a.change_layer_count
    {
        f.add(Severity::Error, "layer-count-mismatch", || {
            format!(
                "the header says {n} layers, the G-code has {}",
                a.change_layer_count
            )
        });
    }
    if a.timelapse_frames > 0 && a.timelapse_frames != a.change_layer_count {
        f.add(Severity::Error, "timelapse-layers", || {
            format!(
                concat!(
                    "{} timelapse frames for {} layers: with timelapse on, the A1's end G-code waits for the ",
                    "missing frame and the print stalls before the end (heaters on)"
                ),
                a.timelapse_frames, a.change_layer_count
            )
        });
    }
    if a.m73_layer_max > 0 && a.m73_layer_max != a.change_layer_count {
        f.add(Severity::Warning, "m73-layers", || {
            format!(
                "M73 L counts to {}, the G-code has {} layers",
                a.m73_layer_max, a.change_layer_count
            )
        });
    }
    if (0.0..100.0).contains(&last_p) {
        f.add(Severity::Warning, "progress-not-100", || {
            format!("progress ends at {last_p}%")
        });
    }
    if let Some(w) = a.header.weight_g
        && a.filament_weight_g > 0.0
        && (w - a.filament_weight_g).abs() > 0.03 * w.max(a.filament_weight_g)
    {
        f.add(Severity::Warning, "header-weight", || {
            format!(
                "the header says {w:.2} g, the print body extrudes {:.2} g",
                a.filament_weight_g
            )
        });
    }
    if let Some(mz) = a.header.max_z
        && (mz - a.max_extrusion_z).abs() > 0.011
    {
        f.add(Severity::Warning, "header-max-z", || {
            format!(
                "the header says max Z {mz}, the last extrusion is at Z {}",
                a.max_extrusion_z
            )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "\
; HEADER_BLOCK_START
; test
; total layer number: 2
; HEADER_BLOCK_END
; EXECUTABLE_BLOCK_START
M140 S60
M109 S220
M83
G1 X10 Y10 E2 F600
; MACHINE_START_GCODE_END
; CHANGE_LAYER
; Z_HEIGHT: 0.2
G1 Z0.2 F600
; FEATURE: Outer wall
G1 X20 Y10 E0.5 F3000
G1 E-0.8
G1 Z0.6
G1 X30 Y30 F30000
G1 Z0.2
G1 E0.8
G1 X40 Y30 E0.5
; CHANGE_LAYER
; Z_HEIGHT: 0.4
G1 Z0.4
G3 X50 Y30 I5 J0 E0.6
M73 P100 R0
; MACHINE_END_GCODE_START
M104 S0
; EXECUTABLE_BLOCK_END
";

    fn codes(a: &Analysis) -> Vec<&'static str> {
        a.issues.iter().map(|i| i.code).collect()
    }

    #[test]
    fn every_layer_needs_its_timelapse_frame() {
        let frame = "M1004 S5 P1  ; external shutter\nM971 S11 C11 O0\n";
        assert!(!codes(&analyze(GOOD, None)).contains(&"timelapse-layers"));
        let one = GOOD.replacen("; FEATURE: Outer wall\n", &format!("{frame}; FEATURE: Outer wall\n"), 1);
        assert!(codes(&analyze(&one, None)).contains(&"timelapse-layers"));
        let both = one.replace("G3 X50 Y30 I5 J0 E0.6\n", &format!("G3 X50 Y30 I5 J0 E0.6\n{frame}"));
        assert!(!codes(&analyze(&both, None)).contains(&"timelapse-layers"));
    }

    #[test]
    fn filament_changes_must_be_framed_and_known() {
        let multi = GOOD.replace("; total layer number: 2", "; total layer number: 2
; filament: 1,2");
        let framed = multi.replace("G1 X40 Y30 E0.5", "M620 S1A
T1
; FLUSH_START
G1 E10 F300
; FLUSH_END
M621 S1A
G1 X40 Y30 E0.5");
        let a = analyze(&framed, None);
        assert!(codes(&a).is_empty(), "{:?}", a.issues);
        assert_eq!(a.tool_changes, 1);
        assert!((a.flush_mm - 10.0).abs() < 1e-9);
        let bare = multi.replace("G1 X40 Y30 E0.5", "T1
G1 X40 Y30 E0.5");
        assert!(codes(&analyze(&bare, None)).contains(&"toolchange-unframed"));
        let open = multi.replace("G1 X40 Y30 E0.5", "M620 S1A
T1
G1 X40 Y30 E0.5");
        assert!(codes(&analyze(&open, None)).contains(&"toolchange-unframed"));
        let unknown = multi.replace("G1 X40 Y30 E0.5", "M620 S2A
T2
M621 S2A
G1 X40 Y30 E0.5");
        assert!(codes(&analyze(&unknown, None)).contains(&"unknown-filament"));
    }

    #[test]
    fn a_clean_file_has_no_errors() {
        let a = analyze(GOOD, None);
        assert!(
            !a.issues.iter().any(|i| i.severity == Severity::Error),
            "{:?}",
            a.issues
        );
        assert_eq!(a.change_layer_count, 2);
        assert_eq!(a.retractions, 1);
        assert_eq!(a.z_hops, 1);
        assert_eq!(a.arcs, 1);
        assert!((a.travel_mm - 22.360_679).abs() < 1e-3);
        // Half a circle of radius 5.
        assert!((a.extrude_mm - (10.0 + 10.0 + 5.0 * std::f64::consts::PI)).abs() < 1e-6);
    }

    #[test]
    fn catches_printing_in_the_air_after_a_hop() {
        let bad = GOOD.replace("G1 Z0.2\nG1 E0.8", "G1 E0.8");
        assert!(codes(&analyze(&bad, None)).contains(&"extrude-off-layer"));
    }

    #[test]
    fn catches_extrusion_outside_the_bed() {
        let bad = GOOD.replace("G1 X40 Y30 E0.5", "G1 X300 Y30 E0.5");
        assert!(codes(&analyze(&bad, None)).contains(&"extrude-outside-bed"));
    }

    #[test]
    fn catches_cold_extrusion_and_layer_mismatch() {
        let bad = GOOD
            .replace("M109 S220", "M109 S150")
            .replace("number: 2", "number: 3");
        let c = codes(&analyze(&bad, None));
        assert!(c.contains(&"cold-extrusion"), "{c:?}");
        assert!(c.contains(&"layer-count-mismatch"), "{c:?}");
    }

    #[test]
    fn catches_garbage_and_nan() {
        let bad = GOOD.replace("G1 X20 Y10 E0.5 F3000", "G1 X20 Ynan E0.5 F3000\nHELLO");
        let c = codes(&analyze(&bad, None));
        assert!(c.contains(&"bad-number"), "{c:?}");
        assert!(c.contains(&"bad-command"), "{c:?}");
    }

    #[test]
    fn catches_zero_machine_limits() {
        let ok = GOOD.replace("M140 S60
", "M140 S60
M201 X12000 Y12000 Z1500 E5000
M204 S250
M205 X9.00 Y9.00 Z3.00 E3.00
");
        assert!(!codes(&analyze(&ok, None)).contains(&"bad-machine-limit"));
        for bad in ["M201 X0 Y0 Z1500 E5000", "M203 X500 Y-1 Z30 E30", "M204 S0", "M205 X900"] {
            let text = GOOD.replace("M140 S60
", &format!("M140 S60
{bad}
"));
            assert!(codes(&analyze(&text, None)).contains(&"bad-machine-limit"), "{bad}");
        }
    }

    #[test]
    fn durations_parse() {
        assert_eq!(parse_duration(" 49m 27s"), Some(2967.0));
        assert_eq!(parse_duration("1h 2m 3s"), Some(3723.0));
        assert!(valid_command("M620.1"));
        assert!(valid_command("T1000"));
        assert!(!valid_command("X10"));
    }

    /// One part of a layer: height marker, feature, polyline.
    type Part<'a> = (f64, &'a str, Vec<(f64, f64)>);

    /// A body of layers: `(z, parts)`.
    fn layered(layers: &[(f64, Vec<Part<'_>>)]) -> String {
        use std::fmt::Write as _;
        let mut g = String::from("; HEADER_BLOCK_START
; HEADER_BLOCK_END
; EXECUTABLE_BLOCK_START
M140 S60
M109 S220
M83
; MACHINE_START_GCODE_END
");
        for (z, parts) in layers {
            let _ = write!(g, "; CHANGE_LAYER
; Z_HEIGHT: {z}
G1 Z{z} F600
");
            for (h, feature, line) in parts {
                let _ = write!(g, "; LAYER_HEIGHT: {h}
; FEATURE: {feature}
G1 X{} Y{} F30000
", line[0].0, line[0].1);
                for p in &line[1..] {
                    let _ = writeln!(g, "G1 X{} Y{} E0.3 F3000", p.0, p.1);
                }
            }
        }
        g
    }

    #[test]
    fn floating_support_is_caught_on_any_plate() {
        let floating = |a: &Analysis| codes(a).contains(&"support-floating");
        let wall = |y: f64| vec![(10.0, y), (60.0, y)];
        // Support over nothing (a part elsewhere below): caught.
        let lone = layered(&[
            (0.2, vec![(0.2, "Outer wall", wall(10.0))]),
            (0.4, vec![(0.2, "Outer wall", wall(10.0))]),
            (0.6, vec![(0.2, "Outer wall", wall(10.0)), (0.2, "Support", wall(80.0))]),
        ]);
        assert!(floating(&analyze(&lone, None)));
        // Over the layer below: fine.
        let stands = layered(&[
            (0.2, vec![(0.2, "Outer wall", wall(80.0))]),
            (0.4, vec![(0.2, "Support", wall(80.0))]),
            (0.6, vec![(0.2, "Support", wall(80.0))]),
        ]);
        assert!(!floating(&analyze(&stands, None)));
        // Two objects at their own heights: a 0.28 mm object's support at
        // 0.76 stands on its layer at 0.48, with the other object's 0.04 mm
        // steps far away in between. Its own layer, not the layer before.
        let mut layers = vec![(0.2, vec![(0.2, "Outer wall", wall(80.0)), (0.2, "Outer wall", wall(10.0))])];
        for k in 1..=14 {
            let z = 0.2 + 0.04 * f64::from(k);
            let z = (z * 1000.0).round() / 1000.0;
            let mut parts = vec![(0.04, "Outer wall", wall(10.0))];
            if (z - 0.48).abs() < 1e-6 {
                parts.push((0.28, "Support", wall(80.0)));
            }
            if (z - 0.76).abs() < 1e-6 {
                parts.push((0.28, "Support", wall(80.0)));
            }
            layers.push((z, parts));
        }
        assert!(!floating(&analyze(&layered(&layers), None)));
        // The same support with nothing of its own object below: caught.
        layers.retain(|(z, _)| (z - 0.48).abs() > 1e-6);
        layers[0].1.truncate(1);
        layers[0].1[0] = (0.2, "Outer wall", wall(10.0));
        assert!(floating(&analyze(&layered(&layers), None)));
    }

    /// The organic tree's dense layers under a roof spanning a band between
    /// branches with nothing under it (Z 19.2 on the #60 `inter` plates):
    /// one island with the branches, so only its middle is over nothing.
    #[test]
    fn a_band_between_branches_is_caught() {
        let floating = |a: &Analysis| codes(a).contains(&"support-floating");
        let line = |y: f64| vec![(10.0, y), (60.0, y)];
        let z = |k: u32| (f64::from(k + 1) * 0.2 * 1000.0).round() / 1000.0;
        let body = |branches: &[f64]| {
            let mut layers: Vec<(f64, Vec<Part<'_>>)> =
                (0..10).map(|k| (z(k), branches.iter().map(|&y| (0.2, "Support", line(y))).collect())).collect();
            // The dense layer: lines 0.5 mm apart from one side to the other.
            layers.push((z(10), (0..=20).map(|i| (0.2, "Support", line(10.0 + 0.5 * f64::from(i)))).collect()));
            layers
        };
        assert!(floating(&analyze(&layered(&body(&[10.0, 20.0])), None)));
        assert!(!floating(&analyze(&layered(&body(&[10.0, 12.0, 14.0, 16.0, 18.0, 20.0])), None)));
    }

    /// Support standing on the part over the bottom Z gap the user set
    /// (`support_bottom_z_distance` 1 mm) is not over nothing; support
    /// starting farther up still is.
    #[test]
    fn a_large_bottom_gap_asked_for_is_not_floating() {
        let floating = |a: &Analysis| codes(a).contains(&"support-floating");
        let line = |y: f64| vec![(10.0, y), (60.0, y)];
        let z = |k: u32| (f64::from(k + 1) * 0.2 * 1000.0).round() / 1000.0;
        // The part's top at Z 2.0, support from `first` up.
        let body = |first: u32| -> String {
            let layers: Vec<(f64, Vec<Part<'_>>)> = (0..20)
                .map(|k| {
                    let mut parts = Vec::new();
                    if k < 10 {
                        parts.push((0.2, "Top surface", line(80.0)));
                    }
                    if k >= first {
                        parts.push((0.2, "Support", line(80.0)));
                    }
                    (z(k), parts)
                })
                .collect();
            layered(&layers)
        };
        let with_gap = |g: &str, text: String| text.replace("; HEADER_BLOCK_END", &format!("; HEADER_BLOCK_END
; CONFIG_BLOCK_START
; support_bottom_z_distance = {g}
; CONFIG_BLOCK_END"));
        // Z 3.2: a 1 mm gap over the top at 2.0 (support from 2.2 up).
        assert!(floating(&analyze(&body(15), None)));
        assert!(!floating(&analyze(&with_gap("1", body(15)), None)));
        // Z 4.0: 1.8 mm over the top, more than asked for.
        assert!(floating(&analyze(&with_gap("1", body(19)), None)));
    }

    #[test]
    fn a_missing_support_layer_is_caught() {
        let floating = |a: &Analysis| codes(a).contains(&"support-floating");
        let line = |y: f64| vec![(10.0, y), (60.0, y)];
        let z = |k: u32| (f64::from(k + 1) * 0.2 * 1000.0).round() / 1000.0;
        // A support column (far from the part) on every layer, one missing.
        let column = |missing: Option<u32>| {
            (0..12)
                .map(|k| {
                    let mut parts = vec![(0.2, "Outer wall", line(10.0))];
                    if Some(k) != missing {
                        parts.push((0.2, "Support", line(80.0)));
                    }
                    (z(k), parts)
                })
                .collect::<Vec<_>>()
        };
        assert!(!floating(&analyze(&layered(&column(None)), None)));
        assert!(floating(&analyze(&layered(&column(Some(6))), None)));
        // A sparse interface layer (short pieces up to 9 mm apart) bridged by
        // the one above: Bambu prints that.
        let mut sparse = column(None);
        sparse[6].1.truncate(1);
        for x in [10.0, 28.0, 46.0, 58.0] {
            sparse[6].1.push((0.2, "Support interface", vec![(x, 80.0), (x + 2.0, 80.0)]));
        }
        sparse[7].1[1] = (0.2, "Support interface", line(80.0));
        assert!(!floating(&analyze(&layered(&sparse), None)));
        // Support on layers of its own (0.28 mm) between the part's 0.2 mm
        // layers: in step with itself.
        let mm = |v: f64| (v * 1000.0).round() / 1000.0;
        let part_z: Vec<f64> = (1..=30u32).map(|k| mm(0.2 * f64::from(k))).collect();
        let support_z: Vec<f64> = (0..21u32).map(|k| mm(0.2 + 0.28 * f64::from(k))).collect();
        let mut all: Vec<f64> = part_z.iter().chain(&support_z).copied().collect();
        all.sort_by(f64::total_cmp);
        all.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        let own: Vec<(f64, Vec<Part<'_>>)> = all
            .iter()
            .map(|&zl| {
                let mut parts = Vec::new();
                if part_z.iter().any(|p| (p - zl).abs() < 1e-6) {
                    parts.push((0.2, "Outer wall", line(10.0)));
                }
                if support_z.iter().any(|s| (s - zl).abs() < 1e-6) {
                    parts.push((0.28, "Support", line(80.0)));
                }
                (zl, parts)
            })
            .collect();
        assert!(!floating(&analyze(&layered(&own), None)));
        // One of those support layers missing: caught.
        let gap: Vec<(f64, Vec<Part<'_>>)> = own
            .iter()
            .map(|(zl, parts)| {
                let keep: Vec<Part<'_>> = parts.iter().filter(|p| !((zl - support_z[10]).abs() < 1e-6 && p.1 == "Support")).cloned().collect();
                (*zl, keep)
            })
            .collect();
        assert!(floating(&analyze(&layered(&gap), None)));
        // Support of a 0.12 mm object standing on another object's top at
        // Z 2.0 with Bambu's 0.2 mm bottom gap (first support layer to 2.32).
        let mut on_top = vec![(0.2, vec![(0.2, "Outer wall", line(10.0))])];
        for k in 1..10u32 {
            on_top.push((0.2 + 0.2 * f64::from(k), vec![(0.2, "Top surface", line(80.0))]));
        }
        for k in 0..5u32 {
            let zs = ((2.32 + 0.12 * f64::from(k)) * 1000.0).round() / 1000.0;
            on_top.push((zs, vec![(0.12, "Support", line(80.0))]));
        }
        assert!(!floating(&analyze(&layered(&on_top), None)));
    }
}
