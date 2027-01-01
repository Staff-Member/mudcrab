//! Holds the screen black after the start until the cells around the player are drawn.
//!
//! Without it the first frames show the distant stand-ins (flat trees, coarse ground) right beside
//! the camera, because the full models are still loading. A load door hides the same moment
//! behind its own black screen (`door_crossing.rs`); this uses the same readiness check.

use crate::{
    config::EngineConfig,
    door_crossing::{FADE_SECONDS, LandingAssets, SETTLE_FRAMES},
    physics::WalkSpawnHold,
    streaming::{
        ActiveSpace, PendingUnder, RenderOrigin, StreamingWorld, lod::LodStreaming, window_center,
    },
    world::{components::StreamingCamera, database::CellKey},
};
use bevy::{prelude::*, render::render_asset::RenderAssetBytesPerFrame};

/// How many cells to each side of the player's own must be drawn before the picture appears.
const COVER_RADIUS: i32 = 1;
/// The longest the start stays black. A cell that never becomes ready must not hide the game.
const COVER_TIMEOUT_SECONDS: f32 = 20.0;
/// How long the start stays black for the distant land alone, once the nearest cells are drawn. A
/// cell at the edge of the grid that never loads keeps some of it raised for good.
const DISTANT_LAND_SECONDS: f32 = 3.0;

/// The first thing the start still waits for.
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code, reason = "the fields are read through Debug, in the log")]
enum Blocker {
    /// There is no camera yet.
    Camera,
    /// A near cell is not loaded.
    Cell(CellKey),
    /// Models or surfaces of a near cell are not finished.
    Parts { cell: CellKey, count: usize },
    /// Files of a near cell are still loading.
    Files {
        cell: CellKey,
        count: usize,
        first: Option<String>,
    },
    /// The player has nothing to stand on yet.
    Footing,
    /// Distant land still shows through the near land.
    DistantLand,
}

/// The state of the black screen at the start.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub(crate) enum StartupCover {
    /// Black, waiting for the nearest cells.
    Holding {
        waited: f32,
        ready_frames: u32,
        land_waited: f32,
    },
    /// The picture is appearing.
    Fading { elapsed: f32 },
    /// The start is over.
    Done,
}

impl Default for StartupCover {
    fn default() -> Self {
        Self::Holding {
            waited: 0.0,
            ready_frames: 0,
            land_waited: 0.0,
        }
    }
}

/// Something else decides when the world appears.
#[derive(Message, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum HoldStart {
    /// It stays black.
    Black,
    /// Something else hides the world.
    Hidden,
    /// It appears as soon as it is ready.
    #[default]
    Over,
}

impl StartupCover {
    /// Whether nothing but black is on the screen.
    pub(crate) fn is_black(&self) -> bool {
        matches!(self, Self::Holding { .. })
    }

    /// The next state after `delta` seconds, given what the start still waits for.
    fn advance(self, delta: f32, blocker: Option<&Blocker>) -> Self {
        match self {
            Self::Holding {
                waited,
                ready_frames,
                land_waited,
            } => {
                let waited = waited + delta;
                let land_waited = match blocker {
                    Some(Blocker::DistantLand) => land_waited + delta,
                    _ => land_waited,
                };
                let ready_frames = if blocker.is_none() {
                    ready_frames + 1
                } else {
                    0
                };
                if ready_frames >= SETTLE_FRAMES
                    || land_waited >= DISTANT_LAND_SECONDS
                    || waited >= COVER_TIMEOUT_SECONDS
                {
                    Self::Fading { elapsed: 0.0 }
                } else {
                    Self::Holding {
                        waited,
                        ready_frames,
                        land_waited,
                    }
                }
            }
            Self::Fading { elapsed } if elapsed + delta < FADE_SECONDS => Self::Fading {
                elapsed: elapsed + delta,
            },
            Self::Fading { .. } | Self::Done => Self::Done,
        }
    }

    fn alpha(self) -> f32 {
        match self {
            Self::Holding { .. } => 1.0,
            Self::Fading { elapsed } => (1.0 - elapsed / FADE_SECONDS).clamp(0.0, 1.0),
            Self::Done => 0.0,
        }
    }
}

/// Run condition: the player cannot move while the start is black.
pub(crate) fn startup_uncovered(cover: Option<Res<StartupCover>>) -> bool {
    cover.is_none_or(|cover| !cover.is_black())
}

/// The full-screen black node of the start.
#[derive(Component)]
struct StartupOverlay;

pub struct StartupCoverPlugin;

impl Plugin for StartupCoverPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<StartupCover>()
            .add_message::<HoldStart>()
            .add_systems(Startup, spawn_overlay)
            // After the streaming chain in `Update`, so the pending counts are this frame's.
            .add_systems(
                PostUpdate,
                drive_startup_cover.run_if(|cover: Res<StartupCover>| *cover != StartupCover::Done),
            );
    }
}

fn spawn_overlay(mut commands: Commands) {
    commands.spawn((
        Name::new("Startup cover"),
        StartupOverlay,
        Node {
            position_type: PositionType::Absolute,
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            ..default()
        },
        BackgroundColor(Color::BLACK),
        // One below the door fade, which must be able to cover this too.
        GlobalZIndex(i32::MAX - 2),
    ));
}

/// The cells that must be drawn: the interior the game started in, or the squares around `center`.
fn nearest_cells(
    space: &ActiveSpace,
    worldspace_id: u32,
    center: IVec2,
    radius: i32,
) -> Vec<CellKey> {
    if let Some(cell) = space.interior {
        return vec![CellKey::Interior(cell)];
    }
    let worldspace_id = space.exterior_worldspace(worldspace_id);
    let mut cells: Vec<IVec2> = (-radius..=radius)
        .flat_map(|y| (-radius..=radius).map(move |x| IVec2::new(x, y)))
        .collect();
    // The player's own cell first: the check stops at the first cell that is not ready.
    cells.sort_by_key(|offset| offset.length_squared());
    cells
        .into_iter()
        .map(|offset| CellKey::Exterior {
            worldspace_id,
            grid_x: center.x + offset.x,
            grid_y: center.y + offset.y,
        })
        .collect()
}

/// What `key` still waits for; `None` when it is drawn, or failed and never will be.
fn cell_blocker(
    key: CellKey,
    streaming: &StreamingWorld,
    pending: &PendingUnder,
    assets: &LandingAssets,
) -> Option<Blocker> {
    if streaming.is_failed(key) {
        return None;
    }
    let Some(root) = streaming.resident_root(key) else {
        return Some(Blocker::Cell(key));
    };
    let count = pending.count(root);
    if count > 0 {
        return Some(Blocker::Parts { cell: key, count });
    }
    let (count, first) = assets.waiting_under(root);
    (count > 0).then_some(Blocker::Files {
        cell: key,
        count,
        first,
    })
}

#[allow(clippy::too_many_arguments)]
fn drive_startup_cover(
    time: Res<Time<Real>>,
    config: Res<EngineConfig>,
    space: Option<Res<ActiveSpace>>,
    origin: Res<RenderOrigin>,
    streaming: Res<StreamingWorld>,
    walk_hold: Option<Res<WalkSpawnHold>>,
    lod: Option<Res<LodStreaming>>,
    camera: Query<&Transform, With<StreamingCamera>>,
    assets: LandingAssets,
    pending: PendingUnder,
    mut upload_budget: Option<ResMut<RenderAssetBytesPerFrame>>,
    (mut cover, mut holds, mut held): (
        ResMut<StartupCover>,
        MessageReader<HoldStart>,
        Local<HoldStart>,
    ),
    mut overlay: Query<(Entity, &mut BackgroundColor), With<StartupOverlay>>,
    mut commands: Commands,
) {
    let blocker = if cover.is_black() {
        let walk_waits = walk_hold.is_some_and(|hold| hold.is_active());
        camera.single().map_or(Some(Blocker::Camera), |camera| {
            // silent-ok: a run without the resource is in the configured exterior worldspace
            let space = space.as_deref().copied().unwrap_or_default();
            let center = window_center(&config, camera.translation, origin.0);
            let radius = COVER_RADIUS.min(config.stream_radius);
            nearest_cells(&space, config.worldspace_id, center, radius)
                .into_iter()
                .find_map(|key| cell_blocker(key, &streaming, &pending, &assets))
                .or_else(|| walk_waits.then_some(Blocker::Footing))
                .or_else(|| {
                    let lowered = space.interior.is_some()
                        || config.stream_radius < 0
                        || lod.is_none_or(|lod| {
                            lod.land_is_lowered_around(center, config.stream_radius)
                        });
                    (!lowered).then_some(Blocker::DistantLand)
                })
        })
    } else {
        None
    };
    if let Some(last) = holds.read().last() {
        *held = *last;
    }
    if *held != HoldStart::Over {
        // The world loads on behind it, and the wait for it begins anew afterwards.
        *cover = StartupCover::default();
        if let Some(budget) = &mut upload_budget {
            budget.max_bytes = None;
        }
        for (_, mut colour) in &mut overlay {
            colour.0 = match *held {
                HoldStart::Hidden => Color::NONE,
                HoldStart::Black | HoldStart::Over => Color::BLACK,
            };
        }
        return;
    }
    let next = cover.advance(time.delta_secs(), blocker.as_ref());
    // Nobody sees a slow frame behind the black picture, so everything uploads at once until then.
    if cover.is_black()
        && let Some(budget) = &mut upload_budget
    {
        budget.max_bytes = if next.is_black() {
            None
        } else {
            config.max_upload_bytes_per_frame()
        };
    }
    if cover.is_black() && !next.is_black() {
        let seconds = time.elapsed_secs();
        match blocker {
            None => info!(
                seconds,
                "startup: the nearest cells are drawn; the picture appears"
            ),
            Some(blocker) => warn!(
                seconds,
                ?blocker,
                "startup: not everything was ready in time; the picture appears anyway"
            ),
        }
    }
    *cover = next;
    for (entity, mut colour) in &mut overlay {
        if next == StartupCover::Done {
            commands.entity(entity).despawn();
        } else {
            colour.0 = Color::srgba(0.0, 0.0, 0.0, next.alpha());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_stays_black_until_the_nearest_cells_settled() {
        let mut cover = StartupCover::default();
        cover = cover.advance(0.1, Some(&Blocker::Footing));
        cover = cover.advance(0.1, None);
        assert!(cover.is_black(), "one ready frame is not enough");
        cover = cover.advance(0.1, Some(&Blocker::Footing));
        cover = cover.advance(0.1, None);
        assert!(
            cover.is_black(),
            "a frame that is not ready starts the count again"
        );
        cover = cover.advance(0.1, None);
        assert!(!cover.is_black());
        assert_eq!(cover.alpha(), 1.0, "the fade starts from black");
        cover = cover.advance(FADE_SECONDS / 2.0, None);
        assert!(cover.alpha() > 0.0 && cover.alpha() < 1.0);
        assert_eq!(cover.advance(FADE_SECONDS, None), StartupCover::Done);
    }

    #[test]
    fn a_cell_that_never_loads_does_not_hide_the_game() {
        let cover = StartupCover::default().advance(COVER_TIMEOUT_SECONDS, Some(&Blocker::Footing));
        assert_eq!(cover, StartupCover::Fading { elapsed: 0.0 });
    }

    #[test]
    fn distant_land_holds_the_picture_only_briefly() {
        let land = Some(&Blocker::DistantLand);
        let cover = StartupCover::default().advance(DISTANT_LAND_SECONDS / 2.0, land);
        assert!(cover.is_black());
        assert!(!cover.advance(DISTANT_LAND_SECONDS / 2.0, land).is_black());
    }

    #[test]
    fn the_nearest_cells_are_the_interior_or_the_squares_around_the_player() {
        let interior = ActiveSpace {
            interior: Some(7),
            ..default()
        };
        assert_eq!(
            nearest_cells(&interior, 60, IVec2::ZERO, 1),
            [CellKey::Interior(7)]
        );
        let outside = nearest_cells(&ActiveSpace::default(), 60, IVec2::new(5, -12), 1);
        assert_eq!(outside.len(), 9);
        assert_eq!(
            outside[0],
            CellKey::Exterior {
                worldspace_id: 60,
                grid_x: 5,
                grid_y: -12
            }
        );
    }
}
