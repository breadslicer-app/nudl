//! The 3D view: the bed, the model and the toolpaths, drawn with wgpu into a
//! texture that Slint shows as an image. Renders on demand only.

use bytemuck::{Pod, Zeroable};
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
};
@group(0) @binding(0) var<uniform> u: U;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs(@location(0) pos: vec3<f32>, @location(1) color: vec4<f32>) -> VOut {
    var o: VOut;
    o.clip = u.view_proj * vec4<f32>(pos, 1.0);
    o.world = pos;
    o.color = color;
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

@fragment
fn fs_bed(i: VOut) -> @location(0) vec4<f32> {
    let local = i.world.xy - u.bed.xy;
    let aa = max(fwidth(i.world.x), fwidth(i.world.y));
    let minor = max(hairline(to_step(local.x, 10.0), aa, 1.0), hairline(to_step(local.y, 10.0), aa, 1.0));
    let major = max(hairline(to_step(local.x, 50.0), aa, 1.2), hairline(to_step(local.y, 50.0), aa, 1.2));
    // Far away the minor lines would fill the floor: they fade out.
    let fade = clamp(1.0 - (aa - 0.6) / 1.4, 0.0, 1.0);
    let edge = min(min(i.world.x - u.bed.x, u.bed.z - i.world.x), min(i.world.y - u.bed.y, u.bed.w - i.world.y));
    var c = vec3<f32>(0.078, 0.090, 0.102);
    c = mix(c, vec3<f32>(0.122, 0.141, 0.157), minor * fade);
    c = mix(c, vec3<f32>(0.192, 0.224, 0.247), major);
    c = mix(c, vec3<f32>(0.235, 0.271, 0.302), hairline(edge, aa, 1.5));
    // The front (-Y, where one stands at the A1; Bambu's bed origin is its
    // front left corner): the edge in the selection's amber #e2a750 and an
    // arrow pointing at it from the middle.
    let amber = vec3<f32>(0.886, 0.655, 0.314);
    let front = i.world.y - u.bed.y;
    c = mix(c, amber, 0.8 * hairline(front, aa, 2.5));
    let ax = abs(i.world.x - (u.bed.x + u.bed.z) * 0.5);
    let tri = max(max(4.0 - front, front - 16.0), (ax - (front - 4.0) * 0.75) * 0.8);
    c = mix(c, amber, 0.45 * clamp(0.5 - tri / aa, 0.0, 1.0));
    return vec4<f32>(c, 1.0);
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

/// The toolpaths: one mesh, with the first index of every layer so a layer
/// range is one draw call.
struct GpuPaths {
    mesh: GpuMesh,
    layer_starts: Vec<u32>,
}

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

pub(crate) struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    lit: wgpu::RenderPipeline,
    /// `fs_lit` drawn just in front of the model: the paint overlay.
    paint_pipeline: wgpu::RenderPipeline,
    /// `fs_glass`, blended and without depth writes: the volumes.
    glass_pipeline: wgpu::RenderPipeline,
    bed_pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    bed: GpuMesh,
    bed_rect: [f32; 4],
    model: Option<GpuMesh>,
    /// The objects' modifiers, negative and support volumes.
    volumes: Option<GpuMesh>,
    paths: Option<GpuPaths>,
    /// The paint overlay, by chunk (`paint::CHUNK` faces of an object);
    /// `None` where a chunk has nothing painted.
    paint: Vec<Option<GpuSoup>>,
    cursor: Option<CursorRing>,
    /// The overhang highlight's normal Z threshold, when on.
    slope: Option<f32>,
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
        let make = |fs: &str, label: &str, overlay: bool, glass: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(vertex_layout.clone())],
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
        let lit = make("fs_lit", "nudl lit", false, false);
        let paint_pipeline = make("fs_lit", "nudl paint", true, false);
        let glass_pipeline = make("fs_glass", "nudl volumes", false, true);
        let bed_pipeline = make("fs_bed", "nudl bed", false, false);

        let (lo, hi) = bed_rect(bed);
        let bed = upload(&device, &bed_vertices(lo, hi), &[0, 1, 2, 0, 2, 3], "bed");
        let gizmo = GizmoGpu::new(&device, &queue)
            .inspect_err(|e| eprintln!("[nudl-gui] no gizmo: {e}"))
            .ok();
        Self {
            device,
            queue,
            lit,
            paint_pipeline,
            glass_pipeline,
            bed_pipeline,
            uniforms,
            bind_group,
            bed,
            bed_rect: [lo.0, lo.1, hi.0, hi.1],
            model: None,
            volumes: None,
            paths: None,
            paint: Vec::new(),
            cursor: None,
            slope: None,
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

    pub(crate) fn clear_model(&mut self) {
        self.model = None;
        self.volumes = None;
    }

    /// The volumes, drawn see-through after the model (no triangles: none).
    pub(crate) fn set_volumes(&mut self, vertices: &[Vertex], indices: &[u32]) {
        self.volumes = (!indices.is_empty()).then(|| upload(&self.device, vertices, indices, "volumes"));
    }

    pub(crate) fn set_model(&mut self, vertices: &[Vertex], indices: &[u32]) {
        self.model = Some(upload(&self.device, vertices, indices, "model"));
    }

    pub(crate) fn set_paths(&mut self, vertices: &[Vertex], indices: &[u32], layer_starts: Vec<u32>) {
        self.paths = if indices.is_empty() {
            None
        } else {
            Some(GpuPaths {
                mesh: upload(&self.device, vertices, indices, "toolpaths"),
                layer_starts,
            })
        };
    }

    pub(crate) fn clear_paths(&mut self) {
        self.paths = None;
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
        };
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));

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
            pass.set_pipeline(&self.bed_pipeline);
            draw(&mut pass, &self.bed, 0..self.bed.index_count);
            pass.set_pipeline(&self.lit);
            if view.show_model
                && let Some(m) = &self.model
            {
                draw(&mut pass, m, 0..m.index_count);
            }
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
            if view.show_paths
                && let Some(p) = &self.paths
            {
                let n = p.layer_starts.len().saturating_sub(1);
                if n > 0 {
                    let lo = view.layers.0.min(n - 1);
                    let hi = view.layers.1.clamp(lo, n - 1);
                    draw(&mut pass, &p.mesh, p.layer_starts[lo]..p.layer_starts[hi + 1]);
                }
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

fn bed_vertices(lo: (f32, f32), hi: (f32, f32)) -> [Vertex; 4] {
    let z = -0.06;
    let c = [0, 0, 0, 255];
    [
        Vertex { pos: [lo.0, lo.1, z], color: c },
        Vertex { pos: [hi.0, lo.1, z], color: c },
        Vertex { pos: [hi.0, hi.1, z], color: c },
        Vertex { pos: [lo.0, hi.1, z], color: c },
    ]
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

fn draw(pass: &mut wgpu::RenderPass<'_>, m: &GpuMesh, range: std::ops::Range<u32>) {
    if range.is_empty() {
        return;
    }
    pass.set_vertex_buffer(0, m.vertices.slice(..));
    pass.set_index_buffer(m.indices.slice(..), wgpu::IndexFormat::Uint32);
    pass.draw_indexed(range, 0, 0..1);
}
