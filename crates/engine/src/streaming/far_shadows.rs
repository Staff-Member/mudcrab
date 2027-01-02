//! Sun shadows on and from distant land, objects and trees.
//!
//! Skyrim keeps all of them out of its sun shadows, and ends those before the distance starts. With
//! [`crate::config::FarView::sun_shadow_radius`] the shadows reach them: distant land and objects
//! are shaded, and distant objects and trees cast shadows. Trees are crossed pictures, which would
//! shade each other in stripes, so they are not shaded. The maps are coarse out there, which hardly
//! shows.

use super::{
    lod::terrain_batching::LandMesh, lod_object_material::ObjectMaterial, lod_trees::LodTreeRoot,
};
use crate::config::EngineConfig;
use bevy::{
    light::{NotShadowCaster, NotShadowReceiver},
    prelude::*,
};

type Shaded = (
    With<NotShadowReceiver>,
    Or<(With<LandMesh>, With<MeshMaterial3d<ObjectMaterial>>)>,
);
type Shading = (
    With<NotShadowCaster>,
    Or<(With<LodTreeRoot>, With<MeshMaterial3d<ObjectMaterial>>)>,
);

/// Takes off the marks that keep new distant meshes out of the sun shadows.
pub(super) fn join_sun_shadows(
    mut commands: Commands,
    config: Res<EngineConfig>,
    shaded: Query<Entity, Shaded>,
    shading: Query<Entity, Shading>,
) {
    if config.far_view().sun_shadow_radius == 0 || config.is_acceptance_picture() {
        return;
    }
    for mesh in &shaded {
        commands.entity(mesh).try_remove::<NotShadowReceiver>();
    }
    for mesh in &shading {
        commands.entity(mesh).try_remove::<NotShadowCaster>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::FarView;

    #[test]
    fn distant_things_join_the_shadows_unless_the_distance_is_skyrims() {
        let marked = |far_view| {
            let mut app = App::new();
            app.insert_resource(EngineConfig {
                far_view,
                ..default()
            })
            .add_systems(Update, join_sun_shadows);
            let marks = (NotShadowCaster, NotShadowReceiver);
            let object = MeshMaterial3d::<ObjectMaterial>(Handle::default());
            let meshes = [
                app.world_mut().spawn((LandMesh, marks.clone())).id(),
                app.world_mut().spawn((object, marks.clone())).id(),
                app.world_mut().spawn(marks).id(),
            ];
            app.update();
            meshes.map(|mesh| {
                let mesh = app.world().entity(mesh);
                let casts = !mesh.contains::<NotShadowCaster>();
                (casts, !mesh.contains::<NotShadowReceiver>())
            })
        };
        assert_eq!(
            marked(FarView::default()),
            [(false, true), (true, true), (false, false)]
        );
        assert_eq!(marked(FarView::SKYRIM), [(false, false); 3]);
    }
}
