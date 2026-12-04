/*
 * SPDX-FileCopyrightText: 2026 MyMiniFactory Ltd, 2026 CTRLback SCCL
 * SPDX-License-Identifier: AGPL-3.0-only
 */

//! The gizmo pass on nudl's renderer: Breadslicer's `record_gizmo_pass`
//! (`mesh_render/mod.rs`) and the few `device_ops` helpers its buffers and
//! pipelines use. Drawn last, into the multisampled colour target so the
//! handles are antialiased, over the plate, with the depth cleared so the
//! model never hides the gizmo while its handles still order among
//! themselves.

use glam::{Mat4, Vec3};
use slint::wgpu_30::wgpu;

use super::buffers::GizmoBuffers;
use super::entries::{
    GIZMO_ENTRY_SLOTS, GizmoDragVisual, GizmoDrawEntry, GizmoFrame, GizmoLayer, GizmoMesh, GizmoUniformsGpu,
    build_gizmo_draws,
};
use super::pipeline::{GizmoBindGroup, GizmoPipeline};

/// Runs `body` with every wgpu error it raises on this thread captured,
/// and returns the first one. Nesting is fine: the innermost scope
/// captures first.
pub(super) fn scoped<T>(device: &wgpu::Device, body: impl FnOnce() -> T) -> Result<T, wgpu::Error> {
    let scopes = [
        device.push_error_scope(wgpu::ErrorFilter::OutOfMemory),
        device.push_error_scope(wgpu::ErrorFilter::Validation),
        device.push_error_scope(wgpu::ErrorFilter::Internal),
    ];
    let value = body();
    // Innermost first; a native pop resolves immediately.
    let mut first_error = None;
    for scope in scopes.into_iter().rev() {
        if let Some(err) = pollster::block_on(scope.pop())
            && first_error.is_none()
        {
            first_error = Some(err);
        }
    }
    match first_error {
        Some(err) => Err(err),
        None => Ok(value),
    }
}

pub(super) fn create_buffer_reporting(
    device: &wgpu::Device,
    desc: &wgpu::BufferDescriptor<'_>,
) -> Result<wgpu::Buffer, wgpu::Error> {
    scoped(device, || device.create_buffer(desc))
}

/// A buffer holding `contents`, written through the queue.
pub(super) fn upload_static_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &'static str,
    contents: &[u8],
    usage: wgpu::BufferUsages,
) -> Result<wgpu::Buffer, wgpu::Error> {
    let buffer = create_buffer_reporting(
        device,
        &wgpu::BufferDescriptor {
            label: Some(label),
            size: contents.len() as u64,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        },
    )?;
    queue.write_buffer(&buffer, 0, contents);
    Ok(buffer)
}

pub(super) const fn align_up(size: u64, alignment: u64) -> u64 {
    (size + alignment - 1) & !(alignment - 1)
}

/// The gizmo's static meshes, per-frame buffers and pipelines.
pub(crate) struct GizmoGpu {
    buffers: GizmoBuffers,
    pipeline: GizmoPipeline,
}

impl std::fmt::Debug for GizmoGpu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GizmoGpu").finish_non_exhaustive()
    }
}

impl GizmoGpu {
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Self, wgpu::Error> {
        let buffers = GizmoBuffers::create(device, queue)?;
        let pipeline = GizmoPipeline::create(device, &buffers)?;
        Ok(Self { buffers, pipeline })
    }

    /// Records the gizmo pass: loads `msaa` (the plate drawn), clears
    /// `depth`, draws `frame` in `build_gizmo_draws`' order and resolves into
    /// `resolve`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        queue: &wgpu::Queue,
        msaa: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        resolve: &wgpu::TextureView,
        frame: &GizmoFrame,
        view_proj: Mat4,
        eye: Vec3,
    ) {
        let buffers = &self.buffers;
        let uniforms = GizmoUniformsGpu {
            view_proj: view_proj.to_cols_array_2d(),
            pivot_and_scale: [frame.pivot.x, frame.pivot.y, frame.pivot.z, frame.scale],
            eye: [eye.x, eye.y, eye.z, 1.0],
        };
        queue.write_buffer(&buffers.uniforms_buffer, 0, bytemuck::bytes_of(&uniforms));

        let draws = build_gizmo_draws(frame);
        let entries: Vec<GizmoDrawEntry> = draws.iter().map(|d| d.entry).collect();
        buffers.write_entries(queue, &entries);
        let ring_radius = frame.look.metrics().ring_radius;
        let (wedge, marks) = match frame.drag_visual {
            Some(GizmoDragVisual::Rotate { axis, start, sweep }) => {
                buffers.write_marks(queue, &super::geometry::build_rotate_marks(axis, start, sweep, ring_radius))
            }
            _ => (0..0, 0..0),
        };

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("nudl gizmo"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: msaa,
                depth_slice: None,
                resolve_target: Some(resolve),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Discard,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                // The depth carries the selection outline's stencil, which
                // the gizmo neither reads nor keeps.
                stencil_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0),
                    store: wgpu::StoreOp::Discard,
                }),
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(GizmoBindGroup::Uniforms.idx(), &self.pipeline.uniforms_bind_group, &[]);
        let mut bound_layer = None;
        let mut bound_mesh = None;
        for (slot, draw) in draws.iter().enumerate().take(GIZMO_ENTRY_SLOTS as usize) {
            if bound_layer != Some(draw.layer) {
                pass.set_pipeline(match draw.layer {
                    GizmoLayer::Halo => &self.pipeline.halo_pipeline,
                    GizmoLayer::Core => &self.pipeline.core_pipeline,
                    GizmoLayer::Flat => &self.pipeline.flat_pipeline,
                });
                bound_layer = Some(draw.layer);
            }
            let offset = u32::try_from(slot as u64 * buffers.entry_stride).unwrap_or(0);
            pass.set_bind_group(GizmoBindGroup::Entries.idx(), &self.pipeline.entries_bind_group, &[offset]);
            if let Some(mesh) = buffers.mesh(draw.mesh, frame.look.style) {
                if bound_mesh != Some(draw.mesh) {
                    pass.set_vertex_buffer(0, mesh.vertices.slice(..));
                    pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                    bound_mesh = Some(draw.mesh);
                }
                pass.draw_indexed(0..mesh.index_count, 0, 0..1);
                continue;
            }
            let range = if draw.mesh == GizmoMesh::Wedge { wedge.clone() } else { marks.clone() };
            if !range.is_empty() {
                pass.set_vertex_buffer(0, buffers.marks_buffer.slice(..));
                bound_mesh = None;
                pass.draw(range, 0..1);
            }
        }
    }
}
