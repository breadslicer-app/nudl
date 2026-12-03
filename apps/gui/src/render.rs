//! The 3D view: the plates, the model and the toolpaths, drawn with wgpu
//! into a texture that Slint shows as an image. Renders on demand only.
//!
//! - The plates are one quad drawn once per plate (instances, its offset
//!   from the plate count and pitch in the uniforms): one draw for 1 or 36.
//!   Seen from under them they are drawn last, their lines alone and
//!   see-through, so what stands on them shows (Bambu's `bottom` plate).
//! - Each mesh is uploaded once, in its own frame, and drawn as instances,
//!   one per object using it (copies share a mesh); moving, turning or
//!   selecting objects rewrites only the small instance buffer.
//! - Toolpaths are cut into chunks of whole layers under the device's
//!   buffer limit (#42). Previews stay on the GPU by plate key: every one
//!   shown (one plate, or every plate at once, each at its plate's place)
//!   and the last ones shown within a budget; the rest are rebuilt when
//!   shown again.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use bytemuck::{Pod, Zeroable};
use sc_mesh_core::IndexedMesh;
use slint::wgpu_30::wgpu;
use wgpu::util::DeviceExt as _;

use crate::camera::OrbitCamera;
use crate::gizmo::entries::GizmoFrame;
use crate::gizmo::gpu::GizmoGpu;

/// One vertex: position (mm) and colour. Shading is flat, from screen-space
/// derivatives, so vertices need no normal.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct Vertex {
    pub(crate) pos: [f32; 3],
    pub(crate) color: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct Uniforms {
    view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    bed: [f32; 4],
    /// The brush's ring: centre (world mm) and radius (0: none).
    cursor: [f32; 4],
    /// Its axis (camera to centre) and kind in `.w`: 0 circle, 1 sphere.
    cursor_dir: [f32; 4],
    cursor_color: [f32; 4],
    /// Overhang highlight: `.x` the world normal Z under which a face is
    /// highlighted, `.y` 1 when on.
    slope: [f32; 4],
    /// The plates: from one to the next along X and Y, how many, the active
    /// one (`nudl_model::plates::PlateLayout`).
    plates: [f32; 4],
    /// How many plates a row holds (`.x`).
    plate_rows: [f32; 4],
    /// The variable layer height brush's band on the selected object:
    /// `.x` its Z, `.y` its width, `.z` 1 when shown.
    layer_band: [f32; 4],
}

/// One object drawn: rotation and scale then the offset onto the bed (rows
/// of `Object::world_affine`, plus a slide), its colour and flags in the
/// alpha (`geometry::FLAG_*`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct InstanceRaw {
    rows: [[f32; 4]; 3],
    color: [u8; 4],
}

/// An object to draw: its mesh (as loaded, in its own frame) and placement.
#[derive(Clone, Debug)]
pub(crate) struct Instance<'a> {
    pub(crate) mesh: &'a Arc<IndexedMesh>,
    /// Row-major 3 x 4: mesh to bed space.
    pub(crate) affine: [[f32; 4]; 3],
    pub(crate) color: [u8; 4],
}

/// The plates as the view draws them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PlateGrid {
    /// From one plate to the next, mm.
    pub(crate) pitch: [f32; 2],
    pub(crate) count: u32,
    pub(crate) active: u32,
    /// How many plates a row holds (`nudl_model::plates::PLATES_PER_ROW`).
    pub(crate) per_row: u32,
}

/// The brush's ring under the mouse, in world millimetres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CursorRing {
    pub(crate) center: [f32; 3],
    pub(crate) radius: f32,
    /// From the camera to the centre (the circle brush's axis).
    pub(crate) dir: [f32; 3],
    pub(crate) sphere: bool,
    pub(crate) color: [f32; 4],
}

pub(crate) const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
pub(crate) const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
pub(crate) const SAMPLES: u32 = 4;

const SHADER: &str = r"
struct U {
    view_proj: mat4x4<f32>, eye: vec4<f32>, bed: vec4<f32>,
    cursor: vec4<f32>, cursor_dir: vec4<f32>, cursor_color: vec4<f32>, slope: vec4<f32>,
    plates: vec4<f32>, plate_rows: vec4<f32>, layer_band: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: U;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) color: vec4<f32>,
    // The plate drawn (the bed only).
    @location(2) @interpolate(flat) plate: u32,
};

@vertex
fn vs(@location(0) pos: vec3<f32>, @location(1) color: vec4<f32>) -> VOut {
    var o: VOut;
    o.clip = u.view_proj * vec4<f32>(pos, 1.0);
    o.world = pos;
    o.color = color;
    o.plate = 0u;
    return o;
}

// The toolpaths, on their plate: sliced on plate 1, moved by their plate's
// offset (one instance per draw).
@vertex
fn vs_paths(@location(0) pos: vec3<f32>, @location(1) color: vec4<f32>, @location(2) shift: vec4<f32>) -> VOut {
    var o: VOut;
    let world = pos + vec3<f32>(shift.xy, 0.0);
    o.clip = u.view_proj * vec4<f32>(world, 1.0);
    o.world = world;
    o.color = color;
    o.plate = 0u;
    return o;
}

// An object: its mesh in its own frame, placed by its instance.
@vertex
fn vs_object(@location(0) pos: vec3<f32>, @location(1) r0: vec4<f32>, @location(2) r1: vec4<f32>,
             @location(3) r2: vec4<f32>, @location(4) color: vec4<f32>) -> VOut {
    let p = vec4<f32>(pos, 1.0);
    let world = vec3<f32>(dot(r0, p), dot(r1, p), dot(r2, p));
    var o: VOut;
    o.clip = u.view_proj * vec4<f32>(world, 1.0);
    o.world = world;
    o.color = color;
    o.plate = 0u;
    return o;
}

// Plate `i` from plate 1: rows of 4 (`nudl_model::plates`).
fn plate_offset(i: u32) -> vec2<f32> {
    let per_row = max(u32(u.plate_rows.x), 1u);
    return vec2<f32>(f32(i % per_row) * u.plates.x, f32(i / per_row) * u.plates.y);
}

// The bed quad, once per plate.
@vertex
fn vs_bed(@location(0) pos: vec3<f32>, @location(1) color: vec4<f32>, @builtin(instance_index) plate: u32) -> VOut {
    var o: VOut;
    let world = pos + vec3<f32>(plate_offset(plate), 0.0);
    o.clip = u.view_proj * vec4<f32>(world, 1.0);
    // In plate 1's frame: the grid and the edges are measured on it.
    o.world = pos;
    o.color = color;
    o.plate = plate;
    return o;
}

// Breadslicer's studio light (`mesh_render.wgsl`): a sky and ground
// ambient, the key light on either side of a face, a cooler fill, a soft
// highlight and a rim along the silhouette.
@fragment
fn fs_lit(i: VOut) -> @location(0) vec4<f32> {
    var n = normalize(cross(dpdx(i.world), dpdy(i.world)));
    let v = normalize(u.eye.xyz - i.world);
    if (dot(n, v) < 0.0) { n = -n; }
    var base = i.color.rgb;
    // Bambu's variable layer height band (`variable_layer_height.fs`): the
    // selected object turns yellow around the brush's Z.
    if (u.layer_band.z > 0.5 && (u32(round((1.0 - i.color.a) * 255.0)) & 64u) != 0u) {
        let z_blend = 0.25 * cos(min(3.14159265, abs(3.14159265 * (i.world.z - u.layer_band.x) * 1.8 / u.layer_band.y))) + 0.25;
        base = mix(base, vec3<f32>(1.0, 1.0, 0.0), z_blend);
    }
    // Bambu's overhang highlight (`mm_gouraud` with `slope.actived`): faces
    // turned down past the threshold get a 2 mm yellow chequer, 20%.
    if (u.slope.y > 0.5 && n.z < u.slope.x - 0.0001) {
        let xf = fract(i.world.x * 0.5) < 0.5;
        let yf = fract(i.world.y * 0.5) < 0.5;
        let chess = select(vec3<f32>(0.3, 0.3, 0.0), vec3<f32>(1.0, 1.0, 0.0), xf != yf);
        base = mix(base, chess, 0.2);
    }
    let l = normalize(vec3<f32>(0.5, 0.7, 1.0));
    let hemi = mix(0.20, 0.34, n.z * 0.5 + 0.5);
    let key = abs(dot(n, l));
    let fill = max(dot(n, normalize(vec3<f32>(-0.62, -0.47, 0.36))), 0.0) * 0.35;
    let h = normalize(l + v);
    let spec = pow(max(dot(n, h), 0.0), 40.0) * 0.20;
    let rim = pow(1.0 - max(dot(n, v), 0.0), 3.0) * 0.10;
    var c = base * min(hemi + 0.72 * key + fill, 1.0) + vec3<f32>(spec + rim);
    // The model's flags ride in the alpha: 255 minus 64 when selected, minus
    // 128 when off the printable area (`geometry::FLAG_*`).
    let code = u32(round((1.0 - i.color.a) * 255.0));
    if ((code & 128u) != 0u) {
        // Breadslicer's `warning` #e9c85a.
        c = mix(c, vec3<f32>(0.914, 0.784, 0.353), 0.45);
    }
    if ((code & 32u) != 0u) {
        // On another plate than the active one: out of focus.
        c = mix(c, vec3<f32>(0.067, 0.075, 0.082), 0.35);
    }
    if ((code & 64u) != 0u) {
        // The selection's amber #e2a750 along the silhouette and a warm
        // wash, as Breadslicer marks what is selected.
        let edge = pow(1.0 - max(dot(n, v), 0.0), 2.5);
        c = mix(c, vec3<f32>(0.886, 0.655, 0.314), clamp(0.07 + edge * 1.4, 0.0, 0.9));
    }
    // The brush's ring on the surface, as Breadslicer draws its own: a
    // 1.6 px line and a faint fill. The circle brush is a cylinder along the
    // view (what it paints), the sphere a ball.
    if (u.cursor.w > 0.0) {
        let d3 = i.world - u.cursor.xyz;
        var d = length(d3);
        if (u.cursor_dir.w < 0.5) {
            d = length(d3 - dot(d3, u.cursor_dir.xyz) * u.cursor_dir.xyz);
        }
        let px = max(fwidth(d), 1e-6);
        let line = 1.0 - smoothstep(0.8, 1.8, abs(d - u.cursor.w) / px);
        let inside = 0.10 * (1.0 - smoothstep(-1.0, 0.0, (d - u.cursor.w) / px));
        c = mix(c, u.cursor_color.rgb, max(line, inside) * u.cursor_color.a);
    }
    return vec4<f32>(c, 1.0);
}

// Bambu's modifiers, negative and support volumes: lit as the model, in
// their own colour (`GLVolume::MODEL_MIDIFIER_COL`...) with its alpha,
// blended over what is behind.
@fragment
fn fs_glass(i: VOut) -> @location(0) vec4<f32> {
    var n = normalize(cross(dpdx(i.world), dpdy(i.world)));
    let v = normalize(u.eye.xyz - i.world);
    if (dot(n, v) < 0.0) { n = -n; }
    let l = normalize(vec3<f32>(0.5, 0.7, 1.0));
    let hemi = mix(0.20, 0.34, n.z * 0.5 + 0.5);
    let key = abs(dot(n, l));
    let c = i.color.rgb * min(hemi + 0.72 * key, 1.0);
    return vec4<f32>(c, i.color.a);
}

// Breadslicer's plate (`plate.wgsl`), drawn as a technical plan: a floor a
// shade off the background, hairlines every 10 mm and every 50 mm, and the
// outline in `border-strong`. Colours are its theme tokens written as-is:
// the target is not sRGB-encoded.
fn hairline(dist: f32, aa: f32, pixels: f32) -> f32 {
    return clamp(0.5 * pixels + 0.5 - dist / aa, 0.0, 1.0);
}

fn to_step(x: f32, step: f32) -> f32 {
    let f = fract(x / step);
    return min(f, 1.0 - f) * step;
}

// What the plate marks at a point, each as how much it covers it: the
// 10 and 50 mm lines, the outline, the front edge and its arrow.
struct BedLines {
    minor: f32, major: f32, outline: f32, front: f32, arrow: f32,
    // Among several plates: this one is the active one / another one.
    current: bool, other: bool,
};

fn bed_lines(i: VOut) -> BedLines {
    var b: BedLines;
    let local = i.world.xy - u.bed.xy;
    let aa = max(fwidth(i.world.x), fwidth(i.world.y));
    // Far away the minor lines would fill the floor: they fade out.
    let fade = clamp(1.0 - (aa - 0.6) / 1.4, 0.0, 1.0);
    b.minor = max(hairline(to_step(local.x, 10.0), aa, 1.0), hairline(to_step(local.y, 10.0), aa, 1.0)) * fade;
    b.major = max(hairline(to_step(local.x, 50.0), aa, 1.2), hairline(to_step(local.y, 50.0), aa, 1.2));
    let edge = min(min(i.world.x - u.bed.x, u.bed.z - i.world.x), min(i.world.y - u.bed.y, u.bed.w - i.world.y));
    let several = u.plates.z > 1.5;
    let shown = f32(i.plate) == u.plates.w;
    b.current = several && shown;
    b.other = several && !shown;
    // The active plate among several: a wider outline.
    b.outline = hairline(edge, aa, select(1.5, 3.0, b.current));
    b.front = 0.0;
    b.arrow = 0.0;
    if (!b.other) {
        // The front (-Y, where one stands at the A1; Bambu's bed origin is
        // its front left corner): the edge and an arrow pointing at it from
        // the middle.
        let front = i.world.y - u.bed.y;
        b.front = 0.8 * hairline(front, aa, 2.5);
        let ax = abs(i.world.x - (u.bed.x + u.bed.z) * 0.5);
        let tri = max(max(4.0 - front, front - 16.0), (ax - (front - 4.0) * 0.75) * 0.8);
        b.arrow = 0.45 * clamp(0.5 - tri / aa, 0.0, 1.0);
    }
    return b;
}

const AMBER: vec3<f32> = vec3<f32>(0.886, 0.655, 0.314);

@fragment
fn fs_bed(i: VOut) -> @location(0) vec4<f32> {
    let b = bed_lines(i);
    var c = vec3<f32>(0.078, 0.090, 0.102);
    c = mix(c, vec3<f32>(0.122, 0.141, 0.157), b.minor);
    c = mix(c, vec3<f32>(0.192, 0.224, 0.247), b.major);
    // The active plate among several: its outline in the selection's amber,
    // as Breadslicer marks it.
    c = mix(c, select(vec3<f32>(0.235, 0.271, 0.302), AMBER, b.current), b.outline);
    c = mix(c, AMBER, b.front);
    c = mix(c, AMBER, b.arrow);
    if (b.other) {
        // The other plates, out of focus: towards the ground #111315.
        c = mix(c, vec3<f32>(0.067, 0.075, 0.082), 0.45);
    }
    return vec4<f32>(c, 1.0);
}

// `over` with `color` covering `cover` of it (straight alpha).
fn ink(under: vec4<f32>, color: vec3<f32>, cover: f32) -> vec4<f32> {
    let a = cover + under.a * (1.0 - cover);
    if (a <= 0.0) { return vec4<f32>(color, 0.0); }
    return vec4<f32>((color * cover + under.rgb * under.a * (1.0 - cover)) / a, a);
}

// The plate seen from under it, as Bambu draws it then (`bottom`: no floor,
// no logo, the grid alone in `LINE_BOTTOM_COLOR`, a light grey at 40%): the
// lines alone, faint and light, blended over what stands above, so the
// objects and toolpaths show through.
@fragment
fn fs_bed_under(i: VOut) -> @location(0) vec4<f32> {
    let b = bed_lines(i);
    let grey = vec3<f32>(0.8, 0.8, 0.8);
    var c = vec4<f32>(grey, 0.0);
    c = ink(c, grey, 0.12 * b.minor);
    c = ink(c, grey, 0.25 * b.major);
    c = ink(c, select(grey, AMBER, b.current), select(0.4, 0.75, b.current) * b.outline);
    c = ink(c, AMBER, 0.6 * b.front);
    c = ink(c, AMBER, 0.5 * b.arrow);
    if (b.other) { c.a *= 0.55; }
    return c;
}
";

/// Geometry on the GPU: a vertex and an index buffer.
struct GpuMesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
}

/// Triangles listed vertex by vertex (no index buffer): a chunk of paint.
struct GpuSoup {
    vertices: wgpu::Buffer,
    count: u32,
}

/// Part of a preview: whole layers, under the device's buffer limit.
struct PathChunk {
    mesh: GpuMesh,
    /// Its first layer.
    first: usize,
    /// The first index of each of its layers, and the end.
    starts: Vec<u32>,
}

/// A plate's toolpaths on the GPU.
struct GpuPaths {
    chunks: Vec<PathChunk>,
    layers: usize,
    bytes: u64,
}

/// A mesh on the GPU, in its own frame, while an object uses it.
struct GpuObjectMesh {
    /// The mesh it is: while this lives, no other mesh takes its address.
    _mesh: Weak<IndexedMesh>,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
}

/// Previews kept on the GPU besides those shown or pinned: the last ones
/// shown, at most this many (going back to a plate just seen uploads
/// nothing; leaving "All plates" drops the others down to these)...
#[cfg(not(target_os = "android"))]
const HIDDEN_KEPT: usize = 3;
#[cfg(target_os = "android")]
const HIDDEN_KEPT: usize = 1;
/// ...while all of them, shown or not, take at most this much, bytes (a
/// Benchy plate takes ~18 MB). The phone's GPU memory is the system's.
#[cfg(not(target_os = "android"))]
const PREVIEW_BUDGET: u64 = 384 << 20;
#[cfg(target_os = "android")]
const PREVIEW_BUDGET: u64 = 96 << 20;
/// What every plate's toolpaths shown at once may take on the GPU, bytes:
/// a plate past it is not shown with the others (`Renderer::fits_shown`).
/// It counts the buffers as uploaded (`GpuPaths::bytes`), and a preview
/// not uploaded yet by its vertices and indices, the same bytes (a single
/// layer over [`CHUNK_MAX`] is cut, so never fewer).
#[cfg(not(target_os = "android"))]
pub(crate) const SHOWN_BUDGET: u64 = 1536 << 20;
#[cfg(target_os = "android")]
pub(crate) const SHOWN_BUDGET: u64 = 512 << 20;
/// One plate offset in the shifts' buffer (a `vec4<f32>`).
const SHIFT_SIZE: u64 = 16;
/// How many previews one frame draws at most (every plate).
const SHIFTS: usize = nudl_model::plates::MAX_PLATES + 1;
/// The biggest buffer a preview chunk takes, under the device's limit (a
/// phone may have less than the desktop's 256 MB).
const CHUNK_MAX: u64 = 128 << 20;

struct Targets {
    width: u32,
    height: u32,
    msaa: wgpu::TextureView,
    depth: wgpu::TextureView,
    /// 2 output textures, used in turn so Slint can still show one while the
    /// next frame is drawn.
    outputs: [wgpu::Texture; 2],
    next: usize,
}

/// What to draw.
#[derive(Clone, Copy, Debug)]
pub(crate) struct View {
    pub(crate) show_model: bool,
    pub(crate) show_paths: bool,
    /// The support paint over the model, the ring and the overhang
    /// highlight (paint mode).
    pub(crate) show_paint: bool,
    /// Inclusive layer range for the toolpaths.
    pub(crate) layers: (usize, usize),
}

/// One plate's toolpaths among several drawn at once ([`Renderer::set_all`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ShownPaths {
    /// The preview, by plate key.
    pub(crate) key: u64,
    /// Its plate's offset from plate 1, mm.
    pub(crate) offset: [f32; 2],
    /// Its own inclusive layer range.
    pub(crate) layers: (usize, usize),
}

pub(crate) struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    lit: wgpu::RenderPipeline,
    /// `fs_lit` with `vs_paths`: the toolpaths, on their plate.
    paths_pipeline: wgpu::RenderPipeline,
    /// `fs_lit` with `vs_object`: the objects, as instances of their mesh.
    objects_pipeline: wgpu::RenderPipeline,
    /// `fs_lit` drawn just in front of the model: the paint overlay.
    paint_pipeline: wgpu::RenderPipeline,
    /// `fs_glass`, blended and without depth writes: the volumes.
    glass_pipeline: wgpu::RenderPipeline,
    bed_pipeline: wgpu::RenderPipeline,
    /// `fs_bed_under`, blended and without depth writes, drawn last: the
    /// plates seen from under them.
    bed_under_pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    bed: GpuMesh,
    bed_rect: [f32; 4],
    grid: PlateGrid,
    /// Each mesh in use, by its `Arc`'s address.
    meshes: HashMap<usize, GpuObjectMesh>,
    /// The objects: an instance each, grouped by mesh.
    instances: Option<wgpu::Buffer>,
    instance_capacity: usize,
    /// Per mesh: its address and its instances' range.
    draws: Vec<(usize, std::ops::Range<u32>)>,
    /// The objects' modifiers, negative and support volumes.
    volumes: Option<GpuMesh>,
    /// Previews by plate key, the one shown last at the end.
    previews: Vec<(u64, GpuPaths)>,
    /// The preview shown.
    paths: Option<u64>,
    /// Its plate's offset from plate 1, mm.
    paths_shift: [f32; 2],
    /// Every plate's toolpaths at once, in place of `paths` (`None`: one
    /// plate's).
    all: Option<Vec<ShownPaths>>,
    /// The plate offsets of a frame's toolpath draws, one per draw.
    shifts: wgpu::Buffer,
    /// Previews kept whatever the budget, drawn or not (every plate's while
    /// all are shown: one out of the layer range, or not drawn yet, stays).
    pinned: Vec<u64>,
    /// [`SHOWN_BUDGET`], lower in a screenshot run that tries the cap.
    shown_budget: u64,
    /// The paint overlay, by chunk (`paint::CHUNK` faces of an object);
    /// `None` where a chunk has nothing painted.
    paint: Vec<Option<GpuSoup>>,
    cursor: Option<CursorRing>,
    /// The overhang highlight's normal Z threshold, when on.
    slope: Option<f32>,
    /// The variable layer height brush's band: Z and width, mm.
    layer_band: Option<[f32; 2]>,
    /// Breadslicer's transform gizmo (`None` when its pipelines could not
    /// be made) and what it shows this frame.
    gizmo: Option<GizmoGpu>,
    gizmo_frame: Option<GizmoFrame>,
    targets: Option<Targets>,
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Renderer").finish_non_exhaustive()
    }
}

impl Renderer {
    pub(crate) fn new(device: wgpu::Device, queue: wgpu::Queue, bed: &[(f64, f64)]) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nudl view"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("nudl uniforms"),
            size: size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nudl uniforms"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("nudl uniforms"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms.as_entire_binding(),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nudl view"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Unorm8x4],
        };
        // The toolpaths' plate offset: one per draw, as an instance.
        let shift_layout = wgpu::VertexBufferLayout {
            array_stride: SHIFT_SIZE,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![2 => Float32x4],
        };
        let plain = [Some(vertex_layout.clone())];
        let shifted = [Some(vertex_layout.clone()), Some(shift_layout)];
        let make = |vs: &str, fs: &str, label: &str, overlay: bool, glass: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vs),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: if vs == "vs_paths" { &shifted } else { &plain },
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..wgpu::PrimitiveState::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(!glass),
                    depth_compare: Some(if overlay {
                        wgpu::CompareFunction::LessEqual
                    } else {
                        wgpu::CompareFunction::Less
                    }),
                    stencil: wgpu::StencilState::default(),
                    // The paint lies on the model's own faces: pulled
                    // towards the camera so it wins the depth test.
                    bias: if overlay {
                        wgpu::DepthBiasState {
                            constant: -8,
                            slope_scale: -1.0,
                            clamp: 0.0,
                        }
                    } else {
                        wgpu::DepthBiasState::default()
                    },
                }),
                multisample: wgpu::MultisampleState {
                    count: SAMPLES,
                    ..wgpu::MultisampleState::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: COLOR_FORMAT,
                        blend: glass.then_some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let lit = make("vs", "fs_lit", "nudl lit", false, false);
        let paths_pipeline = make("vs_paths", "fs_lit", "nudl toolpaths", false, false);
        let paint_pipeline = make("vs", "fs_lit", "nudl paint", true, false);
        let glass_pipeline = make("vs", "fs_glass", "nudl volumes", false, true);
        let bed_pipeline = make("vs_bed", "fs_bed", "nudl bed", false, false);
        let bed_under_pipeline = make("vs_bed", "fs_bed_under", "nudl bed from below", false, true);
        let objects_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("nudl objects"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_object"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[
                    Some(wgpu::VertexBufferLayout {
                        array_stride: 12,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3],
                    }),
                    Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<InstanceRaw>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &wgpu::vertex_attr_array![1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Unorm8x4],
                    }),
                ],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: SAMPLES,
                ..wgpu::MultisampleState::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_lit"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: COLOR_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let (lo, hi) = bed_rect(bed);
        let bed = upload(&device, &bed_vertices(lo, hi), &[0, 1, 2, 0, 2, 3], "bed");
        let shifts = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("toolpath offsets"),
            size: SHIFT_SIZE * SHIFTS as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let gizmo = GizmoGpu::new(&device, &queue)
            .inspect_err(|e| eprintln!("[nudl-gui] no gizmo: {e}"))
            .ok();
        Self {
            device,
            queue,
            lit,
            paths_pipeline,
            paths_shift: [0.0; 2],
            all: None,
            shifts,
            pinned: Vec::new(),
            shown_budget: SHOWN_BUDGET,
            objects_pipeline,
            paint_pipeline,
            glass_pipeline,
            bed_pipeline,
            bed_under_pipeline,
            uniforms,
            bind_group,
            bed,
            bed_rect: [lo.0, lo.1, hi.0, hi.1],
            grid: PlateGrid { pitch: [0.0; 2], count: 1, active: 0, per_row: 1 },
            meshes: HashMap::new(),
            instances: None,
            instance_capacity: 0,
            draws: Vec::new(),
            volumes: None,
            previews: Vec::new(),
            paths: None,
            paint: Vec::new(),
            cursor: None,
            slope: None,
            layer_band: None,
            gizmo,
            gizmo_frame: None,
            targets: None,
        }
    }

    /// Reshapes the bed to the printable area `bed` (the machine's
    /// `printable_area` polygon), drawn as its bounding rectangle.
    pub(crate) fn set_bed(&mut self, bed: &[(f64, f64)]) {
        let (lo, hi) = bed_rect(bed);
        self.bed = upload(&self.device, &bed_vertices(lo, hi), &[0, 1, 2, 0, 2, 3], "bed");
        self.bed_rect = [lo.0, lo.1, hi.0, hi.1];
    }

    /// The plates to draw.
    pub(crate) fn set_plates(&mut self, grid: PlateGrid) {
        self.grid = grid;
    }

    pub(crate) fn clear_model(&mut self) {
        self.draws.clear();
        self.meshes.clear();
        self.volumes = None;
    }

    /// The volumes, drawn see-through after the model (no triangles: none).
    pub(crate) fn set_volumes(&mut self, vertices: &[Vertex], indices: &[u32]) {
        self.volumes = (!indices.is_empty()).then(|| upload(&self.device, vertices, indices, "volumes"));
    }

    /// The objects to draw. A mesh already on the GPU stays there (only new
    /// meshes are uploaded, meshes no object uses any more are dropped);
    /// the placements go in one small buffer. Returns how many meshes were
    /// uploaded.
    pub(crate) fn set_objects(&mut self, objects: &[Instance<'_>]) -> usize {
        // Grouped by mesh, in first-seen order.
        let mut order: Vec<usize> = Vec::new();
        let mut by_mesh: HashMap<usize, Vec<InstanceRaw>> = HashMap::new();
        let mut uploaded = 0;
        for o in objects {
            let id = Arc::as_ptr(o.mesh) as usize;
            if !self.meshes.contains_key(&id) {
                self.meshes.insert(id, upload_object_mesh(&self.device, o.mesh));
                uploaded += 1;
            }
            by_mesh
                .entry(id)
                .or_insert_with(|| {
                    order.push(id);
                    Vec::new()
                })
                .push(InstanceRaw { rows: o.affine, color: o.color });
        }
        self.meshes.retain(|id, _| by_mesh.contains_key(id));
        let mut raw: Vec<InstanceRaw> = Vec::with_capacity(objects.len());
        self.draws.clear();
        for id in order {
            let list = &by_mesh[&id];
            let start = u32::try_from(raw.len()).unwrap_or(u32::MAX);
            raw.extend_from_slice(list);
            self.draws.push((id, start..u32::try_from(raw.len()).unwrap_or(u32::MAX)));
        }
        if raw.is_empty() {
            return uploaded;
        }
        if self.instances.is_none() || self.instance_capacity < raw.len() {
            let capacity = raw.len().next_power_of_two().max(64);
            self.instances = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("instances"),
                size: (capacity * size_of::<InstanceRaw>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.instance_capacity = capacity;
        }
        if let Some(buf) = &self.instances {
            self.queue.write_buffer(buf, 0, bytemuck::cast_slice(&raw));
        }
        uploaded
    }

    /// A plate's toolpaths (`key`: the plate's content key), cut in chunks
    /// of whole layers, shown at once and kept with the last previews.
    pub(crate) fn set_paths(&mut self, key: u64, vertices: &[Vertex], indices: &[u32], layer_starts: &[u32]) {
        let kept = self.add_paths(key, vertices, indices, layer_starts);
        self.paths = kept.then_some(key);
        self.evict();
    }

    /// Uploads a plate's toolpaths and keeps them, without showing them
    /// (every plate's at once: [`Self::set_all`]). `false` when there is
    /// nothing to draw.
    pub(crate) fn add_paths(&mut self, key: u64, vertices: &[Vertex], indices: &[u32], layer_starts: &[u32]) -> bool {
        self.previews.retain(|(k, _)| *k != key);
        if indices.is_empty() || layer_starts.len() < 2 {
            return false;
        }
        let limit = CHUNK_MAX.min(self.device.limits().max_buffer_size);
        let paths = upload_paths(&self.device, vertices, indices, layer_starts, limit);
        self.previews.push((key, paths));
        self.evict();
        true
    }

    /// Whether the preview of `key` is drawn now, or pinned.
    fn shown(&self, key: u64) -> bool {
        self.paths == Some(key) || self.pinned.contains(&key) || self.all.as_ref().is_some_and(|a| a.iter().any(|s| s.key == key))
    }

    /// The previews kept whatever the budget (every plate's while all are
    /// shown; empty: none).
    pub(crate) fn set_pinned(&mut self, keys: Vec<u64>) {
        if keys != self.pinned {
            self.pinned = keys;
            self.evict();
        }
    }

    /// Drops the oldest previews not shown while more are kept than
    /// [`HIDDEN_KEPT`] or they all take more than [`PREVIEW_BUDGET`]; those
    /// shown or pinned always stay.
    fn evict(&mut self) {
        loop {
            let hidden = self.previews.iter().filter(|(k, _)| !self.shown(*k)).count();
            let bytes: u64 = self.previews.iter().map(|p| p.1.bytes).sum();
            if hidden == 0 || (hidden <= HIDDEN_KEPT && bytes <= PREVIEW_BUDGET) {
                return;
            }
            // The oldest go first.
            let Some(at) = self.previews.iter().position(|(k, _)| !self.shown(*k)) else { return };
            self.previews.remove(at);
        }
    }

    /// Shows the kept preview of `key`; `false` when it is not kept (build
    /// it again with [`Self::set_paths`]).
    pub(crate) fn show_paths(&mut self, key: u64) -> bool {
        if !self.touch(key) {
            return false;
        }
        self.paths = Some(key);
        self.evict();
        true
    }

    /// Marks a kept preview as the latest shown; `false` when it is not
    /// kept.
    fn touch(&mut self, key: u64) -> bool {
        let Some(at) = self.previews.iter().position(|(k, _)| *k == key) else {
            return false;
        };
        let p = self.previews.remove(at);
        self.previews.push(p);
        true
    }

    /// Whether the preview of `key` is on the GPU.
    pub(crate) fn has_paths(&self, key: u64) -> bool {
        self.previews.iter().any(|(k, _)| *k == key)
    }

    /// Draws every plate's toolpaths given, each at its plate's place with
    /// its own layers, in place of the one plate's (`None`: back to it).
    /// Those not kept are left out. Cheap when nothing changed (every frame
    /// sets it).
    pub(crate) fn set_all(&mut self, all: Option<Vec<ShownPaths>>) {
        let all = all.map(|mut a| {
            a.retain(|s| self.has_paths(s.key));
            a.truncate(SHIFTS);
            a
        });
        let keys = |a: &Option<Vec<ShownPaths>>| a.as_ref().map(|a| a.iter().map(|s| s.key).collect::<Vec<u64>>());
        let changed = keys(&all) != keys(&self.all);
        if changed && let Some(a) = &all {
            for s in a {
                self.touch(s.key);
            }
        }
        self.all = all;
        if changed {
            self.evict();
        }
    }

    /// Whether a preview of `bytes` more may be shown with the previews of
    /// `keys` (those kept count) under [`SHOWN_BUDGET`].
    pub(crate) fn fits_shown(&self, keys: &[u64], bytes: u64) -> bool {
        self.shown_bytes(keys) + bytes <= self.shown_budget
    }

    /// What the kept previews of `keys` take on the GPU, bytes.
    pub(crate) fn shown_bytes(&self, keys: &[u64]) -> u64 {
        self.previews.iter().filter(|(k, _)| keys.contains(k)).map(|p| p.1.bytes).sum()
    }

    /// What all plates' previews shown at once may take (lowered by a
    /// screenshot run to try the cap with a few plates).
    pub(crate) fn shown_budget(&self) -> u64 {
        self.shown_budget
    }

    pub(crate) fn set_shown_budget(&mut self, bytes: u64) {
        self.shown_budget = bytes;
    }

    /// The bytes of the kept preview of `key`.
    pub(crate) fn paths_bytes(&self, key: u64) -> Option<u64> {
        self.previews.iter().find(|(k, _)| *k == key).map(|p| p.1.bytes)
    }

    /// Drops the preview of `key` (another plate needs the room).
    pub(crate) fn drop_paths(&mut self, key: u64) {
        self.previews.retain(|(k, _)| *k != key);
        self.pinned.retain(|k| *k != key);
        if self.paths == Some(key) {
            self.paths = None;
        }
    }

    /// Where the toolpaths shown lie: their plate's offset from plate 1.
    pub(crate) fn set_paths_offset(&mut self, offset: [f64; 2]) {
        self.paths_shift = [offset[0] as f32, offset[1] as f32];
    }

    /// Shows no toolpaths (the previews stay kept).
    pub(crate) fn clear_paths(&mut self) {
        self.paths = None;
    }

    /// Drops every kept preview (a sliced file opened, the plate emptied).
    pub(crate) fn forget_paths(&mut self) {
        self.paths = None;
        self.all = None;
        self.pinned.clear();
        self.previews.clear();
    }

    /// The previews on the GPU: how many and their bytes.
    pub(crate) fn preview_memory(&self) -> (usize, u64) {
        (self.previews.len(), self.previews.iter().map(|p| p.1.bytes).sum())
    }

    /// Waits for the GPU to finish what was submitted (frame timing).
    pub(crate) fn wait_idle(&self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }

    /// Uploads a merged mesh and drops it: what every change cost before
    /// the objects were instances (`--screenshot`'s measurement).
    /// `false` when it is over the device's buffer limit (the old view
    /// failed there).
    pub(crate) fn bench_upload(&self, vertices: &[Vertex], indices: &[u32]) -> bool {
        let max = self.device.limits().max_buffer_size;
        if size_of_val(vertices) as u64 > max || size_of_val(indices) as u64 > max {
            return false;
        }
        let m = upload(&self.device, vertices, indices, "bench");
        self.queue.submit([]);
        self.wait_idle();
        drop(m);
        true
    }

    /// Replaces paint chunk `id` (an empty list clears it).
    pub(crate) fn set_paint_chunk(&mut self, id: usize, vertices: &[Vertex]) {
        if self.paint.len() <= id {
            self.paint.resize_with(id + 1, || None);
        }
        self.paint[id] = (!vertices.is_empty()).then(|| GpuSoup {
            vertices: self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("paint"),
                contents: bytemuck::cast_slice(vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            count: u32::try_from(vertices.len()).unwrap_or(u32::MAX),
        });
    }

    /// Drops the paint overlay, the ring and the highlight.
    pub(crate) fn clear_paint(&mut self) {
        self.paint.clear();
        self.cursor = None;
        self.slope = None;
    }

    /// The gizmo to draw over the plate (`None`: none).
    pub(crate) fn set_gizmo(&mut self, frame: Option<GizmoFrame>) {
        self.gizmo_frame = frame;
    }

    pub(crate) fn set_cursor(&mut self, cursor: Option<CursorRing>) {
        self.cursor = cursor;
    }

    /// Highlights faces whose world normal Z is under `normal_z` (`None`:
    /// off).
    pub(crate) fn set_slope(&mut self, normal_z: Option<f32>) {
        self.slope = normal_z;
    }

    /// Shows the variable layer height brush's band at `(z, width)` mm on
    /// the selected object (`None`: hidden).
    pub(crate) fn set_layer_band(&mut self, band: Option<[f32; 2]>) {
        self.layer_band = band;
    }

    fn targets(&mut self, width: u32, height: u32) -> &mut Targets {
        let stale = self
            .targets
            .as_ref()
            .is_none_or(|t| t.width != width || t.height != height);
        if stale {
            let size = wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            };
            let tex = |label, format, samples, usage| {
                self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size,
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
            };
            let out_usage = wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC;
            self.targets = Some(Targets {
                width,
                height,
                msaa: tex("msaa", COLOR_FORMAT, SAMPLES, wgpu::TextureUsages::RENDER_ATTACHMENT)
                    .create_view(&wgpu::TextureViewDescriptor::default()),
                depth: tex("depth", DEPTH_FORMAT, SAMPLES, wgpu::TextureUsages::RENDER_ATTACHMENT)
                    .create_view(&wgpu::TextureViewDescriptor::default()),
                outputs: [
                    tex("view a", COLOR_FORMAT, 1, out_usage),
                    tex("view b", COLOR_FORMAT, 1, out_usage),
                ],
                next: 0,
            });
        }
        // Just ensured above.
        self.targets.get_or_insert_with(|| unreachable!())
    }

    /// Draws one frame of `width` x `height` physical pixels and returns the
    /// texture holding it.
    pub(crate) fn render(&mut self, width: u32, height: u32, camera: &OrbitCamera, view: View) -> wgpu::Texture {
        let (width, height) = (width.max(1), height.max(1));
        let view_proj = camera.view_proj(width as f32 / height as f32);
        let gizmo = self.gizmo_frame.filter(|_| view.show_model && self.gizmo.is_some());
        let u = Uniforms {
            view_proj: view_proj.to_cols_array_2d(),
            eye: camera.eye().extend(1.0).to_array(),
            bed: self.bed_rect,
            cursor: self
                .cursor
                .filter(|_| view.show_paint)
                .map_or([0.0; 4], |c| [c.center[0], c.center[1], c.center[2], c.radius]),
            cursor_dir: self
                .cursor
                .map_or([0.0; 4], |c| [c.dir[0], c.dir[1], c.dir[2], if c.sphere { 1.0 } else { 0.0 }]),
            cursor_color: self.cursor.map_or([0.0; 4], |c| c.color),
            slope: match self.slope {
                Some(z) if view.show_paint => [z, 1.0, 0.0, 0.0],
                _ => [0.0; 4],
            },
            plates: [self.grid.pitch[0], self.grid.pitch[1], self.grid.count as f32, self.grid.active as f32],
            plate_rows: [self.grid.per_row as f32, 0.0, 0.0, 0.0],
            layer_band: self.layer_band.filter(|_| view.show_model).map_or([0.0; 4], |[z, w]| [z, w.max(1e-3), 1.0, 0.0]),
        };
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
        // The toolpaths drawn: every plate's given, or the one plate's.
        let drawn: Vec<ShownPaths> = if !view.show_paths {
            Vec::new()
        } else if let Some(all) = &self.all {
            all.clone()
        } else {
            self.paths
                .map(|key| ShownPaths { key, offset: self.paths_shift, layers: view.layers })
                .into_iter()
                .collect()
        };
        if !drawn.is_empty() {
            let shifts: Vec<[f32; 4]> = drawn.iter().map(|s| [s.offset[0], s.offset[1], 0.0, 0.0]).collect();
            self.queue.write_buffer(&self.shifts, 0, bytemuck::cast_slice(&shifts));
        }

        let t = self.targets(width, height);
        let out = t.outputs[t.next].clone();
        t.next = 1 - t.next;
        let msaa = t.msaa.clone();
        let depth = t.depth.clone();
        let resolve = out.create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("nudl frame") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nudl view"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &msaa,
                    depth_slice: None,
                    // With a gizmo its pass resolves, after it.
                    resolve_target: if gizmo.is_some() { None } else { Some(&resolve) },
                    ops: wgpu::Operations {
                        // Breadslicer's `ground` #111315: the view and the
                        // panels around it are one surface.
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.067,
                            g: 0.075,
                            b: 0.082,
                            a: 1.0,
                        }),
                        store: if gizmo.is_some() { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard },
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.bind_group, &[]);
            // From above the plates are a solid floor drawn first, which the
            // objects stand on; from under them they would hide all that is
            // above, so they are drawn last, their lines alone, see-through
            // (Bambu's `bottom` plate).
            let under = seen_from_below(camera.eye());
            let plates = self.grid.count.max(1);
            if !under {
                pass.set_pipeline(&self.bed_pipeline);
                draw_bed(&mut pass, &self.bed, plates);
            }
            if view.show_model
                && let Some(inst) = &self.instances
                && !self.draws.is_empty()
            {
                pass.set_pipeline(&self.objects_pipeline);
                pass.set_vertex_buffer(1, inst.slice(..));
                for (id, range) in &self.draws {
                    let Some(m) = self.meshes.get(id) else { continue };
                    pass.set_vertex_buffer(0, m.vertices.slice(..));
                    pass.set_index_buffer(m.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..m.index_count, 0, range.clone());
                }
            }
            pass.set_pipeline(&self.lit);
            if view.show_model && view.show_paint {
                pass.set_pipeline(&self.paint_pipeline);
                for soup in self.paint.iter().flatten() {
                    pass.set_vertex_buffer(0, soup.vertices.slice(..));
                    pass.draw(0..soup.count, 0..1);
                }
                pass.set_pipeline(&self.lit);
            }
            if view.show_model
                && let Some(m) = &self.volumes
            {
                pass.set_pipeline(&self.glass_pipeline);
                draw(&mut pass, m, 0..m.index_count);
                pass.set_pipeline(&self.lit);
            }
            if !drawn.is_empty() {
                pass.set_pipeline(&self.paths_pipeline);
            }
            for (i, s) in drawn.iter().enumerate() {
                let Some((_, p)) = self.previews.iter().find(|(k, _)| *k == s.key) else { continue };
                if p.layers == 0 {
                    continue;
                }
                let lo = s.layers.0.min(p.layers - 1);
                let hi = s.layers.1.clamp(lo, p.layers - 1);
                let at = i as u64 * SHIFT_SIZE;
                pass.set_vertex_buffer(1, self.shifts.slice(at..at + SHIFT_SIZE));
                for c in &p.chunks {
                    let n = c.starts.len() - 1;
                    let (a, b) = (lo.max(c.first), hi.min(c.first + n - 1));
                    if a > b || b < c.first {
                        continue;
                    }
                    draw(&mut pass, &c.mesh, c.starts[a - c.first]..c.starts[b - c.first + 1]);
                }
            }
            if under {
                pass.set_pipeline(&self.bed_under_pipeline);
                draw_bed(&mut pass, &self.bed, plates);
            }
        }
        if let (Some(frame), Some(g)) = (gizmo, &self.gizmo) {
            g.record(&mut encoder, &self.queue, &msaa, &depth, &resolve, &frame, view_proj, camera.eye());
        }
        self.queue.submit([encoder.finish()]);
        out
    }
}

/// The bounding rectangle of the printable area (the A1's 256 x 256 when
/// there is none).
fn bed_rect(bed: &[(f64, f64)]) -> ((f32, f32), (f32, f32)) {
    if bed.len() < 3 {
        return ((0.0, 0.0), (256.0, 256.0));
    }
    let mut lo = (f32::MAX, f32::MAX);
    let mut hi = (f32::MIN, f32::MIN);
    for &(x, y) in bed {
        lo = (lo.0.min(x as f32), lo.1.min(y as f32));
        hi = (hi.0.max(x as f32), hi.1.max(y as f32));
    }
    (lo, hi)
}

/// The plates' floor height: a hair under Z = 0, so a model's bottom face
/// never fights it.
const BED_Z: f32 = -0.06;

/// Whether an eye at `eye` sees the plates from under them. Bambu asks
/// whether the camera looks up (`!Camera::is_looking_downward`); the eye's
/// side of the floor is what decides which face of it shows.
pub(crate) fn seen_from_below(eye: glam::Vec3) -> bool {
    eye.z < BED_Z
}

fn bed_vertices(lo: (f32, f32), hi: (f32, f32)) -> [Vertex; 4] {
    let z = BED_Z;
    let c = [0, 0, 0, 255];
    [
        Vertex { pos: [lo.0, lo.1, z], color: c },
        Vertex { pos: [hi.0, lo.1, z], color: c },
        Vertex { pos: [hi.0, hi.1, z], color: c },
        Vertex { pos: [lo.0, hi.1, z], color: c },
    ]
}

/// A mesh as loaded, positions only.
fn upload_object_mesh(device: &wgpu::Device, mesh: &Arc<IndexedMesh>) -> GpuObjectMesh {
    let positions: Vec<[f32; 3]> = mesh.vertices().iter().map(|v| [v[0], v[1], v[2]]).collect();
    let indices: Vec<u32> = mesh
        .faces()
        .iter()
        .flat_map(|t| t.vertices.map(|v| u32::try_from(usize::from(v)).unwrap_or(0)))
        .collect();
    GpuObjectMesh {
        _mesh: Arc::downgrade(mesh),
        vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("object mesh"),
            contents: bytemuck::cast_slice(&positions),
            usage: wgpu::BufferUsages::VERTEX,
        }),
        indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("object mesh"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        }),
        index_count: u32::try_from(indices.len()).unwrap_or(u32::MAX),
    }
}

/// The toolpaths in chunks of whole layers, each buffer at most `limit`
/// bytes (a layer bigger than that alone gets a chunk of its own, cut down
/// to the limit).
fn upload_paths(device: &wgpu::Device, vertices: &[Vertex], indices: &[u32], starts: &[u32], limit: u64) -> GpuPaths {
    let vsize = size_of::<Vertex>() as u64;
    let layers = starts.len() - 1;
    let mut chunks = Vec::new();
    let mut bytes = 0;
    let mut first = 0;
    while first < layers {
        // Each layer's vertices are its own and follow the last layer's:
        // the range of a run of layers is its smallest and largest index.
        let (mut lo, mut hi) = (u32::MAX, 0u32);
        let mut last = first;
        while last < layers {
            let (a, b) = (starts[last] as usize, starts[last + 1] as usize);
            let (mut llo, mut lhi) = (lo, hi);
            for &i in &indices[a..b] {
                llo = llo.min(i);
                lhi = lhi.max(i);
            }
            let vbytes = if llo == u32::MAX { 0 } else { u64::from(lhi - llo + 1) * vsize };
            let ibytes = u64::from(starts[last + 1] - starts[first]) * 4;
            if last > first && (vbytes > limit || ibytes > limit) {
                break;
            }
            (lo, hi) = (llo, lhi);
            last += 1;
        }
        let (a, b) = (starts[first] as usize, starts[last] as usize);
        let (lo, hi) = if lo == u32::MAX { (0, 0) } else { (lo, hi) };
        let mut verts = &vertices[lo as usize..=(hi as usize).min(vertices.len().saturating_sub(1))];
        let mut idx: Vec<u32> = indices[a..b].iter().map(|&i| i - lo).collect();
        // One layer over the limit alone: drawn as far as it goes.
        if verts.len() as u64 * vsize > limit {
            let max_v = (limit / vsize) as u32;
            verts = &verts[..max_v as usize];
            idx = idx.chunks(3).filter(|t| t.iter().all(|&i| i < max_v)).flatten().copied().collect();
        }
        if idx.len() as u64 * 4 > limit {
            idx.truncate((limit / 12 * 3) as usize);
        }
        let base = starts[first];
        let mut local: Vec<u32> = starts[first..=last].iter().map(|s| s - base).collect();
        if let Some(end) = local.last_mut() {
            *end = (*end).min(u32::try_from(idx.len()).unwrap_or(u32::MAX));
        }
        for s in &mut local {
            *s = (*s).min(u32::try_from(idx.len()).unwrap_or(u32::MAX));
        }
        bytes += verts.len() as u64 * vsize + idx.len() as u64 * 4;
        chunks.push(PathChunk {
            mesh: upload(device, verts, &idx, "toolpaths"),
            first,
            starts: local,
        });
        first = last;
    }
    GpuPaths { chunks, layers, bytes }
}

fn upload(device: &wgpu::Device, vertices: &[Vertex], indices: &[u32], label: &str) -> GpuMesh {
    GpuMesh {
        vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytemuck::cast_slice(vertices),
            usage: wgpu::BufferUsages::VERTEX,
        }),
        indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX,
        }),
        index_count: u32::try_from(indices.len()).unwrap_or(u32::MAX),
    }
}

/// The bed quad once per plate.
fn draw_bed(pass: &mut wgpu::RenderPass<'_>, bed: &GpuMesh, plates: u32) {
    pass.set_vertex_buffer(0, bed.vertices.slice(..));
    pass.set_index_buffer(bed.indices.slice(..), wgpu::IndexFormat::Uint32);
    pass.draw_indexed(0..bed.index_count, 0, 0..plates);
}

fn draw(pass: &mut wgpu::RenderPass<'_>, m: &GpuMesh, range: std::ops::Range<u32>) {
    if range.is_empty() {
        return;
    }
    pass.set_vertex_buffer(0, m.vertices.slice(..));
    pass.set_index_buffer(m.indices.slice(..), wgpu::IndexFormat::Uint32);
    pass.draw_indexed(range, 0, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    #[test]
    fn below_is_the_eye_under_the_floor() {
        assert!(!seen_from_below(Vec3::new(0.0, 0.0, 100.0)));
        assert!(!seen_from_below(Vec3::new(0.0, 0.0, 0.0)));
        assert!(seen_from_below(Vec3::new(0.0, 0.0, -1.0)));
        // Looking up from above the floor still sees its top.
        let mut cam = OrbitCamera { target: Vec3::new(128.0, 128.0, 60.0), yaw: -1.95, pitch: -0.05, distance: 200.0 };
        assert!(!seen_from_below(cam.eye()));
        cam.pitch = -0.6;
        assert!(seen_from_below(cam.eye()));
    }

    /// A device of the backend the app uses, or `None` (no GPU: the test
    /// says so and passes).
    fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
        #[cfg(windows)]
        let backends = wgpu::Backends::DX12;
        #[cfg(not(windows))]
        let backends = wgpu::Backends::all();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
    }

    const SIZE: u32 = 256;

    /// The frame's pixels, RGBA rows.
    fn frame(r: &mut Renderer, camera: &OrbitCamera, view: View) -> Vec<u8> {
        let tex = r.render(SIZE, SIZE, camera, view);
        let buf = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: u64::from(SIZE * SIZE * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = r.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(SIZE * 4),
                    rows_per_image: Some(SIZE),
                },
            },
            wgpu::Extent3d { width: SIZE, height: SIZE, depth_or_array_layers: 1 },
        );
        r.queue.submit([enc.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |_| ());
        r.wait_idle();
        buf.slice(..).get_mapped_range().expect("mapped").to_vec()
    }

    fn pixel(px: &[u8], camera: &OrbitCamera, at: Vec3) -> [u8; 4] {
        let p = camera.view_proj(1.0).project_point3(at);
        let x = (((p.x * 0.5 + 0.5) * SIZE as f32) as u32).min(SIZE - 1);
        let y = (((0.5 - p.y * 0.5) * SIZE as f32) as u32).min(SIZE - 1);
        let i = ((y * SIZE + x) * 4) as usize;
        [px[i], px[i + 1], px[i + 2], px[i + 3]]
    }

    fn red(c: [u8; 4]) -> bool {
        c[0] > 60 && u16::from(c[0]) > 2 * u16::from(c[1]) && u16::from(c[0]) > 2 * u16::from(c[2])
    }

    const MODEL: View = View { show_model: true, show_paths: false, show_paint: false, layers: (0, 0) };
    const PATHS: View = View { show_model: false, show_paths: true, show_paint: false, layers: (0, 0) };

    /// From under the bed the objects and the toolpaths show (the solid
    /// floor hid them); from above the floor is still there.
    #[test]
    fn objects_and_toolpaths_show_from_below() {
        let Some((device, queue)) = gpu() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut r = Renderer::new(device, queue, &[]);
        let cube = Arc::new(crate::geometry::cuboid([80.0, 80.0, 0.0], [176.0, 176.0, 40.0]));
        let identity = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
        r.set_objects(&[Instance { mesh: &cube, affine: identity, color: [230, 40, 40, 255] }]);
        // One layer: a red sheet 0.2 mm up.
        let c = [230, 40, 40, 255];
        let sheet = [[60.0, 60.0], [196.0, 60.0], [196.0, 196.0], [60.0, 196.0]]
            .map(|[x, y]| Vertex { pos: [x, y, 0.2], color: c });
        r.set_paths(1, &sheet, &[0, 1, 2, 0, 2, 3], &[0, 6]);

        let target = Vec3::new(128.0, 128.0, 5.0);
        let above = OrbitCamera { target, yaw: -1.95, pitch: 0.6, distance: 400.0 };
        let below = OrbitCamera { pitch: -0.6, ..above.clone() };
        assert!(seen_from_below(below.eye()));

        for (name, view) in [("model", MODEL), ("toolpaths", PATHS)] {
            for cam in [&above, &below] {
                let px = frame(&mut r, cam, view);
                let c = pixel(&px, cam, target);
                assert!(red(c), "{name} from {}: {c:?} at the centre", if cam.pitch < 0.0 { "below" } else { "above" });
            }
        }
        // From above, the floor in front of the cube is the plate's floor
        // (#141a1e-ish), not the ground.
        let px = frame(&mut r, &above, MODEL);
        let floor = pixel(&px, &above, Vec3::new(124.0, 54.0, 0.0));
        assert!(floor[..3].iter().zip([20u8, 23, 26]).all(|(a, b)| a.abs_diff(b) <= 3), "floor {floor:?}");

        // From below with nothing on the plate, whatever isn't the ground
        // (#111315) is the bed's grid and outline: the bed is still drawn.
        r.set_objects(&[]);
        let px = frame(&mut r, &below, MODEL);
        let bed = px
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|c| c[..3].iter().zip([17u8, 19, 21]).any(|(a, b)| a.abs_diff(b) > 3))
            .count();
        assert!(bed > 500, "the bed from below drew {bed} pixels");
    }

    /// Two layers, a red sheet under a green one, over `lo`..`hi` on plate 1.
    fn two_layers(lo: f32, hi: f32) -> (Vec<Vertex>, Vec<u32>, Vec<u32>) {
        let sheet = |z: f32, c: [u8; 4]| [[lo, lo], [hi, lo], [hi, hi], [lo, hi]].map(|[x, y]| Vertex { pos: [x, y, z], color: c });
        let mut v = sheet(0.2, [230, 40, 40, 255]).to_vec();
        v.extend(sheet(0.4, [40, 230, 40, 255]));
        (v, vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7], vec![0, 6, 12])
    }

    fn green(c: [u8; 4]) -> bool {
        c[1] > 60 && u16::from(c[1]) > 2 * u16::from(c[0]) && u16::from(c[1]) > 2 * u16::from(c[2])
    }

    /// Every plate's toolpaths at once: each at its plate's place with its
    /// own layers, from above and from below; back to one plate, the
    /// others stay on the GPU (nothing is uploaded again).
    #[test]
    fn every_plate_draws_at_its_place_with_its_layers() {
        let Some((device, queue)) = gpu() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut r = Renderer::new(device, queue, &[]);
        r.set_plates(PlateGrid { pitch: [296.0, 296.0], count: 2, active: 0, per_row: 4 });
        let (v, i, s) = two_layers(60.0, 196.0);
        assert!(r.add_paths(1, &v, &i, &s));
        assert!(r.add_paths(2, &v, &i, &s));
        // Plate 1 up to its second layer (green on top), plate 2 its first
        // only (red).
        r.set_all(Some(vec![
            ShownPaths { key: 1, offset: [0.0, 0.0], layers: (0, 1) },
            ShownPaths { key: 2, offset: [296.0, 0.0], layers: (0, 0) },
        ]));
        let (a, b) = (Vec3::new(128.0, 128.0, 0.3), Vec3::new(424.0, 128.0, 0.3));
        let above = OrbitCamera { target: Vec3::new(276.0, 128.0, 0.0), yaw: -1.57, pitch: 1.2, distance: 900.0 };
        let px = frame(&mut r, &above, PATHS);
        assert!(green(pixel(&px, &above, a)), "plate 1: {:?}", pixel(&px, &above, a));
        assert!(red(pixel(&px, &above, b)), "plate 2: {:?}", pixel(&px, &above, b));
        // From below the first layer faces the eye on both.
        let below = OrbitCamera { pitch: -1.2, ..above.clone() };
        let px = frame(&mut r, &below, PATHS);
        assert!(red(pixel(&px, &below, a)) && red(pixel(&px, &below, b)), "from below");
        // One plate again: plate 2's preview is kept, not drawn.
        r.set_all(None);
        assert!(r.show_paths(1));
        let px = frame(&mut r, &above, View { layers: (0, 1), ..PATHS });
        assert!(green(pixel(&px, &above, a)));
        assert!(!red(pixel(&px, &above, b)) && !green(pixel(&px, &above, b)), "plate 2 drawn in one plate's view");
        assert!(r.has_paths(2), "plate 2's preview went");
        assert!(r.fits_shown(&[1, 2], 0));
        assert!(!r.fits_shown(&[1, 2], SHOWN_BUDGET));
        // The cap counts what was uploaded.
        let one = (size_of_val(v.as_slice()) + size_of_val(i.as_slice())) as u64;
        assert_eq!(r.shown_bytes(&[1, 2]), 2 * one);
        assert_eq!(r.paths_bytes(2), Some(one));
        // Every plate's pinned while all are shown: none goes, past the
        // count kept, also before it is drawn; unpinned, the oldest go.
        r.clear_paths();
        let keys: Vec<u64> = (100..100 + HIDDEN_KEPT as u64 + 4).collect();
        r.set_pinned(keys.clone());
        for k in &keys {
            assert!(r.add_paths(*k, &v, &i, &s));
        }
        assert!(keys.iter().all(|k| r.has_paths(*k)), "a pinned preview went");
        r.set_pinned(Vec::new());
        assert_eq!(r.preview_memory().0, HIDDEN_KEPT);
        assert!(!r.has_paths(keys[0]) && r.has_paths(keys[keys.len() - 1]));
    }
}
