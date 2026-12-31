//! Keeps the sun's shadow maps still on the ground while the sun turns.
//!
//! Bevy snaps every cascade to whole texels of a grid, so that a moving camera does not make the
//! edges of shadows crawl. It counts that grid from the origin of the world. The sun turns a little
//! in every frame, and the grid turns with it around that origin: thousands of units away the whole
//! grid slides over the ground by several texels a second, and thin shadows flicker.
//!
//! [`anchor_sun_shadow_grid`] turns the grid around the place that the camera looks at instead, and
//! carries it along unchanged when the camera moves. What is left is the slide that the turn itself
//! causes over the short distance from that place.

use crate::world::components::CELL_SIZE;
use bevy::{
    light::{Cascades, cascade::Cascade},
    platform::collections::HashMap,
    prelude::*,
};

/// How far ahead of the camera the grid turns, in game units: the nearby ground, where a texel looks
/// largest.
const PIVOT_DISTANCE: f32 = 250.0;

/// The grid of one cascade as it lay in the last frame: its lines run through `pivot + offset`.
#[derive(Clone, Copy)]
pub(crate) struct Grid {
    pivot: Vec3,
    right: Vec3,
    up: Vec3,
    /// Along `right` and `up`, in game units.
    offset: Vec2,
    texel_size: f32,
}

impl Grid {
    /// The same lines, turned to the axes of `cascade` around `pivot`.
    fn carried(self, pivot: Vec3, cascade: &Cascade) -> Self {
        let texel_size = cascade.texel_size;
        let mut moved = pivot - self.pivot;
        // A move of the render origin shifts the camera by whole cells, and the ground with it.
        moved -= (moved / CELL_SIZE).round() * CELL_SIZE;
        let offset = self.offset - Vec2::new(self.right.dot(moved), self.up.dot(moved));
        let offset = if self.texel_size == texel_size {
            offset - (offset / texel_size).round() * texel_size
        } else {
            Vec2::ZERO
        };
        Self {
            pivot,
            right: cascade.world_from_cascade.x_axis.truncate(),
            up: cascade.world_from_cascade.y_axis.truncate(),
            offset,
            texel_size,
        }
    }

    /// Moves `cascade` by at most half a texel onto these lines.
    fn snap(&self, cascade: &mut Cascade) {
        let back = cascade.world_from_cascade.z_axis.truncate();
        let centre = cascade.world_from_cascade.w_axis.truncate();
        let to_grid = |axis: Vec3, offset: f32| {
            let texels = (axis.dot(centre - self.pivot) - offset) / self.texel_size;
            (texels.round() - texels) * self.texel_size
        };
        let centre = centre
            + self.right * to_grid(self.right, self.offset.x)
            + self.up * to_grid(self.up, self.offset.y);
        cascade.world_from_cascade.w_axis = centre.extend(1.0);
        // The inverse of a turn and a shift, written out: a general inverse is less exact.
        let turn = Mat3::from_cols(self.right, self.up, back).transpose();
        let cascade_from_world = Mat4::from_cols_array_2d(&[
            turn.x_axis.extend(0.0).to_array(),
            turn.y_axis.extend(0.0).to_array(),
            turn.z_axis.extend(0.0).to_array(),
            (turn * -centre).extend(1.0).to_array(),
        ]);
        cascade.clip_from_world = cascade.clip_from_cascade * cascade_from_world;
    }
}

/// Snaps each cascade to its own carried grid. Runs between Bevy's own cascades and the frusta made
/// from them.
pub(crate) fn anchor_sun_shadow_grid(
    cameras: Query<&GlobalTransform, With<Camera>>,
    mut lights: Query<(Entity, &mut Cascades), With<crate::sun::SunLight>>,
    mut grids: Local<HashMap<(Entity, Entity, usize), Grid>>,
) {
    let last = std::mem::take(&mut *grids);
    for (light, mut cascades) in &mut lights {
        for (camera, cascades) in &mut cascades.cascades {
            let Ok(place) = cameras.get(*camera) else {
                continue;
            };
            let pivot = place.translation() + place.forward() * PIVOT_DISTANCE;
            for (index, cascade) in cascades.iter_mut().enumerate() {
                let key = (light, *camera, index);
                let grid = last
                    .get(&key)
                    .copied()
                    .unwrap_or(Grid {
                        pivot,
                        right: Vec3::ZERO,
                        up: Vec3::ZERO,
                        offset: Vec2::ZERO,
                        texel_size: cascade.texel_size,
                    })
                    .carried(pivot, cascade);
                grid.snap(cascade);
                grids.insert(key, grid);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::light::{
        CascadeShadowConfigBuilder, DirectionalLightShadowMap,
        cascade::build_directional_light_cascades,
    };

    const MAP: usize = 4096;

    /// Where a place on the ground falls on the first cascade's grid, in texels.
    fn texel(app: &mut App, place: Vec3) -> Vec2 {
        let world = app.world_mut();
        let cascades = world.query::<&Cascades>().single(world).unwrap();
        let cascade = &cascades.cascades.values().next().unwrap()[0];
        cascade.clip_from_world.project_point3(place).xy() * 0.5 * MAP as f32
    }

    /// The part of a move that is no whole number of texels: what makes an edge look different.
    fn off_grid(from: Vec2, to: Vec2) -> f32 {
        let moved = to - from;
        (moved - moved.round()).abs().max_element()
    }

    fn app(anchored: bool, camera: Vec3, sun: Quat) -> (App, Entity, Entity) {
        let mut app = App::new();
        app.insert_resource(DirectionalLightShadowMap { size: MAP })
            .add_systems(Update, build_directional_light_cascades);
        if anchored {
            app.add_systems(
                Update,
                anchor_sun_shadow_grid.after(build_directional_light_cascades),
            );
        }
        let at = |transform: Transform| (transform, GlobalTransform::from(transform));
        let camera = app
            .world_mut()
            .spawn((
                Camera::default(),
                Projection::Perspective(PerspectiveProjection::default()),
                at(Transform::from_translation(camera)),
            ))
            .id();
        let light = app
            .world_mut()
            .spawn((
                crate::sun::SunLight,
                DirectionalLight {
                    shadow_maps_enabled: true,
                    ..default()
                },
                CascadeShadowConfigBuilder {
                    num_cascades: 2,
                    first_cascade_far_bound: 1030.0,
                    maximum_distance: 10_000.0,
                    ..default()
                }
                .build(),
                Cascades::default(),
                at(Transform::from_rotation(sun)),
            ))
            .id();
        app.update();
        (app, camera, light)
    }

    /// The sun's rotation after some seconds of play: 20 game seconds for each, 15 degrees an hour.
    fn sun(seconds: f32) -> Quat {
        Quat::from_rotation_y(0.4)
            * Quat::from_rotation_x(-0.9 - (seconds * 20.0 / 3600.0 * 15.0).to_radians())
    }

    #[test]
    fn the_grid_stays_on_the_ground_while_the_sun_turns() {
        // Far from every round number, where a grid of fixed points would still slide.
        let eye = Vec3::new(9200.0, 1000.0, -7100.0);
        let ground = eye + Vec3::new(20.0, -120.0, -200.0);
        let slide = |anchored| {
            let (mut app, _, light) = app(anchored, eye, sun(0.0));
            let mut worst = 0.0_f32;
            let mut before = texel(&mut app, ground);
            for frame in 1..=60 {
                app.world_mut()
                    .entity_mut(light)
                    .insert(GlobalTransform::from_rotation(sun(frame as f32 / 60.0)));
                app.update();
                let now = texel(&mut app, ground);
                worst = worst.max(off_grid(before, now));
                before = now;
            }
            worst
        };
        let (bevy, anchored) = (slide(false), slide(true));
        assert!(bevy > 0.1, "the world's origin moves the grid: {bevy}");
        assert!(anchored < bevy / 10.0, "{anchored} against {bevy}");
    }

    #[test]
    fn a_moving_camera_keeps_the_grid_and_the_matrices_agree() {
        let eye = Vec3::new(9000.0, 300.0, -7000.0);
        let ground = eye + Vec3::new(20.0, -120.0, -200.0);
        let (mut app, camera, _) = app(true, eye, sun(0.0));
        let before = texel(&mut app, ground);
        app.world_mut()
            .entity_mut(camera)
            .insert(GlobalTransform::from_translation(
                eye + Vec3::new(33.3, 4.0, -71.7),
            ));
        app.update();
        let now = texel(&mut app, ground);
        assert!(now.distance(before) > 1.0, "the map follows the camera");
        assert!(off_grid(before, now) < 0.02);

        // The render origin moves by a cell: everything shifts, and the grid with it.
        let cell = Vec3::new(CELL_SIZE, 0.0, -CELL_SIZE);
        app.world_mut()
            .entity_mut(camera)
            .insert(GlobalTransform::from_translation(
                eye + Vec3::new(33.3, 4.0, -71.7) - cell,
            ));
        app.update();
        assert!(off_grid(now, texel(&mut app, ground - cell)) < 0.02);

        let world = app.world_mut();
        let cascades = world.query::<&Cascades>().single(world).unwrap();
        for cascade in cascades.cascades.values().flatten() {
            let there = cascade.clip_from_world.project_point3(ground);
            let general = cascade.clip_from_cascade * cascade.world_from_cascade.inverse();
            assert!(there.distance(general.project_point3(ground)) < 1.0e-3);
        }
    }
}
