//! Shows where the player is: a line in the corner of the screen, the same line in the log, and a
//! small file that another program can read while the game runs.
//!
//! The numbers are Skyrim's own: x is east, y is north and z is up. A picture of the game then says
//! which place it shows. `Coordinates off` hides the line.

use crate::{
    config::EngineConfig,
    console::{AppConsoleExt, ConsoleCommand},
    physics::{CursorCapture, LookIntent},
    streaming::{ActiveSpace, RenderOrigin},
    world::components::{CELL_SIZE, StreamingCamera},
};
use bevy::{prelude::*, text::FontSize, time::Real};
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

/// How often a changed place goes to the log and the file.
const REPORT_EVERY: Duration = Duration::from_secs(2);
/// The file's name, in the folder for temporary files.
const FILE_NAME: &str = "mudcrab-position.txt";

pub(crate) struct CoordinatesPlugin;

impl Plugin for CoordinatesPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Coordinates {
            shown: true,
            file: Some(std::env::temp_dir().join(FILE_NAME)),
            reported: String::new(),
        })
        .add_systems(Startup, spawn_line)
        .add_systems(Update, (update_line, report).chain())
        .add_console_command(ConsoleCommand::new(
            "Coordinates",
            "Coordinates <on|off>",
            "show or hide where the player is",
            |world, args| {
                let shown = match args {
                    ["on"] => true,
                    ["off"] => false,
                    _ => return Err("usage: Coordinates <on|off>".into()),
                };
                world.resource_mut::<Coordinates>().shown = shown;
                Ok(format!("coordinates are {}", args[0]))
            },
        ));
    }
}

#[derive(Resource)]
struct Coordinates {
    shown: bool,
    /// Where the last reported line is kept. `None` after a write failed.
    file: Option<PathBuf>,
    reported: String,
}

#[derive(Component)]
struct CoordinatesLine;

fn spawn_line(mut commands: Commands) {
    commands.spawn((
        CoordinatesLine,
        Text::default(),
        TextFont {
            font_size: FontSize::Px(14.0),
            ..default()
        },
        TextShadow::default(),
        Node {
            position_type: PositionType::Absolute,
            left: px(8),
            // The movement state has the top corner.
            bottom: px(6),
            ..default()
        },
    ));
}

/// A place in the axes of the stored data. The coordinates of an interior are its own; only the exterior is
/// shifted by the render origin.
pub(crate) fn skyrim_place(at: Vec3, origin: IVec2, interior: Option<u32>) -> [f64; 3] {
    let origin = if interior.is_some() {
        IVec2::ZERO
    } else {
        origin
    };
    let east = f64::from(at.x) + f64::from(origin.x) * f64::from(CELL_SIZE);
    let north = f64::from(-at.z) + f64::from(origin.y) * f64::from(CELL_SIZE);
    [east, north, f64::from(at.y)]
}

/// The line for a place: the space, the exterior cell, the position and the view.
fn describe(
    place: [f64; 3],
    space: ActiveSpace,
    configured: u32,
    look: Option<(f32, f32)>,
) -> String {
    let [x, y, z] = place;
    let mut line = match space.interior_cell() {
        Some(cell) => format!("interior {cell:08X}"),
        None => {
            let cell = |along: f64| (along / f64::from(CELL_SIZE)).floor();
            let world = space.exterior_worldspace(configured);
            format!("world {world:08X}  cell {}, {}", cell(x), cell(y))
        }
    };
    // Whole units are enough to read. The cell above comes from the exact place.
    line += &format!("  x {} y {} z {}", x.round(), y.round(), z.round());
    if let Some((yaw, pitch)) = look {
        line += &format!("  yaw {yaw:.0} pitch {pitch:.0}");
    }
    line
}

fn update_line(
    coordinates: Res<Coordinates>,
    config: Res<EngineConfig>,
    capture: Option<Res<CursorCapture>>,
    (space, origin): (Option<Res<ActiveSpace>>, Option<Res<RenderOrigin>>),
    look: Option<Res<LookIntent>>,
    camera: Query<&Transform, With<StreamingCamera>>,
    mut line: Query<(&mut Text, &mut Visibility), With<CoordinatesLine>>,
) {
    let Some(camera) = camera.iter().next() else {
        return;
    };
    let space = space.map_or_else(ActiveSpace::default, |space| *space);
    let origin = origin.map_or(IVec2::ZERO, |origin| origin.0);
    let place = skyrim_place(camera.translation, origin, space.interior_cell());
    let words = describe(
        place,
        space,
        config.worldspace_id,
        look.map(|look| look.degrees()),
    );
    let playing = capture.is_none_or(|capture| *capture == CursorCapture::Captured);
    for (mut text, mut visibility) in &mut line {
        if text.0 != words {
            text.0.clone_from(&words);
        }
        visibility.set_if_neq(if coordinates.shown && playing {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
}

/// Replaces the report. Other users share the temporary directory on Unix, so a link that someone
/// put at the file's place is removed there and never written through.
fn write_report(file: &Path, text: &str) -> std::io::Result<()> {
    if !cfg!(unix) {
        return std::fs::write(file, text);
    }
    if let Err(error) = std::fs::remove_file(file)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(error);
    }
    std::fs::File::create_new(file)?.write_all(text.as_bytes())
}

/// Writes a new place down, at most once per [`REPORT_EVERY`].
fn report(
    mut coordinates: ResMut<Coordinates>,
    time: Res<Time<Real>>,
    mut last: Local<Option<Duration>>,
    line: Query<&Text, With<CoordinatesLine>>,
) {
    let now = time.elapsed();
    if last.is_some_and(|last| now.saturating_sub(last) < REPORT_EVERY) {
        return;
    }
    let Some(text) = line.iter().next() else {
        return;
    };
    if text.0.is_empty() || text.0 == coordinates.reported {
        return;
    }
    *last = Some(now);
    info!(target: "position", "{}", text.0);
    if let Some(file) = &coordinates.file
        && let Err(error) = write_report(file, &format!("{}\n", text.0))
    {
        // Another game that writes the same report put its file there first. The next report tries again.
        if error.kind() != std::io::ErrorKind::AlreadyExists {
            warn!("cannot write the position to {}: {error}", file.display());
            coordinates.file = None;
        }
    }
    coordinates.reported.clone_from(&text.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::console::{ConsoleState, execute_line};
    use bevy::time::TimeUpdateStrategy;

    #[test]
    fn a_place_outside_names_its_cell_and_one_inside_its_interior() {
        let at = Vec3::new(10.0, 300.0, -20.0);
        let outside = skyrim_place(at, IVec2::new(4, -12), None);
        assert_eq!(outside, [16394.0, -49132.0, 300.0]);
        assert_eq!(
            describe(outside, ActiveSpace::default(), 0x3C, Some((345.0, 6.0))),
            "world 0000003C  cell 4, -12  x 16394 y -49132 z 300  yaw 345 pitch 6"
        );
        let space = ActiveSpace {
            interior: Some(0x133C9),
            ..default()
        };
        let inside = skyrim_place(at, IVec2::new(4, -12), space.interior_cell());
        assert_eq!(
            describe(inside, space, 0x3C, None),
            "interior 000133C9  x 10 y 20 z 300"
        );
        // A quarter unit before the border rounds to it, and the player is not over it yet.
        let border = Vec3::new(CELL_SIZE - 0.25, 0.0, -20.0);
        assert_eq!(
            describe(
                skyrim_place(border, IVec2::ZERO, None),
                ActiveSpace::default(),
                0x3C,
                None
            ),
            "world 0000003C  cell 0, 0  x 4096 y 20 z 0"
        );
    }

    #[test]
    fn the_line_follows_the_player_and_the_file_keeps_the_last_place() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join(FILE_NAME);
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, CoordinatesPlugin))
            .insert_resource(TimeUpdateStrategy::ManualDuration(REPORT_EVERY))
            .insert_resource(EngineConfig::default())
            .init_resource::<ConsoleState>();
        app.world_mut().resource_mut::<Coordinates>().file = Some(file.clone());
        let camera = app
            .world_mut()
            .spawn((StreamingCamera, Transform::from_xyz(10.0, 300.0, -20.0)))
            .id();
        app.update();
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("x 10 y 20 z 300")
        );
        app.world_mut()
            .entity_mut(camera)
            .insert(Transform::from_xyz(50.0, 300.0, -20.0));
        app.update();
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("x 50 y 20 z 300")
        );

        let shown = |app: &mut App| {
            let world = app.world_mut();
            *world
                .query_filtered::<&Visibility, With<CoordinatesLine>>()
                .single(world)
                .unwrap()
        };
        assert_eq!(shown(&mut app), Visibility::Inherited);
        execute_line(app.world_mut(), "Coordinates off");
        app.update();
        assert_eq!(shown(&mut app), Visibility::Hidden);
    }
}
