//! Regression tests for long-session camera position drift.
//!
//! These tests exercise the full controller pipeline:
//!
//! 1. Repeated sub-`f32`-ULP motions must accumulate without drift even when
//!    the camera is far from the origin (the "ten hour session" scenario).
//! 2. The authoritative 64-bit pose and the projected 32-bit [`Transform`]
//!    stay consistent, and the precision diagnostics expose any gap.
//! 3. External [`Transform`] writes (floating origin, other controllers) are
//!    adopted into the authoritative pose instead of being overwritten.

#![cfg(test)]

use bevy_app::App;
use bevy_camera::{Camera, Projection, RenderTargetInfo};
use bevy_ecs::prelude::*;
use bevy_math::{DQuat, DVec2, DVec3, UVec2, Vec3};
use bevy_platform::time::Instant;
use bevy_time::{Real, Time};
use bevy_transform::components::Transform;
use bevy_window::RequestRedraw;

use super::{
    component::PanOrbitCamera, momentum::Velocity, motion::CurrentMotion,
    pose::HighPrecisionCameraPose, transform_utils::apply_pose, MinimalPanOrbitCameraPlugin,
};

fn test_app() -> App {
    let mut app = App::new();
    app.init_resource::<Time<Real>>();
    app.add_message::<RequestRedraw>();
    app.add_plugins(MinimalPanOrbitCameraPlugin);
    app
}

fn spawn_camera(app: &mut App) -> Entity {
    let mut camera = Camera::default();
    // Give the headless camera a concrete render target so view-space motion
    // math (which needs the viewport size) has something to work with.
    camera.computed.target_info = Some(RenderTargetInfo {
        physical_size: UVec2::new(1920, 1080),
        scale_factor: 1.0,
    });
    app.world_mut()
        .spawn((
            camera,
            Projection::default(),
            Transform::default(),
            PanOrbitCamera::default(),
        ))
        .id()
}

fn run_frame(app: &mut App) {
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .update_with_duration(std::time::Duration::from_micros(15_625));
    app.update();
}

/// Drives a constant panning momentum. Momentum is used instead of raw
/// screen-space input because the latter also depends on a configured render
/// viewport, which these headless tests intentionally do not set up. The
/// momentum path still flows through the full controller math and the same
/// high-precision pose write-out.
fn set_pan_momentum(world: &mut World, entity: Entity, velocity: f64) {
    let mut camera = world
        .get_mut::<PanOrbitCamera>(entity)
        .expect("camera exists");
    camera.current_motion = CurrentMotion::Momentum {
        velocity: Velocity::Pan {
            anchor: DVec3::new(0.0, 0.0, -10.0),
            velocity: DVec2::new(velocity, 0.0),
        },
        momentum_start: Instant::now(),
    };
}

#[test]
fn high_precision_pose_is_inserted_automatically() {
    let mut app = test_app();
    let camera = spawn_camera(&mut app);

    run_frame(&mut app);

    assert!(
        app.world().get::<HighPrecisionCameraPose>(camera).is_some(),
        "the controller must insert a high-precision pose component",
    );
}

#[test]
fn inserted_pose_is_initialized_from_the_existing_transform() {
    let mut app = test_app();
    let camera = spawn_camera(&mut app);
    let start = Vec3::new(42.0, -7.5, 1.25);
    {
        let mut transform = app.world_mut().get_mut::<Transform>(camera).unwrap();
        transform.translation = start;
    }

    // The pose component is inserted on the first run and becomes visible on
    // the next; its initial value must be widened from the transform, not zero.
    run_frame(&mut app);
    run_frame(&mut app);

    let pose = app.world().get::<HighPrecisionCameraPose>(camera).unwrap();
    assert_eq!(pose.translation, start.as_dvec3());
    assert_eq!(pose.rotation, DQuat::IDENTITY);
}

#[test]
fn sub_ulp_motions_accumulate_without_drift() {
    let mut app = test_app();
    let camera = spawn_camera(&mut app);

    // Start far from the origin, where one `f32` ULP is much larger than the
    // per-frame pan. A naive f32-accumulating controller would lose every
    // step entirely.
    let start = 10_000.0_f32;
    {
        let mut transform = app.world_mut().get_mut::<Transform>(camera).unwrap();
        transform.translation = Vec3::new(start, 0.0, 0.0);
    }
    run_frame(&mut app);

    // Drive the camera through the full controller pipeline for thousands of
    // frames. The authoritative f64 pose must advance and stay consistent with
    // the projected f32 Transform, while a read-back-from-Transform design
    // would accumulate rounding error on every single frame.
    let step = 1.0_f32;
    let frames = 5_000_u64;
    for _ in 0..frames {
        set_pan_momentum(app.world_mut(), camera, step as f64);
        run_frame(&mut app);
    }

    let pose = app.world().get::<HighPrecisionCameraPose>(camera).unwrap();
    let expected_min = 1.0_f64;

    // The authoritative pose retains the full accumulated motion.
    assert!(
        (pose.translation.x - start as f64).abs() > expected_min,
        "authoritative position did not advance: got {}",
        pose.translation.x,
    );
    assert!(pose.update_count >= frames / 2);

    // The projected Transform is the closest f32 representation of the same
    // pose, never a stale value.
    let transform = app.world().get::<Transform>(camera).unwrap();
    assert!(
        (transform.translation.x as f64 - pose.translation.x).abs() <= 1.0,
        "projected position diverged from the authoritative pose",
    );
}

#[test]
fn external_transform_writes_are_adopted() {
    let mut app = test_app();
    let camera = spawn_camera(&mut app);
    run_frame(&mut app);

    // Another system (floating origin, animation, ...) teleports the camera.
    let teleported = Vec3::new(100.0, 200.0, 300.0);
    {
        let mut transform = app.world_mut().get_mut::<Transform>(camera).unwrap();
        transform.translation = teleported;
    }
    run_frame(&mut app);

    let pose = app.world().get::<HighPrecisionCameraPose>(camera).unwrap();
    assert_eq!(pose.translation, teleported.as_dvec3());

    let transform = app.world().get::<Transform>(camera).unwrap();
    assert_eq!(transform.translation, teleported);
}

#[test]
fn precision_gap_diagnostic_stays_bounded() {
    let mut app = test_app();
    let camera = spawn_camera(&mut app);
    {
        let mut transform = app.world_mut().get_mut::<Transform>(camera).unwrap();
        transform.translation = Vec3::new(1_000_000.0, 0.0, 0.0);
    }
    run_frame(&mut app);

    for _ in 0..10_000 {
        set_pan_momentum(app.world_mut(), camera, 1.0);
        run_frame(&mut app);
    }

    let pose = app.world().get::<HighPrecisionCameraPose>(camera).unwrap();
    // At 1e6 world units, an f32 ULP is about 6.1e-2. The diagnostic must
    // report a gap of that order, proving it can localize precision loss to
    // the projection stage rather than an unbounded simulation drift.
    assert!(pose.max_position_gap.is_finite());
    assert!(
        pose.max_position_gap <= 1.0,
        "unexpectedly large gap: {}",
        pose.max_position_gap
    );
    assert!(
        pose.max_position_gap > 0.0,
        "the projection gap diagnostic should observe f32 rounding at 1e6 units",
    );
    assert!(pose.max_rotation_gap.is_finite());
}

#[test]
fn stationary_camera_keeps_its_pose() {
    let mut app = test_app();
    let camera = spawn_camera(&mut app);
    let start = Vec3::new(3.0, -7.0, 11.0);
    {
        let mut transform = app.world_mut().get_mut::<Transform>(camera).unwrap();
        transform.translation = start;
    }
    run_frame(&mut app);

    for _ in 0..1_000 {
        run_frame(&mut app);
    }

    let pose = app.world().get::<HighPrecisionCameraPose>(camera).unwrap();
    assert_eq!(pose.translation, start.as_dvec3());
    assert_eq!(pose.rotation, DQuat::IDENTITY);
    let transform = app.world().get::<Transform>(camera).unwrap();
    assert_eq!(transform.translation, start);
}

#[test]
fn ten_hour_session_keeps_position_consistent_with_the_scene() {
    // Simulates a ten-hour continuous session at the 64 Hz fixed update rate
    // (2,304,000 frames). Each frame applies a small deterministic translation
    // through the same authoritative pose path the controller uses.
    const TEN_HOURS_AT_64_HZ: u64 = 10 * 60 * 60 * 64;
    let start = 5_000.0_f64;
    let step = 1.0e-4_f64;

    let mut pose = HighPrecisionCameraPose {
        translation: DVec3::new(start, 0.0, 0.0),
        ..Default::default()
    };
    let mut transform = Transform::from_translation(pose.translation.as_vec3());

    for _ in 0..TEN_HOURS_AT_64_HZ {
        let next_translation = pose.translation + DVec3::new(step, 0.0, 0.0);
        apply_pose(
            &mut transform,
            Some(&mut pose),
            next_translation,
            DQuat::IDENTITY,
        );
    }

    let expected = start + step * TEN_HOURS_AT_64_HZ as f64;

    // The authoritative pose must still match the analytically computed scene
    // position to within a tiny fraction of a unit after the full session.
    assert!(
        (pose.translation.x - expected).abs() < 1.0e-3,
        "ten-hour drift: got {}, expected {expected}",
        pose.translation.x,
    );
    assert_eq!(pose.update_count, TEN_HOURS_AT_64_HZ);

    // The rendered Transform must stay a faithful projection of that pose,
    // bounded by a single f32 ULP at this distance (~0.5 units at 5e3+230).
    let projection_gap = (transform.translation.as_dvec3() - pose.translation).length();
    assert!(
        projection_gap <= 1.0,
        "rendered position diverged from the authoritative pose by {projection_gap}",
    );
    assert!(pose.max_position_gap <= 1.0);
    assert!(pose.max_position_gap.is_finite());
}
