//! Turns billboards (flame and glow cards) towards the camera.
//!
//! The converter writes the mode of each `NiBillboardNode` in the node's glTF extras; see
//! [`shared::billboard`]. Packs converted before that carry no mode, and their cards keep the
//! authored orientation.

use crate::{streaming::PendingAssetProfile, world::components::StreamingCamera};
use bevy::{gltf::GltfExtras, prelude::*, transform::TransformSystems};
use shared::billboard::{BILLBOARD_EXTRA, BillboardTurn};

/// The smallest turn worth writing, in radians: a tenth of a degree moves the edge of a card one
/// metre wide by under a millimetre.
const MIN_TURN: f32 = 0.0017;

/// A node that turns towards the camera.
#[derive(Component, Debug, Clone, Copy)]
struct Billboard {
    turn: BillboardTurn,
    /// The node's rotation in the model, from which every turn starts.
    authored: Quat,
}

/// The size of the model is still to be compared with the converted one, and a turned card would
/// change it.
#[derive(Component)]
struct Unchecked;

pub struct BillboardPlugin;

impl Plugin for BillboardPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            (tag_billboards, release_billboards, turn_billboards)
                .chain()
                .before(TransformSystems::Propagate),
        );
    }
}

type NewNodes<'w, 's> =
    Query<'w, 's, (Entity, &'static GltfExtras, &'static Transform), Added<GltfExtras>>;

fn tag_billboards(mut commands: Commands, nodes: NewNodes) {
    for (entity, extras, transform) in &nodes {
        if let Some(turn) = authored_turn(&extras.value) {
            let billboard = Billboard {
                turn,
                authored: transform.rotation,
            };
            commands.entity(entity).insert((billboard, Unchecked));
        }
    }
}

fn release_billboards(
    mut commands: Commands,
    waiting: Query<Entity, With<Unchecked>>,
    parents: Query<&ChildOf>,
    pending: Query<(), With<PendingAssetProfile>>,
) {
    for card in &waiting {
        let mut above = parents.iter_ancestors(card);
        if !above.any(|entity| pending.contains(entity)) {
            commands.entity(card).remove::<Unchecked>();
        }
    }
}

fn authored_turn(extras: &str) -> Option<BillboardTurn> {
    // Most nodes carry other extras; do not parse those.
    if !extras.contains(BILLBOARD_EXTRA) {
        return None;
    }
    // silent-ok: extras are free-form, and a node without a readable mode is no billboard.
    let extras: serde_json::Value = serde_json::from_str(extras).ok()?;
    BillboardTurn::from_mode(extras.get(BILLBOARD_EXTRA)?.as_u64()?)
}

type CheckedCard = (
    &'static Billboard,
    &'static ChildOf,
    &'static GlobalTransform,
    &'static InheritedVisibility,
    &'static mut Transform,
);

/// Turns every visible billboard. Camera and parent transforms are those of the last frame, so
/// a card trails a fast camera by one frame.
fn turn_billboards(
    camera: Query<&GlobalTransform, With<StreamingCamera>>,
    parents: Query<&GlobalTransform>,
    mut billboards: Query<CheckedCard, Without<Unchecked>>,
) {
    let Ok(camera) = camera.single() else {
        return;
    };
    for (billboard, parent, global, visible, mut transform) in &mut billboards {
        if !visible.get() {
            continue;
        }
        let Ok(parent) = parents.get(parent.parent()) else {
            continue;
        };
        // A mirrored parent shows its rotation behind a flip of the x axis. Flipping the card's own
        // rotation the same way keeps its face and its up axis where they belong.
        let mirrored = parent.affine().matrix3.determinant() < 0.0;
        let flip = |turn: Quat| {
            if mirrored {
                Quat::from_xyzw(turn.x, -turn.y, -turn.z, turn.w)
            } else {
                turn
            }
        };
        let parent = parent.rotation();
        let world = facing(
            billboard.turn,
            parent * flip(billboard.authored),
            global.translation(),
            camera,
        );
        let local = flip((parent.inverse() * world).normalize());
        if local.is_finite() && transform.rotation.angle_between(local) > MIN_TURN {
            transform.rotation = local;
        }
    }
}

/// The world rotation of a card that is authored at `rest`, seen from `camera`.
fn facing(turn: BillboardTurn, rest: Quat, position: Vec3, camera: &GlobalTransform) -> Quat {
    let against_view = -*camera.forward();
    let to_camera = (camera.translation() - position)
        .try_normalize()
        .unwrap_or(against_view);
    match turn {
        BillboardTurn::AboutUp => {
            let wanted = rest.inverse() * against_view;
            // Seen along its own up axis, a card has no side to show.
            if wanted.xz().length_squared() < 1e-6 {
                return rest;
            }
            rest * Quat::from_rotation_y(wanted.x.atan2(wanted.z))
        }
        BillboardTurn::FaceView => smallest_turn(rest, against_view),
        BillboardTurn::FaceCamera => smallest_turn(rest, to_camera),
        BillboardTurn::FaceViewUpright => upright(against_view, camera),
        BillboardTurn::FaceCameraUpright => upright(to_camera, camera),
    }
}

fn smallest_turn(rest: Quat, normal: Vec3) -> Quat {
    Quat::from_rotation_arc(rest * Vec3::Z, normal) * rest
}

fn upright(normal: Vec3, camera: &GlobalTransform) -> Quat {
    Transform::IDENTITY
        .looking_to(-normal, camera.up())
        .rotation
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The authored rotation of the hearth flames: up is the model's up, facing the model's -Y,
    /// below the converter's Creation-to-glTF basis.
    fn hearth() -> (Quat, Quat) {
        let basis = Quat::from_array(shared::coordinates::CREATION_TO_RUNTIME_ROTATION);
        (basis, Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))
    }

    fn app(mode: u16, camera: Transform) -> (App, Entity) {
        app_below(mode, camera, Vec3::ONE)
    }

    fn app_below(mode: u16, camera: Transform, scale: Vec3) -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin, BillboardPlugin));
        let world = app.world_mut();
        world.spawn((StreamingCamera, camera));
        let (basis, authored) = hearth();
        let parent = world
            .spawn((
                Transform::from_rotation(basis).with_scale(scale),
                InheritedVisibility::VISIBLE,
            ))
            .id();
        let card = world
            .spawn((
                Transform::from_rotation(authored),
                InheritedVisibility::VISIBLE,
                GltfExtras {
                    value: format!("{{\"{BILLBOARD_EXTRA}\":{mode}}}"),
                },
                ChildOf(parent),
            ))
            .id();
        // One frame places the camera and the parent, the next turns the card.
        app.update();
        app.update();
        (app, card)
    }

    fn axes(app: &App, card: Entity) -> (Vec3, Vec3) {
        let rotation = app.world().get::<GlobalTransform>(card).unwrap().rotation();
        (rotation * Vec3::Z, rotation * Vec3::Y)
    }

    fn close(a: Vec3, b: Vec3) -> bool {
        a.distance(b) < 0.01
    }

    #[test]
    fn a_flame_turns_about_its_up_axis_only() {
        for (x, z) in [(300.0, 0.0), (0.0, -300.0), (-200.0, 200.0)] {
            let eye = Vec3::new(x, 150.0, z);
            let (app, card) = app(
                1,
                Transform::from_translation(eye).looking_at(Vec3::ZERO, Vec3::Y),
            );
            let (normal, up) = axes(&app, card);
            assert!(close(up, Vec3::Y), "{up}");
            assert!(close(normal, Vec3::new(x, 0.0, z).normalize()), "{normal}");
        }
    }

    #[test]
    fn a_glow_faces_the_camera_from_every_side() {
        for eye in [Vec3::new(10.0, 300.0, 20.0), Vec3::new(-200.0, -50.0, 90.0)] {
            // The camera looks past the card: mode 3 goes by position, mode 0 by direction.
            let camera = Transform::from_translation(eye).looking_to(Vec3::X, Vec3::Y);
            let (by_position, card) = app(3, camera);
            assert!(close(axes(&by_position, card).0, eye.normalize()));
            let (by_direction, card) = app(0, camera);
            assert!(close(axes(&by_direction, card).0, Vec3::NEG_X));
            let (level, card) = app(4, camera);
            let (normal, up) = axes(&level, card);
            assert!(close(normal, eye.normalize()));
            assert!(up.y > 0.0, "{up}");
        }
    }

    #[test]
    fn a_card_below_a_mirrored_parent_still_faces_the_camera() {
        for scale in [Vec3::NEG_ONE, Vec3::new(1.0, -1.0, 1.0)] {
            for eye in [Vec3::new(300.0, 80.0, 20.0), Vec3::new(-50.0, 40.0, -300.0)] {
                let camera = Transform::from_translation(eye).looking_at(Vec3::ZERO, Vec3::Y);
                let (app, card) = app_below(3, camera, scale);
                // The matrix that is drawn, because a rotation cannot hold the mirror.
                let drawn = app.world().get::<GlobalTransform>(card).unwrap().affine();
                let normal = drawn.transform_vector3(Vec3::Z);
                assert!(close(normal, eye.normalize()), "{scale}: {normal}");
            }
        }
    }

    #[test]
    fn a_card_waits_until_the_size_of_its_model_is_checked() {
        let (mut app, card) = app(3, Transform::from_xyz(300.0, 20.0, 0.0));
        let world = app.world_mut();
        let model = world.get::<ChildOf>(card).unwrap().parent();
        world
            .entity_mut(model)
            .insert(PendingAssetProfile::test_actor());
        world.get_mut::<Transform>(card).unwrap().rotation = hearth().1;
        world.entity_mut(card).insert(Unchecked);
        app.update();
        let rotation = |app: &App| app.world().get::<Transform>(card).unwrap().rotation;
        assert_eq!(rotation(&app), hearth().1);
        app.world_mut()
            .entity_mut(model)
            .remove::<PendingAssetProfile>();
        app.update();
        assert_ne!(rotation(&app), hearth().1);
    }

    #[test]
    fn unknown_modes_and_other_extras_keep_the_authored_rotation() {
        let (app, card) = app(5, Transform::from_xyz(300.0, 0.0, 0.0));
        let rotation = app.world().get::<Transform>(card).unwrap().rotation;
        assert_eq!(rotation, hearth().1);
        assert_eq!(authored_turn("{\"other\":1}"), None);
        assert_eq!(authored_turn("mudcrabBillboard"), None);
    }

    #[test]
    fn a_still_camera_leaves_the_transforms_unchanged() {
        let (mut app, card) = app(3, Transform::from_xyz(300.0, 20.0, 0.0));
        app.update();
        app.world_mut().clear_trackers();
        app.update();
        let transform = app.world().entity(card).get_ref::<Transform>().unwrap();
        assert!(!transform.is_changed());
    }
}
