//! The map of a world: what the world's record says about it, and how its camera looks at it.

/// The side of a cell.
const CELL: f32 = 4_096.0;
/// The flag of a world that shows the map of its parent.
const USES_MAP: u16 = 0x4;

/// Which land the map shows, and where its camera may be. The corners are in cells.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chart {
    /// The corner in the south-west.
    pub least: [f32; 2],
    /// The corner in the north-east.
    pub most: [f32; 2],
    /// How low and how high the camera flies.
    pub heights: [f32; 2],
    /// How far it looks down, in degrees.
    pub pitch: f32,
}

impl Chart {
    /// Reads `MNAM`. `None` when the world has no map.
    pub fn read(data: &[u8]) -> Option<Self> {
        let cell = |at: usize| {
            let bytes = data.get(at..)?.first_chunk()?;
            Some(f32::from(i16::from_le_bytes(*bytes)))
        };
        let number = |at: usize| {
            let bytes = data.get(at..)?.first_chunk()?;
            Some(f32::from_le_bytes(*bytes)).filter(|number| number.is_finite())
        };
        let ([west, north], [east, south]) = ([cell(8)?, cell(10)?], [cell(12)?, cell(14)?]);
        let chart = Self {
            least: [west, south],
            most: [east, north],
            heights: [number(16)?, number(20)?],
            pitch: number(24)?,
        };
        let is_map = west < east
            && south < north
            && 0.0 < chart.heights[0]
            && chart.heights[0] <= chart.heights[1]
            && (1.0..90.0).contains(&chart.pitch);
        is_map.then_some(chart)
    }

    /// The nearest point that the camera may look at.
    pub fn hold(&self, at: [f32; 2]) -> [f32; 2] {
        [0, 1].map(|axis| at[axis].clamp(self.least[axis] * CELL, self.most[axis] * CELL))
    }

    pub fn middle(&self) -> [f32; 2] {
        [0, 1].map(|axis| (self.least[axis] + self.most[axis]) * 0.5 * CELL)
    }

    /// How far south of the point that it looks at the camera flies.
    pub fn back(&self, height: f32) -> f32 {
        height / self.pitch.to_radians().tan()
    }

    /// Whether a square of land lies on the map or less than `margin` cells beside it.
    pub fn shows(&self, corner: [f32; 2], side: f32, margin: f32) -> bool {
        (0..2).all(|axis| {
            corner[axis] < self.most[axis] + margin
                && corner[axis] + side > self.least[axis] - margin
        })
    }
}

/// Whether a world shows the map of its parent, by its `PNAM`.
pub fn uses_parents_map(data: &[u8]) -> bool {
    let flags = data.first_chunk().map(|bytes| u16::from_le_bytes(*bytes));
    flags.is_some_and(|flags| flags & USES_MAP != 0)
}

/// The names of the pictures in the movie of the map, by the kinds of places. They count from 1.
const PICTURES: [&str; 58] = [
    "CityMarker",
    "TownMarker",
    "SettlementMarker",
    "CaveMarker",
    "CampMarker",
    "FortMarker",
    "NordicRuinMarker",
    "DwemerMarker",
    "ShipwreckMarker",
    "GroveMarker",
    "LandmarkMarker",
    "DragonlairMarker",
    "FarmMarker",
    "WoodMillMarker",
    "MineMarker",
    "ImperialCampMarker",
    "StormcloakCampMarker",
    "DoomstoneMarker",
    "WheatMillMarker",
    "SmelterMarker",
    "StableMarker",
    "ImperialTowerMarker",
    "ClearingMarker",
    "PassMarker",
    "AltarMarker",
    "RockMarker",
    "LighthouseMarker",
    "OrcStrongholdMarker",
    "GiantCampMarker",
    "ShackMarker",
    "NordicTowerMarker",
    "NordicDwellingMarker",
    "DocksMarker",
    "ShrineMarker",
    "RiftenCastleMarker",
    "RiftenCapitolMarker",
    "WindhelmCastleMarker",
    "WindhelmCapitolMarker",
    "WhiterunCastleMarker",
    "WhiterunCapitolMarker",
    "SolitudeCastleMarker",
    "SolitudeCapitolMarker",
    "MarkarthCastleMarker",
    "MarkarthCapitolMarker",
    "WinterholdCastleMarker",
    "WinterholdCapitolMarker",
    "MorthalCastleMarker",
    "MorthalCapitolMarker",
    "FalkreathCastleMarker",
    "FalkreathCapitolMarker",
    "DawnstarCastleMarker",
    "DawnstarCapitolMarker",
    "DLC02MiraakTempleMarker",
    "DLC02RavenRockMarker",
    "DLC02StandingStonesMarker",
    "DLC02TelvanniTowerMarker",
    "DLC02ToSkyrimMarker",
    "DLC02ToSolstheimMarker",
];

/// The picture of a kind of place. `None` for the kind 0, which has none.
pub fn picture(kind: u8) -> Option<&'static str> {
    PICTURES.get(usize::from(kind.checked_sub(1)?)).copied()
}

/// How far somebody comes in an hour of the game when they travel.
///
/// STAND-IN(#1321): how the game counts the time of a journey is not known. This is a walk at 80
/// units a second, with the 20 hours that pass in one of ours.
const HOURLY: f32 = 80.0 * 3_600.0 / 20.0;

/// The hours that a journey takes.
pub fn journey(from: [f32; 2], to: [f32; 2]) -> f32 {
    (to[0] - from[0]).hypot(to[1] - from[1]) / HOURLY
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skyrim() -> Vec<u8> {
        let mut data = vec![0; 8];
        for cell in [-30_i16, 15, 40, -40] {
            data.extend(cell.to_le_bytes());
        }
        for number in [50_000.0_f32, 80_000.0, 50.0] {
            data.extend(number.to_le_bytes());
        }
        data
    }

    #[test]
    fn the_map_lies_between_its_corners() {
        let chart = Chart::read(&skyrim()).unwrap();
        assert_eq!((chart.least, chart.most), ([-30.0, -40.0], [40.0, 15.0]));
        assert_eq!(chart.hold([1.0e9, 0.0]), [40.0 * CELL, 0.0]);
        assert_eq!(chart.middle(), [5.0 * CELL, -12.5 * CELL]);
        assert!(chart.shows([-64.0, -64.0], 35.0, 0.0));
        assert!(!chart.shows([-64.0, -64.0], 32.0, 0.0));
        assert!(chart.shows([-64.0, -64.0], 32.0, 3.0));
        // A steep look needs a shorter way back.
        assert!(chart.back(50_000.0) < 50_000.0);
    }

    #[test]
    fn a_world_without_corners_has_no_map() {
        assert_eq!(Chart::read(&[0; 28]), None);
        assert_eq!(Chart::read(&skyrim()[..20]), None);
        assert!(uses_parents_map(&[0x7, 0]) && !uses_parents_map(&[0x3, 0]));
    }

    #[test]
    fn each_kind_has_its_picture() {
        assert_eq!(picture(0), None);
        assert_eq!(picture(1), Some("CityMarker"));
        assert_eq!(picture(40), Some("WhiterunCapitolMarker"));
        assert_eq!(picture(59), None);
    }

    #[test]
    fn a_long_way_takes_longer() {
        assert_eq!(journey([0.0; 2], [0.0; 2]), 0.0);
        assert!((journey([0.0; 2], [0.0, HOURLY * 3.0]) - 3.0).abs() < 1e-4);
    }
}
