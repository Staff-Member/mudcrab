//! What is drawn beyond the limits of the original game. Each option has a value that puts it back.

use super::MAX_DETAILED_GROUND_RADIUS;
use serde::{Deserialize, Serialize};

pub const MAX_DISTANT_OBJECT_SCALE: f32 = 4.0;

/// The launch flags that set a part of [`FarView`].
pub const FAR_VIEW_FLAGS: [&str; 6] = [
    "--detailed-ground-radius",
    "--distant-grass-radius",
    "--real-cities",
    "--no-real-cities",
    "--distant-object-scale",
    "--fair-weather-haze",
];

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FarView {
    /// Cells around the camera with the game's real ground instead of distant land. 0 restores
    /// Skyrim's own distance: the loaded cells only. Applies on the next start.
    pub detailed_ground_radius: i32,
    /// Cells around the camera with grass, thinning out from Skyrim's fade start on. 0 restores
    /// Skyrim's own distance. Applies on the next start.
    pub distant_grass_radius: i32,
    /// Show the real buildings of Whiterun from outside its walls. Skyrim shows rough stand-ins.
    /// Applies on the next start.
    pub real_cities: bool,
    /// How much further out distant objects and trees are drawn than the game's own settings say.
    /// 1 is Skyrim's own distance.
    pub distant_object_scale: f32,
    /// How thick the haze of fair weather is. 1 is Skyrim's own. Fog, rain and snowfall keep theirs.
    pub fair_weather_haze: f32,
}

impl Default for FarView {
    fn default() -> Self {
        Self {
            detailed_ground_radius: 4,
            distant_grass_radius: 4,
            real_cities: true,
            distant_object_scale: 2.0,
            fair_weather_haze: 0.5,
        }
    }
}

impl FarView {
    /// Every limit of the original game.
    pub const SKYRIM: Self = Self {
        detailed_ground_radius: 0,
        distant_grass_radius: 0,
        real_cities: false,
        distant_object_scale: 1.0,
        fair_weather_haze: 1.0,
    };

    /// A saved file can hold any number.
    pub(crate) fn clamped(self) -> Self {
        let cells = |radius: i32| radius.clamp(0, MAX_DETAILED_GROUND_RADIUS);
        let within = |value: f32, low, high, fallback| {
            if value.is_finite() {
                value.clamp(low, high)
            } else {
                fallback
            }
        };
        Self {
            detailed_ground_radius: cells(self.detailed_ground_radius),
            distant_grass_radius: cells(self.distant_grass_radius),
            real_cities: self.real_cities,
            distant_object_scale: within(
                self.distant_object_scale,
                1.0,
                MAX_DISTANT_OBJECT_SCALE,
                1.0,
            ),
            fair_weather_haze: within(self.fair_weather_haze, 0.0, 1.0, 1.0),
        }
    }

    /// Takes from `source` what the launch `flag` set.
    pub(crate) fn take_launch_owned(&mut self, source: &Self, flag: &str) {
        match flag {
            "--detailed-ground-radius" => {
                self.detailed_ground_radius = source.detailed_ground_radius;
            }
            "--distant-grass-radius" => self.distant_grass_radius = source.distant_grass_radius,
            "--real-cities" | "--no-real-cities" => self.real_cities = source.real_cities,
            "--distant-object-scale" => self.distant_object_scale = source.distant_object_scale,
            "--fair-weather-haze" => self.fair_weather_haze = source.fair_weather_haze,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_flag_moves_its_own_value_and_bad_saved_numbers_are_kept_in_range() {
        let source = FarView {
            detailed_ground_radius: 7,
            distant_grass_radius: 6,
            real_cities: false,
            distant_object_scale: 3.0,
            fair_weather_haze: 0.1,
        };
        let mut all = FarView::default();
        for flag in FAR_VIEW_FLAGS {
            let mut one = FarView::default();
            one.take_launch_owned(&source, flag);
            assert_ne!(one, FarView::default(), "{flag}");
            all.take_launch_owned(&source, flag);
        }
        assert_eq!(all, source);
        let bad = FarView {
            detailed_ground_radius: 99,
            distant_grass_radius: -3,
            real_cities: true,
            distant_object_scale: f32::NAN,
            fair_weather_haze: 9.0,
        };
        let wanted = FarView {
            detailed_ground_radius: 8,
            distant_grass_radius: 0,
            real_cities: true,
            distant_object_scale: 1.0,
            fair_weather_haze: 1.0,
        };
        assert_eq!(bad.clamped(), wanted);
    }
}
