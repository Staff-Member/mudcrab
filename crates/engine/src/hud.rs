//! The player HUD: a crosshair, and a prompt naming where the looked-at door leads.
//!
//! STAND-IN(#569): plain Bevy crosshair and door prompt; retail draws its HUD from `hudmenu.swf`.
//! The prompt takes its font, text size, letter spacing, height on the screen and key symbol from
//! the game's files. Its wording, the size of the key symbol and its distance to the words are
//! unverified.

use crate::{
    config::EngineConfig,
    door_crossing::{DoorCrossing, DoorCrossingSet, DoorTarget},
    doors::LoadDoor,
    game_textures::GameTextureNames,
    physics::CursorCapture,
    settings::RenderingSettings,
    things::ThingTarget,
};
use bevy::{
    prelude::*,
    text::{FontSize, FontSource, LetterSpacing, LineHeight},
    ui::UiSystems,
};
use shared::world_assets::HUD_FONT;

/// Side of the square crosshair dot, in logical pixels.
const CROSSHAIR_SIZE: f32 = 4.0;

/// Height of the stage of `hudmenu.swf`, which the game stretches over the window.
const STAGE_HEIGHT: f32 = 720.0;
/// Text size, letter spacing and extra line spacing of the prompt on that stage.
const PROMPT_TEXT_SIZE: f32 = 22.0;
const PROMPT_LETTER_SPACING: f32 = 1.0;
const PROMPT_LINE_GAP: f32 = 5.0;
/// Top of the prompt on that stage: the HUD sits at 475.45, and the prompt 39.85 above it.
const PROMPT_TOP: f32 = 475.45 - 39.85;
/// Side of the key symbol, and its distance to the words, on that stage.
const KEY_SIZE: f32 = 32.0;
const KEY_GAP: f32 = 6.0;
/// The symbol of the key that opens doors.
const KEY_SYMBOL: &str = "textures/interface/exported/e.png.ktx2";

/// A length on the movie's stage, as a share of the window's height.
const fn stage(length: f32) -> f32 {
    100.0 * length / STAGE_HEIGHT
}

pub struct HudPlugin;

impl Plugin for HudPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_hud).add_systems(
            PostUpdate,
            // After this frame's door target, before the UI measures the text.
            update_hud.after(DoorCrossingSet).before(UiSystems::Content),
        );
    }
}

/// The full-screen node holding the HUD.
#[derive(Component)]
struct HudRoot;

/// A line of the prompt.
#[derive(Component, Clone, Copy, PartialEq, Eq)]
enum PromptLine {
    /// What the key does.
    Action,
    /// Where the door leads.
    Name,
}

/// The key beside the first line.
#[derive(Component)]
struct PromptKey;

/// The game's own art for the prompt, as far as the asset folder has it.
#[derive(Default)]
struct PromptArt {
    font: Option<Handle<Font>>,
    key: Option<Handle<Image>>,
}

impl PromptArt {
    fn load(
        config: Option<&EngineConfig>,
        assets: Option<&AssetServer>,
        game: Option<&GameTextureNames>,
    ) -> Self {
        let Some((config, assets)) = config.zip(assets) else {
            return Self::default();
        };
        let has = |path: &str| {
            config.assets_dir().join(path).is_file()
                || game.is_some_and(|names| names.contains(path))
        };
        let art = Self {
            font: has(HUD_FONT).then(|| assets.load(HUD_FONT)),
            key: has(KEY_SYMBOL).then(|| assets.load(KEY_SYMBOL)),
        };
        if art.font.is_none() {
            info!("the assets have no {HUD_FONT}: the HUD uses a placeholder font");
        }
        art
    }

    /// The look of a line of the prompt.
    fn text(&self) -> impl Bundle {
        (
            TextFont {
                font: self
                    .font
                    .clone()
                    .map_or_else(FontSource::default, FontSource::Handle),
                font_size: FontSize::Vh(stage(PROMPT_TEXT_SIZE)),
                ..default()
            },
            LetterSpacing::Px(PROMPT_LETTER_SPACING),
            LineHeight::RelativeToFont(1.0 + PROMPT_LINE_GAP / PROMPT_TEXT_SIZE),
            TextLayout::justify(Justify::Center),
            TextShadow::default(),
        )
    }
}

fn spawn_hud(
    mut commands: Commands,
    config: Option<Res<EngineConfig>>,
    assets: Option<Res<AssetServer>>,
    game: Option<Res<GameTextureNames>>,
) {
    let art = PromptArt::load(config.as_deref(), assets.as_deref(), game.as_deref());
    commands
        .spawn((
            HudRoot,
            Node {
                width: percent(100),
                height: percent(100),
                position_type: PositionType::Absolute,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                ..default()
            },
            Visibility::Hidden,
        ))
        .with_children(|root| {
            root.spawn((
                Node {
                    width: px(CROSSHAIR_SIZE),
                    height: px(CROSSHAIR_SIZE),
                    ..default()
                },
                BackgroundColor(Color::srgba(1.0, 1.0, 1.0, 0.8)),
            ));
            // Below the centre, so it never covers what the player is aiming at.
            root.spawn(Node {
                position_type: PositionType::Absolute,
                top: percent(stage(PROMPT_TOP)),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                ..default()
            })
            .with_children(|prompt| {
                // The key hangs off the line's left side, so the words stay centred.
                prompt
                    .spawn(Node {
                        align_items: AlignItems::Center,
                        ..default()
                    })
                    .with_children(|line| {
                        spawn_key(line, &art);
                        line.spawn((PromptLine::Action, Text::default(), art.text()));
                    });
                prompt.spawn((PromptLine::Name, Text::default(), art.text()));
            });
        });
}

fn spawn_key(line: &mut ChildSpawnerCommands, art: &PromptArt) {
    let node = Node {
        position_type: PositionType::Absolute,
        right: percent(100),
        margin: UiRect::right(vh(stage(KEY_GAP))),
        ..default()
    };
    match &art.key {
        Some(symbol) => line.spawn((
            PromptKey,
            ImageNode::new(symbol.clone()),
            Node {
                width: vh(stage(KEY_SIZE)),
                height: vh(stage(KEY_SIZE)),
                ..node
            },
            Visibility::Hidden,
        )),
        None => line.spawn((
            PromptKey,
            Text::new("E"),
            art.text(),
            node,
            Visibility::Hidden,
        )),
    };
}

/// The two lines the prompt shows for a door. An automatic door needs no key, so it gets none.
fn prompt_lines(door: &LoadDoor) -> [&str; 2] {
    if door.is_automatic() {
        return [""; 2];
    }
    // silent-ok: without a destination name the prompt only says what the key does.
    ["Open", door.destination_name().unwrap_or("")]
}

/// Show the HUD while the player has control, and fill the prompt from the door target.
#[allow(clippy::too_many_arguments)]
fn update_hud(
    capture: Res<CursorCapture>,
    crossing: Res<DoorCrossing>,
    target: Res<DoorTarget>,
    thing: Option<Res<ThingTarget>>,
    settings: Option<Res<RenderingSettings>>,
    doors: Query<&LoadDoor>,
    mut root: Query<&mut Visibility, With<HudRoot>>,
    mut lines: Query<(&mut Text, &PromptLine)>,
    mut key: Query<&mut Visibility, (With<PromptKey>, Without<HudRoot>)>,
) {
    let enabled = settings.is_none_or(|settings| settings.hud_enabled());
    let visible = enabled && *capture == CursorCapture::Captured && !crossing.is_active();
    for mut visibility in &mut root {
        visibility.set_if_neq(if visible {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
    let [action, name] = match target.door().map(|entity| doors.get(entity)) {
        Some(Ok(door)) => prompt_lines(door),
        // silent-ok: without anything to use the prompt is empty.
        _ => thing
            .as_deref()
            .and_then(ThingTarget::prompt)
            .unwrap_or([""; 2]), // silent-ok: nothing is looked at.
    };
    for (mut current, line) in &mut lines {
        let text = match line {
            PromptLine::Action => action,
            PromptLine::Name => name,
        };
        if current.0 != text {
            text.clone_into(&mut current.0);
        }
    }
    for mut visibility in &mut key {
        visibility.set_if_neq(if action.is_empty() {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doors::{DoorDestination, DoorFlags};

    fn door(name: Option<&str>, flags: Option<u8>) -> LoadDoor {
        LoadDoor {
            ref_id: 1,
            destination: DoorDestination {
                destination_ref_id: 2,
                interior_cell_id: Some(3),
                worldspace_id: None,
                arrival_position: [0.0; 3],
                arrival_rotation: [0.0; 3],
            },
            flags: flags.map(DoorFlags),
            destination_name: name.map(str::to_owned),
        }
    }

    #[test]
    fn the_prompt_names_the_destination_and_skips_automatic_doors() {
        assert_eq!(
            prompt_lines(&door(Some("Riverwood Trader"), None)),
            ["Open", "Riverwood Trader"]
        );
        assert_eq!(prompt_lines(&door(None, None)), ["Open", ""]);
        assert_eq!(prompt_lines(&door(Some(""), None)), ["Open", ""]);
        assert_eq!(prompt_lines(&door(Some("Skyrim"), Some(0x02))), ["", ""]);
        // Hidden (`FNAM` 0x04) doors still activate, so they keep their prompt.
        assert_eq!(prompt_lines(&door(None, Some(0x04))), ["Open", ""]);
    }

    /// Whether the HUD and the key show, and the words of the prompt.
    fn shown(app: &mut App) -> (Visibility, Visibility, [String; 2]) {
        app.update();
        let world = app.world_mut();
        let hud = *world
            .query_filtered::<&Visibility, With<HudRoot>>()
            .single(world)
            .unwrap();
        let key = *world
            .query_filtered::<&Visibility, With<PromptKey>>()
            .single(world)
            .unwrap();
        let mut lines = world.query::<(&Text, &PromptLine)>();
        let words = [PromptLine::Action, PromptLine::Name].map(|wanted| {
            let mut found = lines.iter(world).filter(|(_, line)| **line == wanted);
            let (text, _) = found.next().unwrap();
            assert!(found.next().is_none());
            text.0.clone()
        });
        (hud, key, words)
    }

    fn words(action: &str, name: &str) -> [String; 2] {
        [action.to_owned(), name.to_owned()]
    }

    #[test]
    fn the_prompt_uses_the_games_font_and_key_only_when_the_assets_have_them() {
        let assets = tempfile::tempdir().unwrap();
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin {
                file_path: assets.path().to_string_lossy().into_owned(),
                ..default()
            },
        ))
        .init_asset::<Font>()
        .init_asset::<Image>();
        let server = app.world().resource::<AssetServer>().clone();
        let config = EngineConfig {
            assets_dir: assets.path().to_path_buf(),
            ..default()
        };

        let art = PromptArt::load(Some(&config), Some(&server), None);
        assert!(art.font.is_none() && art.key.is_none());

        for path in [HUD_FONT, KEY_SYMBOL] {
            let path = assets.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"").unwrap();
        }
        let art = PromptArt::load(Some(&config), Some(&server), None);
        let font = art.font.expect("the font is there");
        assert_eq!(font.path().unwrap().to_string(), HUD_FONT);
        let key = art.key.expect("the key symbol is there");
        assert_eq!(key.path().unwrap().to_string(), KEY_SYMBOL);
    }

    #[test]
    fn the_hud_follows_the_target_the_cursor_and_the_setting() {
        let mut app = App::new();
        app.init_resource::<DoorTarget>()
            .init_resource::<DoorCrossing>()
            .init_resource::<RenderingSettings>()
            .insert_resource(CursorCapture::Captured)
            .add_plugins(HudPlugin);
        let entity = app.world_mut().spawn(door(Some("Skyrim"), None)).id();
        assert_eq!(
            shown(&mut app),
            (Visibility::Inherited, Visibility::Hidden, words("", ""))
        );

        app.insert_resource(DoorTarget::for_test(entity));
        assert_eq!(
            shown(&mut app),
            (
                Visibility::Inherited,
                Visibility::Inherited,
                words("Open", "Skyrim")
            )
        );

        app.world_mut().resource_mut::<RenderingSettings>().hud = false;
        assert_eq!(shown(&mut app).0, Visibility::Hidden);
        app.world_mut().resource_mut::<RenderingSettings>().hud = true;

        app.insert_resource(CursorCapture::Released);
        assert_eq!(shown(&mut app).0, Visibility::Hidden);
        app.insert_resource(CursorCapture::Captured);

        app.insert_resource(DoorTarget::default());
        assert_eq!(
            shown(&mut app),
            (Visibility::Inherited, Visibility::Hidden, words("", ""))
        );
    }
}
