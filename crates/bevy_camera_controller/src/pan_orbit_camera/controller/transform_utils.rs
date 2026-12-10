//! Utilities to bridge the controller's 64-bit motion math and the engine's
//! 32-bit [`Transform`] component.
//!
//! All controller-side state lives in [`HighPrecisionCameraPose`], which keeps
//! full `f64` precision across frames. The [`Transform`] is only a projected
//! output of that state, so rounding to `f32` can never feed back into the
//! next frame's calculations and accumulate into visible drift.

use bevy_math::{DQuat, DVec3};
use bevy_transform::prelude::*;

use super::pose::HighPrecisionCameraPose;

/// Read the authoritative translation and rotation of a camera.
///
/// If the camera has a [`HighPrecisionCameraPose`], its 64-bit values are used
/// directly. Otherwise the values are widened from the [`Transform`], which is
/// only safe for a single frame's worth of math.
pub fn read_transform(
    cam_transform: &Transform,
    pose: Option<&HighPrecisionCameraPose>,
) -> (DVec3, DQuat) {
    match pose {
        Some(pose) => (pose.translation, pose.rotation),
        None => (
            cam_transform.translation.as_dvec3(),
            cam_transform.rotation.as_dquat(),
        ),
    }
}

/// Commit an authoritative 64-bit pose, projecting it onto the 32-bit
/// [`Transform`] while preserving its scale.
///
/// When a [`HighPrecisionCameraPose`] is present it records the new pose and
/// the precision gap against the projected transform; otherwise the delta is
/// composed directly onto the [`Transform`].
pub fn apply_pose(
    cam_transform: &mut Transform,
    pose: Option<&mut HighPrecisionCameraPose>,
    translation: DVec3,
    rotation: DQuat,
) {
    match pose {
        Some(pose) => {
            let projected = Transform {
                translation: translation.as_vec3(),
                rotation: rotation.as_quat(),
                scale: cam_transform.scale,
            };
            pose.record_pose(translation, rotation, &projected);
            *cam_transform = projected;
        }
        None => {
            cam_transform.translation = translation.as_vec3();
            cam_transform.rotation = rotation.as_quat();
        }
    }
}

/// Apply a movement delta to an entity that has no high-precision pose state.
///
/// This fallback keeps the historical behavior for callers that only ever
/// manipulate a bare [`Transform`] (the dolly zoom and orthographic systems).
pub fn apply_delta(cam_transform: &mut Transform, delta_translation: DVec3, delta_rotation: DQuat) {
    let delta_transform = Transform::from_translation(delta_translation.as_vec3())
        .with_rotation(delta_rotation.as_quat());
    *cam_transform = cam_transform.mul_transform(delta_transform);
}
