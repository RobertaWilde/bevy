//! High-precision, drift-resistant camera pose state.
//!
//! The camera controller performs all of its motion math in 64-bit types
//! (`DVec3`/`DQuat`), but the engine [`Transform`] component only stores 32-bit
//! values. If the authoritative pose were read back from [`Transform`] every
//! frame, every sub-`f32`-ULP movement would be rounded away. The discarded
//! increments accumulate over long sessions (millions of frames) and produce a
//! slowly growing offset between where the controller computes the camera and
//! where the rendered camera actually is.
//!
//! [`HighPrecisionCameraPose`] keeps the authoritative 64-bit translation and
//! rotation across frames. [`Transform`] becomes a pure, lossy projection of
//! this state instead of a feedback input, so repeated tiny motions are never
//! lost. The component also records diagnostic information about the precision
//! gap between the two representations, which makes any residual discrepancy
//! attributable to a specific stage of the pipeline.

use bevy_ecs::component::Component;
use bevy_math::{DQuat, DVec3};
use bevy_transform::components::Transform;

#[cfg(feature = "bevy_reflect")]
use bevy_reflect::Reflect;

/// Authoritative 64-bit camera pose used internally by the pan/orbit camera.
///
/// This component is inserted automatically on every entity with a
/// [`PanOrbitCamera`](super::component::PanOrbitCamera). It is the single
/// source of truth for the camera's position and orientation:
///
/// - Controller motion math reads and writes the 64-bit pose directly.
/// - The regular [`Transform`] is overwritten from this pose every frame and is
///   never read back as an input, which prevents `f32` rounding from feeding
///   back into the simulation.
/// - External code (other controllers, floating origin systems, animation)
///   may still mutate [`Transform`] directly. Such changes are detected through
///   the change tick and merged into the 64-bit pose exactly once.
#[derive(Debug, Clone, Copy, Component)]
#[cfg_attr(feature = "bevy_reflect", derive(Reflect))]
pub struct HighPrecisionCameraPose {
    /// Authoritative world-space camera translation in 64-bit precision.
    pub translation: DVec3,
    /// Authoritative camera rotation in 64-bit precision.
    pub rotation: DQuat,
    /// Number of controller-driven updates applied since this component was
    /// created. Useful when correlating a reported precision gap with the
    /// motion stage that produced it.
    pub update_count: u64,
    /// Magnitude of the largest position difference observed between the
    /// authoritative pose and its `f32` [`Transform`] projection.
    ///
    /// This is a precision diagnostic, not accumulated error: a value near the
    /// `f32` ULP at the camera's distance from the origin is expected and
    /// harmless. A value that grows frame after frame indicates that something
    /// other than the controller is driving the [`Transform`].
    pub max_position_gap: f64,
    /// Magnitude of the largest angular difference (in radians) observed
    /// between the authoritative rotation and its `f32` [`Transform`]
    /// projection.
    pub max_rotation_gap: f32,
}

impl HighPrecisionCameraPose {
    /// Creates a new high-precision pose from a regular [`Transform`].
    pub fn from_transform(transform: &Transform) -> Self {
        Self {
            translation: transform.translation.as_dvec3(),
            rotation: transform.rotation.as_dquat(),
            update_count: 0,
            max_position_gap: 0.0,
            max_rotation_gap: 0.0,
        }
    }

    /// Returns `true` if the given [`Transform`] no longer matches the
    /// projection of this pose, which means an external system modified it.
    pub fn transform_diverged(&self, transform: &Transform) -> bool {
        transform.translation != self.translation.as_vec3()
            || transform.rotation != self.rotation.as_quat()
    }

    /// Adopts a [`Transform`] that was modified externally (for example by a
    /// floating origin system or another controller), preserving as much
    /// precision as the `f32` representation allows.
    pub fn adopt_transform(&mut self, transform: &Transform) {
        self.translation = transform.translation.as_dvec3();
        self.rotation = transform.rotation.as_dquat();
    }

    /// Records an authoritative pose produced by the controller and refreshes
    /// the precision diagnostics against the [`Transform`] that will be written
    /// from it.
    pub fn record_pose(&mut self, translation: DVec3, rotation: DQuat, projected: &Transform) {
        self.translation = translation;
        self.rotation = rotation;
        self.update_count = self.update_count.saturating_add(1);

        let position_gap = (projected.translation.as_dvec3() - translation).length();
        if position_gap > self.max_position_gap {
            self.max_position_gap = position_gap;
        }

        let rotation_gap = projected.rotation.angle_between(rotation.as_quat()).abs();
        if rotation_gap > self.max_rotation_gap {
            self.max_rotation_gap = rotation_gap;
        }
    }

    /// Updates the authoritative pose and advances the update counter without
    /// touching diagnostics.
    ///
    /// Use this when the projected [`Transform`] cannot be borrowed at the
    /// same time as the pose (for example inside a Bevy `ParamSet`). Follow up
    /// with [`HighPrecisionCameraPose::measure_projection_gap`] once the
    /// transform has been written.
    pub fn set_pose(&mut self, translation: DVec3, rotation: DQuat) {
        self.translation = translation;
        self.rotation = rotation;
        self.update_count = self.update_count.saturating_add(1);
    }

    /// Refreshes the precision diagnostics from a [`Transform`] that was just
    /// written from the current authoritative pose.
    pub fn measure_projection_gap(&mut self, projected: &Transform) {
        let position_gap = (projected.translation.as_dvec3() - self.translation).length();
        if position_gap > self.max_position_gap {
            self.max_position_gap = position_gap;
        }

        let rotation_gap = projected
            .rotation
            .angle_between(self.rotation.as_quat())
            .abs();
        if rotation_gap > self.max_rotation_gap {
            self.max_rotation_gap = rotation_gap;
        }
    }

    /// Projects the authoritative pose onto an `f32` [`Transform`], preserving
    /// the transform's existing scale.
    pub fn write_transform(&self, transform: &mut Transform) {
        transform.translation = self.translation.as_vec3();
        transform.rotation = self.rotation.as_quat();
    }
}

impl Default for HighPrecisionCameraPose {
    fn default() -> Self {
        Self {
            translation: DVec3::ZERO,
            rotation: DQuat::IDENTITY,
            update_count: 0,
            max_position_gap: 0.0,
            max_rotation_gap: 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_math::{Quat, Vec3};

    const POSITION_EPSILON_SQUARED: f32 = 1.0e-12;

    fn position_matches(actual: &Vec3, expected: &Vec3) -> bool {
        actual.distance_squared(*expected) <= POSITION_EPSILON_SQUARED
    }

    #[test]
    fn pose_keeps_sub_ulp_translation_precision() {
        // A position large enough that a single `f32` ULP is much bigger than
        // the per-frame movement. Accumulating the movement in `f32` would
        // round every step away to zero; the high-precision pose must not.
        let start = 10_000.0_f64;
        let step = 1.0e-5_f64;
        let frame_count = 100_000_u64;

        let mut pose = HighPrecisionCameraPose {
            translation: DVec3::new(start, 0.0, 0.0),
            ..Default::default()
        };

        // Sanity check: at this magnitude, `f32` cannot represent one step.
        assert_eq!(start as f32, (start + step) as f32);

        for _ in 0..frame_count {
            let next = pose.translation + DVec3::new(step, 0.0, 0.0);
            let projected = Transform {
                translation: next.as_vec3(),
                rotation: pose.rotation.as_quat(),
                scale: Vec3::ONE,
            };
            pose.record_pose(next, pose.rotation, &projected);
        }

        let expected = start + step * frame_count as f64;
        // Repeated f64 addition accumulates a small, bounded rounding error;
        // the point is that it stays at machine scale instead of growing into
        // the visible `f32`-scale drift the old read-back-from-Transform path
        // produced.
        assert!((pose.translation.x - expected).abs() < 1.0e-4);
        // And crucially, the full 1.0 unit of motion survived, which would be
        // exactly zero if the same accumulation happened in f32.
        assert!((pose.translation.x - start).abs() > 0.999);
        assert_eq!(pose.update_count, frame_count);
    }

    #[test]
    fn f64_pose_drifts_far_less_than_f32_accumulation() {
        // Directly compare the two accumulation strategies over a simulated
        // long session at a large distance from the origin.
        let start = 1_000_000.0_f64;
        let step = 0.03_f64;
        let frame_count = 1_000_000_u64;
        let exact = start + step * frame_count as f64;

        let mut f32_position = start as f32;
        let mut f64_pose = HighPrecisionCameraPose {
            translation: DVec3::new(start, 0.0, 0.0),
            ..Default::default()
        };

        for _ in 0..frame_count {
            f32_position += step as f32;
            let next = f64_pose.translation + DVec3::new(step, 0.0, 0.0);
            f64_pose.set_pose(next, f64_pose.rotation);
        }

        let f32_error = (f32_position as f64 - exact).abs();
        let f64_error = (f64_pose.translation.x - exact).abs();

        // The f32 path loses a visible, meter-scale amount at this distance.
        assert!(f32_error > 100.0, "f32 error was only {f32_error}");
        // The f64 authoritative pose stays within a fraction of a unit over
        // the whole simulated session.
        assert!(f64_error < 1.0, "f64 error was {f64_error}");
        assert!(f64_error * 1_000.0 < f32_error);
    }

    #[test]
    fn projected_transform_tracks_authoritative_pose() {
        let mut pose = HighPrecisionCameraPose::default();
        let translation = DVec3::new(12.5, -3.25, 7.0);
        let rotation = DQuat::from_rotation_y(0.75);
        let transform = Transform {
            translation: translation.as_vec3(),
            rotation: rotation.as_quat(),
            scale: Vec3::splat(2.0),
        };

        pose.record_pose(translation, rotation, &transform);

        assert_eq!(pose.translation, translation);
        assert_eq!(pose.rotation, rotation);
        assert!(position_matches(
            &transform.translation,
            &pose.translation.as_vec3()
        ));
        assert!(pose.max_position_gap >= 0.0);
        assert!(pose.max_rotation_gap >= 0.0);
    }

    #[test]
    fn external_transform_changes_are_detected_and_adopted() {
        let mut pose = HighPrecisionCameraPose::default();
        assert!(!pose.transform_diverged(&Transform::default()));

        let moved = Transform::from_xyz(4.0, 5.0, 6.0).with_rotation(Quat::from_rotation_x(0.5));
        assert!(pose.transform_diverged(&moved));

        pose.adopt_transform(&moved);
        assert!(!pose.transform_diverged(&moved));
        assert_eq!(pose.translation, DVec3::new(4.0, 5.0, 6.0));
    }

    #[test]
    fn write_transform_preserves_scale() {
        let mut pose = HighPrecisionCameraPose::default();
        pose.set_pose(DVec3::new(1.0, 2.0, 3.0), DQuat::IDENTITY);
        let mut transform = Transform {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::splat(3.5),
        };

        pose.write_transform(&mut transform);

        assert_eq!(transform.translation, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(transform.scale, Vec3::splat(3.5));
    }
}
