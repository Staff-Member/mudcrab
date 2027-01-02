use super::*;

#[test]
fn the_scabbard_stays_where_the_weapon_was() {
    let mut app = App::new();
    let world = app.world_mut();
    let [rest, hand] = [(); 2].map(|()| world.spawn(Transform::from_xyz(3.0, 0.0, 0.0)).id());
    let weapon = (HeldModel::default(), under_a_bone(), ChildOf(rest));
    let weapon = world.spawn(weapon).id();
    let turned = Transform::from_rotation(Quat::from_rotation_x(-FRAC_PI_2));
    let whole = world.spawn((turned, ChildOf(weapon))).id();
    let place = Transform::from_xyz(0.0, 12.0, 0.0);
    let scabbard = (Name::new("Scb"), place, ChildOf(whole));
    let scabbard = world.spawn(scabbard).id();
    let blood = (
        Name::new("BloodEffects"),
        Visibility::Inherited,
        ChildOf(whole),
    );
    let blood = world.spawn(blood).id();
    world.run_system_cached_with(prepare, weapon).unwrap();
    world.flush();
    assert_eq!(world.get::<Visibility>(blood), Some(&Visibility::Hidden));

    let carries = Carries {
        weapon,
        rest,
        hand,
        is_late: false,
    };
    let mut pass_it = |draws: bool| {
        let model = world.get::<HeldModel>(weapon).unwrap();
        let model = HeldModel {
            scabbard: model.scabbard.as_ref().map(|it| Scabbard { ..*it }),
            is_own: false,
        };
        pass(&mut world.commands(), &carries, Some(&model), draws);
        world.flush();
        let above = |entity| world.get::<ChildOf>(entity).unwrap().parent();
        let place = *world.get::<Transform>(scabbard).unwrap();
        (above(weapon), above(scabbard), place.translation)
    };
    // The two turns of the axes take each other away.
    let (weapon_at, scabbard_at, at) = pass_it(true);
    assert_eq!((weapon_at, scabbard_at), (hand, rest));
    assert!(at.distance(place.translation) < 1e-4, "{at}");
    let (weapon_at, scabbard_at, at) = pass_it(false);
    assert_eq!((weapon_at, scabbard_at), (rest, whole));
    assert_eq!(at, place.translation);
}

#[test]
fn the_players_own_weapon_has_no_scabbard() {
    let mut world = World::new();
    let held = HeldModel {
        is_own: true,
        ..default()
    };
    let weapon = world.spawn((held, under_a_bone())).id();
    let scabbard = (Name::new("Scb"), Transform::default(), ChildOf(weapon));
    let scabbard = world.spawn(scabbard).id();
    world.run_system_cached_with(prepare, weapon).unwrap();
    world.flush();
    assert_eq!(world.get::<Visibility>(scabbard), Some(&Visibility::Hidden));
}
