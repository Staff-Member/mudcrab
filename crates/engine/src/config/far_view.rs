//! What is drawn beyond the limits of the original game. Each option has a value that puts it back.

use super::MAX_DETAILED_GROUND_RADIUS;
use serde::{Deserialize, Serialize};

pub const MAX_DISTANT_OBJECT_SCALE: f32 = 4.0;
/// The finest distant object files reach a little further, and only they make room cell by cell.
pub const MAX_FULL_DETAIL_RADIUS: i32 = 16;
/// The farthest step of the sun shadows gets too coarse to be of use beyond this.
pub const MAX_SUN_SHADOW_RADIUS: i32 = 32;
/// The distant land ends before this.
pub const MAX_MOUNTAIN_RADIUS: i32 = 60;

/// All trees around the player are tens of millions of triangles beyond this.
pub const MAX_DISTANT_TREE_RADIUS: i32 = 20;
/// Grass is less than a pixel high beyond this.
pub const MAX_GRASS_CLUMP_RADIUS: i32 = 24;

/// The launch flags that set a part of [`FarView`].
pub const FAR_VIEW_FLAGS: [&str; 15] = [
    "--detailed-ground-radius",
    "--distant-grass-radius",
    "--grass-clump-radius",
    "--grass-colour",
    "--no-grass-colour",
    "--distant-flora-radius",
    "--distant-detail-radius",
    "--distant-tree-radius",
    "--full-detail-radius",
    "--mountain-radius",
    "--sun-shadow-radius",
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
    /// Cells around the camera with a few wide clumps of grass on the distant land, beyond the grass
    /// on real ground. 0 draws none. Applies on the next start.
    pub grass_clump_radius: i32,
    /// Give the distant land the colour of the grass that grows there. An extra. Applies on the
    /// next start.
    pub grass_colour: bool,
    /// Cells around the camera with real bushes and plants. 0 restores Skyrim's own distance:
    /// the loaded cells only. Applies on the next start.
    pub distant_flora_radius: i32,
    /// Cells around the camera with the rocks, banners, carts and ruins that Skyrim has no distant
    /// model for. 0 restores Skyrim's own distance: the loaded cells only. Applies on the next start.
    pub distant_detail_radius: i32,
    /// Cells around the camera with real trees, and flat pictures of them beyond. 0 restores Skyrim's
    /// own distance: the loaded cells only. Applies on the next start.
    pub distant_tree_radius: i32,
    /// Cells around the camera in which rocks, houses and other big objects keep their real models.
    /// 0 restores Skyrim's own distance. Applies on the next start.
    pub full_detail_radius: i32,
    /// Cells around the camera in which peaks, cliffs and ridges keep their real models, as far as
    /// the finest distant objects reach. 0 restores Skyrim's own distance. Applies on the next start.
    pub mountain_radius: i32,
    /// Cells from the camera to the end of the sun shadows. 0 restores Skyrim's own distance. What
    /// lies beyond that gets a shadow map of its own, so near shadows stay as sharp as they are.
    pub sun_shadow_radius: i32,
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
            grass_clump_radius: 12,
            grass_colour: true,
            distant_flora_radius: 4,
            distant_detail_radius: 6,
            distant_tree_radius: 8,
            full_detail_radius: 8,
            mountain_radius: 30,
            sun_shadow_radius: 8,
            real_cities: true,
            distant_object_scale: 2.0,
            fair_weather_haze: 0.1,
        }
    }
}

impl FarView {
    /// Every limit of the original game.
    pub const SKYRIM: Self = Self {
        detailed_ground_radius: 0,
        distant_grass_radius: 0,
        grass_clump_radius: 0,
        grass_colour: false,
        distant_flora_radius: 0,
        distant_detail_radius: 0,
        distant_tree_radius: 0,
        full_detail_radius: 0,
        mountain_radius: 0,
        sun_shadow_radius: 0,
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
            grass_clump_radius: self.grass_clump_radius.clamp(0, MAX_GRASS_CLUMP_RADIUS),
            grass_colour: self.grass_colour,
            distant_flora_radius: cells(self.distant_flora_radius),
            distant_detail_radius: cells(self.distant_detail_radius),
            distant_tree_radius: self.distant_tree_radius.clamp(0, MAX_DISTANT_TREE_RADIUS),
            full_detail_radius: self.full_detail_radius.clamp(0, MAX_FULL_DETAIL_RADIUS),
            mountain_radius: self.mountain_radius.clamp(0, MAX_MOUNTAIN_RADIUS),
            sun_shadow_radius: self.sun_shadow_radius.clamp(0, MAX_SUN_SHADOW_RADIUS),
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
            "--grass-clump-radius" => self.grass_clump_radius = source.grass_clump_radius,
            "--grass-colour" | "--no-grass-colour" => self.grass_colour = source.grass_colour,
            "--distant-flora-radius" => self.distant_flora_radius = source.distant_flora_radius,
            "--distant-detail-radius" => self.distant_detail_radius = source.distant_detail_radius,
            "--distant-tree-radius" => self.distant_tree_radius = source.distant_tree_radius,
            "--full-detail-radius" => self.full_detail_radius = source.full_detail_radius,
            "--mountain-radius" => self.mountain_radius = source.mountain_radius,
            "--sun-shadow-radius" => self.sun_shadow_radius = source.sun_shadow_radius,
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
            grass_clump_radius: 10,
            grass_colour: false,
            distant_flora_radius: 5,
            distant_detail_radius: 7,
            distant_tree_radius: 11,
            full_detail_radius: 9,
            mountain_radius: 20,
            sun_shadow_radius: 12,
            real_cities: false,
            distant_object_scale: 3.0,
            fair_weather_haze: 0.3,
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
            grass_clump_radius: 99,
            grass_colour: true,
            distant_flora_radius: 9,
            distant_detail_radius: -2,
            distant_tree_radius: 99,
            full_detail_radius: 99,
            mountain_radius: 99,
            sun_shadow_radius: -1,
            real_cities: true,
            distant_object_scale: f32::NAN,
            fair_weather_haze: 9.0,
        };
        let wanted = FarView {
            detailed_ground_radius: 8,
            distant_grass_radius: 0,
            grass_clump_radius: 24,
            grass_colour: true,
            distant_flora_radius: 8,
            distant_detail_radius: 0,
            distant_tree_radius: 20,
            full_detail_radius: 16,
            mountain_radius: 60,
            sun_shadow_radius: 0,
            real_cities: true,
            distant_object_scale: 1.0,
            fair_weather_haze: 1.0,
        };
        assert_eq!(bad.clamped(), wanted);
    }
}
