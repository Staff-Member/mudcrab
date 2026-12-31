//! Drops the retained draw lists of a camera that is not being drawn.
//!
//! Bevy keeps each view's draw lists between frames and changes them by what became visible or
//! invisible since the last frame. A camera whose target has no pixels, as when its window is
//! minimised, is not extracted: it loses its record of what was visible but keeps its draw lists.
//! Whatever is unloaded meanwhile is then never taken out of them. Once the window is back, those
//! entries draw with instance slots that now belong to other meshes, which fills the screen with
//! torn geometry. Bevy already drops the lists of an inactive camera, so this does the same for a
//! camera that was not extracted. The lists are built afresh when it returns.

use bevy::{
    core_pipeline::{
        core_3d::{AlphaMask3d, Opaque3d, Transparent3d},
        deferred::{AlphaMask3dDeferred, Opaque3dDeferred},
        prepass::{AlphaMask3dPrepass, Opaque3dPrepass},
    },
    pbr::Transmissive3d,
    platform::collections::HashSet,
    prelude::*,
    render::{
        Render, RenderApp, RenderSystems,
        render_phase::{
            BinnedPhaseItem, SortedPhaseItem, ViewBinnedRenderPhases, ViewSortedRenderPhases,
        },
        view::{ExtractedView, RetainedViewEntity},
    },
};

pub struct UndrawnViewsPlugin;

impl Plugin for UndrawnViewsPlugin {
    fn build(&self, app: &mut App) {
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app.add_systems(
            Render,
            (
                drop_undrawn_binned::<Opaque3d>,
                drop_undrawn_binned::<AlphaMask3d>,
                drop_undrawn_binned::<Opaque3dPrepass>,
                drop_undrawn_binned::<AlphaMask3dPrepass>,
                drop_undrawn_binned::<Opaque3dDeferred>,
                drop_undrawn_binned::<AlphaMask3dDeferred>,
                drop_undrawn_sorted::<Transmissive3d>,
                drop_undrawn_sorted::<Transparent3d>,
            )
                .after(RenderSystems::ExtractCommands)
                .before(RenderSystems::PrepareMeshes),
        );
    }
}

fn drawn(views: &Query<&ExtractedView>) -> HashSet<RetainedViewEntity> {
    views.iter().map(|view| view.retained_view_entity).collect()
}

fn drop_undrawn_binned<T: BinnedPhaseItem>(
    views: Query<&ExtractedView>,
    phases: Option<ResMut<ViewBinnedRenderPhases<T>>>,
) {
    if let Some(mut phases) = phases {
        let drawn = drawn(&views);
        phases.retain(|view, _| drawn.contains(view));
    }
}

fn drop_undrawn_sorted<T: SortedPhaseItem>(
    views: Query<&ExtractedView>,
    phases: Option<ResMut<ViewSortedRenderPhases<T>>>,
) {
    if let Some(mut phases) = phases {
        let drawn = drawn(&views);
        phases.retain(|view, _| drawn.contains(view));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::render::{
        batching::gpu_preprocessing::GpuPreprocessingMode, render_resource::TextureFormat,
    };

    fn extracted(view: RetainedViewEntity) -> ExtractedView {
        ExtractedView {
            retained_view_entity: view,
            clip_from_view: Mat4::IDENTITY,
            world_from_view: GlobalTransform::IDENTITY,
            clip_from_world: None,
            target_format: TextureFormat::Rgba8UnormSrgb,
            viewport: UVec4::new(0, 0, 1, 1),
            color_grading: default(),
            invert_culling: false,
        }
    }

    /// Reopening a minimised window used to fill the screen with torn geometry.
    #[test]
    fn a_view_that_is_not_drawn_keeps_no_draw_lists() {
        let mut app = App::new();
        app.init_resource::<ViewBinnedRenderPhases<Opaque3d>>()
            .init_resource::<ViewSortedRenderPhases<Transparent3d>>()
            .add_systems(
                Update,
                (
                    drop_undrawn_binned::<Opaque3d>,
                    drop_undrawn_sorted::<Transparent3d>,
                    // A profile without a phase has no such resource.
                    drop_undrawn_binned::<AlphaMask3d>,
                ),
            );
        let [drawn, minimised] = [(); 2].map(|()| {
            let camera = app.world_mut().spawn_empty().id();
            RetainedViewEntity::new(camera.into(), None, 0)
        });
        for view in [drawn, minimised] {
            app.world_mut()
                .resource_mut::<ViewBinnedRenderPhases<Opaque3d>>()
                .prepare_for_new_frame(view, GpuPreprocessingMode::Culling);
            app.world_mut()
                .resource_mut::<ViewSortedRenderPhases<Transparent3d>>()
                .prepare_for_new_frame(view);
        }
        app.world_mut().spawn(extracted(drawn));
        app.update();
        let binned = app.world().resource::<ViewBinnedRenderPhases<Opaque3d>>();
        let sorted = app
            .world()
            .resource::<ViewSortedRenderPhases<Transparent3d>>();
        assert!(binned.contains_key(&drawn) && sorted.contains_key(&drawn));
        assert!(!binned.contains_key(&minimised) && !sorted.contains_key(&minimised));
    }
}
