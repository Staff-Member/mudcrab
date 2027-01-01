//! What happens to a command for an entity that is gone.
//!
//! A cell can unload between the moment in which a system looks at one of its entities and the one
//! in which its command is carried out. The command has no meaning any more, so the log tells of it
//! and the game goes on. Everything else that goes wrong still ends the game.

use bevy::{
    ecs::{
        entity::EntityNotSpawnedError,
        error::{BevyError, ErrorContext, match_severity},
        world::error::EntityMutableFetchError,
    },
    prelude::*,
};

/// The handler for the whole game.
pub fn handle(error: BevyError, context: ErrorContext) {
    if matches!(context, ErrorContext::Command { .. }) && is_gone(&error) {
        warn!("a command came too late: {}", first_line(&error));
    } else {
        match_severity(error, context);
    }
}

fn is_gone(error: &BevyError) -> bool {
    error.is::<EntityNotSpawnedError>()
        || matches!(
            error.downcast_ref(),
            Some(EntityMutableFetchError::NotSpawned(_))
        )
}

fn first_line(error: &BevyError) -> String {
    let words = error.to_string();
    // silent-ok: an error without words says nothing.
    words.lines().next().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.set_error_handler(handle);
        app
    }

    #[test]
    fn a_command_for_what_is_gone_does_not_end_the_game() {
        let mut app = app();
        let gone = app.world_mut().spawn_empty().id();
        let stays = app.world_mut().spawn_empty().id();
        app.add_systems(Update, move |mut commands: Commands| {
            commands.entity(gone).despawn();
            commands.entity(gone).insert(Name::new("late"));
            commands.entity(gone).despawn();
            commands.entity(stays).insert(Name::new("in time"));
        });
        app.update();
        assert!(app.world().get::<Name>(stays).is_some());
    }

    #[test]
    #[should_panic(expected = "something else")]
    fn other_errors_still_end_the_game() {
        let mut app = app();
        app.add_systems(Update, |mut commands: Commands| {
            commands.queue(|_: &mut World| -> Result { Err("something else".into()) });
        });
        app.update();
    }
}
