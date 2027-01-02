//! The screen that is seen while a place behind a door is loaded: a line to read, and the level.
//!
//! STAND-IN(#1321): the things that turn in the original are not shown, and starting the game and
//! opening a saved one do not show it.

use crate::{
    door_crossing::{DoorCrossing, DoorCrossingSet},
    interface::LOADING,
    things::Things,
};
use bevy::prelude::*;
use ui::{Layer, Screen, ShowInterface};

/// Over everything but the console.
const DEPTH: i32 = 9;
const MENU: &str = "Menu_mc";
/// Seconds of black before it comes. Most places are there sooner, and nobody can read that fast.
const BLINK: f32 = 0.4;
/// Frames until it is surely seen, so that the black before it can go.
const SHOWN: u8 = 3;

#[derive(Debug, Default)]
struct Loading {
    black: f32,
    /// Frames since it opened.
    open: Option<u8>,
    /// Counts on, so that another line comes every time.
    turn: usize,
}

pub struct LoadingPlugin;

impl Plugin for LoadingPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            load.after(DoorCrossingSet)
                .before(ShowInterface)
                .run_if(resource_exists::<DoorCrossing>),
        );
    }
}

fn load(
    time: Res<Time<Real>>,
    mut crossing: ResMut<DoorCrossing>,
    things: Option<Res<Things>>,
    screen: Option<ResMut<Screen>>,
    mut loading: Local<Loading>,
) {
    let Some(mut screen) = screen else { return };
    if !crossing.is_black_screen() {
        if loading.open.take().is_some() {
            screen.close(LOADING);
            crossing.lift(false);
        }
        loading.black = 0.0;
        return;
    }
    loading.black += time.delta_secs();
    if let Some(frames) = &mut loading.open {
        *frames = frames.saturating_add(1);
        if *frames == SHOWN {
            crossing.lift(true);
        }
        return;
    }
    let Some(things) = things.filter(|_| loading.black >= BLINK) else {
        return;
    };
    let tips = things.tips();
    if tips.is_empty() {
        return;
    }
    let Some(layer) = screen.open(LOADING, DEPTH) else {
        warn_once!("there is no loading screen: the game has no {LOADING}");
        return;
    };
    // The clock only decides which line is the first one.
    let first = time.elapsed().subsec_nanos() as usize;
    loading.turn = loading
        .turn
        .wrapping_add(if loading.turn == 0 { first } else { 1 });
    fill(layer, &tips[loading.turn % tips.len()], things.level());
    loading.open = Some(0);
}

fn fill(layer: &mut Layer, tip: &str, (level, progress): (u16, f32)) {
    layer.cover();
    // Here it has come and does not go yet.
    layer.change().go_to(MENU, "fadeOut", false);
    layer.say(
        &format!("{MENU}.LoadingTextFader.LoadingText.textField"),
        tip,
    );
    let meter = format!("{MENU}.LevelMeterRect");
    layer.say(&format!("{meter}.LevelNumberLabel"), &level.to_string());
    let bar = format!("{meter}.LevelProgressBar");
    layer.set_part(&bar, ["Empty", "Full"], progress);
}
