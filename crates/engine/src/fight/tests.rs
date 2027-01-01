use super::*;
use crate::{
    actors::{ActorResolution, ActorSex},
    physics::{CursorCapture, LookIntent, MoveMode, WalkIntent},
    streaming::ActiveSpace,
};

const BASE: u32 = 0x80;
const ONE: u32 = 0x900;
const ESSENTIAL: u32 = 0x2;
const PROTECTED: u32 = 0x800;

fn app(flags: u32) -> (App, Entity, Entity) {
    let mut app = App::new();
    app.add_message::<Struck>()
        .insert_resource(Things::two_people(BASE, flags))
        .init_resource::<Vitals>()
        .init_resource::<Holders>()
        .init_resource::<Time>()
        .init_resource::<sneak::Sneaking>()
        .add_systems(Update, (suffer, fall_down).chain());
    let player = app.world_mut().spawn(PlayerBody).id();
    let actor = Actor::new(BASE, 0xA0, ActorSex::Male, ActorResolution::Body);
    let one = app.world_mut().spawn((actor, FormId(ONE), Lives)).id();
    (app, player, one)
}

fn blow(app: &mut App, who: Entity, by: Entity, health: f32) {
    app.world_mut().write_message(Struck {
        who,
        by,
        health,
        blocked: None,
        stagger: 0.0,
    });
    app.update();
}

fn left(app: &App, who: u32) -> Option<f32> {
    let health = app.world().resource::<Vitals>().of(who, Vital::Health);
    health.map(|pool| pool.left())
}

#[test]
fn whoever_is_struck_strikes_back_and_dies_at_no_health() {
    let (mut app, player, one) = app(0);
    blow(&mut app, one, player, 20.0);
    assert_eq!(left(&app, ONE), Some(30.0));
    assert_eq!(app.world().get::<Fighter>(one).unwrap().foe, player);
    assert_eq!(app.world().get::<Hunts>(one).unwrap().whom, player);
    blow(&mut app, one, player, 40.0);
    assert!(app.world().get::<Fighter>(one).is_none());
    assert!(app.world().get::<Lives>(one).is_some(), "they still fall");
    let time = std::time::Duration::from_secs_f32(FALLS + 0.1);
    app.world_mut().resource_mut::<Time>().advance_by(time);
    app.update();
    assert!(app.world().get::<Dead>(one).is_some());
    assert!(app.world().get::<Lives>(one).is_none());
    blow(&mut app, one, player, 40.0);
    assert!(app.world().get::<Falls>(one).is_none(), "nobody dies twice");
}

#[test]
fn only_a_strong_blow_lets_somebody_reel() {
    let (mut app, player, one) = app(0);
    app.add_systems(PreUpdate, stand_firm);
    blow(&mut app, one, player, 5.0);
    assert!(app.world().get::<Reels>(one).is_none());
    let strong = Struck {
        who: one,
        by: player,
        health: 5.0,
        blocked: None,
        stagger: 0.75,
    };
    app.world_mut().write_message(strong);
    app.update();
    assert!(app.world().get::<Reels>(one).is_some());
    let time = std::time::Duration::from_secs_f32(REELS + 0.1);
    app.world_mut().resource_mut::<Time>().advance_by(time);
    app.update();
    assert!(app.world().get::<Reels>(one).is_none());
}

#[test]
fn a_blow_comes_from_a_side() {
    let at = GlobalTransform::IDENTITY;
    let part = |x, z| (side(&at, Vec3::new(x, 0.0, z)) * 100.0).round();
    let sides = [(0.0, -9.0), (9.0, 0.0), (0.0, 9.0), (-9.0, 0.0)];
    assert_eq!(sides.map(|(x, z)| part(x, z)), [0.0, 25.0, 50.0, 75.0]);
    assert!(
        aside(Vec3::new(9.0, 5.0, -90.0), Vec3::NEG_Z)
            < aside(Vec3::new(9.0, 0.0, -20.0), Vec3::NEG_Z)
    );
}

#[test]
fn some_people_cannot_be_killed() {
    let (mut app, player, one) = app(ESSENTIAL);
    blow(&mut app, one, player, 500.0);
    assert!(app.world().get::<Falls>(one).is_none());
    assert_eq!(left(&app, ONE), Some(50.0));
    // Only the player may kill a protected one.
    let (mut app, player, one) = self::app(PROTECTED);
    let other = app.world_mut().spawn_empty().id();
    blow(&mut app, one, other, 500.0);
    assert!(app.world().get::<Falls>(one).is_none());
    blow(&mut app, one, player, 500.0);
    assert!(app.world().get::<Falls>(one).is_some());
}

#[test]
fn a_dead_player_lives_on_if_nothing_was_saved() {
    let (mut app, player, one) = app(0);
    app.add_systems(Update, end);
    app.world_mut().write_message(Struck {
        who: player,
        by: one,
        health: 500.0,
        blocked: None,
        stagger: 0.0,
    });
    app.update();
    assert!(app.world().resource::<Vitals>().player_is_dead());
    let time = std::time::Duration::from_secs_f32(UNTIL_RELOAD + 0.1);
    app.world_mut().resource_mut::<Time>().advance_by(time);
    app.update();
    assert!(!app.world().resource::<Vitals>().player_is_dead());
}

#[test]
fn a_blow_reaches_what_is_near_and_ahead() {
    let ahead = Vec3::NEG_Z;
    assert!(reaches(Vec3::new(0.0, -60.0, -100.0), ahead, 100.0, 35.0));
    assert!(!reaches(Vec3::new(0.0, 0.0, -130.0), ahead, 100.0, 35.0));
    assert!(!reaches(Vec3::new(0.0, 0.0, 50.0), ahead, 100.0, 35.0));
    assert!(!reaches(Vec3::new(80.0, 0.0, -50.0), ahead, 100.0, 35.0));
}

#[test]
fn the_systems_of_the_fight_can_run() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<bevy::world_serialization::WorldAsset>()
        .insert_resource(Things::two_people(BASE, 0))
        .insert_resource(crate::streaming::RenderOrigin(IVec2::ZERO))
        .init_resource::<Vitals>()
        .init_resource::<Holders>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<CursorCapture>()
        .init_resource::<WalkIntent>()
        .init_resource::<LookIntent>()
        .init_resource::<crate::physics::MoveMode>()
        .add_message::<crate::things::ArrowShot>()
        .add_message::<crate::objectives::ObjectiveNotice>()
        .add_plugins((FightPlugin, crate::held::HeldPlugin));
    app.world_mut().spawn(PlayerBody);
    app.update();
}

#[test]
fn a_spell_that_hurts_is_a_blow_and_others_are_not() {
    const FIRE: u32 = 0xB0;
    const DRAIN: u32 = 0xB1;
    let (mut app, player, one) = app(0);
    let mut things = Things::two_people(BASE, 0);
    things.add_harmful_spell(FIRE, 24, 8.0);
    things.add_harmful_spell(DRAIN, 26, 10.0);
    let mut vitals = app.world_mut().resource_mut::<Vitals>();
    let who = (one, ONE, BASE);
    let blow = cast::reach(&things, &mut vitals, who, (player, FIRE, 0.25));
    assert_eq!(blow.map(|blow| (blow.who, blow.health)), Some((one, 2.0)));
    assert!(cast::reach(&things, &mut vitals, who, (player, DRAIN, 1.0)).is_none());
    let stamina = vitals.of(ONE, Vital::Stamina).map(|pool| pool.left());
    assert_eq!(stamina, Some(40.0));
}

#[test]
fn a_deep_fall_hurts_once() {
    let (mut app, player, _) = app(0);
    app.add_systems(Update, hit_the_ground);
    let mut state = |airborne: bool, height: f32| {
        let mut state = WalkState::default();
        (state.airborne, state.fall_start_height) = (airborne, 1_000.0);
        let place = Transform::from_xyz(0.0, height, 0.0);
        app.world_mut().entity_mut(player).insert((state, place));
        app.update();
        let health = app.world().resource::<Vitals>().of(0x14, Vital::Health);
        health.map(|pool| pool.left())
    };
    assert_eq!(state(true, 900.0), None);
    assert_eq!(state(false, 500.0), None, "not deep enough");
    state(true, 900.0);
    let left = state(false, 340.0).unwrap();
    assert!((35.0..38.0).contains(&left), "{left}");
    assert_eq!(state(false, 340.0), Some(left));
}

#[test]
fn the_display_knows_the_foe_for_some_time() {
    let (mut app, player, one) = app(0);
    app.init_resource::<Foe>().add_systems(Update, name_foe);
    blow(&mut app, one, player, 1.0);
    assert_eq!(app.world().resource::<Foe>().who, Some(ONE));
    let time = std::time::Duration::from_secs_f32(SHOWN + 0.1);
    app.world_mut().resource_mut::<Time>().advance_by(time);
    app.update();
    assert_eq!(app.world().resource::<Foe>().who, None);
}

#[test]
fn a_blow_with_power_goes_where_the_player_goes() {
    let event = |x: f32, z: f32| power_event(Vec3::new(x, 0.0, z), false);
    assert_eq!(event(0.0, 0.0), "attackPowerStartInPlace");
    assert_eq!(event(0.0, -1.0), "attackPowerStartForward");
    assert_eq!(event(0.0, 1.0), "attackPowerStartBackward");
    assert_eq!(event(0.8, -0.2), "attackPowerStartRight");
    assert_eq!(event(-0.8, 0.2), "attackPowerStartLeft");
    let bare = power_event(Vec3::X, true);
    assert_eq!(bare, "attackPowerStartForwardH2HRightHand");
}

#[test]
fn a_guard_takes_stamina() {
    let (mut app, who, by) = app(0);
    app.add_systems(Update, hold_off);
    let stamina = |app: &App| {
        let pool = app.world().resource::<Vitals>().of(0x14, Vital::Stamina);
        pool.map(|pool| ((1.0 - pool.part()) * 50.0).round())
    };
    let blow = |blocked| Struck {
        who,
        by,
        health: 1.0,
        blocked,
        stagger: 0.0,
    };
    app.world_mut().write_message(blow(None));
    app.update();
    assert_eq!(stamina(&app), Some(0.0));
    app.world_mut().write_message(blow(Some(20.0)));
    app.update();
    assert_eq!(stamina(&app), Some(5.0));
}

#[test]
fn an_angry_one_attacks_whom_they_see() {
    // The distance that the temper of this one allows is larger than any here.
    for (ahead, mode, attacks) in [
        (-600.0, MoveMode::Walk, true),
        (-2_450.0, MoveMode::Walk, false),
        (600.0, MoveMode::Walk, false),
        (-600.0, MoveMode::Noclip, false),
    ] {
        let (mut app, player, one) = app(0);
        app.insert_resource(mode)
            .insert_resource(ActiveSpace {
                interior: Some(1),
                ..default()
            })
            .add_systems(Update, watch::watch);
        let at = GlobalTransform::from_xyz(0.0, 0.0, ahead);
        let mut player = app.world_mut().entity_mut(player);
        player.insert((WalkState::default(), at));
        let at = GlobalTransform::default();
        app.world_mut().entity_mut(one).insert(at);
        app.update();
        let fights = app.world().get::<Fighter>(one).is_some();
        assert_eq!(fights, attacks, "{ahead} {mode:?}");
    }
}

/// Somebody who fights a player who stands `ahead` of them, and time that goes by in looks.
fn chased(ahead: f32) -> (App, Entity, Entity) {
    let (mut app, player, one) = app(0);
    app.insert_resource(MoveMode::Walk)
        .insert_resource(crate::streaming::RenderOrigin(IVec2::ZERO))
        .insert_resource(ActiveSpace {
            interior: Some(1),
            ..default()
        })
        .add_systems(Update, chase::chase.after(suffer));
    let at = GlobalTransform::from_xyz(0.0, 0.0, ahead);
    let state = WalkState::default();
    app.world_mut().entity_mut(player).insert((state, at));
    let fights = take_up(app.world().resource::<Things>(), BASE, player);
    let place = GlobalTransform::default();
    app.world_mut().entity_mut(one).insert((fights, place));
    (app, player, one)
}

fn look(app: &mut App) {
    let time = std::time::Duration::from_millis(251);
    app.world_mut().resource_mut::<Time>().advance_by(time);
    app.update();
}

#[test]
fn whoever_loses_the_player_searches_and_gives_up() {
    let goes = |app: &App, one| app.world().get::<Fighter>(one).map(|fighter| fighter.goes);
    let (mut app, player, one) = chased(-300.0);
    look(&mut app);
    assert_eq!(goes(&app, one), Some(None), "the player is seen");
    let far = GlobalTransform::from_xyz(0.0, 0.0, -9_000.0);
    app.world_mut().entity_mut(player).insert(far);
    look(&mut app);
    let place = goes(&app, one).flatten().unwrap();
    assert_eq!(place, [0.0, 300.0, 0.0], "where they were seen");
    for _ in 0..115 {
        look(&mut app);
    }
    assert!(!app.world().get::<Fighter>(one).unwrap().gives_up);
    for _ in 0..10 {
        look(&mut app);
    }
    assert!(app.world().get::<Fighter>(one).unwrap().gives_up);
}

#[test]
fn the_weaker_one_flees_once_struck() {
    let (mut app, player, one) = chased(-300.0);
    blow(&mut app, player, one, 0.1);
    look(&mut app);
    assert!(!app.world().get::<Fighter>(one).unwrap().flees);
    blow(&mut app, one, player, 40.0);
    look(&mut app);
    assert!(app.world().get::<Fighter>(one).unwrap().flees);
    let goes = app.world().get::<Fighter>(one).unwrap().goes.unwrap();
    assert!(goes[1] < -100.0, "away from the player: {goes:?}");
    // Nobody is afraid for ever.
    for _ in 0..=480 {
        look(&mut app);
    }
    assert!(!app.world().get::<Fighter>(one).unwrap().flees);
}
