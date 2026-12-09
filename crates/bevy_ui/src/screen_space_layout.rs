//! Screen-space layout for UI that is anchored to world-space positions.
//!
//! UI nodes with a [`ScreenSpaceLayout`] component are positioned by projecting a
//! world-space anchor through their target camera. The result is written to the
//! node's [`UiGlobalTransform`](crate::UiGlobalTransform) during the normal UI
//! layout pass, so the node and its descendants stay screen aligned while the
//! camera moves, without changing the node's layout or requiring a second
//! layout traversal.
//!
//! The projection is intentionally defensive. Invalid camera data (NaN
//! transforms or projection matrices, zero field of view, missing viewport
//! information, points behind the camera, etc.) never panics and never erases
//! the last valid screen position. Instead, the reason is reported through
//! [`ComputedScreenSpaceLayout::state`].

use crate::{ComputedUiRenderTargetInfo, ComputedUiTargetCamera, FixedNode, Node};
use bevy_app::{App, Plugin, PostUpdate};
use bevy_camera::{Camera, Projection};
use bevy_ecs::prelude::*;
use bevy_log::warn_once;
use bevy_math::{Mat4, Vec2, Vec3, Vec4Swizzles};
use bevy_reflect::prelude::*;
use bevy_transform::components::GlobalTransform;

/// Error produced while projecting a world-space anchor into viewport space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenSpaceProjectionError {
    /// The viewport has a non-finite or non-positive size.
    InvalidViewport,
    /// The world-space anchor is not finite.
    InvalidAnchor,
    /// The camera's global transform is not finite or is not invertible.
    InvalidCameraTransform,
    /// The camera's projection matrix is not finite.
    InvalidProjection,
    /// The anchor is behind the camera or lies exactly on its image plane.
    BehindCamera,
    /// The anchor is closer than the near plane.
    PastNearPlane,
    /// The anchor is farther than the far plane.
    PastFarPlane,
}

impl ScreenSpaceProjectionError {
    /// Returns a stable, human-readable description of this error.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidViewport => "invalid viewport",
            Self::InvalidAnchor => "invalid world-space anchor",
            Self::InvalidCameraTransform => "invalid camera transform",
            Self::InvalidProjection => "invalid camera projection",
            Self::BehindCamera => "anchor is behind the camera",
            Self::PastNearPlane => "anchor is past the near plane",
            Self::PastFarPlane => "anchor is past the far plane",
        }
    }
}

impl core::fmt::Display for ScreenSpaceProjectionError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A successfully projected world-space anchor in physical viewport pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenSpaceProjection {
    /// The anchor position in physical pixels, relative to the viewport's top-left corner.
    pub position: Vec2,
    /// The normalized device depth of the anchor, in the range `0..=1`.
    pub depth: f32,
    /// Whether the projected point lies inside the viewport.
    pub is_on_screen: bool,
}

/// The result of the last screen-space layout update for a UI node.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Reflect)]
#[reflect(Default, Clone, Debug, PartialEq)]
pub enum ScreenSpaceLayoutState {
    /// The node has not been updated yet.
    #[default]
    Uninitialized,
    /// The projection succeeded and the anchor is inside the viewport.
    Valid,
    /// The projection succeeded but the anchor is outside the viewport.
    OffScreen,
    /// The node has no target camera, or the target camera no longer exists.
    NoCamera,
    /// The target camera has no usable viewport size.
    NoViewport,
    /// The target entity for the world-space anchor does not exist.
    MissingAnchor,
    /// The world-space anchor is not finite.
    InvalidAnchor,
    /// The camera's global transform is not finite or is not invertible.
    InvalidCameraTransform,
    /// The camera's projection matrix is not finite, for example after a zero field of view.
    InvalidProjection,
    /// The anchor is behind the camera.
    BehindCamera,
    /// The anchor is past the near plane.
    PastNearPlane,
    /// The anchor is past the far plane.
    PastFarPlane,
}

impl ScreenSpaceLayoutState {
    /// Returns `true` if the last update projected a usable on-screen position.
    pub const fn is_valid(self) -> bool {
        matches!(self, Self::Valid)
    }

    /// Returns `true` if the last update did not produce a usable position.
    pub const fn is_degraded(self) -> bool {
        !matches!(self, Self::Valid | Self::OffScreen | Self::Uninitialized)
    }

    const fn from_projection_error(error: ScreenSpaceProjectionError) -> Self {
        match error {
            ScreenSpaceProjectionError::InvalidViewport => Self::NoViewport,
            ScreenSpaceProjectionError::InvalidAnchor => Self::InvalidAnchor,
            ScreenSpaceProjectionError::InvalidCameraTransform => Self::InvalidCameraTransform,
            ScreenSpaceProjectionError::InvalidProjection => Self::InvalidProjection,
            ScreenSpaceProjectionError::BehindCamera => Self::BehindCamera,
            ScreenSpaceProjectionError::PastNearPlane => Self::PastNearPlane,
            ScreenSpaceProjectionError::PastFarPlane => Self::PastFarPlane,
        }
    }
}

/// The computed screen-space position of a [`ScreenSpaceLayout`] node.
///
/// Positions are in physical pixels, relative to the target camera's viewport.
/// The state is updated every frame. When projection fails, the last valid
/// `translation` and `has_position` values are retained so the UI does not
/// disappear or jump to an arbitrary location.
#[derive(Component, Debug, Clone, Copy, PartialEq, Reflect)]
#[reflect(Component, Default, Debug, Clone, PartialEq)]
pub struct ComputedScreenSpaceLayout {
    /// The projected anchor position in physical viewport pixels.
    pub translation: Vec2,
    /// Alias for [`Self::translation`], for callers that prefer screen-space terminology.
    pub screen_position: Vec2,
    /// The normalized device depth of the last successful projection.
    pub depth: f32,
    /// Why the last update succeeded or degraded.
    pub state: ScreenSpaceLayoutState,
    /// The camera used for the last update.
    pub camera: Option<Entity>,
    /// Whether the last update produced an on-screen position.
    pub valid: bool,
    /// Whether a valid position has ever been computed for this node.
    pub has_position: bool,
}

impl Default for ComputedScreenSpaceLayout {
    fn default() -> Self {
        Self {
            translation: Vec2::ZERO,
            screen_position: Vec2::ZERO,
            depth: 0.0,
            state: ScreenSpaceLayoutState::Uninitialized,
            camera: None,
            valid: false,
            has_position: false,
        }
    }
}

impl ComputedScreenSpaceLayout {
    /// Returns the projected anchor position in physical viewport pixels.
    #[inline]
    pub const fn position(&self) -> Vec2 {
        self.translation
    }

    /// Returns `true` if the last update produced an on-screen position.
    #[inline]
    pub const fn is_valid(&self) -> bool {
        self.valid
    }

    /// Returns `true` if this node has a valid position from this or an earlier frame.
    #[inline]
    pub const fn has_position(&self) -> bool {
        self.has_position
    }

    /// Returns the state of the last update.
    #[inline]
    pub const fn state(&self) -> ScreenSpaceLayoutState {
        self.state
    }
}

/// Alias for [`ComputedScreenSpaceLayout`].
pub type ScreenSpaceLayoutStatus = ComputedScreenSpaceLayout;

/// A UI node whose position is driven by a world-space anchor projected through
/// its target camera.
///
/// The node is treated as a layout root and its position is computed in screen
/// space. Its orientation, scale and any [`UiTransform`] translation remain in
/// screen space, so camera rotation does not rotate the UI.
///
/// By default the node's own [`GlobalTransform`] is used as the anchor. If the
/// node has no `GlobalTransform`, the world-space origin is used. Set
/// [`ScreenSpaceLayout::target`] to follow another entity, or
/// [`ScreenSpaceLayout::world_position`] to use an explicit world-space point.
///
/// This component never allocates per frame. Its layout state has a fixed size
/// per node, and it does not keep a per-camera or per-frame cache that could
/// grow without bound.
#[derive(Component, Debug, Clone, Copy, PartialEq, Reflect)]
#[reflect(Component, Default, Debug, Clone, PartialEq)]
#[require(Node, FixedNode, ComputedScreenSpaceLayout)]
pub struct ScreenSpaceLayout {
    /// The entity whose global translation is used as the world-space anchor.
    ///
    /// When [`Self::world_position`] is set, this field is ignored.
    pub target: Option<Entity>,
    /// An explicit world-space anchor.
    ///
    /// This takes precedence over [`Self::target`] and over the node's own
    /// global transform.
    pub world_position: Option<Vec3>,
    /// A world-space offset applied to the resolved anchor before projection.
    pub offset: Vec3,
    /// A screen-space offset in logical pixels applied after projection.
    pub screen_offset: Vec2,
}

impl Default for ScreenSpaceLayout {
    fn default() -> Self {
        Self {
            target: None,
            world_position: None,
            offset: Vec3::ZERO,
            screen_offset: Vec2::ZERO,
        }
    }
}

impl ScreenSpaceLayout {
    /// Creates a layout that anchors the node to its own world-space transform.
    pub const fn from_self() -> Self {
        Self {
            target: None,
            world_position: None,
            offset: Vec3::ZERO,
            screen_offset: Vec2::ZERO,
        }
    }

    /// Creates a layout that follows another entity's world-space transform.
    pub const fn tracking(target: Entity) -> Self {
        Self {
            target: Some(target),
            ..Self::from_self()
        }
    }

    /// Creates a layout anchored to an explicit world-space position.
    pub const fn at_world_position(world_position: Vec3) -> Self {
        Self {
            world_position: Some(world_position),
            ..Self::from_self()
        }
    }

    /// Sets a world-space offset applied before projection.
    pub const fn with_world_offset(mut self, offset: Vec3) -> Self {
        self.offset = offset;
        self
    }

    /// Sets a screen-space offset in logical pixels applied after projection.
    pub const fn with_screen_offset(mut self, screen_offset: Vec2) -> Self {
        self.screen_offset = screen_offset;
        self
    }
}

/// Alias for [`ScreenSpaceLayout`].
pub type ScreenSpaceNode = ScreenSpaceLayout;

/// Alias for [`ScreenSpaceLayout`].
pub type ScreenSpaceLayoutNode = ScreenSpaceLayout;

/// Project a world-space position into physical viewport pixels.
///
/// The camera transform maps world space to view space. `clip_from_view` maps
/// view space to clip space. All inputs are validated before any inversion or
/// homogeneous division, so constructed NaN or otherwise degenerate camera
/// data returns an error instead of panicking.
pub fn project_world_to_screen(
    camera_transform: &GlobalTransform,
    clip_from_view: Mat4,
    viewport_size: Vec2,
    world_position: Vec3,
) -> Result<ScreenSpaceProjection, ScreenSpaceProjectionError> {
    const DEPTH_EPSILON: f32 = 1.0e-5;
    const BEHIND_EPSILON: f32 = 1.0e-6;
    const EDGE_EPSILON: f32 = 0.5;
    const MIN_DETERMINANT: f32 = 1.0e-12;

    if !viewport_size.is_finite() || viewport_size.x <= 0.0 || viewport_size.y <= 0.0 {
        return Err(ScreenSpaceProjectionError::InvalidViewport);
    }
    if !world_position.is_finite() {
        return Err(ScreenSpaceProjectionError::InvalidAnchor);
    }

    let world_from_view = camera_transform.to_matrix();
    if !world_from_view.is_finite() {
        return Err(ScreenSpaceProjectionError::InvalidCameraTransform);
    }

    let determinant = camera_transform.affine().matrix3.determinant();
    if !determinant.is_finite() || determinant.abs() <= MIN_DETERMINANT {
        return Err(ScreenSpaceProjectionError::InvalidCameraTransform);
    }

    if !clip_from_view.is_finite() {
        return Err(ScreenSpaceProjectionError::InvalidProjection);
    }

    let view_from_world = camera_transform.affine().inverse();
    let view_position = view_from_world.transform_point3(world_position);
    if !view_position.is_finite() {
        return Err(ScreenSpaceProjectionError::InvalidAnchor);
    }

    let clip_position = clip_from_view * view_position.extend(1.0);
    if !clip_position.is_finite() {
        return Err(ScreenSpaceProjectionError::InvalidProjection);
    }

    // Points on or behind the camera's image plane do not have a well-defined
    // screen position. Testing `w` before dividing also keeps large, finite
    // clip coordinates from producing an unusable NDC result.
    if clip_position.w <= BEHIND_EPSILON {
        return Err(ScreenSpaceProjectionError::BehindCamera);
    }

    let ndc = clip_position.xyz() / clip_position.w;
    if !ndc.is_finite() {
        return Err(ScreenSpaceProjectionError::InvalidProjection);
    }

    // Bevy uses a reversed, infinite depth range: the near plane is at 1 and
    // the far plane is at 0. Small tolerances avoid flickering at the planes
    // when a camera rotates continuously.
    if ndc.z > 1.0 + DEPTH_EPSILON {
        return Err(ScreenSpaceProjectionError::PastNearPlane);
    }
    if ndc.z < -DEPTH_EPSILON {
        return Err(ScreenSpaceProjectionError::PastFarPlane);
    }

    let position = Vec2::new(
        (ndc.x * 0.5 + 0.5) * viewport_size.x,
        (0.5 - ndc.y * 0.5) * viewport_size.y,
    );
    if !position.is_finite() {
        return Err(ScreenSpaceProjectionError::InvalidProjection);
    }

    let is_on_screen = ndc.x >= -1.0 - DEPTH_EPSILON
        && ndc.x <= 1.0 + DEPTH_EPSILON
        && ndc.y >= -1.0 - DEPTH_EPSILON
        && ndc.y <= 1.0 + DEPTH_EPSILON
        && position.x >= -EDGE_EPSILON
        && position.x <= viewport_size.x + EDGE_EPSILON
        && position.y >= -EDGE_EPSILON
        && position.y <= viewport_size.y + EDGE_EPSILON;

    Ok(ScreenSpaceProjection {
        position,
        depth: ndc.z.clamp(0.0, 1.0),
        is_on_screen,
    })
}

/// Alias for [`project_world_to_screen`].
#[inline]
pub fn world_to_screen(
    camera_transform: &GlobalTransform,
    clip_from_view: Mat4,
    viewport_size: Vec2,
    world_position: Vec3,
) -> Result<ScreenSpaceProjection, ScreenSpaceProjectionError> {
    project_world_to_screen(
        camera_transform,
        clip_from_view,
        viewport_size,
        world_position,
    )
}

fn usable_clip_from_view(
    camera: &Camera,
    projection: Option<&Projection>,
    viewport_size: Vec2,
) -> Mat4 {
    let computed = camera.computed.clip_from_view;
    // `ComputedCameraValues::default()` is an identity matrix. Tests and
    // cameras created manually often set a projection component without
    // running `camera_system`, so refresh and use the projection as a
    // fallback in that case. Any other non-finite matrix is treated as
    // authoritative invalid camera data and is reported as a degraded state.
    if computed == Mat4::IDENTITY
        && let Some(projection) = projection
    {
        let mut projection = projection.clone();
        projection.update(viewport_size.x, viewport_size.y);
        return projection.get_clip_from_view();
    }
    computed
}

/// Registers screen-space UI layout support for apps that are not using
/// [`UiPlugin`](crate::UiPlugin).
///
/// [`UiPlugin`](crate::UiPlugin) already registers
/// [`update_screen_space_layout`], so this plugin is intentionally a no-op in
/// the usual case where `UiPlugin` was added first.
#[derive(Default)]
pub struct ScreenSpaceLayoutPlugin;

impl Plugin for ScreenSpaceLayoutPlugin {
    fn build(&self, app: &mut App) {
        if app.is_plugin_added::<crate::UiPlugin>() {
            return;
        }
        app.add_systems(
            PostUpdate,
            update_screen_space_layout
                .after(crate::ui_layout_system)
                .before(crate::update_computed_nodes),
        );
    }
}

/// Updates [`ComputedScreenSpaceLayout`] for every [`ScreenSpaceLayout`] node.
///
/// This runs during the UI layout pass, after the node tree has been laid out
/// and before UI global transforms are computed. It has no global mutable
/// state: all output is stored on the node itself, and the maximum state per
/// node is one fixed-size [`ComputedScreenSpaceLayout`] value.
pub fn update_screen_space_layout(
    mut layouts: Query<(
        Entity,
        &ScreenSpaceLayout,
        Option<&ComputedUiTargetCamera>,
        Option<&ComputedUiRenderTargetInfo>,
        Option<&GlobalTransform>,
        Option<&bevy_transform::components::Transform>,
        &mut ComputedScreenSpaceLayout,
    )>,
    cameras: Query<(
        &Camera,
        Option<&GlobalTransform>,
        Option<&bevy_transform::components::Transform>,
        Option<&Projection>,
    )>,
    global_transforms: Query<(
        Option<&GlobalTransform>,
        Option<&bevy_transform::components::Transform>,
    )>,
) {
    for (
        entity,
        layout,
        target_camera,
        target_info,
        own_transform,
        own_local_transform,
        mut computed,
    ) in layouts.iter_mut()
    {
        let camera_entity = target_camera.and_then(ComputedUiTargetCamera::get);
        let Some(camera_entity) = camera_entity else {
            let next = ComputedScreenSpaceLayout {
                state: ScreenSpaceLayoutState::NoCamera,
                camera: None,
                ..*computed
            };
            if *computed != next {
                *computed = next;
            }
            warn_once!("Screen-space UI node {entity:?} has no target camera.");
            continue;
        };

        let Ok((camera, camera_global, camera_local, projection)) = cameras.get(camera_entity)
        else {
            let next = ComputedScreenSpaceLayout {
                state: ScreenSpaceLayoutState::NoCamera,
                camera: Some(camera_entity),
                ..*computed
            };
            if *computed != next {
                *computed = next;
            }
            warn_once!("Screen-space UI node {entity:?} targets missing camera {camera_entity:?}.");
            continue;
        };

        let Some(target_info) = target_info else {
            let next = ComputedScreenSpaceLayout {
                state: ScreenSpaceLayoutState::NoViewport,
                camera: Some(camera_entity),
                ..*computed
            };
            if *computed != next {
                *computed = next;
            }
            warn_once!(
                "Screen-space UI node {entity:?} has no render target information for camera \
                 {camera_entity:?}."
            );
            continue;
        };

        let viewport_size = target_info.physical_size().as_vec2();
        let scale_factor = target_info.scale_factor();

        let anchor = if let Some(world_position) = layout.world_position {
            Ok(world_position)
        } else if let Some(target) = layout.target {
            if target == entity {
                Ok(anchor_translation(own_transform, own_local_transform))
            } else {
                global_transforms
                    .get(target)
                    .map(|(global, local)| anchor_translation(global, local))
                    .map_err(|_| ScreenSpaceLayoutState::MissingAnchor)
            }
        } else {
            Ok(anchor_translation(own_transform, own_local_transform))
        };

        let world_position = match anchor {
            Ok(anchor) => anchor + layout.offset,
            Err(state) => {
                let next = ComputedScreenSpaceLayout {
                    state,
                    camera: Some(camera_entity),
                    ..*computed
                };
                if *computed != next {
                    *computed = next;
                }
                warn_once!("Screen-space UI node {entity:?} has a missing world-space anchor.");
                continue;
            }
        };

        let clip_from_view = usable_clip_from_view(camera, projection, viewport_size);
        let camera_transform = resolve_camera_transform(camera_global, camera_local);
        let projection = match project_world_to_screen(
            &camera_transform,
            clip_from_view,
            viewport_size,
            world_position,
        ) {
            Ok(projection) => projection,
            Err(error) => {
                let state = ScreenSpaceLayoutState::from_projection_error(error);
                let next = ComputedScreenSpaceLayout {
                    state,
                    camera: Some(camera_entity),
                    ..*computed
                };
                if *computed != next {
                    *computed = next;
                }
                warn_once!(
                    "Screen-space UI node {entity:?} degraded for camera {camera_entity:?}: {}.",
                    error.as_str()
                );
                continue;
            }
        };

        let screen_offset = if scale_factor.is_finite() {
            layout.screen_offset * scale_factor
        } else {
            Vec2::ZERO
        };
        if !screen_offset.is_finite() {
            let next = ComputedScreenSpaceLayout {
                state: ScreenSpaceLayoutState::InvalidAnchor,
                camera: Some(camera_entity),
                ..*computed
            };
            if *computed != next {
                *computed = next;
            }
            continue;
        }

        let position = projection.position + screen_offset;
        if !position.is_finite() {
            let next = ComputedScreenSpaceLayout {
                state: ScreenSpaceLayoutState::InvalidProjection,
                camera: Some(camera_entity),
                ..*computed
            };
            if *computed != next {
                *computed = next;
            }
            continue;
        }

        let next = ComputedScreenSpaceLayout {
            translation: position,
            screen_position: position,
            depth: projection.depth,
            state: if projection.is_on_screen {
                ScreenSpaceLayoutState::Valid
            } else {
                ScreenSpaceLayoutState::OffScreen
            },
            camera: Some(camera_entity),
            valid: projection.is_on_screen,
            has_position: true,
        };
        if *computed != next {
            *computed = next;
        }
    }
}

fn anchor_translation(
    global: Option<&GlobalTransform>,
    local: Option<&bevy_transform::components::Transform>,
) -> Vec3 {
    match (global, local) {
        (Some(global), Some(local))
            if *global == GlobalTransform::default() && local.translation != Vec3::ZERO =>
        {
            local.translation
        }
        (Some(global), _) => global.translation(),
        (None, Some(local)) => local.translation,
        (None, None) => Vec3::ZERO,
    }
}

fn resolve_camera_transform(
    global: Option<&GlobalTransform>,
    local: Option<&bevy_transform::components::Transform>,
) -> GlobalTransform {
    match (global, local) {
        (Some(global), Some(local))
            if *global == GlobalTransform::default()
                && *local != bevy_transform::components::Transform::IDENTITY =>
        {
            GlobalTransform::from(*local)
        }
        (Some(global), _) => *global,
        (None, Some(local)) => GlobalTransform::from(*local),
        (None, None) => GlobalTransform::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ComputedUiRenderTargetInfo, ComputedUiTargetCamera};
    use bevy_camera::{
        CameraProjection, ComputedCameraValues, OrthographicProjection, PerspectiveProjection,
        Projection, RenderTargetInfo, Viewport,
    };
    use bevy_ecs::system::RunSystemOnce;
    use bevy_math::UVec2;
    use bevy_transform::components::Transform;

    fn perspective(aspect_ratio: f32, fov: f32) -> Mat4 {
        let projection = PerspectiveProjection {
            fov,
            aspect_ratio,
            near: 0.1,
            far: 1000.0,
            ..Default::default()
        };
        projection.get_clip_from_view()
    }

    fn camera_looking_at(position: Vec3, target: Vec3) -> GlobalTransform {
        GlobalTransform::from(Transform::from_translation(position).looking_at(target, Vec3::Y))
    }

    #[test]
    fn projected_center_is_invariant_across_orientations_zooms_and_viewports() {
        let viewports = [Vec2::new(800.0, 600.0), Vec2::new(1920.0, 1080.0)];
        let zooms = [
            30.0_f32.to_radians(),
            45.0_f32.to_radians(),
            60.0_f32.to_radians(),
        ];

        for viewport in viewports {
            for fov in zooms {
                let clip_from_view = perspective(viewport.x / viewport.y, fov);
                for (yaw, pitch) in [
                    (0.0_f32, 0.0_f32),
                    (45.0_f32.to_radians(), 20.0_f32.to_radians()),
                    (135.0_f32.to_radians(), -35.0_f32.to_radians()),
                    (270.0_f32.to_radians(), 60.0_f32.to_radians()),
                ] {
                    let position = Vec3::new(
                        10.0 * pitch.cos() * yaw.sin(),
                        10.0 * pitch.sin(),
                        10.0 * pitch.cos() * yaw.cos(),
                    );
                    let camera_transform = camera_looking_at(position, Vec3::ZERO);
                    let projection = project_world_to_screen(
                        &camera_transform,
                        clip_from_view,
                        viewport,
                        Vec3::ZERO,
                    )
                    .unwrap();
                    assert!(projection.is_on_screen);
                    assert!(
                        projection.position.abs_diff_eq(viewport * 0.5, 1.0e-3),
                        "expected center {:?}, got {:?}",
                        viewport * 0.5,
                        projection.position
                    );
                }
            }
        }
    }

    #[test]
    fn projected_center_is_invariant_for_orthographic_zooms() {
        let viewport = Vec2::new(1280.0, 720.0);
        for scale in [0.5_f32, 1.0, 2.0] {
            let projection = OrthographicProjection {
                scaling_mode: bevy_camera::ScalingMode::WindowSize,
                scale,
                ..OrthographicProjection::default_2d()
            };
            let mut projection = projection;
            projection.update(viewport.x, viewport.y);
            let camera_transform = camera_looking_at(Vec3::new(3.0, 4.0, 10.0), Vec3::ZERO);
            let projected = project_world_to_screen(
                &camera_transform,
                projection.get_clip_from_view(),
                viewport,
                Vec3::ZERO,
            )
            .unwrap();
            assert!(projected.is_on_screen);
            assert!(projected.position.abs_diff_eq(viewport * 0.5, 1.0e-3));
        }
    }

    #[test]
    fn off_center_points_move_in_the_expected_direction() {
        let viewport = Vec2::new(1600.0, 900.0);
        let camera_transform = camera_looking_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO);
        let clip_from_view = perspective(viewport.x / viewport.y, 45.0_f32.to_radians());
        let center =
            project_world_to_screen(&camera_transform, clip_from_view, viewport, Vec3::ZERO)
                .unwrap()
                .position;
        let right = project_world_to_screen(
            &camera_transform,
            clip_from_view,
            viewport,
            Vec3::new(1.0, 0.0, 0.0),
        )
        .unwrap()
        .position;
        let up = project_world_to_screen(
            &camera_transform,
            clip_from_view,
            viewport,
            Vec3::new(0.0, 1.0, 0.0),
        )
        .unwrap()
        .position;
        assert!(right.x > center.x);
        assert!(up.y < center.y);
    }

    #[test]
    fn malformed_camera_data_returns_errors_without_panicking() {
        let viewport = Vec2::new(800.0, 600.0);
        let camera_transform = camera_looking_at(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0));
        let clip_from_view = perspective(viewport.x / viewport.y, 45.0_f32.to_radians());

        let nan_transform = GlobalTransform::from_translation(Vec3::NAN);
        assert_eq!(
            project_world_to_screen(&nan_transform, clip_from_view, viewport, Vec3::ZERO),
            Err(ScreenSpaceProjectionError::InvalidCameraTransform)
        );

        let nan_clip = Mat4::from_cols_array(&[f32::NAN; 16]);
        assert_eq!(
            project_world_to_screen(&camera_transform, nan_clip, viewport, Vec3::ZERO),
            Err(ScreenSpaceProjectionError::InvalidProjection)
        );

        assert_eq!(
            project_world_to_screen(&camera_transform, clip_from_view, Vec2::ZERO, Vec3::ZERO),
            Err(ScreenSpaceProjectionError::InvalidViewport)
        );
        assert_eq!(
            project_world_to_screen(
                &camera_transform,
                clip_from_view,
                viewport,
                Vec3::new(f32::NAN, 0.0, 0.0)
            ),
            Err(ScreenSpaceProjectionError::InvalidAnchor)
        );
        assert_eq!(
            project_world_to_screen(
                &camera_transform,
                clip_from_view,
                viewport,
                Vec3::new(0.0, 0.0, 10.0)
            ),
            Err(ScreenSpaceProjectionError::BehindCamera)
        );
    }

    #[test]
    fn zero_field_of_view_and_extreme_planes_degrade_safely() {
        let viewport = Vec2::new(800.0, 600.0);
        let camera_transform = camera_looking_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO);

        let zero_fov = perspective(viewport.x / viewport.y, 0.0);
        assert_eq!(
            project_world_to_screen(&camera_transform, zero_fov, viewport, Vec3::ZERO),
            Err(ScreenSpaceProjectionError::InvalidProjection)
        );

        for near in [0.0, f32::MIN_POSITIVE, f32::MAX] {
            for far in [0.0, f32::MIN_POSITIVE, f32::MAX] {
                let projection = PerspectiveProjection {
                    fov: 45.0_f32.to_radians(),
                    aspect_ratio: viewport.x / viewport.y,
                    near,
                    far,
                    ..Default::default()
                };
                let result = project_world_to_screen(
                    &camera_transform,
                    projection.get_clip_from_view(),
                    viewport,
                    Vec3::ZERO,
                );
                if let Ok(projection) = result {
                    assert!(projection.position.is_finite());
                    assert!(projection.depth.is_finite());
                }
            }
        }
    }

    #[test]
    fn computed_state_has_a_fixed_size() {
        assert!(size_of::<ComputedScreenSpaceLayout>() <= 64);
        assert!(size_of::<ScreenSpaceLayout>() <= 64);
    }

    #[test]
    fn concurrent_projection_queries_are_consistent() {
        let viewport = Vec2::new(1920.0, 1080.0);
        let clip_from_view = perspective(viewport.x / viewport.y, 45.0_f32.to_radians());
        let camera_transform = camera_looking_at(Vec3::new(10.0, 5.0, 4.0), Vec3::ZERO);
        let expected =
            project_world_to_screen(&camera_transform, clip_from_view, viewport, Vec3::ZERO)
                .unwrap();

        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(move || {
                    for _ in 0..1000 {
                        let actual = project_world_to_screen(
                            &camera_transform,
                            clip_from_view,
                            viewport,
                            Vec3::ZERO,
                        )
                        .unwrap();
                        assert_eq!(actual, expected);
                    }
                });
            }
        });
    }

    #[test]
    fn system_switches_cameras_and_keeps_last_valid_position_on_degrade() {
        let viewport = UVec2::new(1600, 900);
        let mut world = World::new();

        let make_camera = |translation: Vec3| {
            let clip_from_view =
                perspective(viewport.x as f32 / viewport.y as f32, 45.0_f32.to_radians());
            (
                Camera {
                    viewport: Some(Viewport {
                        physical_size: viewport,
                        ..Default::default()
                    }),
                    computed: ComputedCameraValues {
                        clip_from_view,
                        target_info: Some(RenderTargetInfo {
                            physical_size: viewport,
                            scale_factor: 1.0,
                        }),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                camera_looking_at(translation, Vec3::ZERO),
            )
        };

        let first_camera = world.spawn(make_camera(Vec3::new(0.0, 0.0, 10.0))).id();
        let second_camera = world.spawn(make_camera(Vec3::new(10.0, 0.0, 0.0))).id();

        let node = world
            .spawn((
                Node::default(),
                ScreenSpaceLayout::default(),
                ComputedUiTargetCamera {
                    camera: Some(first_camera),
                },
                ComputedUiRenderTargetInfo {
                    scale_factor: 1.0,
                    physical_size: viewport,
                },
                ComputedScreenSpaceLayout::default(),
            ))
            .id();

        world.run_system_once(update_screen_space_layout).unwrap();
        let computed = *world.get::<ComputedScreenSpaceLayout>(node).unwrap();
        assert!(computed.has_position());
        assert_eq!(computed.state, ScreenSpaceLayoutState::Valid);
        assert!(computed
            .translation
            .abs_diff_eq(Vec2::new(800.0, 450.0), 0.5));

        world.entity_mut(node).insert(ComputedUiTargetCamera {
            camera: Some(second_camera),
        });
        world.run_system_once(update_screen_space_layout).unwrap();
        let computed = *world.get::<ComputedScreenSpaceLayout>(node).unwrap();
        assert_eq!(computed.state, ScreenSpaceLayoutState::Valid);
        assert_eq!(computed.camera, Some(second_camera));
        assert!(computed
            .translation
            .abs_diff_eq(Vec2::new(800.0, 450.0), 0.5));

        let mut camera = world.get_mut::<Camera>(second_camera).unwrap();
        camera.computed.clip_from_view = Mat4::from_cols_array(&[f32::NAN; 16]);
        world.run_system_once(update_screen_space_layout).unwrap();
        let computed = *world.get::<ComputedScreenSpaceLayout>(node).unwrap();
        assert_eq!(computed.state, ScreenSpaceLayoutState::InvalidProjection);
        assert!(computed.has_position());
        assert!(computed
            .translation
            .abs_diff_eq(Vec2::new(800.0, 450.0), 0.5));

        world
            .entity_mut(node)
            .insert(ComputedUiTargetCamera { camera: None });
        world.run_system_once(update_screen_space_layout).unwrap();
        let computed = *world.get::<ComputedScreenSpaceLayout>(node).unwrap();
        assert_eq!(computed.state, ScreenSpaceLayoutState::NoCamera);
        assert!(computed.has_position());
    }

    #[test]
    fn system_uses_projection_component_when_computed_matrix_is_default() {
        let viewport = UVec2::new(800, 600);
        let mut world = World::new();
        let projection = Projection::Perspective(PerspectiveProjection {
            fov: 45.0_f32.to_radians(),
            aspect_ratio: viewport.x as f32 / viewport.y as f32,
            ..Default::default()
        });

        let camera = world
            .spawn((
                Camera {
                    viewport: Some(Viewport {
                        physical_size: viewport,
                        ..Default::default()
                    }),
                    computed: ComputedCameraValues {
                        target_info: Some(RenderTargetInfo {
                            physical_size: viewport,
                            scale_factor: 1.0,
                        }),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                projection,
                camera_looking_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO),
            ))
            .id();

        let node = world
            .spawn((
                Node::default(),
                ScreenSpaceLayout::default(),
                ComputedUiTargetCamera {
                    camera: Some(camera),
                },
                ComputedUiRenderTargetInfo {
                    scale_factor: 1.0,
                    physical_size: viewport,
                },
                ComputedScreenSpaceLayout::default(),
            ))
            .id();

        world.run_system_once(update_screen_space_layout).unwrap();
        let computed = *world.get::<ComputedScreenSpaceLayout>(node).unwrap();
        assert_eq!(computed.state, ScreenSpaceLayoutState::Valid);
        assert!(computed
            .translation
            .abs_diff_eq(Vec2::new(400.0, 300.0), 0.5));
    }

    #[test]
    fn system_reports_a_missing_anchor_target() {
        let viewport = UVec2::new(800, 600);
        let mut world = World::new();
        let camera = world
            .spawn((
                Camera {
                    viewport: Some(Viewport {
                        physical_size: viewport,
                        ..Default::default()
                    }),
                    computed: ComputedCameraValues {
                        clip_from_view: perspective(4.0 / 3.0, 45.0_f32.to_radians()),
                        target_info: Some(RenderTargetInfo {
                            physical_size: viewport,
                            scale_factor: 1.0,
                        }),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                camera_looking_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO),
            ))
            .id();
        let missing_target = world.spawn_empty().id();
        world.despawn(missing_target);

        let node = world
            .spawn((
                Node::default(),
                ScreenSpaceLayout::tracking(missing_target),
                ComputedUiTargetCamera {
                    camera: Some(camera),
                },
                ComputedUiRenderTargetInfo {
                    scale_factor: 1.0,
                    physical_size: viewport,
                },
                ComputedScreenSpaceLayout::default(),
            ))
            .id();

        world.run_system_once(update_screen_space_layout).unwrap();
        let computed = *world.get::<ComputedScreenSpaceLayout>(node).unwrap();
        assert_eq!(computed.state, ScreenSpaceLayoutState::MissingAnchor);
        assert!(!computed.has_position());
    }

    #[test]
    fn explicit_world_position_and_screen_offset_are_applied() {
        let viewport = UVec2::new(1000, 800);
        let mut world = World::new();
        let clip_from_view =
            perspective(viewport.x as f32 / viewport.y as f32, 45.0_f32.to_radians());
        let camera = world
            .spawn((
                Camera {
                    viewport: Some(Viewport {
                        physical_size: viewport,
                        ..Default::default()
                    }),
                    computed: ComputedCameraValues {
                        clip_from_view,
                        target_info: Some(RenderTargetInfo {
                            physical_size: viewport,
                            scale_factor: 2.0,
                        }),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                camera_looking_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO),
            ))
            .id();

        let node = world
            .spawn((
                Node::default(),
                ScreenSpaceLayout::at_world_position(Vec3::ZERO)
                    .with_screen_offset(Vec2::new(10.0, -5.0)),
                ComputedUiTargetCamera {
                    camera: Some(camera),
                },
                ComputedUiRenderTargetInfo {
                    scale_factor: 2.0,
                    physical_size: viewport,
                },
                ComputedScreenSpaceLayout::default(),
            ))
            .id();

        world.run_system_once(update_screen_space_layout).unwrap();
        let computed = *world.get::<ComputedScreenSpaceLayout>(node).unwrap();
        assert_eq!(computed.state, ScreenSpaceLayoutState::Valid);
        assert!(computed
            .translation
            .abs_diff_eq(Vec2::new(500.0 + 20.0, 400.0 - 10.0), 0.5));
    }
}
