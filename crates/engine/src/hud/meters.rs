//! The meters of the player's health, magicka and stamina. The movie brings each in and out.

use super::{MOVIE, path};
use crate::{
    fight::{Foe, sneak::Sneaking},
    papyrus_host::PLAYER_REFERENCE,
    things::Things,
    vitals::{Vital, Vitals},
};
use bevy::prelude::*;
use ui::{Layer, Screen};

/// Each meter with the clip in it that is emptied, and what stays hidden.
const METERS: [(&str, &str, &str); 3] = [
    (
        "Health",
        "Health.HealthMeter_mc.HealthLeft",
        "Health.HealthPenaltyMeter_mc",
    ),
    (
        "Magica",
        "Magica.MagickaMeter_mc",
        "Magica.MagickaPenaltyMeter_mc",
    ),
    (
        "Stamina",
        "Stamina.StaminaMeter_mc",
        "Stamina.StaminaPenaltyMeter_mc",
    ),
];
/// Where the movie waits with a meter that is seen.
const SEEN: usize = 39;

const FOE: &str = "EnemyHealth_mc";
/// The sign for a name of each length stands this much further, and no longer name has one.
const PER_LETTER: f32 = 3.5;
const LONGEST_NAME: usize = 99;

/// Hides them until they are needed.
pub(super) fn prepare(layer: &mut Layer) {
    layer.set_visible(&path(FOE), false);
    layer.set_visible(&path(EYE), false);
    for (meter, _, penalty) in METERS {
        layer.set_visible(&path(meter), false);
        layer.set_visible(&path(penalty), false);
    }
}

pub(super) fn show(vitals: Option<Res<Vitals>>, mut screen: ResMut<Screen>) {
    let Some(vitals) = vitals else { return };
    let Some(layer) = screen.bypass_change_detection().layer_mut(MOVIE) else {
        return;
    };
    for ((meter, level, _), vital) in METERS.into_iter().zip(Vital::ALL) {
        // silent-ok: until the records are read there is nothing to show.
        let part = vitals
            .of(PLAYER_REFERENCE, vital)
            .map_or(1.0, |pool| pool.part());
        let meter = path(meter);
        let Some(clip) = layer.player().find(&meter) else {
            continue;
        };
        let (is_seen, plays, frame) = (clip.is_visible, clip.plays(), clip.frame());
        if part < 1.0 {
            if !is_seen {
                layer.change().go_to_frame(&meter, 0, true);
                layer.set_visible(&meter, true);
            } else if frame.is_some_and(|frame| frame > SEEN) {
                // The movie does not stop here by itself.
                layer.change().go_to_frame(&meter, SEEN, false);
            }
            layer.set_part(&path(level), ["Empty", "Full"], part);
        } else if is_seen && frame == Some(SEEN) && !plays {
            layer.set_part(&path(level), ["Empty", "Full"], part);
            layer.change().go_to_frame(&meter, SEEN + 1, true);
        } else if is_seen && frame == Some(0) {
            // It has played to its end.
            layer.set_visible(&meter, false);
        }
    }
}

/// Shows the health of whom the player struck last.
pub(super) fn show_foe(foe: Res<Foe>, vitals: Option<Res<Vitals>>, mut screen: ResMut<Screen>) {
    let Some(layer) = screen.bypass_change_detection().layer_mut(MOVIE) else {
        return;
    };
    let meter = path(FOE);
    let health = vitals.as_deref().and_then(|vitals| foe.shown(vitals));
    layer.set_visible(&meter, health.is_some());
    let Some((name, part)) = health else { return };
    layer.set_part(&meter, ["Empty", "Full"], part);
    let brackets = format!("{meter}.BracketsInstance");
    // The movie has the name and its frame unseen until somebody is struck.
    layer.set_opacity(&brackets, 1.0);
    if layer.say(&format!("{brackets}.RolloverNameInstance"), name) {
        let letters = (name.chars().count() + 5) as f32;
        let frame = (letters * PER_LETTER) as usize;
        layer
            .change()
            .go_to_frame(&brackets, frame.min(LONGEST_NAME), false);
    }
}

const EYE: &str = "StealthMeterInstance";

/// Opens the eye as far as somebody notices the player who sneaks.
pub(super) fn show_eye(
    sneaking: Res<Sneaking>,
    things: Res<Things>,
    mut screen: ResMut<Screen>,
    mut last: Local<Option<&'static str>>,
) {
    let Some(layer) = screen.bypass_change_detection().layer_mut(MOVIE) else {
        return;
    };
    let eye = path(EYE);
    let shown = sneaking.shown();
    let word = shown.map(|(_, word)| word);
    // This comes first: it makes the parts of the eye anew, and a word that runs would stop.
    if word.is_some() != last.is_some() {
        layer.set_visible(&eye, true);
        let label = if word.is_some() { "FadeIn" } else { "FadeOut" };
        layer.change().go_to(&eye, label, true);
    }
    if let Some((open, word)) = shown {
        layer.set_part(
            &format!("{eye}.SneakAnimInstance"),
            ["invisible", "visible"],
            open,
        );
        let holder = format!("{eye}.SneakTextHolder");
        if *last != Some(word) {
            layer.change().go_to_frame(&holder, 0, true);
        }
        // Going to another frame can bring a new field without words.
        let field = format!("{holder}.SneakTextClip.SneakTextInstance");
        layer.say(&field, things.word(word));
    }
    *last = word;
}
