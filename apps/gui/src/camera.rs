//! Orbit camera around a target point, Z up (the printer's axes).

use glam::{Mat4, Vec3};

#[derive(Clone, Debug)]
pub(crate) struct OrbitCamera {
    pub(crate) target: Vec3,
    /// Angle around Z, radians; 0 looks from +X.
    pub(crate) yaw: f32,
    /// Angle above the bed, radians.
    pub(crate) pitch: f32,
    pub(crate) distance: f32,
}

/// The vertical field of view, radians.
pub(crate) const FOV_Y: f32 = 35.0 * std::f32::consts::PI / 180.0;
const MIN_PITCH: f32 = -1.45;
const MAX_PITCH: f32 = 1.55;

impl OrbitCamera {
    /// Frames a model of bounds `(lo, hi)`, seen from the front right like
    /// Bambu Studio's default view.
    pub(crate) fn framing(lo: Vec3, hi: Vec3) -> Self {
        let center = (lo + hi) * 0.5;
        let radius = ((hi - lo).length() * 0.5).max(20.0);
        Self {
            target: center,
            yaw: -1.95,
            pitch: 0.55,
            distance: (radius / (FOV_Y * 0.5).tan() * 1.05).max(60.0),
        }
    }

    pub(crate) fn eye(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        self.target + Vec3::new(cp * cy, cp * sy, sp) * self.distance
    }

    /// World to camera.
    pub(crate) fn view(&self) -> Mat4 {
        Mat4::look_at_rh(self.eye(), self.target, Vec3::Z)
    }

    pub(crate) fn view_proj(&self, aspect: f32) -> Mat4 {
        let view = self.view();
        let near = (self.distance * 0.01).max(0.05);
        let far = self.distance * 20.0 + 2000.0;
        Mat4::perspective_rh(FOV_Y, aspect.max(0.01), near, far) * view
    }

    /// World units per screen pixel at `point` for a `fov_y` view
    /// `viewport_height` pixels tall (what keeps the gizmo one size on
    /// screen); `None` when `point` is not in front of the eye.
    pub(crate) fn world_per_pixel_at(&self, point: Vec3, fov_y: f32, viewport_height: f32) -> Option<f32> {
        let forward = (self.target - self.eye()).normalize_or_zero();
        let depth = (point - self.eye()).dot(forward);
        (depth > 0.0).then(|| 2.0 * depth * (fov_y * 0.5).tan() / viewport_height.max(1.0))
    }

    /// Rotates by a drag of `dx`, `dy` physical pixels.
    pub(crate) fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * 0.008;
        self.pitch = (self.pitch + dy * 0.008).clamp(MIN_PITCH, MAX_PITCH);
    }

    /// Moves the target with the view by a drag of `dx`, `dy` pixels in a
    /// viewport `height` pixels tall, so the point under the cursor follows it.
    pub(crate) fn pan(&mut self, dx: f32, dy: f32, height: f32) {
        let per_pixel = 2.0 * self.distance * (FOV_Y * 0.5).tan() / height.max(1.0);
        let forward = (self.target - self.eye()).normalize_or_zero();
        let right = forward.cross(Vec3::Z).normalize_or_zero();
        let up = right.cross(forward).normalize_or_zero();
        self.target += (-right * dx + up * dy) * per_pixel;
    }

    /// Zooms by a pinch's `factor` (above 1 = closer).
    pub(crate) fn zoom_by(&mut self, factor: f32) {
        if factor > 0.0 {
            self.distance = (self.distance / factor).clamp(5.0, 3000.0);
        }
    }

    /// Zooms by `steps` wheel notches (positive = closer).
    pub(crate) fn zoom(&mut self, steps: f32) {
        self.distance = (self.distance * 0.88_f32.powf(steps)).clamp(5.0, 3000.0);
    }
}
