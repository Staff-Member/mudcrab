//! Compatibility of decoded inputs and extension dispatch. These providers only check transport.

use super::*;

/// The records of a test, which can still change.
struct FactSources {
    connection: Connection,
    cache: Rc<RecordCache>,
}

impl FactSources {
    fn facts<'a>(&self, moment: &'a Moment) -> EngineFacts<'a> {
        moment.facts(&self.connection, &self.cache)
    }
}

fn sources() -> FactSources {
    FactSources {
        connection: pack(),
        cache: Rc::default(),
    }
}

fn item(function: u16) -> ConditionItem {
    ConditionItem {
        function,
        parameters: Default::default(),
        operator: Operator::Equal,
        comparison: Comparison::Value(0.0),
        flags: Flags::default(),
        run_on: RunOn::Subject,
        reference: None,
        run_on_argument: 0,
    }
}

#[test]
fn converted_parameter_shapes_reach_the_provider_for_each_extension_number() {
    // Parameter shapes follow crates/converter/src/records/deciders/conditions.rs.
    // All values are synthetic. These are dispatch tests, not implementations of the functions.
    let cases: &[(u16, &str)] = &[
        (36, "number"),
        (39, ""),
        (41, ""),
        (45, "form"),
        (66, "form"),
        (79, "form and text"),
        (123, ""),
        (141, ""),
        (143, ""),
        (170, ""),
        (261, "form"),
        (305, ""),
        (407, "two numbers"),
        (447, "text"),
        (449, "form"),
        (465, "form"),
        (497, ""),
        (515, "form"),
        (516, "form"),
        (517, "form"),
        (518, "form"),
        (571, "number"),
        (572, "number"),
        (645, ""),
        (652, "form"),
        (655, ""),
        (664, "number"),
        (674, ""),
        (675, "text"),
        (678, "form"),
        (719, "form"),
        (724, ""),
    ];
    let sources = sources();
    let db = &sources.connection;
    db.execute(
        "INSERT INTO condition_lists VALUES (909, 'TEST', 0, NULL, NULL, 1)",
        [],
    )
    .unwrap();
    let scope = Scope {
        subject: Some(FormId(INSIDE)),
        target: Some(FormId(OUTSIDE)),
        quest: Some(FormId(QUEST)),
        package: Some(FormId(PACKAGE)),
    };
    let mut providers = RuntimeConditions::default();
    for (position, &(id, shape)) in cases.iter().enumerate() {
        let empty = Parameter::default();
        let form = Parameter {
            raw: Some(73),
            form: Some(FormId(73)),
            text: None,
        };
        let text = Parameter {
            text: Some("ExampleName".to_owned()),
            ..Parameter::default()
        };
        let number = Parameter {
            raw: Some(2),
            ..Parameter::default()
        };
        let [a, b] = match shape {
            "" => [empty.clone(), empty],
            "form" => [form, empty],
            "text" => [text, empty],
            "number" => [number, empty],
            "form and text" => [form, text],
            "two numbers" => [
                number,
                Parameter {
                    raw: Some(17),
                    ..empty
                },
            ],
            _ => panic!("unexpected parameter shape"),
        };
        db.execute(
            "INSERT INTO record_conditions VALUES
             (909, 'TEST', 0, ?1, 0, 0, ?2, NULL, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, NULL, 0)",
            params![
                position,
                id,
                a.raw,
                a.form.map(|f| f.0),
                a.text,
                b.raw,
                b.form.map(|f| f.0),
                b.text
            ],
        )
        .unwrap();
        let expected = [a, b];
        providers
            .register(id, move |query| {
                assert_eq!(query.function, id);
                assert_eq!(query.parameters, &expected);
                assert_eq!(query.scope, scope);
                assert!(!query.uses_aliases && !query.uses_package_data);
                Ok(f32::from(id))
            })
            .unwrap();
    }
    let lists = load_lists(db, 909).unwrap();
    let items = lists[0].items.as_ref().unwrap();
    assert_eq!(items.len(), 32);
    let mut world = World::new();
    let before = Moment::now(&mut world);
    world.insert_resource(providers);
    let captured = Moment::now(&mut world);
    world.remove_resource::<RuntimeConditions>();
    let after = Moment::now(&mut world);
    for moment in [&before, &after] {
        let result = evaluate(items, scope, &Functions(&sources.facts(moment)));
        assert_eq!(result.unknowns.len(), items.len());
        assert!(result.unknowns.iter().all(|gap| match gap.function {
            261 =>
                gap.reason == UnknownReason::Fact("the directed relationship between the actors"),
            465 => gap.reason == UnknownReason::Fact("the inventory keyword count"),
            447 | 645 | 675 =>
                gap.reason == UnknownReason::Fact("the requested animation variable and type"),
            571 | 572 => gap.reason == UnknownReason::Fact("the spell at this casting source"),
            497 => gap.reason == UnknownReason::ParameterMissing(0),
            36 | 407 | 664 | 678 => matches!(gap.reason, UnknownReason::Unsettled(_)),
            143 => gap.reason == UnknownReason::Fact("the actor's current AI process"),
            170 => gap.reason == UnknownReason::Function,
            _ => gap.reason == UnknownReason::Fact("the requested interaction observation"),
        }));
    }
    let functions = sources.facts(&captured);
    let full = evaluate(items, scope, &Functions(&functions));
    assert_eq!(
        evaluate_until_failed(items, scope, &Functions(&functions)),
        full
    );
    assert_eq!(full.strict(), Ok(true));
}

#[test]
fn providers_cannot_override_rules_and_updates_leave_earlier_moments_intact() {
    let mut providers = RuntimeConditions::default();
    assert_eq!(
        providers.register(72, |_| Ok(0.0)),
        Err(ProviderError::BuiltIn(72))
    );
    providers.register(9999, |_| Ok(0.0)).unwrap();
    assert_eq!(
        providers.register(9999, |_| Ok(1.0)),
        Err(ProviderError::Occupied(9999))
    );
    let mut world = World::new();
    world.insert_resource(providers);
    let first = Moment::now(&mut world);
    {
        let mut registry = world.resource_mut::<RuntimeConditions>();
        assert!(registry.remove(9999));
        assert!(!registry.remove(9999));
        registry.register(9999, |_| Ok(1.0)).unwrap();
    }
    let second = Moment::now(&mut world);
    let sources = sources();
    let ask = |moment| {
        evaluate(
            &[item(9999)],
            Scope::default(),
            &Functions(&sources.facts(moment)),
        )
        .strict()
    };
    assert_eq!(ask(&first), Ok(true));
    assert_eq!(ask(&second), Ok(false));
}

#[test]
fn extensions_observe_resolved_scope_and_leave_comparisons_to_the_evaluator() {
    let sources = sources();
    let mut providers = RuntimeConditions::default();
    providers
        .register(9999, |query| {
            assert_eq!(query.scope.subject, Some(FormId(OUTSIDE)));
            assert_eq!(query.scope.target, Some(FormId(GUARD)));
            assert!(query.uses_aliases && query.uses_package_data);
            assert_eq!(query.parameters[0], Parameter::default());
            Ok(10.0)
        })
        .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_providers(&providers);
    let scope = Scope {
        subject: Some(FormId(INSIDE)),
        target: Some(FormId(GUARD)),
        ..Scope::default()
    };
    let ask = |item| evaluate(&[item], scope, &Functions(&facts));
    let mut test = item(9999);
    test.run_on = RunOn::Reference;
    test.reference = Some(FormId(OUTSIDE));
    test.flags = Flags(Flags::USE_ALIASES.0 | Flags::USE_PACKAGE_DATA.0 | Flags::USE_GLOBAL.0);
    test.comparison = Comparison::Global(FormId(GLOBAL));
    test.operator = Operator::Greater;
    assert_eq!(ask(test.clone()).strict(), Ok(true));
    test.operator = Operator::Less;
    assert_eq!(ask(test.clone()).strict(), Ok(false));
    test.comparison = Comparison::Missing;
    assert_eq!(
        ask(test.clone()).unknowns[0].reason,
        UnknownReason::ComparisonMissing
    );
    test.reference = None;
    assert_eq!(
        ask(test).unknowns[0].reason,
        UnknownReason::ReferenceMissing
    );
}

#[test]
fn absent_inputs_and_nonfinite_values_never_become_false() {
    let sources = sources();
    let mut registry = RuntimeConditions::default();
    let missing = UnknownReason::ParameterMissing(0);
    registry.register(9999, move |_| Err(missing)).unwrap();
    registry.register(9998, |_| Ok(f32::NAN)).unwrap();
    registry.register(9997, |_| Ok(f32::INFINITY)).unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_providers(&registry);
    let result = evaluate(
        &[item(9999), item(9998), item(9997)],
        Scope::default(),
        &Functions(&facts),
    );
    assert_eq!(result.verdict, Verdict::Unknown);
    assert_eq!(result.unknowns.len(), 3);
    assert_eq!(result.unknowns[0].reason, missing);
    assert!(
        result.unknowns[1..]
            .iter()
            .all(|gap| matches!(gap.reason, UnknownReason::Fact(_)))
    );
}

fn read_input(
    sources: &FactSources,
    moment: &Moment,
    subject: Option<FormId>,
    test: &ConditionItem,
) -> Result<f32, UnknownReason> {
    use condition_rules::Facts;
    Functions(&sources.facts(moment)).function(Call {
        item: test,
        scope: Scope {
            subject,
            ..Scope::default()
        },
    })
}

#[test]
fn graph_inputs_are_typed_and_bound_to_the_captured_reference() {
    use crate::actor_drive::ActorDrive;
    use crate::world::components::FormId as PlacedId;
    let sources = sources();
    let mut world = World::new();
    let actor = FormId(INSIDE);
    let mut registry = RuntimeConditions::default();
    registry.inputs_mut().set_graph(
        actor,
        HashMap::from([
            ("Injured".into(), AnimationValue::Bool(false)),
            ("Index".into(), AnimationValue::Int(-3)),
            ("Weight".into(), AnimationValue::Float(0.25)),
        ]),
    );
    world.insert_resource(registry);
    let entity = world.spawn((PlacedId(INSIDE), ActorDrive::new(24.0))).id();
    let first = Moment::now(&mut world);
    world.despawn(entity);
    world
        .resource_mut::<RuntimeConditions>()
        .inputs_mut()
        .set_graph(
            actor,
            HashMap::from([("Injured".into(), AnimationValue::Bool(true))]),
        );
    let next = Moment::now(&mut world);
    let read = |moment, id, function, name: &str| {
        let mut test = item(function);
        test.parameters[0].text = Some(name.to_owned());
        read_input(&sources, moment, id, &test)
    };
    assert_eq!(read(&first, Some(actor), 447, "Speed"), Ok(24.0));
    assert!(read(&next, Some(actor), 447, "Speed").is_err());
    assert_eq!(read(&first, Some(actor), 447, "Weight"), Ok(0.25));
    assert_eq!(read(&first, Some(actor), 675, "Index"), Ok(-3.0));
    assert_eq!(read(&first, Some(actor), 675, "Injured"), Ok(0.0));
    assert_eq!(read(&first, Some(actor), 645, ""), Ok(0.0));
    assert_eq!(read(&next, Some(actor), 645, ""), Ok(1.0));
    assert!(read(&first, Some(actor), 447, "Index").is_err());
    assert!(read(&first, Some(actor), 675, "Weight").is_err());
    assert!(read(&first, Some(FormId(OUTSIDE)), 645, "").is_err());
    assert_eq!(read(&first, None, 645, ""), Err(UnknownReason::NoSubject));
    assert_eq!(
        read(&first, Some(actor), 675, ""),
        Err(UnknownReason::ParameterMissing(0))
    );
}

#[test]
fn keyword_counts_need_a_complete_inventory_and_preserve_zero() {
    let sources = sources();
    let mut registry = RuntimeConditions::default();
    let key = FormId(KEYWORD);
    let stack = |count| InventoryStack {
        count,
        keywords: HashSet::from([key]),
    };
    registry
        .inputs_mut()
        .set_inventory(FormId(INSIDE), vec![stack(2), stack(5)]);
    registry.inputs_mut().set_inventory(FormId(OUTSIDE), vec![]);
    registry
        .inputs_mut()
        .set_inventory(FormId(GUARD), vec![stack(u32::MAX), stack(1)]);
    let mut world = World::new();
    world.insert_resource(registry);
    let captured = Moment::now(&mut world);
    let mut test = item(465);
    let read = |id, test: &ConditionItem| read_input(&sources, &captured, Some(FormId(id)), test);
    assert_eq!(read(INSIDE, &test), Err(UnknownReason::ParameterMissing(0)));
    test.parameters[0].form = Some(key);
    assert_eq!(read(INSIDE, &test), Ok(7.0));
    assert_eq!(read(OUTSIDE, &test), Ok(0.0));
    assert!(read(GUARD, &test).is_err());
    assert!(read(0x999, &test).is_err());
    test.parameters[0].form = Some(FormId(0x888));
    assert_eq!(read(INSIDE, &test), Ok(0.0));
    test.flags = Flags::USE_ALIASES;
    assert!(read(INSIDE, &test).is_err());
}

#[test]
fn weekdays_require_an_anchor_and_follow_midnight_across_a_week() {
    let sources = sources();
    let mut world = World::new();
    let ask = |world: &mut World| read_input(&sources, &Moment::now(world), None, &item(170));
    world.insert_resource(GameClock {
        hour: 23.0,
        days: 0.0,
        timescale: 1.0,
    });
    assert_eq!(ask(&mut world), Err(UnknownReason::Function));
    let mut registry = RuntimeConditions::default();
    registry.inputs_mut().set_calendar(Weekday::Saturday, 3.0);
    world.insert_resource(registry);
    assert_eq!(ask(&mut world), Ok(6.0));
    world.resource_mut::<GameClock>().advance(3600.0);
    assert_eq!(ask(&mut world), Ok(0.0));
    world.remove_resource::<GameClock>();
    assert_eq!(ask(&mut world), Ok(2.0));
    world
        .resource_mut::<RuntimeConditions>()
        .inputs_mut()
        .set_calendar(Weekday::Monday, 1.5);
    assert!(ask(&mut world).is_err());
    world
        .resource_mut::<RuntimeConditions>()
        .register(170, |_| Ok(4.0))
        .unwrap();
    assert_eq!(ask(&mut world), Ok(4.0));
}

#[test]
fn inventory_fallback_counts_distinct_entries_and_script_changes_once() {
    let connection = pack_with_items();
    let keyword = 0x443;
    insert(&connection, keyword, "KYWD", vec![]);
    // A second item is added only by a script. A matching leveled item stays uncertain.
    insert(&connection, 0x444, "MISC", vec![(*b"KWDA", link(keyword))]);
    let mark = |id, kind| {
        connection
            .execute("DELETE FROM records WHERE form_id = ?1", [id])
            .unwrap();
        insert(&connection, id, kind, vec![(*b"KWDA", link(keyword))]);
    };
    mark(KEY, "KEYM");
    let mut scripts = WorldState::default();
    scripts.items.insert((IN_CHEST, KEY), -1);
    scripts.items.insert((IN_CHEST, 0x444), 6);
    let facts = EngineFacts::new(&connection, Some(&scripts), None);
    let count =
        |facts: &EngineFacts| facts.inventory_keyword_count(FormId(IN_CHEST), FormId(keyword));
    assert_eq!(count(&facts), Some(8));
    assert_eq!(
        facts.inventory_keyword_count(FormId(ALIVE), FormId(keyword)),
        Some(1)
    );
    assert!(facts.take_faults().is_empty());
    mark(GEM, "MISC");
    assert_eq!(count(&EngineFacts::new(&connection, None, None)), None);
}

#[test]
fn explicit_inventory_and_unknown_callbacks_take_priority_over_the_pack() {
    use condition_rules::Facts;
    let connection = pack_with_items();
    let keyword = FormId(0x445);
    insert(&connection, keyword.0, "KYWD", vec![]);
    let mut query = item(465);
    query.parameters[0].form = Some(keyword);
    let call = Call {
        item: &query,
        scope: Scope {
            subject: Some(FormId(IN_CHEST)),
            ..Scope::default()
        },
    };
    let mut providers = RuntimeConditions::default();
    let ask = |providers: &RuntimeConditions| {
        let facts = EngineFacts::new(&connection, None, None).with_providers(providers);
        Functions(&facts).function(call)
    };
    providers.inputs_mut().set_inventory(FormId(ALIVE), vec![]);
    assert_eq!(ask(&providers), Ok(0.0));
    providers.inputs_mut().set_inventory(
        FormId(IN_CHEST),
        vec![InventoryStack {
            count: 9,
            keywords: HashSet::from([keyword]),
        }],
    );
    assert_eq!(ask(&providers), Ok(9.0));
    let missing = UnknownReason::Fact("a missing plugin snapshot");
    providers.register(465, move |_| Err(missing)).unwrap();
    assert_eq!(ask(&providers), Err(missing));
}

#[test]
fn affordability_requires_a_known_actor_wallet_and_faction_argument() {
    use condition_rules::Facts;
    let connection = pack_with_items();
    // It is always the player who pays.
    insert(
        &connection,
        PLAYER_BASE,
        "NPC_",
        vec![(*b"ACBS", acbs(false, 0))],
    );
    let ask = |id, parameter: Parameter| {
        let mut test = item(497);
        test.parameters[0] = parameter;
        let facts = EngineFacts::new(&connection, None, None);
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(FormId(id)),
                ..Scope::default()
            },
        })
    };
    let omitted = Parameter {
        raw: Some(0),
        ..Parameter::default()
    };
    assert_eq!(
        ask(ALIVE, omitted.clone()),
        Err(UnknownReason::Fact("the gold"))
    );
    insert(&connection, 0xF, "MISC", vec![]);
    insert(&connection, 0x471, "FACT", vec![]);
    assert_eq!(ask(ALIVE, omitted.clone()), Ok(1.0));
    assert_eq!(
        ask(
            ALIVE,
            Parameter {
                raw: Some(0x471),
                form: Some(FormId(0x471)),
                text: None
            }
        ),
        Ok(1.0)
    );
    assert!(ask(IN_CHEST, omitted).is_err());
    assert_eq!(
        ask(ALIVE, Parameter::default()),
        Err(UnknownReason::ParameterMissing(0))
    );
}

#[test]
fn equipped_metadata_is_scoped_to_actor_slot_and_moment() {
    let sources = sources();
    let actor = FormId(INSIDE);
    let keyword = FormId(NORD);
    let mut world = World::new();
    let mut registry = RuntimeConditions::default();
    let slots = [
        (
            SpellSlot::Left,
            CastingType::Constant,
            DeliveryType::Caster,
            0,
            0.0,
            0.0,
        ),
        (
            SpellSlot::Right,
            CastingType::FireAndForget,
            DeliveryType::Aimed,
            1,
            1.0,
            2.0,
        ),
        (
            SpellSlot::Voice,
            CastingType::Concentration,
            DeliveryType::Location,
            2,
            2.0,
            4.0,
        ),
    ];
    for (slot, casting, delivery, raw, _, _) in slots {
        registry.inputs_mut().set_spell(
            actor,
            slot,
            Some(EquippedSpell {
                casting,
                delivery,
                keywords: (raw == 1).then(|| HashSet::from([keyword])),
            }),
        );
    }
    world.insert_resource(registry);
    let before = Moment::now(&mut world);
    world
        .resource_mut::<RuntimeConditions>()
        .inputs_mut()
        .set_spell(actor, SpellSlot::Right, None);
    let after = Moment::now(&mut world);
    world
        .resource_mut::<RuntimeConditions>()
        .inputs_mut()
        .remove_reference(actor);
    let gone = Moment::now(&mut world);
    for (_, _, _, raw, casting, delivery) in slots {
        for (id, expected) in [(571, casting), (572, delivery)] {
            let mut test = item(id);
            test.parameters[0].raw = Some(raw);
            assert_eq!(
                read_input(&sources, &before, Some(actor), &test),
                Ok(expected)
            );
            assert!(read_input(&sources, &before, Some(FormId(OUTSIDE)), &test).is_err());
            assert_eq!(
                read_input(&sources, &after, Some(actor), &test).is_ok(),
                raw != 1
            );
            assert!(read_input(&sources, &gone, Some(actor), &test).is_err());
            test.flags = Flags::USE_PACKAGE_DATA;
            assert!(read_input(&sources, &before, Some(actor), &test).is_err());
        }
    }
    let facts = sources.facts(&before);
    assert_eq!(facts.equipped_item_type(actor, 1), Some(9));
    assert_eq!(facts.has_equipped_spell(actor, 2), Some(true));
    assert_eq!(
        facts.equipped_spell_has_keyword(actor, 1, keyword),
        Some(true)
    );
    assert_eq!(facts.equipped_spell_has_keyword(actor, 0, keyword), None);
    for raw in [None, Some(3), Some(u32::MAX)] {
        let mut test = item(571);
        test.parameters[0].raw = raw;
        assert!(read_input(&sources, &before, Some(actor), &test).is_err());
    }
}

#[test]
fn current_load_and_procedure_require_actor_observations() {
    let sources = sources();
    let actor = FormId(INSIDE);
    let mut world = World::new();
    world.insert_resource(RuntimeConditions::default());
    for (weight, temporary, current, expected_load, expected_code) in [
        (11.0, Some(54), Some(6), Ok(1.0), 54.0),
        (10.0, None, Some(0), Ok(0.0), 0.0),
        (9.0, Some(55), Some(9), Ok(0.0), -1.0),
        (
            f32::NAN,
            None,
            None,
            Err(UnknownReason::Fact("inventory weight and carry weight")),
            -1.0,
        ),
    ] {
        {
            let mut registry = world.resource_mut::<RuntimeConditions>();
            let inputs = registry.inputs_mut();
            inputs.set_load(actor, Some((weight, 10.0)));
            inputs.set_procedures(actor, Some(ProcedureState::Running { temporary, current }));
        }
        let moment = Moment::now(&mut world);
        assert_eq!(
            read_input(&sources, &moment, Some(actor), &item(734)),
            expected_load
        );
        assert_eq!(
            read_input(&sources, &moment, Some(actor), &item(143)),
            Ok(expected_code)
        );
        for id in [143, 734] {
            assert!(read_input(&sources, &moment, Some(FormId(OUTSIDE)), &item(id)).is_err());
        }
    }
    world
        .resource_mut::<RuntimeConditions>()
        .inputs_mut()
        .set_procedures(actor, Some(ProcedureState::NoProcess));
    let before = Moment::now(&mut world);
    world
        .resource_mut::<RuntimeConditions>()
        .inputs_mut()
        .remove_reference(actor);
    let after = Moment::now(&mut world);
    assert_eq!(
        read_input(&sources, &before, Some(actor), &item(143)),
        Ok(-1.0)
    );
    assert!(read_input(&sources, &after, Some(actor), &item(143)).is_err());
}

#[test]
fn console_observations_bind_only_the_named_subject_and_event_slot() {
    use crate::console::{ConsoleState, execute_line};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("skyrim_world.db");
    let db = pack();
    db.execute_batch(
        "INSERT INTO condition_lists VALUES (909, 'TEST', 0, NULL, NULL, 1);
         INSERT INTO record_conditions VALUES
            (909, 'TEST', 0, 0, 0, 0, 1.0, NULL, 45, 514, 514, NULL, 0, NULL, NULL, 3, NULL, 0),
            (909, 'TEST', 0, 1, 0, 0, 0.0, NULL, 141, 0, NULL, NULL, 0, NULL, NULL, 7, NULL, 7);",
    )
    .unwrap();
    db.execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();
    let mut app = App::new();
    app.init_resource::<ConsoleState>()
        .insert_resource(EngineConfig {
            assets_dir: directory.path().to_owned(),
            ..default()
        });
    register_condition_commands(&mut app);
    let mut ask = |line| {
        app.world_mut()
            .resource_mut::<ConsoleState>()
            .scrollback
            .clear();
        execute_line(app.world_mut(), line);
        app.world().resource::<ConsoleState>().scrollback.join("\n")
    };
    let full = ask(
        "EvaluateConditions 38D 200 combat.200=201 detected.201.202=1 event.7=202 speaking.202=0",
    );
    assert!(full.contains("list 0: true"), "{full}");
    let next = ask("EvaluateConditions 38D 200");
    assert!(
        next.contains("CombatTarget") && next.contains("EventData"),
        "{next}"
    );
    let wrong = ask(
        "EvaluateConditions 38D 200 combat.200=201 detected.202.201=1 event.8=202 speaking.202=0",
    );
    assert!(
        wrong.contains("list 0: unknown") && wrong.contains("EventData"),
        "{wrong}"
    );
    for bad in [
        "combat.0=1",
        "combat.1=xyz",
        "event.x=1",
        "speaking.2=2",
        "other.1=1",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
    assert!(scenario::console_scenario(&["combat.1=2", "combat.01=3"]).is_err());
}

#[test]
fn a_scenario_keeps_directed_facts_distinct_and_preserves_missing_data() {
    use condition_rules::Facts;
    let sources = sources();
    let a = FormId(INSIDE);
    let b = FormId(OUTSIDE);
    let mut state = scenario::console_scenario(&[
        "intimidatable.200=0",
        "relation.200.201=3",
        "attack-desire.200.201=2.5",
        "hostile.200.201=0",
        "action.200=0",
        "last-hostile=201",
        "dual.200=1",
        "replaced.200.left=3",
        "replaced.201.right=-1",
    ])
    .unwrap()
    .unwrap();
    let actor = state.interactions.actors.get_mut(&a).unwrap();
    actor.disease_sources = Some(vec![false, true]);
    actor.crime_faction = Some(FormId(81));
    actor.clothing = Some(25.5);
    state
        .interactions
        .actors
        .entry(b)
        .or_default()
        .crime_faction = Some(FormId(81));
    state
        .interactions
        .clearance
        .insert(b, [Some(0.0), Some(4.0), Some(5.0), Some(6.0)]);
    state
        .interactions
        .legacy
        .insert(b, HashMap::from([("Old".to_owned(), 1.5)]));
    let mut providers = RuntimeConditions::default();
    providers.register(45, |_| Ok(1.0)).unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&providers)
        .with_scenario(state);
    let ask = |id, from, to, raw| {
        let mut test = item(id);
        test.parameters[0].form = Some(to);
        test.parameters[0].raw = Some(raw);
        test.parameters[1].text = Some("Old".into());
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(from),
                ..Scope::default()
            },
        })
    };
    for (id, expected) in [
        (45, 1.0),
        (66, 2.5),
        (449, 3.0),
        (719, 0.0),
        (39, 1.0),
        (41, 25.5),
        (79, 1.5),
        (305, 0.0),
        (515, 0.0),
        (516, 4.0),
        (517, 5.0),
        (518, 6.0),
        (652, 1.0),
        (655, 0.0),
        (664, 3.0),
        (674, 0.0),
        (724, 1.0),
    ] {
        assert_eq!(ask(id, a, b, 0), Ok(expected), "{id}");
    }
    assert_eq!(ask(674, b, a, 0), Ok(1.0));
    for id in [66, 719, 39, 41, 79, 305, 515, 655, 724] {
        assert!(ask(id, b, a, 0).is_err(), "{id}");
    }
    assert!(ask(664, a, b, 1).is_err());
    assert_eq!(ask(664, b, a, 1), Ok(-1.0));
    assert!(ask(664, b, a, 0).is_err());
    assert!(ask(36, a, b, 0).is_err());
}

#[test]
fn attack_desire_preserves_direction_and_rejects_bad_inputs() {
    for arg in [
        "attack-desire.1.2=NaN",
        "attack-desire.1.2=inf",
        "attack-desire.0.1=1",
        "attack-desire.1.2=1e100",
    ] {
        assert!(scenario::console_scenario(&[arg]).is_err(), "{arg}");
    }
    let first = "attack-desire.1.2=0";
    assert!(scenario::console_scenario(&[first, "attack-desire.01.02=2"]).is_err());
    let state = scenario::console_scenario(&[first, "attack-desire.2.1=-1"])
        .unwrap()
        .unwrap();
    let a = FormId(1);
    let b = FormId(2);
    assert_eq!(state.interactions.pairs[&(a, b)].attack_desire, Some(0.0));
    assert_eq!(state.interactions.pairs[&(b, a)].attack_desire, Some(-1.0));
    assert_eq!(state.interactions.pairs[&(a, b)].hostile, None);
}

#[test]
fn explicit_greetings_and_hit_forecasts_have_independent_scopes() {
    let sources = sources();
    let state = scenario::console_scenario(&["greeter=200", "survives.201=0"])
        .unwrap()
        .unwrap();
    let moment = Moment::default();
    let facts = sources.facts(&moment).with_scenario(state);
    let ask = |function, subject, target| {
        let mut test = item(function);
        test.parameters[0].form = Some(FormId(target));
        condition_rules::Facts::function(
            &Functions(&facts),
            Call {
                item: &test,
                scope: Scope {
                    subject: Some(FormId(subject)),
                    ..Scope::default()
                },
            },
        )
    };
    assert_eq!(ask(123, INSIDE, OUTSIDE), Ok(1.0));
    assert_eq!(ask(123, OUTSIDE, INSIDE), Ok(0.0));
    assert!(ask(141, INSIDE, OUTSIDE).is_err());
    assert_eq!(ask(678, PLAYER_REFERENCE, OUTSIDE), Ok(1.0));
    assert!(ask(678, PLAYER_REFERENCE, INSIDE).is_err());
    assert!(ask(678, INSIDE, OUTSIDE).is_err());
}

#[test]
fn combat_flags_and_package_filter_are_independent_of_a_selected_target() {
    use condition_rules::Facts;
    let sources = sources();
    let mut live = RuntimeConditions::default();
    let actor = FormId(INSIDE);
    let c = live.inputs_mut().activity_mut();
    c.set_opponent(actor, Some(FormId(OUTSIDE)));
    c.references.entry(actor).or_default().in_combat = Some(true);
    let scenario = scenario::console_scenario(&[
        "combat.200=none",
        "combat-state.200=1",
        "ignoring-combat.200=1",
        "combat-state.201=2",
        "in-combat.201=0",
        "in-combat.14=1",
        "ignoring-combat.14=0",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&live)
        .with_scenario(scenario);
    let ask = |who, arg| {
        let mut test = item(289);
        test.parameters[0].raw = Some(arg);
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(FormId(who)),
                ..Scope::default()
            },
        })
    };
    assert_eq!(facts.opponent(actor), Some(None));
    assert_eq!(facts.activity(actor, Activity::CombatState), Some(1.0));
    assert_eq!(ask(INSIDE, 0), Ok(1.0));
    assert_eq!(ask(INSIDE, 1), Ok(0.0));
    assert_eq!(ask(PLAYER_REFERENCE, 1), Ok(1.0));
    assert_eq!(
        facts.activity(FormId(OUTSIDE), Activity::CombatState),
        Some(2.0)
    );
    assert_eq!(ask(OUTSIDE, 1), Ok(0.0));
    for bad in [
        "in-combat.200=2",
        "combat-state.14=3",
        "ignoring-combat.201=-1",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
    assert!(scenario::console_scenario(&["combat-state.14=1", "combat-state.14=0"]).is_err());
}

#[test]
fn location_comparisons_are_scoped_to_the_actor_kind_and_location() {
    let sources = sources();
    let mut live = RuntimeConditions::default();
    let player = FormId(PLAYER_REFERENCE);
    let location = FormId(TOWN);
    let c = live.inputs_mut().activity_mut();
    c.editor_matches.insert((player, location), true);
    c.current_matches.insert((player, location), true);
    let scenario = scenario::console_scenario(&["editor-match.14.106=0", "current-match.14.107=0"])
        .unwrap()
        .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&live)
        .with_scenario(scenario);
    assert_eq!(facts.is_placed_in_location(player, location), Some(false));
    assert_eq!(facts.is_in_location(player, location), Some(true));
    assert_eq!(facts.is_in_location(player, FormId(HOLD)), Some(false));
    assert_eq!(facts.is_placed_in_location(player, FormId(HOLD)), None);
    assert_eq!(facts.placed_location(player), None);
    assert_eq!(
        facts.is_placed_in_location(FormId(INSIDE), location),
        Some(true)
    );
    live.inputs_mut().remove_reference(player);
    let c = live.inputs_mut().activity_mut();
    assert!(c.current_matches.is_empty() && c.editor_matches.is_empty());
}

#[test]
fn combat_observations_keep_targets_keywords_counts_and_angles_separate() {
    use condition_rules::Facts;
    let sources = sources();
    let mut live = RuntimeConditions::default();
    let a = FormId(INSIDE);
    let b = FormId(OUTSIDE);
    let c = live.inputs_mut().activity_mut();
    c.set_opponent(a, Some(b));
    c.combat_matches.insert((a, b), true);
    c.combat_keywords.insert((a, FormId(0x132)), true);
    c.references.entry(a).or_default().combat_members = Some(5);
    let scenario = scenario::console_scenario(&[
        "combat-match.200.201=0",
        "combat.200=14",
        "combat-keyword.200.131=1",
        "combat-keyword.14.131=0",
        "combat-members.200=2",
        "last-hostile-match.200=0",
        "rotation.200=0,0,90",
        "rotation.14=12,0,185",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&live)
        .with_scenario(scenario);
    let ask = |id, who, other| {
        let mut test = item(id);
        test.parameters[0].form = Some(FormId(other));
        test.parameters[0].raw = Some(other);
        test.parameters[1].raw = Some(u32::from(b'Z'));
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(FormId(who)),
                ..Scope::default()
            },
        })
    };
    assert_eq!(ask(513, INSIDE, OUTSIDE), Ok(0.0));
    assert_eq!(ask(513, INSIDE, PLAYER_REFERENCE), Ok(1.0));
    assert!(ask(513, INSIDE, 0x202).is_err());
    assert_eq!(ask(707, INSIDE, 0x131), Ok(1.0));
    assert_eq!(ask(707, PLAYER_REFERENCE, 0x131), Ok(0.0));
    assert!(ask(707, INSIDE, 0x132).is_err());
    assert_eq!(ask(709, INSIDE, 0), Ok(2.0));
    assert!(ask(415, INSIDE, 0).is_err());
    assert_eq!(ask(674, INSIDE, 0), Ok(0.0));
    assert!(ask(674, PLAYER_REFERENCE, 0).is_err());
    assert_eq!(ask(584, INSIDE, PLAYER_REFERENCE), Ok(265.0));
    assert_eq!(ask(584, PLAYER_REFERENCE, INSIDE), Ok(95.0));
    live.inputs_mut().remove_reference(b);
    let c = live.inputs_mut().activity_mut();
    assert!(c.combat_matches.is_empty() && c.combat_keywords.is_empty());
    assert_eq!(c.references[&a].combat_members, None);
    c.combat_keywords.insert((a, FormId(0x132)), true);
    c.set_opponent(a, None);
    assert!(c.combat_keywords.is_empty());
    for bad in [
        "combat-match.200.201=3",
        "combat-members.200=-1",
        "rotation.14=1,2",
        "rotation.14=1,2,3,4",
        "rotation.14=1,NaN,3",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
    assert!(scenario::console_scenario(&["last-hostile=200", "last-hostile-match.200=0"]).is_err());
}

#[test]
fn a_supplied_combat_target_changes_only_the_observed_actors_activity() {
    let sources = sources();
    insert(&sources.connection, OUTSIDE, "ACHR", vec![]);
    let scenario = scenario::console_scenario(&["combat.200=201"])
        .unwrap()
        .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    for activity in [Activity::InCombat, Activity::CombatState] {
        assert_eq!(facts.activity(FormId(INSIDE), activity), Some(1.0));
        assert_eq!(facts.activity(FormId(OUTSIDE), activity), Some(0.0));
    }
    assert_eq!(
        facts.activity(FormId(INSIDE), Activity::CombatTargetKeyword),
        None
    );
}

#[test]
fn a_fight_without_a_named_opponent_leaves_its_target_and_group_open() {
    let sources = sources();
    insert(&sources.connection, INSIDE, "ACHR", vec![]);
    insert(&sources.connection, OUTSIDE, "ACHR", vec![]);
    let scenario = scenario::console_scenario(&[
        "in-combat.200=1",
        "combat-state.201=2",
        "in-combat.14=1",
        "combat.14=none",
    ])
    .unwrap()
    .unwrap();
    let idle = EngineFacts::new(&sources.connection, None, None);
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let of_fight = [
        Activity::CombatTarget,
        Activity::CombatTargetKeyword,
        Activity::CombatGroupMembers,
    ];
    for activity in of_fight {
        for actor in [INSIDE, OUTSIDE] {
            assert_eq!(facts.activity(FormId(actor), activity), None);
            assert_eq!(idle.activity(FormId(actor), activity), Some(0.0));
        }
    }
    let player = FormId(PLAYER_REFERENCE);
    let of_player = of_fight.map(|activity| facts.activity(player, activity));
    assert_eq!(of_player, [Some(0.0), None, None]);
}

#[test]
fn a_dead_actor_has_an_unknown_killer() {
    let sources = sources();
    insert(&sources.connection, INSIDE, "ACHR", vec![]);
    let scenario = scenario::console_scenario(&["dead.200=1"])
        .unwrap()
        .unwrap();
    let idle = EngineFacts::new(&sources.connection, None, None);
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let ask = |facts: &EngineFacts<'_>| facts.activity(FormId(INSIDE), Activity::Killer);
    assert_eq!((ask(&idle), ask(&facts)), (Some(0.0), None));
}

#[test]
fn camera_event_uses_explicit_target_and_separates_categories_from_distance() {
    let sources = sources();
    let state = scenario::console_scenario(&[
        "camera=200",
        "clearance.200=0,50,-,120",
        "distance=23.5",
        "camera-action=3",
        "projectile=4",
        "delivery=2",
        "casting=1",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(state);
    let ask = |function, first, second| {
        let mut test = item(function);
        test.parameters[0].raw = Some(first);
        test.parameters[1].raw = second;
        condition_rules::Facts::function(
            &Functions(&facts),
            Call {
                item: &test,
                scope: Scope::default(),
            },
        )
    };
    assert_eq!(ask(407, 4, None), Ok(23.5));
    for (selector, value) in [(6, 3), (18, 4), (19, 2), (20, 1)] {
        assert_eq!(ask(407, selector, Some(value)), Ok(1.0));
        assert_eq!(ask(407, selector, Some(value + 1)), Ok(0.0));
        assert_eq!(
            ask(407, selector, None),
            Err(UnknownReason::ParameterMissing(1))
        );
    }
    assert!(ask(407, 999, None).is_err());
    assert_eq!(ask(515, 0, None), Ok(0.0));
    assert_eq!(ask(516, 0, None), Ok(50.0));
    assert!(ask(517, 0, None).is_err());
    assert_eq!(ask(518, 0, None), Ok(120.0));
    assert!(matches!(ask(36, 0, None), Err(UnknownReason::Unsettled(_))));
    for bad in [
        "distance=NaN",
        "distance=-1",
        "clearance.200=1,2,3",
        "clearance.200=0,inf,5,6",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
}

#[test]
fn observed_clock_and_view_are_scoped_to_one_evaluation() {
    let sources = sources();
    let mut providers = RuntimeConditions::default();
    providers.inputs_mut().set_calendar(Weekday::Monday, 2.0);
    let base = || {
        EngineFacts::new(&sources.connection, None, Some(9.0))
            .with_providers(&providers)
            .with_days(Some(2.0))
    };
    let observed = scenario::console_scenario(&["hour=18.25", "weekday=6", "first-person=0"])
        .unwrap()
        .unwrap();
    let facts = base().with_scenario(observed);
    let query = |facts: &EngineFacts<'_>, id| {
        condition_rules::Facts::function(
            &Functions(facts),
            Call {
                item: &item(id),
                scope: Scope::default(),
            },
        )
    };
    assert_eq!(query(&facts, 170), Ok(6.0));
    assert_eq!(query(&facts, 391), Ok(0.0));
    assert_eq!(query(&facts, 18), Ok(18.25));
    assert_eq!(facts.global_value(FormId(GAME_HOUR)), Some(18.25));
    assert_eq!(facts.hours(), Some(66.25));
    let next = facts.with_scenario(ConditionScenario::default());
    assert_eq!(query(&next, 170), Ok(3.0));
    assert!(query(&next, 391).is_err());
    assert_eq!(next.hours(), Some(57.0));
    let midnight = scenario::console_scenario(&["weekday=0", "hour=0", "first-person=1"])
        .unwrap()
        .unwrap();
    let other = base().with_scenario(midnight);
    assert_eq!(query(&other, 170), Ok(0.0));
    assert_eq!(query(&other, 391), Ok(1.0));
    assert_eq!(other.hour(), Some(0.0));
    for arg in [
        "weekday=7",
        "weekday=-1",
        "hour=NaN",
        "hour=-1",
        "hour=24",
        "hour=23.99999999",
        "first-person=3",
    ] {
        assert!(scenario::console_scenario(&[arg]).is_err(), "{arg}");
    }
    for arg in ["weekday=2", "hour=3", "first-person=1"] {
        assert!(scenario::console_scenario(&[arg, arg]).is_err());
    }
}

#[test]
fn observed_actor_fields_are_local_and_missing_values_can_fall_back() {
    let sources = sources();
    let mut runtime = RuntimeConditions::default();
    runtime
        .inputs_mut()
        .set_load(FormId(OUTSIDE), Some((12.0, 5.0)));
    let observed = scenario::console_scenario(&[
        "injured.200=1",
        "diseased.200=0",
        "procedure.200=-1",
        "clothing.200=35.5",
        "load.200=10,10",
        "speaking.200=0",
    ])
    .unwrap()
    .unwrap();
    let mut conflicting = observed.clone();
    conflicting
        .interactions
        .actors
        .get_mut(&FormId(INSIDE))
        .unwrap()
        .disease_sources = Some(vec![true]);
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&runtime)
        .with_scenario(observed);
    let ask = |facts: &EngineFacts<'_>, id, actor| {
        condition_rules::Facts::function(
            &Functions(facts),
            Call {
                item: &item(id),
                scope: Scope {
                    subject: Some(FormId(actor)),
                    ..Scope::default()
                },
            },
        )
    };
    for (id, value) in [
        (645, 1.0),
        (39, 0.0),
        (143, -1.0),
        (41, 35.5),
        (141, 0.0),
        (734, 0.0),
    ] {
        assert_eq!(ask(&facts, id, INSIDE), Ok(value));
        if id != 734 {
            assert!(ask(&facts, id, OUTSIDE).is_err());
        }
    }
    assert_eq!(ask(&facts, 734, OUTSIDE), Ok(1.0));
    assert!(ask(&facts, 305, INSIDE).is_err());
    let changed = facts.with_scenario(conflicting);
    assert!(matches!(
        ask(&changed, 39, INSIDE),
        Err(UnknownReason::Unsettled(_))
    ));
    for arg in [
        "injured.14=2",
        "diseased.0=0",
        "procedure.14=55",
        "procedure.14=-2",
        "load.14=4",
        "load.14=NaN,10",
        "load.14=3,inf",
        "clothing.14=101",
        "clothing.14=-1",
    ] {
        assert!(scenario::console_scenario(&[arg]).is_err(), "{arg}");
    }
    for arg in [
        "injured.14=0",
        "diseased.14=1",
        "procedure.14=0",
        "load.14=1,2",
        "clothing.14=0",
    ] {
        assert!(scenario::console_scenario(&[arg, arg]).is_err());
    }
}

#[test]
fn quest_observations_are_independent_and_scoped_by_quest_and_stage() {
    let sources = sources();
    let observed = scenario::console_scenario(&[
        "stage.abc=30",
        "done.abc.30=1",
        "done.abc.10=0",
        "running.abc=0",
        "done.def.0=0",
        "stage.def=0",
        "running.def=1",
        "stage.123=0",
        "done.123.0=1",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(observed);
    let ask = |id, quest, stage| {
        let mut test = item(id);
        test.parameters[0].form = Some(FormId(quest));
        test.parameters[1].raw = Some(stage);
        condition_rules::Facts::function(
            &Functions(&facts),
            Call {
                item: &test,
                scope: Scope::default(),
            },
        )
    };
    assert_eq!(ask(58, 0xabc, 0), Ok(30.0));
    assert_eq!(ask(59, 0xabc, 30), Ok(1.0));
    assert_eq!(ask(59, 0xabc, 10), Ok(0.0));
    assert_eq!(ask(56, 0xabc, 0), Ok(0.0));
    assert_eq!(ask(56, 0xdef, 0), Ok(1.0));
    assert_eq!(ask(59, 0xdef, 0), Ok(0.0));
    assert_eq!(ask(59, 0x123, 0), Ok(1.0));
    assert!(ask(59, 0xabc, 20).is_err());
    assert!(ask(58, 0x777, 0).is_err());
}

#[test]
fn invalid_duplicate_or_inconsistent_quest_observations_fail() {
    for arg in [
        "stage.0=1",
        "stage.1=65536",
        "done.1.-1=0",
        "done.1.65536=1",
        "done.1.2=3",
        "running.1=true",
    ] {
        assert!(scenario::console_scenario(&[arg]).is_err(), "{arg}");
    }
    for args in [
        ["stage.a=2", "stage.0A=2"],
        ["done.a.3=0", "done.A.03=1"],
        ["running.a=0", "running.A=0"],
        ["stage.a=4", "done.a.4=0"],
        ["done.a.5=1", "stage.a=4"],
    ] {
        assert!(scenario::console_scenario(&args).is_err(), "{args:?}");
    }
}

#[test]
fn scenario_measurements_override_only_the_requested_field_and_reference() {
    let sources = sources();
    let state = scenario::console_scenario(&[
        "range.200.201=31.25",
        "av.200.Health=17.5",
        "inventory.200.170=3,1",
        "equipped.200.170=1",
        "inventory.200.f=0,0",
        "equipped.201.170=0",
    ])
    .unwrap()
    .unwrap();
    let a = FormId(INSIDE);
    let b = FormId(OUTSIDE);
    let armor = FormId(0x170);
    let base = EngineFacts::new(&sources.connection, None, None);
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(state);
    assert_eq!(facts.distance(a, b), Some(31.25));
    assert_eq!(facts.distance(b, a), base.distance(b, a));
    assert_eq!(facts.actor_value(a, 24), Some(17.5));
    assert_eq!(facts.base_actor_value(a, 24), base.base_actor_value(a, 24));
    assert_eq!(facts.actor_value(b, 24), base.actor_value(b, 24));
    assert_eq!(
        facts.item_count(a, armor),
        Some(ItemCount {
            carried: 3,
            worn: 1
        })
    );
    assert_eq!(facts.item_count(a, FormId(15)), Some(ItemCount::default()));
    assert_eq!(facts.item_count(b, armor), base.item_count(b, armor));
    assert_eq!(facts.is_equipped(a, armor), Some(true));
    assert_eq!(facts.is_equipped(b, armor), Some(false));
}

#[test]
fn malformed_or_repeated_measurements_fail() {
    for bad in [
        "range.1.2=-1",
        "range.1.2=inf",
        "range.0.1=2",
        "av.1.Unknown=1",
        "av.1.Health=NaN",
        "inventory.1.2=0",
        "inventory.1.2=1,-1",
        "inventory.1.2=4294967296,0",
        "equipped.1.2=2",
        "intimidatable.1=3",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err(), "{bad}");
    }
    for arg in [
        "range.1.2=0",
        "av.1.Health=1",
        "inventory.1.2=0,0",
        "equipped.1.2=0",
        "intimidatable.1=1",
    ] {
        assert!(scenario::console_scenario(&[arg, arg]).is_err(), "{arg}");
    }
    assert!(scenario::console_scenario(&["av.1.Health=1", "av.01.health=2"]).is_err());
}

#[test]
fn rank_and_place_queries_distinguish_missing_empty_and_filled_bindings() {
    let sources = sources();
    insert(&sources.connection, 0x543, "REFR", vec![]);
    let scenario = scenario::console_scenario(&[
        "alias.333.1=none",
        "alias.333.2=200",
        "location-alias.333.3=222",
        "location-alias.333.4=none",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let scope = Scope {
        quest: Some(FormId(0x333)),
        subject: Some(FormId(INSIDE)),
        ..Scope::default()
    };
    let ask = |test: &ConditionItem| {
        evaluate(std::slice::from_ref(test), scope, &Functions(&facts)).strict()
    };
    let mut rank = item(73);
    rank.comparison = Comparison::Value(-1.0);
    rank.run_on = RunOn::QuestAlias;
    rank.run_on_argument = 1;
    rank.parameters[0].form = Some(FormId(GUARDS));
    // The slot is known to be empty, so not even the rank of a stranger passes.
    assert!(!ask(&rank).unwrap());
    rank.run_on_argument = 9;
    assert!(ask(&rank).is_err());
    rank.run_on = RunOn::Reference;
    rank.reference = Some(FormId(0x543));
    assert!(ask(&rank).unwrap());
    let mut cell = item(32);
    cell.flags = Flags::USE_ALIASES;
    cell.parameters[0].raw = Some(1);
    assert!(ask(&cell).unwrap());
    cell.run_on = RunOn::QuestAlias;
    cell.run_on_argument = 1;
    for alias in [1, 2] {
        cell.parameters[0].raw = Some(alias);
        assert!(!ask(&cell).unwrap());
    }
    let mut location = item(360);
    location.run_on = RunOn::QuestAlias;
    location.run_on_argument = 1;
    for alias in [3, 4] {
        location.parameters[0].raw = Some(alias);
        assert!(!ask(&location).unwrap());
    }
}

#[test]
fn temporary_actors_use_observed_traits_without_acquiring_a_placement() {
    let sources = sources();
    let actor = FormId(0xff000001);
    let mut live = RuntimeConditions::default();
    let c = live.inputs_mut().activity_mut();
    c.resolved_bases.insert(actor, FormId(COPY));
    c.perk_matches.insert((actor, FormId(PERK)), true);
    c.location_keywords.insert((actor, FormId(KEYWORD)), false);
    let facts = EngineFacts::new(&sources.connection, None, None).with_providers(&live);
    assert_eq!(facts.voice_type(actor), Some(Some(FormId(VOICE))));
    assert_eq!(facts.race(actor), Some(Some(FormId(NORD))));
    assert_eq!(facts.cell(actor), None);
    assert_eq!(facts.has_perk(actor, FormId(PERK)), Some(true));
    assert_eq!(facts.has_perk(actor, FormId(0x999)), None);
    let scenario = scenario::console_scenario(&[
        "voice-type.FF000001=123",
        "race.FF000001=124",
        "interior-cell.FF000001=28",
        "interior-cell.201=28",
        "sprinting.FF000001=0",
        "moving.FF000001=1",
        "perk-match.FF000001.121=0",
        "location-keyword.FF000001.103=1",
    ])
    .unwrap()
    .unwrap();
    let facts = facts.with_scenario(scenario);
    assert_eq!(facts.voice_type(actor), Some(Some(FormId(0x123))));
    assert_eq!(facts.race(actor), Some(Some(FormId(0x124))));
    assert_eq!(facts.activity(actor, Activity::Sprinting), Some(0.0));
    assert_eq!(facts.activity(actor, Activity::Moving), Some(1.0));
    assert_eq!(facts.has_perk(actor, FormId(PERK)), Some(false));
    assert_eq!(
        facts.location_has_keyword(actor, FormId(KEYWORD)),
        Some(true)
    );
    assert_eq!(facts.cell(actor), Some(FormId(40)));
    assert_eq!(facts.is_in_interior(actor), Some(true));
    assert_eq!(facts.worldspace(actor), Some(None));
    assert_eq!(facts.location(actor), Some(Some(FormId(TOWN))));
    assert_eq!(facts.placed_location(actor), None);
    assert_eq!(facts.location(FormId(OUTSIDE)), Some(Some(FormId(TOWN))));
    assert_eq!(
        facts.placed_location(FormId(OUTSIDE)),
        Some(Some(FormId(HOLD)))
    );
    live.inputs_mut().remove_reference(actor);
    let c = live.inputs_mut().activity_mut();
    assert!(c.perk_matches.is_empty() && c.location_keywords.is_empty());
    for bad in [
        "interior-cell.14=0",
        "race.14=0",
        "sprinting.14=3",
        "perk-match.14.121=-1",
        "location-keyword.14.103=2",
        "voice-type.14=0",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
}

#[test]
fn observed_subjects_keep_runtime_identity_and_placement_separate() {
    let sources = sources();
    let actor = FormId(0xff000001);
    let player = FormId(PLAYER_REFERENCE);
    let mut live = RuntimeConditions::default();
    let c = live.inputs_mut().activity_mut();
    c.current_locations.insert(actor, Some(FormId(HOLD)));
    c.editor_locations.insert(actor, Some(FormId(TOWN)));
    c.reference_types.insert((actor, FormId(KEYWORD)), true);
    c.resolved_bases.insert(actor, FormId(WOMAN));
    c.actor_sexes.insert(actor, Sex::Male);
    let original = live.clone();
    let scenario = scenario::console_scenario(&[
        "alias.120.1=FF000001",
        "actor-sex.FF000001=1",
        "resolved-base.FF000001=111",
        "current-location.200=none",
        "editor-location.14=none",
        "ref-type.14.106=0",
        "ref-type.FF000001.106=1",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&live)
        .with_scenario(scenario);
    assert_eq!(facts.base_record(actor), Some(FormId(COPY)));
    assert_eq!(facts.authored_base(actor), None);
    assert_eq!(facts.sex(actor), Some(Sex::Female));
    assert_eq!(facts.location(actor), Some(Some(FormId(HOLD))));
    assert_eq!(facts.is_in_location(actor, FormId(TOWN)), Some(false));
    assert_eq!(facts.is_placed_in_location(actor, FormId(HOLD)), Some(true));
    assert_eq!(facts.location(FormId(INSIDE)), Some(None));
    assert_eq!(
        facts.placed_location(FormId(INSIDE)),
        Some(Some(FormId(TOWN)))
    );
    assert_eq!(facts.placed_location(player), Some(None));
    assert_eq!(facts.has_reference_type(actor, FormId(KEYWORD)), Some(true));
    assert_eq!(facts.has_reference_type(actor, FormId(TOWN)), Some(true));
    assert_eq!(facts.has_reference_type(player, FormId(TOWN)), Some(false));
    assert_eq!(facts.has_reference_type(player, FormId(HOLD)), None);
    let mut test = item(72);
    test.run_on = RunOn::QuestAlias;
    test.run_on_argument = 1;
    test.parameters[0].form = Some(FormId(COPY));
    test.comparison = Comparison::Value(1.0);
    let scope = Scope {
        quest: Some(FormId(QUEST)),
        ..Scope::default()
    };
    assert!(
        evaluate(&[test], scope, &Functions(&facts))
            .strict()
            .unwrap()
    );
    live.inputs_mut().remove_reference(actor);
    let changed = EngineFacts::new(&sources.connection, None, None).with_providers(&live);
    assert_eq!(changed.base_record(actor), None);
    assert_eq!(changed.sex(actor), None);
    assert_eq!(changed.location(actor), None);
    assert_eq!(changed.placed_location(actor), None);
    assert_eq!(changed.has_reference_type(actor, FormId(KEYWORD)), None);
    let old = EngineFacts::new(&sources.connection, None, None).with_providers(&original);
    assert_eq!(old.base_record(actor), Some(FormId(WOMAN)));
    assert_eq!(old.sex(actor), Some(Sex::Male));
    for bad in [
        "actor-sex.200=2",
        "resolved-base.200=0",
        "ref-type.14.0=1",
        "current-location.0=none",
        "editor-location.14=0",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
}

#[test]
fn measured_ranges_and_faction_ranks_follow_their_snapshot_and_pair() {
    let sources = sources();
    let mut live = RuntimeConditions::default();
    let a = FormId(INSIDE);
    let b = FormId(OUTSIDE);
    let faction = FormId(TRADERS);
    let c = live.inputs_mut().activity_mut();
    c.distances.insert((a, b), f32::MAX);
    c.distances.insert((b, a), 0.0);
    c.faction_ranks.insert((a, faction), 0);
    c.faction_ranks.insert((b, faction), 4);
    let first = live.clone();
    let scenario = scenario::console_scenario(&[
        "range.201.200=12",
        "faction-rank.201.131=-1",
        "member.201.131=1",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&live)
        .with_scenario(scenario);
    assert_eq!(facts.distance(a, b), Some(f32::MAX));
    assert_eq!(facts.distance(b, a), Some(12.0));
    assert_eq!(facts.faction_rank(a, faction), Some(Some(0)));
    assert_eq!(facts.faction_rank(b, faction), Some(Some(-1)));
    assert_eq!(facts.observed_membership(b, faction), Some(true));
    live.inputs_mut().remove_reference(a);
    let c = live.inputs_mut().activity_mut();
    assert!(c.distances.is_empty());
    assert_eq!(c.faction_ranks.len(), 1);
    c.distances.insert((a, b), f32::INFINITY);
    let changed = EngineFacts::new(&sources.connection, None, None).with_providers(&live);
    assert_eq!(changed.distance(a, b), None);
    let old = EngineFacts::new(&sources.connection, None, None).with_providers(&first);
    assert_eq!(old.distance(b, a), Some(0.0));
    assert_eq!(old.faction_rank(b, faction), Some(Some(4)));
    for bad in [
        "faction-rank.201.131=128",
        "faction-rank.0.131=1",
        "faction-rank.201.131=-129",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
}

#[test]
fn shared_factions_use_effective_membership_and_preserve_uncertainty() {
    use condition_rules::Facts;
    let sources = sources();
    let ask = |id, observations: &[&str]| {
        let scenario = scenario::console_scenario(observations).unwrap().unwrap();
        let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
        let mut test = item(id);
        test.parameters[0].form = Some(FormId(OUTSIDE));
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(FormId(INSIDE)),
                ..Scope::default()
            },
        })
    };
    assert_eq!(ask(42, &["member.200.131=0"]), Ok(1.0));
    // A negative rank is no membership.
    assert_eq!(ask(42, &["member.201.130=0"]), Ok(0.0));
    assert_eq!(ask(42, &["member.201.130=0", "member.200.131=0"]), Ok(0.0));
    assert_eq!(ask(133, &["member.14.777=1", "member.200.777=1"]), Ok(1.0));
}

#[test]
fn membership_readings_do_not_replace_ranks_or_other_pairs() {
    use condition_rules::Facts;
    let sources = sources();
    let scenario = scenario::console_scenario(&["member.201.131=0", "member.200.131=1"])
        .unwrap()
        .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let ask = |actor, faction| {
        let mut test = item(71);
        test.parameters[0].form = Some(FormId(faction));
        test.parameters[0].raw = Some(faction);
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(FormId(actor)),
                ..Scope::default()
            },
        })
    };
    assert_eq!(ask(OUTSIDE, TRADERS), Ok(0.0));
    assert_eq!(ask(INSIDE, TRADERS), Ok(1.0));
    assert_eq!(ask(OUTSIDE, GUARDS), Ok(1.0));
    assert_eq!(
        facts.faction_rank(FormId(OUTSIDE), FormId(TRADERS)),
        Some(Some(-1))
    );
    for bad in ["member.201.0=1", "member.0.131=0", "member.201.131=2"] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
    assert!(scenario::console_scenario(&["member.201.131=0", "member.201.131=1"]).is_err());
}

#[test]
fn observed_actor_state_is_local_and_separates_modified_values() {
    let sources = sources();
    let mut state = scenario::console_scenario(&[
        "dead.14=1",
        "dead.200=0",
        "base-av.200.Health=80",
        "av.200.Health=35",
    ])
    .unwrap()
    .unwrap();
    let a = FormId(INSIDE);
    let b = FormId(OUTSIDE);
    state.inputs.activity_mut().opponents.insert(a, b);
    let baseline = EngineFacts::new(&sources.connection, None, None);
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(state);
    assert_eq!(facts.is_dead(FormId(PLAYER_REFERENCE)), Some(true));
    assert_eq!(facts.is_dead(a), Some(false));
    assert_eq!(facts.is_dead(b), baseline.is_dead(b));
    assert_eq!(facts.base_actor_value(a, 24), Some(80.0));
    assert_eq!(facts.actor_value(a, 24), Some(35.0));
    assert_eq!(
        facts.base_actor_value(b, 24),
        baseline.base_actor_value(b, 24)
    );
    assert_eq!(facts.activity(a, Activity::InCombat), Some(1.0));
    assert_eq!(
        facts.activity(b, Activity::InCombat),
        baseline.activity(b, Activity::InCombat)
    );
    for bad in [
        "dead.200=2",
        "dead.0=0",
        "base-av.200.Health=NaN",
        "base-av.200.Unknown=1",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
    for key in ["dead.200=0", "base-av.200.Health=80"] {
        assert!(scenario::console_scenario(&[key, key]).is_err());
    }
}

#[test]
fn explicit_loaded_flags_and_relation_codes_are_scoped() {
    let sources = sources();
    let state = scenario::console_scenario(&[
        "loaded.14=1",
        "loaded.200=0",
        "relation.200.201=0",
        "relation.201.200=1",
        "relation.14.200=2",
        "relation.200.14=3",
    ])
    .unwrap()
    .unwrap();
    let a = FormId(INSIDE);
    let b = FormId(OUTSIDE);
    let player = FormId(PLAYER_REFERENCE);
    for (from, to, expected) in [
        (a, b, Relation::Neutral),
        (b, a, Relation::Enemy),
        (player, a, Relation::Ally),
        (a, player, Relation::Friend),
    ] {
        let pair = &state.interactions.pairs[&(from, to)];
        assert_eq!(pair.relation, Some(expected));
        assert_eq!(pair.hostile, None);
    }
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(state);
    assert_eq!(facts.loaded_3d(player), Some(true));
    assert_eq!(facts.loaded_3d(a), Some(false));
    assert_eq!(facts.loaded_3d(b), None);
    for arg in [
        "loaded.0=1",
        "loaded.200=2",
        "relation.200.201=4",
        "relation.0.1=1",
        "relation.1.2=-1",
    ] {
        assert!(scenario::console_scenario(&[arg]).is_err(), "{arg}");
    }
    for arg in ["loaded.14=0", "relation.1.2=0"] {
        assert!(scenario::console_scenario(&[arg, arg]).is_err());
    }
}

#[test]
fn hit_and_death_data_distinguish_missing_records_from_missing_observations() {
    use condition_rules::Facts;
    let sources = sources();
    let scenario = scenario::console_scenario(&[
        "hit-location.200=1",
        "killing-limb.200=none",
        "death-cause.200=3",
        "death-cause.201=none",
        "attack-keywords.200=311",
        "crime-faction.200=301",
        "threat-ratio.200.201=1.25",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let ask = |id, actor, param| {
        let mut test = item(id);
        test.parameters[0].form = Some(FormId(param));
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(FormId(actor)),
                ..Scope::default()
            },
        })
    };
    assert_eq!(ask(390, INSIDE, 0), Ok(1.0));
    assert_eq!(ask(495, INSIDE, 0), Ok(-1.0));
    assert!(ask(495, OUTSIDE, 0).is_err());
    assert_eq!(ask(396, INSIDE, 0), Ok(3.0));
    assert_eq!(ask(396, OUTSIDE, 0), Ok(-1.0));
    assert_eq!(ask(697, INSIDE, 0x311), Ok(1.0));
    assert_eq!(ask(697, INSIDE, 0x312), Ok(0.0));
    assert_eq!(ask(152, INSIDE, 0x301), Ok(1.0));
    assert_eq!(ask(152, INSIDE, 0x302), Ok(0.0));
    assert_eq!(ask(477, INSIDE, OUTSIDE), Ok(1.25));
    assert!(ask(477, OUTSIDE, INSIDE).is_err());
    for bad in [
        "hit-location.200=6",
        "death-cause.200=-2",
        "threat-ratio.200.201=NaN",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
}

#[test]
fn ownership_and_faction_history_do_not_substitute_current_bounties() {
    use condition_rules::Facts;
    let sources = sources();
    let scenario = scenario::console_scenario(&[
        "infamy.violent.777=8",
        "infamy.nonviolent.777=7",
        "infamy.violent.778=1",
        "unwitnessed-theft.777=6",
        "crime-gold.14.all.777=200",
        "cell-owners.300=7,777",
        "cell-owners.301=none",
        "resolved-base.14=7",
        "no-bleedout-recovery.200=1",
        "talked.201=1",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let ask = |id, arg, owner| {
        let mut test = item(id);
        test.parameters[0].form = Some(FormId(arg));
        test.parameters[1].raw = Some(owner);
        test.parameters[1].form = (owner != 0).then_some(FormId(owner));
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(FormId(INSIDE)),
                ..Scope::default()
            },
        })
    };
    for (id, value) in [(533, 15.0), (534, 8.0), (535, 7.0), (366, 6.0)] {
        assert_eq!(ask(id, 0x777, 0), Ok(value));
    }
    assert!(ask(533, 0x778, 0).is_err());
    assert_eq!(ask(280, 0x300, 0), Ok(1.0));
    assert_eq!(ask(280, 0x300, 0x777), Ok(1.0));
    assert_eq!(ask(280, 0x300, 0x778), Ok(0.0));
    assert_eq!(ask(280, 0x301, 0), Ok(0.0));
    assert!(ask(280, 0x302, 0).is_err());
    assert_eq!(ask(694, 0, 0), Ok(1.0));
    assert_eq!(ask(172, OUTSIDE, 0), Ok(1.0));
}

#[test]
fn spell_identity_expires_on_slot_replacement() {
    use condition_rules::Facts;
    let sources = sources();
    let mut live = RuntimeConditions::default();
    let actor = FormId(INSIDE);
    live.inputs_mut()
        .activity_mut()
        .equipped_spells
        .insert((actor, SpellSlot::Left), Some(FormId(0x400)));
    let ask = |live: &RuntimeConditions, observations: &[&str], slot| {
        let mut facts = EngineFacts::new(&sources.connection, None, None).with_providers(live);
        if let Some(scenario) = scenario::console_scenario(observations).unwrap() {
            facts = facts.with_scenario(scenario);
        }
        let mut test = item(595);
        test.parameters[0].form = Some(FormId(0x400));
        test.parameters[1].raw = Some(slot);
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(actor),
                ..Scope::default()
            },
        })
    };
    assert_eq!(ask(&live, &[], 0), Ok(1.0));
    assert!(ask(&live, &[], 1).is_err());
    assert_eq!(ask(&live, &["equipped-spell.200.left=none"], 0), Ok(0.0));
    assert_eq!(ask(&live, &["equipped-spell.200.voice=401"], 2), Ok(0.0));
    assert!(ask(&live, &["left-type.200=5"], 0).is_err());
    live.inputs_mut().set_spell(actor, SpellSlot::Left, None);
    assert!(ask(&live, &[], 0).is_err());
}

#[test]
fn player_history_and_simultaneous_actions_are_independent() {
    use condition_rules::Facts;
    let sources = sources();
    let scenario = scenario::console_scenario(&[
        "last-action=5",
        "active-action.2=1",
        "active-action.13=1",
        "active-action.5=0",
        "player-knows.222=0",
        "misc-stat.Locks_Picked=21",
        "collected-note.4=1",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let ask = |id, actor, raw| {
        let mut test = item(id);
        test.parameters[0].raw = Some(raw);
        if id == 493 {
            test.parameters[0].form = Some(FormId(raw));
        }
        if id == 312 {
            test.parameters[0].text = Some("Locks Picked".into());
        }
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: actor,
                ..Scope::default()
            },
        })
    };
    assert_eq!(ask(312, None, 0), Ok(21.0));
    assert_eq!(ask(367, None, 0), Ok(5.0));
    assert_eq!(ask(368, None, 5), Ok(0.0));
    for action in [2, 13] {
        assert_eq!(ask(368, None, action), Ok(1.0));
    }
    assert!(ask(368, None, 1).is_err());
    assert!(ask(368, None, 15).is_err());
    assert_eq!(ask(493, None, 0x222), Ok(0.0));
    assert!(ask(493, None, 0x223).is_err());
    assert_eq!(ask(381, Some(FormId(PLAYER_REFERENCE)), 4), Ok(1.0));
    assert_eq!(ask(381, Some(FormId(INSIDE)), 4), Ok(0.0));
    assert!(ask(381, None, 4).is_err());
    for bad in [
        "active-action.0=1",
        "last-action=15",
        "player-knows.0=0",
        "misc-stat.=10",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err(), "{bad}");
    }
    assert!(scenario::console_scenario(&["active-action.2=0", "active-action.2=1"]).is_err());
}

#[test]
fn crime_and_speaker_bindings_are_directed_and_expire_with_the_other_reference() {
    use condition_rules::Facts;
    let sources = sources();
    let mut live = RuntimeConditions::default();
    let c = live.inputs_mut().activity_mut();
    let actor = FormId(INSIDE);
    let other = FormId(OUTSIDE);
    c.speakers.insert(actor, Some(other));
    c.crime_awareness.insert((actor, other, 3), true);
    let ask = |live: &RuntimeConditions, id, from, to, crime| {
        let facts = EngineFacts::new(&sources.connection, None, None).with_providers(live);
        let mut test = item(id);
        test.parameters[0].form = Some(to);
        test.parameters[1].raw = crime;
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(from),
                ..Scope::default()
            },
        })
    };
    assert_eq!(ask(&live, 122, actor, other, Some(3)), Ok(1.0));
    assert!(ask(&live, 122, other, actor, Some(3)).is_err());
    assert!(ask(&live, 122, actor, other, Some(4)).is_err());
    assert_eq!(
        ask(&live, 122, actor, other, None),
        Err(UnknownReason::ParameterMissing(1))
    );
    assert_eq!(ask(&live, 370, actor, other, None), Ok(1.0));
    assert_eq!(ask(&live, 370, actor, actor, None), Ok(0.0));
    live.inputs_mut().remove_reference(other);
    assert!(ask(&live, 370, actor, other, None).is_err());
    assert!(ask(&live, 122, actor, other, Some(3)).is_err());
}

#[test]
fn spell_entry_point_facts_belong_to_the_temporary_reference() {
    use condition_rules::Facts;
    let sources = sources();
    let scenario = scenario::console_scenario(&[
        "effect-keywords.aaa=301,302",
        "effect-skills.aaa=18,19",
        "casting-perk.aaa=303",
        "effect-keywords.bbb=none",
        "casting-perk.bbb=none",
        "poison.aaa=1",
        "waiting.200=0",
        "owns-cell.200=1",
        "group-targets.200=3",
        "weapon-skill.201=6",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let ask = |id, subject, raw| {
        let mut test = item(id);
        test.parameters[0].raw = Some(raw);
        if matches!(id, 693 | 713) {
            test.parameters[0].form = Some(FormId(raw));
        }
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(FormId(subject)),
                ..Scope::default()
            },
        })
    };
    for (id, n, expected) in [
        (693, 0x302, 1.0),
        (693, 0x303, 0.0),
        (696, 19, 1.0),
        (696, 20, 0.0),
        (713, 0x303, 1.0),
        (721, 0, 1.0),
    ] {
        assert_eq!(ask(id, 0xaaa, n), Ok(expected));
        assert!(ask(id, 0xccc, n).is_err());
    }
    assert_eq!(ask(693, 0xbbb, 0x302), Ok(0.0));
    assert_eq!(ask(713, 0xbbb, 0x303), Ok(0.0));
    assert!(ask(696, 0xbbb, 19).is_err());
    assert_eq!(ask(111, INSIDE, 0), Ok(0.0));
    assert_eq!(ask(146, INSIDE, 0), Ok(1.0));
    assert_eq!(ask(416, INSIDE, 0), Ok(3.0));
    assert_eq!(ask(109, OUTSIDE, 6), Ok(1.0));
    assert_eq!(ask(109, OUTSIDE, 7), Ok(0.0));
}

#[test]
fn reference_and_world_observations_have_separate_scopes() {
    use condition_rules::Facts;
    let sources = sources();
    let scenario = scenario::console_scenario(&[
        "skipping-time=1",
        "scene-package.200=0",
        "playable-race.200=1",
        "item-health.200=1.5",
        "scale.200=1.25",
        "turn-direction.200=2",
        "attacked.200=1",
        "facing-up.200=0",
        "knocked-down.200=1",
        "intimidated-by-player.200=1",
        "walk-speed.200=75",
        "continuing-package.200=0",
        "unconscious.200=1",
        "left-up.200=0",
        "actor-running.200=1",
        "no-rumors.200=0",
        "ignore-friendly-hits.200=1",
        "hours-dead.200=3.5",
        "last-hit-critical.200=0",
        "ignoring-combat.200=1",
        "light-level.200=81.5",
        "wind-speed=0.25",
        "weather-percent=0.75",
        "player-murdered=1",
        "gore-disabled=0",
        "high-process-count=17",
        "real-hours=1.5",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let ask = |id, subject| {
        Functions(&facts).function(Call {
            item: &item(id),
            scope: Scope {
                subject,
                ..Scope::default()
            },
        })
    };
    for (id, expected) in [
        (254, 1.0),
        (429, 0.0),
        (723, 1.5),
        (24, 1.25),
        (26, 2.0),
        (63, 1.0),
        (106, 0.0),
        (107, 1.0),
        (116, 1.0),
        (142, 75.0),
        (150, 0.0),
        (242, 1.0),
        (285, 0.0),
        (287, 1.0),
        (320, 0.0),
        (338, 1.0),
        (361, 3.5),
        (508, 0.0),
        (710, 1.0),
        (711, 81.5),
    ] {
        assert_eq!(ask(id, Some(FormId(INSIDE))), Ok(expected), "{id}");
        assert!(
            matches!(ask(id, Some(FormId(OUTSIDE))), Err(UnknownReason::Fact(_))),
            "{id}"
        );
        assert_eq!(ask(id, None), Err(UnknownReason::NoSubject));
    }
    for (id, expected) in [
        (175, 1.0),
        (265, 1.0),
        (147, 0.25),
        (148, 0.75),
        (176, 1.0),
        (547, 0.0),
        (554, 17.0),
        (716, 1.5),
    ] {
        assert_eq!(ask(id, None), Ok(expected), "{id}");
    }
    for bad in [
        "scale.200=0",
        "walk-speed.200=-1",
        "light-level.200=151",
        "turn-direction.200=3",
        "hours-dead.200=NaN",
        "weather-percent=1.1",
        "wind-speed=-1",
        "real-hours=-1",
        "actor-running.200=2",
        "high-process-count=1.5",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err(), "{bad}");
    }
    assert!(scenario::console_scenario(&["player-murdered=0", "player-murdered=1"]).is_err());
}

#[test]
fn documented_legacy_results_do_not_supply_values_for_other_obsolete_functions() {
    use condition_rules::Facts;
    let sources = sources();
    let facts = EngineFacts::new(&sources.connection, None, None);
    let ask = |id, subject, raw| {
        let mut test = item(id);
        test.parameters[0].raw = raw;
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject,
                ..Scope::default()
            },
        })
    };
    let actor = Some(FormId(INSIDE));
    for id in [64, 112, 128, 282, 306, 437, 473, 488] {
        let raw = matches!(id, 437 | 473).then_some(0);
        assert_eq!(ask(id, actor, raw), Ok(if id == 128 { 1.0 } else { 0.0 }));
        assert_eq!(ask(id, None, raw), Err(UnknownReason::NoSubject));
    }
    for id in [437, 473] {
        assert_eq!(
            ask(id, actor, None),
            Err(UnknownReason::ParameterMissing(0))
        );
    }
    for id in [309, 520, 530] {
        assert_eq!(ask(id, None, None), Ok(0.0));
    }
    assert_eq!(
        ask(521, None, None),
        Ok(f32::from(u8::from(cfg!(target_os = "windows"))))
    );
    for id in [225, 229, 315, 479, 1028] {
        assert_eq!(ask(id, actor, None), Err(UnknownReason::Function));
    }
}

#[test]
fn observations_preserve_faction_zone_limb_and_stage_arguments() {
    use condition_rules::Facts;
    let sources = sources();
    let scenario = scenario::console_scenario(&[
        "zone.200=300",
        "zone.201=none",
        "expelled.301=1",
        "limb-gone.200.1=0",
        "critical-stage.200=3",
        "package-type.200=-1",
        "sold-stolen=75",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let ask = |id, actor: Option<u32>, n| {
        let mut test = item(id);
        test.parameters[0].raw = Some(n);
        if matches!(id, 193 | 445) {
            test.parameters[0].form = Some(FormId(n));
        }
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: actor.map(FormId),
                ..Scope::default()
            },
        })
    };
    assert_eq!(ask(110, Some(INSIDE), 0), Ok(-1.0));
    assert_eq!(ask(190, None, 0), Ok(75.0));
    assert_eq!(ask(193, None, 0x301), Ok(1.0));
    assert!(ask(193, None, 0x300).is_err());
    assert_eq!(ask(397, Some(INSIDE), 1), Ok(0.0));
    assert!(ask(397, Some(INSIDE), 0).is_err());
    assert_eq!(ask(445, Some(INSIDE), 0x300), Ok(1.0));
    assert_eq!(ask(445, Some(OUTSIDE), 0x300), Ok(0.0));
    assert_eq!(ask(528, Some(INSIDE), 3), Ok(1.0));
    assert_eq!(ask(528, Some(INSIDE), 2), Ok(0.0));
    assert!(ask(528, Some(INSIDE), 5).is_err());
    for bad in [
        "zone.200=0",
        "limb-gone.200.6=1",
        "critical-stage.200=5",
        "package-type.200=-2",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err(), "{bad}");
    }
}

#[test]
fn does_not_exist_requires_a_resolved_empty_slot() {
    let sources = sources();
    let scenario = scenario::console_scenario(&["alias.333.1=201", "alias.333.2=none"])
        .unwrap()
        .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let scope = Scope {
        quest: Some(FormId(0x333)),
        ..Scope::default()
    };
    let ask = |run_on, slot| {
        let mut test = item(726);
        test.run_on = run_on;
        test.run_on_argument = slot;
        test.comparison = Comparison::Value(1.0);
        evaluate(&[test], scope, &Functions(&facts)).strict().ok()
    };
    assert_eq!(ask(RunOn::QuestAlias, 1), Some(false));
    assert_eq!(ask(RunOn::QuestAlias, 2), Some(true));
    assert_eq!(ask(RunOn::QuestAlias, 3), None);
    assert_eq!(ask(RunOn::Subject, 0), None);
}

#[test]
fn typed_scenarios_supply_each_activity_and_slot_with_its_own_parameters() {
    use condition_rules::Facts;
    let sources = sources();
    let scenario = scenario::console_scenario(&[
        "sight.200.201=1",
        "used-type.200=4",
        "cleared.201=0",
        "within.200.333.75=1",
        "dangerous-water.200=0",
        "last-mount=200",
        "emotion.200=3",
        "emotion-value.200=55.5",
        "velocity.200.Z=-3",
        "graph-float.200.Rate=0.25",
        "protected.200=1",
        "camera=201",
        "visible.201.back=0",
        "visible.201.front=1",
        "target-linear.200.Z=42",
        "visible.201.right=1",
        "visible.201.left=0",
        "spell.200.right=2,4",
        "ward.200=2",
        "entry.200.65536=1",
        "target-offset.200.Z=-45",
        "target-speed.200=99",
        "target-angle.200.Z=15",
        "container.200=201",
        "location-loaded.201=1",
        "instant-exit.200=1",
        "friend-state.200=0",
        "bump-direction.200=-1",
        "graph-bool.200.Injured=1",
        "crash-land.200=0",
        "hasty-land.200=1",
        "bribe-success.200=1",
        "arresting.200=0",
        "graph-int.200.Index=-3",
        "shout-variation.200=2",
        "shout-variation.201=-1",
        "activator-height.200=63.5",
        "current-speed.200=54",
        "current-angle.200.Z=-22",
        "quick-exit.200=0",
        "knocked-state.200=4",
        "patrol-queued.200=1",
        "fast-travel.200=0",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let ask = |id, who, raw, package| {
        let mut test = item(id);
        test.parameters[0].raw = Some(raw);
        if matches!(id, 27 | 624 | 250 | 625 | 524 | 525) {
            test.parameters[0].form = Some(FormId(OUTSIDE));
        }
        if matches!(id, 447 | 675) {
            test.parameters[0].text = Some(if id == 447 { "Rate" } else { "Index" }.into());
        }
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(FormId(who)),
                package: Some(FormId(package)),
                ..Scope::default()
            },
        })
    };
    let cases = [
        (27, 0, 1.0),
        (247, 4, 1.0),
        (524, 0, 0.0),
        (525, 0, 1.0),
        (619, 90, 42.0),
        (250, 0, 0.0),
        (325, 75, 1.0),
        (332, 0, 0.0),
        (339, 0, 1.0),
        (434, 0, 3.0),
        (435, 0, 55.5),
        (446, 90, -3.0),
        (447, 0, 0.25),
        (476, 0, 1.0),
        (522, 0, 1.0),
        (523, 0, 0.0),
        (571, 1, 2.0),
        (572, 1, 4.0),
        (602, 2, 1.0),
        (614, 65536, 1.0),
        (620, 90, -45.0),
        (621, 0, 99.0),
        (622, 90, 15.0),
        (624, 0, 1.0),
        (625, 0, 1.0),
        (637, 0, 1.0),
        (638, 0, 0.0),
        (642, 0, -1.0),
        (645, 0, 1.0),
        (646, 0, 0.0),
        (647, 0, 1.0),
        (654, 0, 1.0),
        (657, 0, 0.0),
        (675, 0, -3.0),
        (676, 0, 2.0),
        (680, 0, 63.5),
        (683, 0, 54.0),
        (684, 90, -22.0),
        (703, 0, 0.0),
        (725, 0, 4.0),
        (732, 0, 1.0),
        (733, 0, 0.0),
    ];
    assert_eq!(cases.len(), 42);
    for (id, raw, expected) in cases {
        assert_eq!(ask(id, INSIDE, raw, 0x333), Ok(expected), "function {id}");
    }
    assert_eq!(ask(676, OUTSIDE, 0, 0x333), Ok(-1.0));
    assert!(ask(676, PLAYER_REFERENCE, 0, 0x333).is_err());
    assert_eq!(ask(602, INSIDE, 1, 0x333), Ok(0.0));
    assert_eq!(ask(247, INSIDE, 17, 0x333), Ok(0.0));
    assert_eq!(ask(339, OUTSIDE, 0, 0x333), Ok(0.0));
    assert!(ask(325, INSIDE, 75, 0x334).is_err());
    for (id, raw) in [
        (620, 88),
        (620, 2),
        (571, 0),
        (572, 2),
        (614, 131072),
        (325, 14),
    ] {
        assert!(ask(id, INSIDE, raw, 0x333).is_err(), "{id}");
    }
    for id in [27, 332, 434, 624, 675, 683] {
        assert!(ask(id, OUTSIDE, 0, 0x333).is_err(), "{id}");
    }
    assert_eq!(ask(9999, INSIDE, 0, 0x333), Err(UnknownReason::Function));
}

#[test]
fn a_scenario_hides_only_the_live_readings_that_it_replaces() {
    use condition_rules::Facts;
    let sources = sources();
    let [a, b] = [INSIDE, OUTSIDE].map(FormId);
    let mut runtime = RuntimeConditions::default();
    let live = runtime.inputs_mut().activity_mut();
    live.camera_target = Some(b);
    live.last_mount = Some(Some(a));
    live.events.insert(2, b);
    live.visible.insert(a, [Some(true), None]);
    live.visible.insert(b, [Some(false), Some(true)]);
    let actor = live.references.entry(a).or_default();
    actor.current_speed = Some(5.0);
    actor.velocity = [Some(1.0), Some(2.0), None];
    let ask = |args: &[&str], id, raw| {
        let scenario = scenario::console_scenario(args).unwrap().unwrap();
        let facts = EngineFacts::new(&sources.connection, None, None)
            .with_providers(&runtime)
            .with_scenario(scenario);
        let mut test = item(id);
        test.parameters[0].raw = Some(raw);
        let subject = Some(a);
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject,
                ..Scope::default()
            },
        })
    };
    let other = ["protected.200=1", "velocity.200.X=9"];
    assert_eq!(ask(&other, 683, 0), Ok(5.0));
    assert_eq!(ask(&other, 446, 88), Ok(9.0));
    assert_eq!(ask(&other, 446, 89), Ok(2.0));
    assert_eq!(ask(&other, 339, 0), Ok(1.0));
    assert_eq!(ask(&["last-mount=none"], 339, 0), Ok(0.0));
    // The camera of the scenario goes before the live one.
    assert_eq!(ask(&other, 522, 0), Ok(0.0));
    assert_eq!(ask(&["camera=200"], 522, 0), Ok(1.0));
}

#[test]
fn captured_activity_is_immutable_and_forgets_incoming_links_on_removal() {
    let sources = sources();
    let mut world = World::new();
    let mut runtime = RuntimeConditions::default();
    let a = FormId(INSIDE);
    let b = FormId(OUTSIDE);
    let activity = runtime.inputs_mut().activity_mut();
    activity.sight.insert((a, b), false);
    let actor = activity.references.entry(a).or_default();
    actor.container = Some(Some(b));
    actor.current_speed = Some(5.0);
    world.insert_resource(runtime);
    let first = Moment::now(&mut world);
    {
        let mut live = world.resource_mut::<RuntimeConditions>();
        live.inputs_mut().remove_reference(b);
        live.register(683, |_| Ok(9.0)).unwrap();
    }
    let next = Moment::now(&mut world);
    for (id, value) in [(27, 0.0), (624, 1.0)] {
        let mut test = item(id);
        test.parameters[0].form = Some(b);
        assert_eq!(read_input(&sources, &first, Some(a), &test), Ok(value));
        assert!(read_input(&sources, &next, Some(a), &test).is_err());
    }
    assert_eq!(read_input(&sources, &first, Some(a), &item(683)), Ok(5.0));
    assert_eq!(read_input(&sources, &next, Some(a), &item(683)), Ok(9.0));
    assert_eq!(
        read_input(&sources, &first, None, &item(683)),
        Err(UnknownReason::NoSubject)
    );
}

#[test]
fn activity_parser_rejects_ambiguous_keys_invalid_slots_and_nonfinite_values() {
    for arg in [
        "velocity.200.A=1",
        "target-angle.200.Z=inf",
        "current-speed.200=-1",
        "last-mount=0",
        "within.200.0.1=1",
        "sight.200.201=2",
        "visible.201.up=1",
        "container.200=0",
        "spell.200.left=1,5",
        "spell.200.left=3,1",
        "spell.200.none=1,2",
        "graph-float.200.Speed=NaN",
        "graph-bool.200.Injured=2",
        "entry.200.foo=1",
        "emotion.200=-1",
        "replaced.200.voice=1",
        "replaced.200.right=0.5",
        "shout-variation.200=-2",
        "shout-variation.200=65536",
        "unknown.200=1",
    ] {
        assert!(scenario::console_scenario(&[arg]).is_err(), "{arg}");
    }
    for arg in [
        "replaced.200.left=-1",
        "container.200=none",
        "last-mount=none",
        "target-offset.200.Z=0",
        "sight.200.201=0",
        "spell.200.left=0,1",
        "graph-int.200.Index=-1",
        "visible.201.left=0",
        "within.200.333.0=1",
    ] {
        assert!(scenario::console_scenario(&[arg]).is_ok(), "{arg}");
        assert!(scenario::console_scenario(&[arg, arg]).is_err(), "{arg}");
    }
    assert!(scenario::console_scenario(&["graph-int.200.X=1", "graph-bool.200.X=0"]).is_err());
}

#[test]
fn changed_quest_activity_does_not_reuse_initial_aliases() {
    let db = pack_with_quests();
    let scenario =
        scenario::console_scenario(&["running.140=0", "running.141=1", "alias.140.2=201"])
            .unwrap()
            .unwrap();
    let facts = EngineFacts::new(&db, None, None).with_scenario(scenario);
    assert_eq!(facts.alias_reference(FormId(WAITING), 0), None);
    assert_eq!(facts.alias_reference(FormId(RUNNING), 0), None);
    assert_eq!(facts.alias_location(FormId(RUNNING), 4), None);
    assert_eq!(
        facts.alias_reference(FormId(RUNNING), 2),
        Some(Some(FormId(OUTSIDE)))
    );
}

#[test]
fn package_reference_and_null_checks_share_the_actors_input() {
    let sources = sources();
    let a = FormId(INSIDE);
    let b = FormId(OUTSIDE);
    let p = FormId(0x444);
    let mut live = RuntimeConditions::default();
    let c = live.inputs_mut().activity_mut();
    c.actor_package_refs.insert((a, p, 1), Some(b));
    c.actor_package_refs.insert((b, p, 1), Some(a));
    c.package_refs.insert((p, 1), Some(p));
    let scenario =
        scenario::console_scenario(&["package-ref.200.444.1=none", "package-ref.200.444.2=201"])
            .unwrap()
            .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&live)
        .with_scenario(scenario);
    let scope = |subject| Scope {
        subject,
        package: Some(p),
        ..Scope::default()
    };
    let mut test = item(72);
    test.run_on = RunOn::PackageData;
    test.run_on_argument = 1;
    for (actor, expected) in [(Some(a), None), (Some(b), Some(a)), (None, Some(p))] {
        let scope = scope(actor);
        assert_eq!(facts.run_on(Call { item: &test, scope }), Ok(expected));
        assert_eq!(facts.null_package_data(scope, 1), Some(expected.is_none()));
    }
    assert_eq!(facts.package_reference(scope(Some(a)), 2), Some(Some(b)));
    assert_eq!(facts.package_reference(scope(Some(b)), 2), None);
    assert_eq!(facts.null_package_data(scope(None), 2), None);
    assert!(
        scenario::console_scenario(&["package-ref.200.444.1=none", "package-ref.200.444.1=201"])
            .is_err()
    );
    live.inputs_mut().remove_reference(a);
    let c = live.inputs_mut().activity_mut();
    assert!(c.actor_package_refs.is_empty());
    assert_eq!(c.package_refs.get(&(p, 1)), Some(&Some(p)));
}

#[test]
fn a_known_empty_run_on_fails_every_comparison_but_an_unread_one_stays_open() {
    const THING: u32 = 0x543;
    let sources = sources();
    insert(&sources.connection, THING, "REFR", vec![]);
    let mut live = RuntimeConditions::default();
    let c = live.inputs_mut().activity_mut();
    let actor = FormId(INSIDE);
    let other = FormId(OUTSIDE);
    c.opponents.insert(actor, other);
    c.links.insert((actor, None), Some(other));
    c.links.insert((actor, Some(other)), Some(other));
    let scenario = scenario::console_scenario(&[
        "combat.200=none",
        "alias.333.1=none",
        "alias.333.2=201",
        "story.333.1.ref=none",
        "package-ref.444.1=none",
        "link.200=none",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&live)
        .with_scenario(scenario);
    assert_eq!(
        facts.linked_reference(actor, Some(other)),
        Some(Some(other))
    );
    let scope = Scope {
        subject: Some(actor),
        quest: Some(FormId(0x333)),
        package: Some(FormId(0x444)),
        ..Scope::default()
    };
    let ask = |test: &ConditionItem, scope| {
        evaluate(std::slice::from_ref(test), scope, &Functions(&facts)).strict()
    };
    for run_on in [
        RunOn::CombatTarget,
        RunOn::LinkedReference,
        RunOn::QuestAlias,
        RunOn::PackageData,
        RunOn::EventData,
    ] {
        for id in [67, 69, 71, 72, 136, 214, 223, 359, 560, 699] {
            let mut test = item(id);
            test.run_on = run_on;
            test.run_on_argument = 1;
            test.parameters[0].form = Some(other);
            for expected in [0.0, 1.0] {
                test.comparison = Comparison::Value(expected);
                assert_eq!(ask(&test, scope), Ok(false), "{id} {run_on:?}");
            }
            test.run_on_argument = 9;
            if run_on != RunOn::LinkedReference {
                assert!(
                    ask(
                        &test,
                        Scope {
                            subject: Some(other),
                            ..scope
                        }
                    )
                    .is_err()
                );
            }
            test.run_on = RunOn::Subject;
            assert!(ask(&test, Scope::default()).is_err());
        }
    }
    for id in [1, 70, 73, 566] {
        let mut test = item(id);
        test.run_on = RunOn::CombatTarget;
        assert_eq!(ask(&test, scope), Ok(false), "{id}");
    }
    // Only an actor fights.
    let mut thing = item(72);
    thing.run_on = RunOn::CombatTarget;
    thing.parameters[0].form = Some(other);
    let ask_thing = |id| {
        let subject = Some(FormId(id));
        ask(&thing, Scope { subject, ..scope })
    };
    assert_eq!(ask_thing(THING), Ok(false));
    assert!(ask_thing(OUTSIDE).is_err());
    // This one is not about a reference.
    let mut global = item(74);
    global.run_on = RunOn::CombatTarget;
    global.parameters[0].form = Some(other);
    assert!(ask(&global, scope).is_err());
    for pair in [
        ["combat.200=201", "combat.200=none"],
        ["combat.200=none", "combat.200=201"],
        ["link.200=201", "link.200=none"],
    ] {
        assert!(scenario::console_scenario(&pair).is_err());
    }
}

#[test]
fn a_quest_keeps_its_triggering_event_across_target_and_event_changes() {
    let sources = sources();
    let mut live = RuntimeConditions::default();
    let actor = FormId(INSIDE);
    let other = FormId(OUTSIDE);
    let quest = FormId(QUEST);
    let c = live.inputs_mut().activity_mut();
    c.set_opponent(actor, Some(other));
    c.events.insert(-1, actor);
    c.events.insert(7, other);
    c.events.insert(8, other);
    c.story.insert((None, 8), StoryMember::Number(0.0));
    c.retain_story_event(quest);
    let first = live.clone();
    let c = live.inputs_mut().activity_mut();
    c.set_opponent(actor, None);
    c.replace_story_event(None, HashMap::from([(9, StoryMember::Form(actor))]));
    let facts = EngineFacts::new(&sources.connection, None, None).with_providers(&live);
    assert_eq!(facts.opponent(actor), Some(None));
    assert_eq!(facts.story_member(None, 7), None);
    assert_eq!(
        facts.story_member(Some(quest), 7),
        Some(StoryMember::Reference(other))
    );
    assert_eq!(
        facts.story_member(Some(quest), 8),
        Some(StoryMember::Number(0.0))
    );
    assert_eq!(facts.story_member(Some(quest), -1), None);
    let old = EngineFacts::new(&sources.connection, None, None).with_providers(&first);
    assert_eq!(old.opponent(actor), Some(Some(other)));
    assert_eq!(
        old.story_member(None, -1),
        Some(StoryMember::Reference(actor))
    );
    let c = live.inputs_mut().activity_mut();
    c.retain_story_event(quest);
    c.set_opponent(actor, Some(other));
    c.links.insert((actor, None), Some(other));
    let facts = EngineFacts::new(&sources.connection, None, None).with_providers(&live);
    assert_eq!(facts.opponent(actor), Some(Some(other)));
    assert_eq!(facts.story_member(Some(quest), 7), None);
    assert_eq!(
        facts.story_member(Some(quest), 9),
        Some(StoryMember::Form(actor))
    );
    live.inputs_mut().remove_reference(other);
    let facts = EngineFacts::new(&sources.connection, None, None).with_providers(&live);
    assert_eq!(facts.opponent(actor), None);
    assert_eq!(
        facts.binding(|c| c.links.get(&(actor, None)).copied()),
        None
    );
}

#[test]
fn event_members_survive_partial_scenarios_without_crossing_quest_boundaries() {
    let sources = sources();
    let mut live = RuntimeConditions::default();
    let context = live.inputs_mut().activity_mut();
    let quest = Some(FormId(QUEST));
    let actor = FormId(INSIDE);
    context
        .story
        .insert((quest, 1), StoryMember::Reference(actor));
    context.story.insert((quest, 2), StoryMember::Number(7.0));
    context
        .story
        .insert((quest, 3), StoryMember::Reference(actor));
    context.events.insert(4, actor);
    let scenario =
        scenario::console_scenario(&["alias.333.1=none", "story.120.3.number=0", "event.1=201"])
            .unwrap()
            .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&live)
        .with_scenario(scenario);
    let resolve = |quest, index| {
        let mut test = item(14);
        test.run_on = RunOn::EventData;
        test.run_on_argument = index;
        facts.run_on(Call {
            item: &test,
            scope: Scope {
                quest,
                ..Scope::default()
            },
        })
    };
    assert_eq!(resolve(quest, 1), Ok(Some(actor)));
    assert_eq!(resolve(None, 1), Ok(Some(FormId(OUTSIDE))));
    assert_eq!(resolve(None, 4), Ok(Some(actor)));
    assert!(resolve(quest, 4).is_err());
    assert!(resolve(quest, 3).is_err());
    assert!(resolve(Some(FormId(0x121)), 1).is_err());
    let mut test = item(576);
    test.parameters[0].raw = Some(2 | (2 << 16));
    let scope = Scope {
        quest,
        ..Scope::default()
    };
    assert_eq!(facts.scoped_event_data(scope, &test.parameters), Some(7.0));
    test.parameters[0].raw = Some(2 | (3 << 16));
    assert_eq!(facts.scoped_event_data(scope, &test.parameters), Some(0.0));
    test.parameters[0].raw = Some(4 << 16);
    test.parameters[1].form = Some(FormId(COPY));
    assert_eq!(
        facts.scoped_event_data(Scope::default(), &test.parameters),
        Some(1.0)
    );
    assert_eq!(facts.scoped_event_data(scope, &test.parameters), None);
}

#[test]
fn partial_scenarios_preserve_live_bindings_and_explicit_empty_slots() {
    let sources = sources();
    let mut live = RuntimeConditions::default();
    let context = live.inputs_mut().activity_mut();
    let a = FormId(INSIDE);
    let b = FormId(OUTSIDE);
    let quest = FormId(0x333);
    let package = FormId(0x444);
    context.opponents.insert(a, b);
    context.opponents.insert(b, a);
    for slot in [1_u16, 2] {
        context.aliases.insert((quest, slot), Some(a));
        context.location_aliases.insert((quest, slot), Some(b));
        context
            .package_refs
            .insert((package, u32::from(slot)), Some(a));
    }
    let scenario = scenario::console_scenario(&[
        "alias.333.2=none",
        "location-alias.333.2=none",
        "package-ref.444.2=none",
        "combat.201=14",
        "alias.334.1=none",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&live)
        .with_scenario(scenario);
    let scope = Scope {
        subject: Some(a),
        quest: Some(quest),
        package: Some(package),
        ..Scope::default()
    };
    let resolve = |run_on, slot, subject| {
        let mut test = item(46);
        test.run_on = run_on;
        test.run_on_argument = slot;
        facts.run_on(Call {
            item: &test,
            scope: Scope { subject, ..scope },
        })
    };
    assert_eq!(resolve(RunOn::CombatTarget, 0, Some(a)), Ok(Some(b)));
    assert_eq!(
        resolve(RunOn::CombatTarget, 0, Some(b)),
        Ok(Some(FormId(PLAYER_REFERENCE)))
    );
    assert!(resolve(RunOn::CombatTarget, 0, None).is_err());
    assert_eq!(facts.activity(a, Activity::InCombat), Some(1.0));
    for source in [RunOn::QuestAlias, RunOn::PackageData] {
        assert_eq!(resolve(source, 1, Some(a)), Ok(Some(a)));
        assert_eq!(resolve(source, 2, Some(a)), Ok(None));
        assert!(resolve(source, 3, Some(a)).is_err());
    }
    assert_eq!(facts.alias_location(quest, 1), Some(Some(b)));
    assert_eq!(facts.alias_location(quest, 2), Some(None));
}

#[test]
fn reference_bindings_distinguish_empty_aliases_from_missing_inputs() {
    use condition_rules::Facts;
    let sources = sources();
    let scenario = scenario::console_scenario(&[
        "alias.333.1=201",
        "alias.333.2=none",
        "location-alias.333.1=222",
        "grabbed=201",
        "location-loaded.222=0",
        "location-alias.333.2=none",
        "cleared.222=1",
        "package-ref.444.1=201",
        "sight.200.201=1",
        "container.200=none",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let ask = |id, flags, raw| {
        let mut test = item(id);
        test.flags = flags;
        test.parameters[0].raw = Some(raw);
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(FormId(INSIDE)),
                quest: Some(FormId(0x333)),
                package: Some(FormId(0x444)),
                ..Scope::default()
            },
        })
    };
    assert_eq!(ask(27, Flags::USE_ALIASES, 1), Ok(1.0));
    assert_eq!(ask(27, Flags::USE_PACKAGE_DATA, 1), Ok(1.0));
    assert_eq!(ask(463, Flags::USE_ALIASES, 1), Ok(1.0));
    assert!(ask(463, Flags::USE_ALIASES, 2).is_err());
    assert_eq!(ask(598, Flags::default(), 1), Ok(1.0));
    assert_eq!(ask(626, Flags::default(), 1), Ok(0.0));
    assert!(matches!(
        ask(598, Flags::default(), 2),
        Err(UnknownReason::Unsettled(_))
    ));
    assert!(matches!(
        ask(626, Flags::default(), 99),
        Err(UnknownReason::Fact(_))
    ));
    assert_eq!(ask(250, Flags::USE_ALIASES, 1), Ok(1.0));
    assert_eq!(ask(624, Flags::USE_ALIASES, 1), Ok(0.0));
    assert!(ask(624, Flags::USE_ALIASES, 2).is_err());
    assert!(ask(620, Flags::USE_ALIASES, 90).is_err());
    assert!(
        ask(
            27,
            Flags(Flags::USE_ALIASES.0 | Flags::USE_PACKAGE_DATA.0),
            1
        )
        .is_err()
    );
}

#[test]
fn sight_requires_an_actor_target_for_a_non_player_actor() {
    use condition_rules::Facts;
    let sources = sources();
    insert(&sources.connection, OUTSIDE, "ACHR", vec![]);
    let scenario = scenario::console_scenario(&[
        "alias.333.2=none",
        "package-ref.444.2=none",
        "sight.200.201=1",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let ask = |subject: Option<u32>, flags, raw| {
        let mut test = item(27);
        test.flags = flags;
        test.parameters[0].raw = Some(raw);
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: subject.map(FormId),
                quest: Some(FormId(0x333)),
                package: Some(FormId(0x444)),
                ..Scope::default()
            },
        })
    };
    for flags in [Flags::USE_ALIASES, Flags::USE_PACKAGE_DATA] {
        assert_eq!(ask(Some(OUTSIDE), flags, 2), Ok(0.0));
        assert!(ask(Some(OUTSIDE), flags, 3).is_err());
        assert!(ask(Some(PLAYER_REFERENCE), flags, 2).is_err());
        assert!(ask(None, flags, 2).is_err());
    }
}

#[test]
fn story_members_are_typed_and_retained_by_the_owning_quest() {
    use condition_rules::Facts;
    let sources = sources();
    insert(&sources.connection, 0x650, "KYWD", vec![]);
    insert(
        &sources.connection,
        0x651,
        "MISC",
        vec![(*b"KWDA", link(0x650))],
    );
    insert(
        &sources.connection,
        0x652,
        "FLST",
        vec![(*b"LNAM", link(0x651))],
    );
    let state = scenario::console_scenario(&[
        "story.120.12630.number=0",
        "story.121.12630.number=-3.5",
        "story.current.12630.number=8",
        "story.120.12623.form=651",
        "story.120.12614.ref=200",
        "story.120.12626.ref=none",
        "story.current.12626.ref=200",
        "story.120.12882.ref=FF000001",
        "keyword.FF000001.650=1",
        "keyword.FF000001.651=1",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(state);
    let quest = Some(FormId(QUEST));
    let ask = |owner, op: u16, member: u16, arg: Option<u32>| {
        let mut test = item(576);
        test.parameters[0].raw = Some(u32::from(op) | (u32::from(member) << 16));
        test.parameters[1].form = arg.map(FormId);
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                quest: owner,
                ..Scope::default()
            },
        })
    };
    assert_eq!(ask(quest, 2, 12630, None), Ok(0.0));
    assert_eq!(ask(None, 2, 12630, None), Ok(8.0));
    assert_eq!(ask(Some(FormId(0x121)), 2, 12630, None), Ok(-3.5));
    assert!(ask(Some(FormId(0x122)), 2, 12630, None).is_err());
    for (op, arg, v) in [
        (0, 0x651, 1.0),
        (0, 0x650, 0.0),
        (1, 0x652, 1.0),
        (3, 0x650, 1.0),
    ] {
        assert_eq!(ask(quest, op, 12623, Some(arg)), Ok(v));
    }
    assert_eq!(ask(quest, 0, 12614, Some(COPY)), Ok(1.0));
    assert_eq!(ask(quest, 3, 12882, Some(0x650)), Ok(1.0));
    assert!(ask(quest, 3, 12882, Some(0x651)).is_err());
    assert!(ask(quest, 0, 12626, Some(COPY)).is_err());
    assert!(ask(quest, 4, 12623, Some(0x650)).is_err());
    assert!(ask(quest, 1, 12623, Some(0x651)).is_err());
    assert!(ask(quest, 3, 12630, Some(0x650)).is_err());
    assert!(ask(quest, 2, 12623, None).is_err());
    let mut test = item(14);
    test.run_on = RunOn::EventData;
    test.run_on_argument = 12614;
    let scope = Scope {
        quest,
        ..Scope::default()
    };
    assert_eq!(
        facts.run_on(Call { item: &test, scope }),
        Ok(Some(FormId(INSIDE)))
    );
    test.run_on_argument = 12626;
    assert_eq!(facts.run_on(Call { item: &test, scope }), Ok(None));
    let mut check = item(560);
    check.run_on = RunOn::EventData;
    check.run_on_argument = 12626;
    check.parameters[0].form = Some(FormId(0x650));
    assert_eq!(
        evaluate(std::slice::from_ref(&check), scope, &Functions(&facts)).strict(),
        Ok(false)
    );
    assert!(
        Functions(&facts)
            .function(Call { item: &test, scope })
            .is_err()
    );
    test.run_on_argument = 12627;
    assert!(facts.run_on(Call { item: &test, scope }).is_err());
    test.run_on_argument = 12623;
    assert!(facts.run_on(Call { item: &test, scope }).is_err());
    for arg in [
        "story.120.1.form=0",
        "story.120.1.number=NaN",
        "story.120.65536.ref=2",
        "story.120.1.other=2",
    ] {
        assert!(scenario::console_scenario(&[arg]).is_err());
    }
    assert!(scenario::console_scenario(&["story.120.1.ref=2", "story.120.1.number=2"]).is_err());
}

#[test]
fn observed_keywords_and_relationships_are_scoped_to_the_requested_pair() {
    use condition_rules::Facts;
    let sources = sources();
    let a = FormId(INSIDE);
    let b = FormId(OUTSIDE);
    let mut live = RuntimeConditions::default();
    let c = live.inputs_mut().activity_mut();
    c.keywords.insert((a, UNDEAD), true);
    c.disabled.insert(a, true);
    c.relationship_ranks.insert((b, a), -4);
    c.relationship_ranks.insert((a, b), 4);
    c.container_matches.insert((a, b), false);
    let first = live.clone();
    let scenario = scenario::console_scenario(&[
        "keyword.200.13796=0",
        "disabled.200=0",
        "relationship-rank.200.201=1",
        "container-match.201.200=1",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&first)
        .with_scenario(scenario);
    assert_eq!(facts.has_keyword(a, UNDEAD), Some(false));
    assert_eq!(facts.is_disabled(a), Some(false));
    assert_eq!(facts.relationship_rank(a, b), Some(1));
    assert_eq!(facts.relationship_rank(b, a), Some(-4));
    let ask = |from, target: FormId| {
        let mut test = item(624);
        test.parameters[0].raw = Some(target.0);
        test.parameters[0].form = Some(target);
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(from),
                ..Scope::default()
            },
        })
    };
    assert_eq!(ask(a, b), Ok(0.0));
    assert_eq!(ask(b, a), Ok(1.0));
    assert!(ask(a, FormId(GUARD)).is_err());
    live.inputs_mut().remove_reference(a);
    let c = live.inputs_mut().activity_mut();
    assert!(c.keywords.is_empty() && c.disabled.is_empty());
    assert!(c.relationship_ranks.is_empty() && c.container_matches.is_empty());
    let old = EngineFacts::new(&sources.connection, None, None).with_providers(&first);
    assert_eq!(old.has_keyword(a, UNDEAD), Some(true));
    assert_eq!(old.is_disabled(a), Some(true));
    assert_eq!(old.relationship_rank(a, b), Some(4));
    for bad in [
        "relationship-rank.200.201=-5",
        "relationship-rank.200.201=5",
        "disabled.200=2",
        "keyword.200.0=1",
        "container-match.0.201=0",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
    assert!(scenario::console_scenario(&["keyword.200.131=0", "keyword.200.131=1"]).is_err());
}

#[test]
fn equipment_tests_do_not_invent_counts_or_other_spell_sources() {
    let sources = sources();
    let a = FormId(INSIDE);
    let key = FormId(TRADERS);
    let mut live = RuntimeConditions::default();
    let c = live.inputs_mut().activity_mut();
    c.references.entry(a).or_default().level = Some(39);
    c.worn_keywords.insert((a, key), false);
    c.spell_keywords.insert((a, 0, key), true);
    c.spell_keywords.insert((a, 1, UNDEAD), true);
    let snapshot = live.clone();
    let scenario = scenario::console_scenario(&[
        "level.200=24",
        "essential.200=1",
        "moving.200=1",
        "worn-keyword.200.131=1",
        "spell-keyword.200.right.131=0",
        "spell.200.right=1,1",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&snapshot)
        .with_scenario(scenario);
    assert_eq!(facts.level(a), Some(24));
    assert_eq!(facts.is_essential(a), Some(true));
    assert_eq!(facts.activity(a, Activity::Moving), Some(1.0));
    assert_eq!(facts.worn_has_keyword(a, key), Some(true));
    assert_eq!(facts.worn_with_keyword(a, key), None);
    assert_eq!(facts.equipped_spell_has_keyword(a, 0, key), Some(true));
    assert_eq!(facts.equipped_spell_has_keyword(a, 1, key), Some(false));
    assert_eq!(facts.equipped_spell_has_keyword(a, 1, UNDEAD), None);
    live.inputs_mut().set_spell(a, SpellSlot::Right, None);
    let keywords = &live.inputs_mut().activity_mut().spell_keywords;
    assert_eq!(keywords.len(), 1);
    assert_eq!(keywords.get(&(a, 0, key)), Some(&true));
    live.inputs_mut().remove_reference(a);
    let c = live.inputs_mut().activity_mut();
    assert!(c.worn_keywords.is_empty() && c.spell_keywords.is_empty() && c.references.is_empty());
    let old = EngineFacts::new(&sources.connection, None, None).with_providers(&snapshot);
    assert_eq!(old.level(a), Some(39));
    assert_eq!(old.worn_with_keyword(a, key), Some(0));
    for bad in [
        "level.200=65536",
        "essential.200=-1",
        "moving.200=2",
        "worn-keyword.200.131=2",
        "spell-keyword.200.head.131=0",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
}

#[test]
fn direct_actor_and_hand_readings_override_only_the_measured_inputs() {
    let sources = sources();
    let a = FormId(0xff000001);
    let mut live = RuntimeConditions::default();
    let c = live.inputs_mut().activity_mut();
    c.active_effects.insert((a, FormId(0x103)), true);
    c.spell_keywords.insert((a, 1, FormId(KEYWORD)), true);
    c.references.entry(a).or_default().hand_types = [Some(7), Some(9)];
    let scenario = scenario::console_scenario(&[
        "dialogue.FF000001=0",
        "talked.FF000001=1",
        "services.FF000001=0",
        "teammate.FF000001=0",
        "commanded.FF000001=1",
        "allow-world.FF000001=1",
        "active-effect.FF000001.103=0",
        "right-type.FF000001=5",
        "spell-keyword.FF000001.right.131=1",
        "spell.FF000001.right=1,1",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&live)
        .with_scenario(scenario);
    assert_eq!(facts.is_talking_to_player(a), Some(false));
    assert_eq!(facts.activity(a, Activity::TalkedToPlayer), Some(1.0));
    assert_eq!(facts.activity(a, Activity::OffersServices), Some(0.0));
    assert_eq!(facts.activity(a, Activity::Commanded), Some(1.0));
    assert_eq!(facts.activity(a, Activity::PlayerTeammate), Some(0.0));
    assert_eq!(facts.allows_world_interactions(a), Some(true));
    assert_eq!(facts.has_magic_effect(a, FormId(KEYWORD)), Some(false));
    assert_eq!(facts.has_magic_effect(a, FormId(0x104)), None);
    assert_eq!(facts.equipped_item_type(a, 0), Some(7));
    assert_eq!(facts.equipped_item_type(a, 1), Some(5));
    assert_eq!(facts.has_equipped_spell(a, 1), Some(false));
    assert_eq!(
        facts.equipped_spell_has_keyword(a, 1, FormId(KEYWORD)),
        None
    );
    assert_eq!(
        facts.equipped_spell_has_keyword(a, 1, FormId(0x131)),
        Some(true)
    );
    assert_eq!(facts.equipped_item_type(a, 2), None);
    live.inputs_mut().set_spell(a, SpellSlot::Right, None);
    assert_eq!(
        live.inputs_mut().activity_mut().references[&a].hand_types,
        [Some(7), None]
    );
    live.inputs_mut().remove_reference(a);
    assert!(live.inputs_mut().activity_mut().active_effects.is_empty());
    for bad in [
        "right-type.14=13",
        "left-type.14=-1",
        "commanded.14=2",
        "active-effect.14.103=2",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
}

#[test]
fn package_and_shout_tests_preserve_unobserved_operands_and_crime_scopes() {
    use condition_rules::Facts;
    let sources = sources();
    let actor = FormId(0xff000001);
    let mut live = RuntimeConditions::default();
    let c = live.inputs_mut().activity_mut();
    c.package_matches.insert((actor, FormId(PACKAGE)), true);
    c.shout_matches.insert((actor, FormId(0x130)), true);
    c.crime_gold.insert((actor, None, Crimes::All), 11);
    let scenario = scenario::console_scenario(&[
        "package-match.FF000001.124=0",
        "shout-match.FF000001.130=0",
        "crime-gold.FF000001.all.none=0",
        "crime-gold.FF000001.all.131=40",
        "crime-gold.FF000001.violent.131=9",
        "guard.FF000001=0",
        "crime-victim.FF000001=1",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&live)
        .with_scenario(scenario);
    let ask = |id, raw| {
        let mut test = item(id);
        test.parameters[0].raw = Some(raw);
        test.parameters[0].form = (raw != 0).then_some(FormId(raw));
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(actor),
                ..Scope::default()
            },
        })
    };
    assert_eq!(ask(161, PACKAGE), Ok(0.0));
    assert!(ask(161, 0x125).is_err());
    assert_eq!(ask(579, 0x130), Ok(0.0));
    assert!(ask(579, 0).is_err());
    assert!(ask(579, 0x131).is_err());
    assert_eq!(ask(459, 0), Ok(0.0));
    assert_eq!(ask(459, 0x131), Ok(40.0));
    assert_eq!(ask(375, 0x131), Ok(9.0));
    assert!(ask(376, 0x131).is_err());
    assert_eq!(ask(125, 0), Ok(0.0));
    assert_eq!(ask(314, 0), Ok(1.0));
    live.inputs_mut().remove_reference(actor);
    let c = live.inputs_mut().activity_mut();
    assert!(c.package_matches.is_empty() && c.shout_matches.is_empty() && c.crime_gold.is_empty());
    for bad in [
        "crime-gold.14.other.none=0",
        "crime-gold.14.all.0=0",
        "crime-gold.14.all.none=-1",
        "shout-match.14.123=2",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
}

#[test]
fn temporary_actor_relationships_use_the_resolved_npc_and_preserve_unknowns() {
    let sources = sources();
    let a = FormId(0xff000001);
    let b = FormId(INSIDE);
    let data = [link(WOMAN), link(COPY), vec![1, 0, 0, 0], link(0x195)].concat();
    insert(&sources.connection, 0x7000, "RELA", vec![(*b"DATA", data)]);
    let mut live = RuntimeConditions::default();
    let c = live.inputs_mut().activity_mut();
    c.resolved_bases.insert(a, FormId(WOMAN));
    let facts = EngineFacts::new(&sources.connection, None, None).with_providers(&live);
    assert_eq!(facts.relationship_rank(a, b), Some(3));
    assert_eq!(facts.parent_role(a, b), Some(true));
    assert_eq!(facts.parent_role(b, a), Some(false));
    assert_eq!(
        facts.has_any_association(a, Some(FormId(0x195))),
        Some(true)
    );
    assert_eq!(facts.is_undead(a), None);
    assert_eq!(facts.is_ghost(a), None);
    let scenario = scenario::console_scenario(&[
        "ghost.FF000001=1",
        "keyword.FF000001.13796=0",
        "keyword.FF000002.13796=1",
        "resolved-base.FF000002=106",
    ])
    .unwrap()
    .unwrap();
    let facts = facts.with_scenario(scenario);
    assert_eq!(facts.is_ghost(a), Some(true));
    assert_eq!(facts.is_undead(a), Some(false));
    assert_eq!(facts.is_undead(FormId(0xff000002)), None);
    assert_eq!(facts.has_any_association(FormId(0xff000002), None), None);
    assert!(scenario::console_scenario(&["ghost.14=2"]).is_err());
}

#[test]
fn apparel_counts_do_not_include_every_worn_keyword_match() {
    use condition_rules::Facts;
    let sources = sources();
    let actor = FormId(INSIDE);
    let mut live = RuntimeConditions::default();
    live.inputs_mut()
        .activity_mut()
        .apparel_counts
        .insert((actor, FormId(KEYWORD)), 3);
    let scenario = scenario::console_scenario(&[
        "worn-keyword.200.103=1",
        "apparel-count.200.103=0",
        "apparel-count.200.104=2",
        "worn-keyword.200.131=1",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&live)
        .with_scenario(scenario);
    let ask = |keyword| {
        let mut test = item(722);
        test.parameters[0].form = Some(FormId(keyword));
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(actor),
                ..Scope::default()
            },
        })
    };
    assert_eq!(facts.worn_has_keyword(actor, FormId(KEYWORD)), Some(true));
    assert_eq!(ask(KEYWORD), Ok(0.0));
    assert_eq!(ask(RACE_KEYWORD), Ok(2.0));
    assert!(ask(0x131).is_err());
    assert_eq!(
        facts.worn_apparel_count(FormId(OUTSIDE), FormId(KEYWORD)),
        None
    );
    live.inputs_mut().remove_reference(actor);
    assert!(live.inputs_mut().activity_mut().apparel_counts.is_empty());
    assert!(scenario::console_scenario(&["apparel-count.200.103=-1"]).is_err());
}

#[test]
fn resolved_npc_classification_does_not_supply_unobserved_activity() {
    use condition_rules::Facts;
    let sources = sources();
    let actor = FormId(0xff000001);
    let mut unique = acbs(false, USE_BASE_DATA);
    unique[0] = 0x20;
    insert(
        &sources.connection,
        0x7001,
        "NPC_",
        vec![(*b"ACBS", unique), (*b"TPLT", link(WOMAN))],
    );
    let data = vec![0; RACE_FLAGS + 4];
    insert(&sources.connection, 0x7002, "RACE", vec![(*b"DATA", data)]);
    let scenario = scenario::console_scenario(&[
        "resolved-base.FF000001=111",
        "race.FF000001=7002",
        "resolved-base.FF000002=7001",
        "resolved-base.FF000003=106",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let ask = |who, id| {
        let test = item(id);
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(who),
                ..Scope::default()
            },
        })
    };
    assert_eq!(ask(actor, 353), Ok(1.0));
    assert_eq!(ask(actor, 641), Ok(0.0));
    assert_eq!(ask(actor, 698), Ok(0.0));
    assert!(ask(FormId(0xff000002), 641).is_err());
    assert!(ask(FormId(0xff000003), 353).is_err());
    assert!(ask(FormId(0xff000004), 353).is_err());
    assert_eq!(facts.sitting(actor), None);
    assert_eq!(facts.package(actor), None);
    assert_eq!(facts.activity(actor, Activity::Moving), None);
    assert_eq!(facts.placed_location(actor), None);
}

#[test]
fn sitting_and_sleeping_observations_preserve_actor_and_transition_codes() {
    use condition_rules::Facts;
    let sources = sources();
    let actor = FormId(INSIDE);
    let mut live = RuntimeConditions::default();
    let r = live
        .inputs_mut()
        .activity_mut()
        .references
        .entry(actor)
        .or_default();
    r.sitting = Some(13);
    r.sleeping = Some(0);
    let scenario = scenario::console_scenario(&[
        "sitting.200=3",
        "sleeping.14=4",
        "sitting.14=0",
        "sitting.201=11",
        "sleeping.201=3",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&live)
        .with_scenario(scenario);
    let ask = |who, id| {
        let mut test = item(id);
        test.parameters[0].raw = Some(1);
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(FormId(who)),
                ..Scope::default()
            },
        })
    };
    assert_eq!(ask(INSIDE, 159), Ok(3.0));
    assert_eq!(ask(INSIDE, 49), Ok(0.0));
    assert!(ask(INSIDE, 613).is_err());
    assert_eq!(ask(PLAYER_REFERENCE, 613), Ok(0.0));
    assert_eq!(ask(PLAYER_REFERENCE, 49), Ok(4.0));
    assert_eq!(ask(OUTSIDE, 159), Ok(11.0));
    assert_eq!(ask(OUTSIDE, 49), Ok(3.0));
    let facts = EngineFacts::new(&sources.connection, None, None).with_providers(&live);
    assert_eq!(facts.sitting(actor), Some(13));
    let r = live
        .inputs_mut()
        .activity_mut()
        .references
        .entry(actor)
        .or_default();
    r.sitting = Some(10);
    r.sleeping = Some(5);
    let facts = EngineFacts::new(&sources.connection, None, None).with_providers(&live);
    assert_eq!(facts.sitting(actor), None);
    assert_eq!(facts.activity(actor, Activity::Sleeping), None);
    for bad in [
        "sitting.14=1",
        "sitting.14=11",
        "sitting.200=10",
        "sitting.200=15",
        "sleeping.200=5",
        "sleeping.200=-1",
    ] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
    assert!(scenario::console_scenario(&["sleeping.200=0", "sleeping.200=2"]).is_err());
}

#[test]
fn furniture_observations_are_scoped_to_actor_and_kind() {
    use condition_rules::Facts;
    let sources = sources();
    let mut live = RuntimeConditions::default();
    let a = FormId(INSIDE);
    let r = live
        .inputs_mut()
        .activity_mut()
        .references
        .entry(a)
        .or_default();
    r.furniture_matches.insert(1, false);
    r.furniture_matches.insert(4, false);
    let scenario = scenario::console_scenario(&[
        "sitting.200=3",
        "furniture-match.200.1=1",
        "sitting.201=3",
        "furniture-match.201.1=0",
        "furniture-match.201.2=1",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None)
        .with_providers(&live)
        .with_scenario(scenario);
    let ask = |who, kind| {
        let mut test = item(613);
        test.parameters[0].raw = Some(kind);
        Functions(&facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(FormId(who)),
                ..Scope::default()
            },
        })
    };
    assert_eq!(ask(INSIDE, 1), Ok(1.0));
    assert_eq!(ask(INSIDE, 4), Ok(0.0));
    assert!(ask(INSIDE, 2).is_err());
    assert_eq!(ask(OUTSIDE, 1), Ok(0.0));
    assert_eq!(ask(OUTSIDE, 2), Ok(1.0));
    assert!(ask(OUTSIDE, 4).is_err());
    live.inputs_mut().remove_reference(a);
    assert!(!live.inputs_mut().activity_mut().references.contains_key(&a));
    for bad in ["furniture-match.200.3=1", "furniture-match.200.4=2"] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
    assert!(
        scenario::console_scenario(&["furniture-match.200.1=1", "furniture-match.200.1=0"])
            .is_err()
    );
}

#[test]
fn additional_actor_values_keep_base_current_and_subject_separate() {
    let sources = sources();
    let scenario = scenario::console_scenario(&[
        "av.200.DamageResist=52.75",
        "base-av.200.damageresist=15",
        "av.201.DAMAGERESIST=0",
        "av.200.Paralysis=1",
        "av.200.WardPower=20",
        "av.200.LastBribedIntimidated=3",
        "av.200.DragonRend=4",
        "av.200.Grabbed=0",
    ])
    .unwrap()
    .unwrap();
    let facts = EngineFacts::new(&sources.connection, None, None).with_scenario(scenario);
    let actor = FormId(INSIDE);
    for (index, value) in [
        (39, 52.75),
        (53, 1.0),
        (63, 20.0),
        (90, 3.0),
        (153, 4.0),
        (161, 0.0),
    ] {
        assert_eq!(facts.actor_value(actor, index), Some(value));
    }
    assert_eq!(facts.base_actor_value(actor, 39), Some(15.0));
    assert_eq!(facts.base_actor_value(actor, 63), None);
    assert_eq!(facts.actor_value(FormId(OUTSIDE), 39), Some(0.0));
    assert!(scenario::console_scenario(&["av.200.Grabbed=0", "av.200.grabbed=1"]).is_err());
    assert!(scenario::console_scenario(&["av.200.Paralysis=NaN"]).is_err());
}

fn story_quest(db: &Connection, id: u32, flags: u8) {
    let mut general = vec![0; 12];
    general[1] = flags;
    insert(db, id, "QUST", vec![(*b"DNAM", general)]);
}

#[test]
fn story_scheduling_respects_predecessors_limits_sharing_and_reset_hours() {
    let db = pack();
    let event = StoryEvent::new(*b"TEST");
    insert(&db, 8000, "SMEN", vec![(*b"ENAM", event.kind.to_vec())]);
    insert(
        &db,
        8001,
        "SMBN",
        vec![
            (*b"PNAM", link(8000)),
            (*b"SNAM", link(8001)),
            (*b"XNAM", link(2)),
        ],
    );
    // The first node shares the event and can start two quests. The lower id comes later.
    insert(
        &db,
        8003,
        "SMQN",
        vec![
            (*b"PNAM", link(8001)),
            (*b"DNAM", link(6 << 16)),
            (*b"MNAM", link(2)),
            (*b"NNAM", link(1)),
            (*b"RNAM", link(96.0f32.to_bits())),
            (*b"NNAM", link(2)),
            (*b"NNAM", link(3)),
        ],
    );
    insert(
        &db,
        8002,
        "SMQN",
        vec![
            (*b"PNAM", link(8001)),
            (*b"SNAM", link(8003)),
            (*b"NNAM", link(4)),
        ],
    );
    insert(
        &db,
        8004,
        "SMQN",
        vec![
            (*b"PNAM", link(8000)),
            (*b"SNAM", link(8001)),
            (*b"NNAM", link(5)),
        ],
    );
    for quest in 1..=5 {
        story_quest(&db, quest, 0);
    }
    let facts = EngineFacts::new(&db, None, None);
    let plan = facts.schedule_story(&event).unwrap();
    let mut history = StoryHistory::default();
    let mut run = |clock, active: &[u32], reject: &[u32]| {
        let mut attempts = Vec::new();
        let count = plan.run(
            &event,
            &mut history,
            clock,
            |id| active.contains(&id),
            |r| {
                attempts.push(r.quest_id());
                !reject.contains(&r.quest_id())
            },
        );
        (count, attempts)
    };
    assert_eq!(run(Some(21.0), &[], &[2]), (3, vec![1, 2, 3, 4]));
    assert_eq!(run(None, &[], &[]), (3, vec![2, 3, 4]));
    assert_eq!(run(Some(24.99), &[2], &[4]), (2, vec![3, 4, 5]));
    assert_eq!(run(Some(25.0), &[], &[]), (3, vec![1, 2, 4]));
    assert_eq!(run(Some(26.0), &[2, 4], &[]), (1, vec![5]));
    assert!(facts.schedule_story(&StoryEvent::new(*b"NONE")).is_none());
}

#[test]
fn story_rotation_only_remembers_successful_starts_and_random_order_is_seeded() {
    let db = pack();
    let event = StoryEvent::dialogue(1, 2, None);
    insert(&db, 8100, "SMEN", vec![(*b"ENAM", event.kind.to_vec())]);
    insert(
        &db,
        8101,
        "SMQN",
        vec![
            (*b"PNAM", link(8100)),
            (*b"DNAM", link(1 | (1 << 16))),
            (*b"NNAM", link(1)),
            (*b"NNAM", link(2)),
            (*b"NNAM", link(3)),
        ],
    );
    for quest in 1..=3 {
        story_quest(&db, quest, 0);
    }
    let trial = |seed| {
        let facts = EngineFacts::new(&db, None, None).with_random_numbers(seed);
        let mut history = StoryHistory::default();
        let mut winners = Vec::new();
        for _ in 0..6 {
            let plan = facts.schedule_story(&event).unwrap();
            assert_eq!(
                plan.run(
                    &event,
                    &mut history,
                    None,
                    |_| false,
                    |r| {
                        if r.quest_id() == 2 {
                            return false;
                        }
                        winners.push(r.quest_id());
                        true
                    }
                ),
                1
            );
        }
        winners
    };
    let winners = trial(27);
    assert_eq!(trial(27), winners);
    assert!(winners.windows(2).all(|pair| pair[0] != pair[1]));
}

#[test]
fn a_story_quest_starts_again_only_when_its_node_and_its_record_allow_it() {
    const RUN_ONCE: u8 = 1;
    const ALL_FIRST: u32 = 1 << 16;
    const SHARES: u32 = 2 << 16;
    const ONCE: u32 = 1;
    const FREE: u32 = 2;
    const TIMED: u32 = 3;
    const NO_RECORD: u32 = 4;
    let db = pack();
    story_quest(&db, ONCE, RUN_ONCE);
    story_quest(&db, FREE, 0);
    // The reset time goes before "run once".
    story_quest(&db, TIMED, RUN_ONCE);
    let event = |name: &[u8; 4]| StoryEvent::new(*name);
    let node = |id: u32, parent: u32, before: u32, flags: u32, quests: &[u32]| {
        let mut fields = vec![
            (*b"PNAM", link(parent)),
            (*b"SNAM", link(before)),
            (*b"DNAM", link(flags)),
        ];
        for quest in quests {
            fields.push((*b"NNAM", link(*quest)));
            if *quest == TIMED {
                // A day.
                fields.push((*b"RNAM", link(576.0f32.to_bits())));
            }
        }
        insert(&db, id, "SMQN", fields);
    };
    let root = |id, name: &[u8; 4]| insert(&db, id, "SMEN", vec![(*b"ENAM", name.to_vec())]);
    let all = [ONCE, FREE, TIMED, NO_RECORD];
    root(8200, b"PLAI");
    node(8201, 8200, 0, 0, &all);
    root(8300, b"ALLF");
    node(8301, 8300, 0, ALL_FIRST, &all);
    root(8400, b"TWIC");
    node(8401, 8400, 0, SHARES, &[FREE]);
    node(8402, 8400, 8401, 0, &[FREE, TIMED]);
    let facts = EngineFacts::new(&db, None, None);
    let mut history = StoryHistory::default();
    // The quests that an event tries. Those in the second list start.
    let mut tries = |name, clock, starts: &[u32]| {
        let mut tried = Vec::new();
        let plan = facts.schedule_story(&event(name)).unwrap();
        plan.run(
            &event(name),
            &mut history,
            clock,
            |_| false,
            |request| {
                tried.push(request.quest_id());
                starts.contains(&request.quest_id())
            },
        );
        tried
    };
    // In their order. "Run once" is over after the first start, not after a try.
    assert_eq!(tries(b"PLAI", Some(1.0), &[]), all);
    assert_eq!(tries(b"PLAI", Some(1.0), &[ONCE]), [ONCE]);
    assert_eq!(tries(b"PLAI", Some(2.0), &[TIMED]), [FREE, TIMED]);
    assert_eq!(tries(b"PLAI", Some(25.0), &[]), [FREE, NO_RECORD]);
    assert_eq!(tries(b"PLAI", None, &[]), [FREE, NO_RECORD]);
    assert_eq!(
        tries(b"PLAI", Some(26.0), &[NO_RECORD]),
        [FREE, TIMED, NO_RECORD]
    );
    // Nobody can tell whether the last one runs once.
    assert_eq!(tries(b"PLAI", Some(26.0), &[]), [FREE, TIMED]);

    // The other node has its own history. Each quest has its turn before one repeats.
    assert_eq!(tries(b"ALLF", Some(1.0), &all), [ONCE]);
    assert_eq!(tries(b"ALLF", Some(2.0), &all), [FREE]);
    assert_eq!(tries(b"ALLF", Some(3.0), &all), [TIMED]);
    assert_eq!(tries(b"ALLF", Some(4.0), &[]), [NO_RECORD, FREE]);
    // The day of the third quest is over, but the second one has its turn again first.
    assert_eq!(tries(b"ALLF", Some(27.0), &all), [FREE]);
    assert_eq!(tries(b"ALLF", Some(27.0), &all), [NO_RECORD]);
    assert_eq!(tries(b"ALLF", Some(28.0), &[TIMED]), [FREE, TIMED]);
    // A quest that this event tried gets no other turn.
    assert_eq!(tries(b"TWIC", Some(1.0), &[]), [FREE, TIMED]);
}

#[test]
fn a_story_location_change_preserves_old_and_new_slots() {
    let event = StoryEvent::change_location(Some(7), 9);
    assert_eq!(
        event.members[&u16::from_le_bytes(*b"L1")],
        StoryMember::Form(FormId(7))
    );
    assert_eq!(
        event.members[&u16::from_le_bytes(*b"L2")],
        StoryMember::Form(FormId(9))
    );
    assert_eq!(
        event.members[&u16::from_le_bytes(*b"R1")],
        StoryMember::Reference(FormId(PLAYER_REFERENCE))
    );
    assert!(
        !StoryEvent::change_location(None, 9)
            .members
            .contains_key(&u16::from_le_bytes(*b"L1"))
    );
}

#[test]
fn a_quest_without_an_event_has_no_event_data() {
    const BY_EVENT: u32 = 0x544;
    const PLAIN: u32 = 0x545;
    let sources = sources();
    let general = || (*b"DNAM", vec![0; 12]);
    let kind = (*b"ENAM", b"SCPT".to_vec());
    insert(&sources.connection, BY_EVENT, "QUST", vec![general(), kind]);
    insert(&sources.connection, PLAIN, "QUST", vec![general()]);
    let ask = |observations: &[&str], quest: Option<u32>| {
        let mut facts = EngineFacts::new(&sources.connection, None, None);
        if !observations.is_empty() {
            let scenario = scenario::console_scenario(observations).unwrap().unwrap();
            facts = facts.with_scenario(scenario);
        }
        let scope = Scope {
            quest: quest.map(FormId),
            ..Scope::default()
        };
        let mut data = item(576);
        data.parameters[0].raw = Some(2 | (7 << 16));
        let mut who = item(74);
        who.run_on = RunOn::EventData;
        who.run_on_argument = 7;
        let reference = facts.run_on(Call { item: &who, scope });
        (
            facts.scoped_event_data(scope, &data.parameters),
            reference.ok(),
        )
    };
    let nothing = (Some(0.0), Some(None));
    let open = (None, None);
    // Neither quest runs in a new game.
    assert_eq!(ask(&[], Some(BY_EVENT)), nothing);
    assert_eq!(ask(&[], Some(PLAIN)), nothing);
    // Only an event starts the first one, and it is not known which. Nothing starts the other so.
    assert_eq!(ask(&["running.544=1"], Some(BY_EVENT)), open);
    assert_eq!(ask(&["running.545=1"], Some(PLAIN)), nothing);
    // The event is known, but not all of it.
    let started = ["running.544=1", "story.544.8.number=3"];
    assert_eq!(ask(&started, Some(BY_EVENT)), open);
    let late = ["running.544=0", "story.544.8.number=3"];
    assert_eq!(ask(&late, Some(BY_EVENT)), open);
    // Without a quest nobody says which event is meant.
    assert_eq!(ask(&[], None), open);
    assert_eq!(ask(&[], Some(0x999)), open);
    let mut inputs = ActivityContext::default();
    let quest = FormId(BY_EVENT);
    inputs.replace_story_event(None, HashMap::from([(1, StoryMember::Reference(quest))]));
    inputs.retain_story_event(quest);
    inputs.remove_reference(quest);
    assert!(inputs.has_story_event(Some(quest)));
}

#[test]
fn get_is_id_compares_the_placed_record_of_a_leveled_actor() {
    let connection = sources().connection;
    let plain = EngineFacts::new(&connection, None, None);
    let placed = FormId(plain.authored_base(FormId(GUARD)).unwrap());
    // A known pick changes nothing.
    let picked = format!("resolved-base.{GUARD:X}={COPY:X}");
    let scenario = scenario::console_scenario(&[&picked]).unwrap().unwrap();
    let picked = EngineFacts::new(&connection, None, None).with_scenario(scenario);
    assert_eq!(picked.base_record(FormId(GUARD)), Some(FormId(COPY)));
    for facts in [&plain, &picked] {
        assert_eq!(facts.placed_record(FormId(GUARD)), Some(placed));
        for (record, answer) in [(placed, true), (FormId(COPY), false)] {
            let mut test = item(72);
            test.parameters[0].form = Some(record);
            test.comparison = Comparison::Value(1.0);
            let scope = Scope {
                subject: Some(FormId(GUARD)),
                ..Scope::default()
            };
            let result = evaluate(&[test], scope, &Functions(facts)).strict();
            assert_eq!(result.unwrap(), answer);
        }
    }
}

mod additional_context {
    use super::*;
    use condition_rules::Facts;

    fn ask(
        facts: &EngineFacts<'_>,
        id: u16,
        actor: u32,
        first: u32,
        second: u32,
    ) -> Result<f32, UnknownReason> {
        let mut test = item(id);
        for (param, arg) in test.parameters.iter_mut().zip([first, second]) {
            param.raw = Some(arg);
            param.form = (arg != 0).then_some(FormId(arg));
        }
        if matches!(id, 53 | 79) {
            test.parameters[1].text = Some("State".into());
        }
        Functions(facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(FormId(actor)),
                ..Scope::default()
            },
        })
    }

    #[test]
    fn readings_use_actor_counterpart_and_exact_parameter() {
        let db = pack();
        let mut live = RuntimeConditions::default();
        let activity = live.inputs_mut().activity_mut();
        let id = FormId(INSIDE);
        let other = FormId(OUTSIDE);
        activity.faction_ranks.insert((id, FormId(GUARDS)), 5);
        activity.faction_ranks.insert((other, FormId(GUARDS)), 1);
        let c = &mut activity.events_context;
        c.assistance.insert((id, other), true);
        let a = c.actors.entry(id).or_default();
        a.rotating = Some(true);
        a.aggro_radius_violated = Some(false);
        a.warmth = Some(33.5);
        a.last_idle = Some(Some(FormId(600)));
        a.known_shouts = Some(HashSet::from([FormId(601)]));
        a.permanent_values.insert(24, 110.0);
        a.script_variables.insert("State".into(), -2.0);
        a.animation_action = Some(4);
        a.warning_list = Some(Some(FormId(602)));
        a.killer_object = Some(None);
        a.water_object = Some(false);
        a.broken_lock = Some(false);
        a.planted_explosive = Some(true);
        a.crime_enemy = Some(false);
        a.model_addons = Some(true);
        a.populated_value_node = Some(false);
        let facts = EngineFacts::new(&db, None, None).with_providers(&live);
        for (f, n, v) in [
            (53, INSIDE, -2.0),
            (81, 0, 1.0),
            (118, 0, 0.0),
            (153, 0, 1.0),
            (154, 0, 0.0),
            (219, 0, 4.0),
            (262, 602, 1.0),
            (262, 603, 0.0),
            (304, 0, 0.0),
            (378, 601, 1.0),
            (378, 600, 0.0),
            (409, 600, 0.0),
            (427, 0, 1.0),
            (450, 600, 1.0),
            (450, 601, 0.0),
            (458, 0, 0.0),
            (494, 24, 110.0),
            (519, 0, 0.0),
            (705, OUTSIDE, 1.0),
            (735, 0, 33.5),
        ] {
            assert_eq!(ask(&facts, f, INSIDE, n, 0), Ok(v), "{f}");
        }
        assert_eq!(ask(&facts, 60, INSIDE, GUARDS, OUTSIDE), Ok(4.0));
        assert_eq!(ask(&facts, 60, OUTSIDE, GUARDS, INSIDE), Ok(-4.0));
        assert!(ask(&facts, 60, OUTSIDE, TRADERS, INSIDE).is_err());
        assert!(ask(&facts, 53, INSIDE, OUTSIDE, 0).is_err());
        assert!(ask(&facts, 494, INSIDE, 25, 0).is_err());
        assert!(ask(&facts, 705, OUTSIDE, INSIDE, 0).is_err());
        live.inputs_mut().remove_reference(other);
        let facts = EngineFacts::new(&db, None, None).with_providers(&live);
        assert!(ask(&facts, 705, INSIDE, OUTSIDE, 0).is_err());
        assert_eq!(ask(&facts, 735, INSIDE, 0, 0), Ok(33.5));
        live.inputs_mut().remove_reference(id);
        let facts = EngineFacts::new(&db, None, None).with_providers(&live);
        assert!(ask(&facts, 735, INSIDE, 0, 0).is_err());
    }

    #[test]
    fn live_interactions_are_directed_and_leave_old_snapshots_intact() {
        let db = pack();
        let mut live = RuntimeConditions::default();
        let a = FormId(INSIDE);
        let b = FormId(OUTSIDE);
        let ctx = &mut live.inputs_mut().activity_mut().interactions;
        ctx.pairs.insert(
            (a, b),
            ActorPair {
                detected: Some(false),
                hostile: Some(true),
                attack_desire: Some(2.5),
                relation: Some(Relation::Friend),
                threat_ratio: Some(0.5),
            },
        );
        let actor = ctx.actors.entry(a).or_default();
        actor.diseased = Some(false);
        actor.clothing = Some(25.0);
        actor.procedure = Some(7);
        actor.load = Some((15.0, 14.0));
        actor.injured = Some(false);
        actor.speaking = Some(true);
        actor.intimidatable = Some(false);
        actor.reaction = Some(4);
        actor.previous_hands[1] = Some(6);
        actor.crime_faction = Some(FormId(7));
        ctx.actors.entry(b).or_default().crime_faction = Some(FormId(7));
        ctx.camera.target = Some(b);
        ctx.camera.distance = Some(12.0);
        ctx.clearance
            .insert(b, [Some(0.0), Some(1.0), Some(2.0), Some(3.0)]);
        ctx.effect = Some((a, true));
        ctx.player_greeter = Some(a);
        ctx.last_hostile = Some(b);
        ctx.physical_hit = Some((b, false));
        ctx.legacy
            .insert(b, HashMap::from([("State".to_string(), 7.5)]));
        let snapshot = live.clone();
        live.inputs_mut().remove_reference(b);
        let facts = EngineFacts::new(&db, None, None).with_providers(&snapshot);
        for (f, n, v) in [
            (45, OUTSIDE, 0.0),
            (66, OUTSIDE, 2.5),
            (719, OUTSIDE, 1.0),
            (449, OUTSIDE, 3.0),
            (39, 0, 0.0),
            (41, 0, 25.0),
            (143, 0, 7.0),
            (734, 0, 1.0),
            (645, 0, 0.0),
            (141, 0, 1.0),
            (655, 0, 0.0),
            (305, 0, 4.0),
            (664, 1, 6.0),
            (652, OUTSIDE, 1.0),
            (407, 4, 12.0),
            (515, 0, 0.0),
            (516, 0, 1.0),
            (517, 0, 2.0),
            (518, 0, 3.0),
            (724, 0, 1.0),
            (123, 0, 1.0),
            (674, 0, 0.0),
            (79, OUTSIDE, 7.5),
        ] {
            assert_eq!(ask(&facts, f, INSIDE, n, 0), Ok(v), "{f}");
        }
        assert_eq!(ask(&facts, 678, PLAYER_REFERENCE, OUTSIDE, 0), Ok(1.0));
        assert!(ask(&facts, 66, OUTSIDE, INSIDE, 0).is_err());
        let after = EngineFacts::new(&db, None, None).with_providers(&live);
        for (f, n) in [(66, OUTSIDE), (407, 4), (515, 0), (674, 0), (652, OUTSIDE)] {
            assert!(ask(&after, f, INSIDE, n, 0).is_err(), "{f}");
        }
        let overlay = scenario::console_scenario(&["speaking.200=0"])
            .unwrap()
            .unwrap();
        let observed = facts.with_scenario(overlay);
        assert_eq!(ask(&observed, 141, INSIDE, 0, 0), Ok(0.0));
        assert_eq!(ask(&observed, 66, INSIDE, OUTSIDE, 0), Ok(2.5));
    }

    #[test]
    fn frame_duration_belongs_to_the_captured_moment() {
        let sources = sources();
        let mut world = World::new();
        let mut clock = bevy::prelude::Time::<()>::default();
        clock.advance_by(std::time::Duration::from_millis(250));
        world.insert_resource(clock);
        let before = Moment::now(&mut world);
        world
            .resource_mut::<bevy::prelude::Time>()
            .advance_by(std::time::Duration::from_millis(125));
        let after = Moment::now(&mut world);
        assert_eq!(ask(&sources.facts(&before), 12, INSIDE, 0, 0), Ok(0.25));
        assert_eq!(ask(&sources.facts(&after), 12, INSIDE, 0, 0), Ok(0.125));
    }

    #[test]
    fn observations_preserve_explicit_zero_and_reject_incomplete_sets() {
        let db = pack();
        let scenario = scenario::console_scenario(&[
            "frame-seconds=0.125",
            "teammates=0",
            "warmth.200=25",
            "permanent.200.24=12",
            "known-shouts.200=none",
            "assistance.200.201=0",
            "used-item=none",
            "legacy-variable.200.State=9",
            "magnitudes.200.1=none",
        ])
        .unwrap()
        .unwrap();
        let facts = EngineFacts::new(&db, None, None).with_scenario(scenario);
        for (f, arg, value) in [
            (12, 0, 0.125),
            (454, 0, 0.0),
            (735, 0, 25.0),
            (494, 24, 12.0),
            (378, 1, 0.0),
            (705, OUTSIDE, 0.0),
            (246, 1, 0.0),
            (53, INSIDE, 9.0),
        ] {
            assert_eq!(ask(&facts, f, INSIDE, arg, 0), Ok(value), "{f}");
        }
        assert!(ask(&facts, 735, OUTSIDE, 0, 0).is_err());
        for bad in [
            "magnitudes.200.1=1,NaN",
            "known-shouts.200=1,",
            "frame-seconds=-1",
            "rotating.200=2",
        ] {
            assert!(scenario::console_scenario(&[bad]).is_err(), "{bad}");
        }
        assert!(scenario::console_scenario(&["warmth.200=1", "warmth.200=2"]).is_err());
    }

    #[test]
    fn spell_usage_requires_a_unique_effect_and_complete_readings() {
        let db = pack();
        insert(&db, 0x888, "SPEL", vec![(*b"EFID", link(1))]);
        insert(
            &db,
            0x889,
            "SPEL",
            vec![(*b"EFID", link(1)), (*b"EFID", link(2))],
        );
        let mut live = RuntimeConditions::default();
        let actor = live
            .inputs_mut()
            .activity_mut()
            .events_context
            .actors
            .entry(FormId(INSIDE))
            .or_default();
        actor.magnitudes.insert(FormId(1), vec![1.0, 2.5, -1.5]);
        actor.magnitudes.insert(FormId(2), vec![100.0]);
        let facts = EngineFacts::new(&db, None, None).with_providers(&live);
        assert_eq!(ask(&facts, 552, INSIDE, 0x888, 0), Ok(2.0));
        assert!(ask(&facts, 552, OUTSIDE, 0x888, 0).is_err());
        assert!(ask(&facts, 552, INSIDE, 0x889, 0).is_err());
        assert!(ask(&facts, 454, INSIDE, 0, 0).is_err());
    }

    #[test]
    fn absent_packed_selectors_do_not_imply_a_console_default() {
        let db = pack();
        let mut live = RuntimeConditions::default();
        let query = |live: &RuntimeConditions| {
            let facts = EngineFacts::new(&db, None, None).with_providers(live);
            Functions(&facts).function(Call {
                item: &item(98),
                scope: Scope::default(),
            })
        };
        live.inputs_mut()
            .activity_mut()
            .events_context
            .disabled_controls = Some([true; 7]);
        assert!(matches!(query(&live), Err(UnknownReason::Unsettled(_))));
        live.inputs_mut()
            .activity_mut()
            .events_context
            .disabled_controls = Some([false; 7]);
        assert_eq!(query(&live), Ok(0.0));
    }

    #[test]
    fn player_history_settings_and_extension_version_require_evidence() {
        let db = pack();
        insert(
            &db,
            0x888,
            "FACT",
            vec![(*b"XNAM", [link(0x889), link(0), link(3)].concat())],
        );
        insert(&db, 0x889, "FACT", vec![]);
        let mut live = RuntimeConditions::default();
        let c = &mut live.inputs_mut().activity_mut().events_context;
        c.frame_seconds = Some(0.25);
        c.extension_version = Some([2, 3, 1, 42]);
        c.default_class = Some(FormId(123));
        c.disabled_controls = Some([true, false, false, false, false, false, false]);
        c.ignores_crime = Some(false);
        c.teammates = Some(2);
        c.used_item = Some(Some(FormId(123)));
        c.idle_done_once = Some(true);
        c.camera_mode = Some(2);
        c.camera_target_height = Some(53.0);
        c.faction_attacks.insert(FormId(123), 4);
        c.faction_murders.insert(FormId(123), 1);
        c.stolen_value.insert(FormId(123), 47);
        c.faction_enemies.insert(FormId(123), false);
        let facts = EngineFacts::new(&db, None, None).with_providers(&live);
        let empty = EngineFacts::new(&db, None, None);
        for (f, n, v) in [
            (12, 0, 0.25),
            (98, 1, 1.0),
            (192, 0, 0.0),
            (195, 123, 1.0),
            (197, 123, 0.0),
            (199, 123, 4.0),
            (224, 0, 2.0),
            (228, 123, 1.0),
            (235, 0, 53.0),
            (246, 123, 1.0),
            (318, 0, 1.0),
            (373, 123, 47.0),
            (454, 0, 2.0),
            (1024, 0, 2.0),
            (1025, 0, 3.0),
            (1026, 0, 1.0),
            (1027, 0, 42.0),
        ] {
            assert_eq!(ask(&facts, f, INSIDE, n, 0), Ok(v), "{f}");
            assert!(ask(&empty, f, INSIDE, n, 0).is_err(), "{f}");
        }
        assert!(ask(&facts, 98, INSIDE, 0, 1).is_err());
        assert!(ask(&facts, 373, INSIDE, 124, 0).is_err());
        assert_eq!(ask(&facts, 410, INSIDE, 0x888, 0x889), Ok(3.0));
        assert_eq!(ask(&facts, 410, INSIDE, 0x889, 0x888), Ok(0.0));
        assert!(ask(&facts, 1028, INSIDE, 0, 0).is_err());
    }

    #[test]
    fn scenario_perk_event_replaces_the_whole_live_invocation() {
        let db = pack();
        let mut live = RuntimeConditions::default();
        live.inputs_mut().activity_mut().events_context.perk = Some(PerkEvent::MagicSkill(18));
        let scenario = scenario::console_scenario(&["perk-event.alchemy.1=9,10"])
            .unwrap()
            .unwrap();
        let facts = EngineFacts::new(&db, None, None)
            .with_providers(&live)
            .with_scenario(scenario);
        assert_eq!(ask(&facts, 500, INSIDE, 0, 0), Ok(1.0));
        assert_eq!(ask(&facts, 501, INSIDE, 9, 0), Ok(1.0));
        assert!(ask(&facts, 681, INSIDE, 18, 0).is_err());
        assert!(
            scenario::console_scenario(&["perk-event.magic=18", "perk-event.alchemy.0=none"])
                .is_err()
        );
        assert!(scenario::console_scenario(&["perk-event.tempering.2=none"]).is_err());
    }

    #[test]
    fn perk_inputs_do_not_leak_between_invocations() {
        let db = pack();
        let mut live = RuntimeConditions::default();
        let check = |live: &RuntimeConditions, f, n| {
            let facts = EngineFacts::new(&db, None, None).with_providers(live);
            ask(&facts, f, INSIDE, n, 0)
        };
        let keys = HashSet::from([FormId(9)]);
        live.inputs_mut().activity_mut().events_context.perk = Some(PerkEvent::Alchemy {
            poison: true,
            effect_keywords: keys.clone(),
        });
        assert_eq!(check(&live, 500, 0), Ok(1.0));
        assert_eq!(check(&live, 501, 9), Ok(1.0));
        assert_eq!(check(&live, 501, 8), Ok(0.0));
        let captured = live.clone();
        live.inputs_mut().activity_mut().events_context.perk = Some(PerkEvent::Tempering {
            enchanted: true,
            item_keywords: keys.clone(),
        });
        assert_eq!(check(&live, 660, 9), Ok(1.0));
        assert!(check(&live, 501, 9).is_err());
        assert!(check(&captured, 660, 9).is_err());
        live.inputs_mut().activity_mut().events_context.perk = Some(PerkEvent::MagicSkill(18));
        assert_eq!(check(&live, 681, 18), Ok(1.0));
        live.inputs_mut().activity_mut().events_context.perk = Some(PerkEvent::SkillUse {
            action: 3,
            object_keywords: keys,
        });
        assert_eq!(check(&live, 691, 9), Ok(1.0));
        assert_eq!(check(&live, 692, 3), Ok(1.0));
        assert_eq!(check(&live, 692, 4), Ok(0.0));
        assert!(check(&live, 681, 18).is_err());
    }
}

#[test]
fn package_locations_use_the_owning_quest_and_preserve_unmeasured_origins() {
    use condition_rules::Facts;
    let db = pack();
    const OWNER: u32 = 0x860;
    const TEMPLATE: u32 = 0x861;
    const QUEST_ID: u32 = 0x862;
    let inputs = [
        (0u32, OUTSIDE, 100i32),
        (8, 4, 50),
        (2, 0, 25),
        (3, 0, 30),
        (3, 0, 0),
        (0, OUTSIDE, -1),
        (0, 0, 10),
    ];
    let mut fields = vec![(*b"PKCU", [link(7), link(0), link(1)].concat())];
    for (kind, center, radius) in inputs {
        fields.push((*b"ANAM", b"Location\0".to_vec()));
        fields.push((
            *b"PLDT",
            [link(kind), link(center), radius.to_le_bytes().to_vec()].concat(),
        ));
    }
    for i in 0..7 {
        fields.push((*b"UNAM", vec![i]));
    }
    insert(&db, TEMPLATE, "PACK", fields);
    insert(
        &db,
        OWNER,
        "PACK",
        vec![
            (*b"QNAM", link(QUEST_ID)),
            (*b"PKCU", [link(0), link(TEMPLATE), link(1)].concat()),
        ],
    );
    insert(&db, QUEST_ID, "QUST", vec![]);
    let a = FormId(INSIDE);
    let b = FormId(OUTSIDE);
    let p = FormId(OWNER);
    let ask = |facts: &EngineFacts<'_>, actor, index| {
        let mut test = item(325);
        test.parameters[0].raw = Some(index);
        Functions(facts).function(Call {
            item: &test,
            scope: Scope {
                subject: Some(actor),
                package: Some(p),
                quest: Some(FormId(0x999)),
                ..Scope::default()
            },
        })
    };
    let mut live = RuntimeConditions::default();
    let c = live.inputs_mut().activity_mut();
    c.distances.insert((a, b), 75.0);
    c.aliases.insert((FormId(QUEST_ID), 4), Some(b));
    c.aliases.insert((FormId(0x999), 4), Some(a));
    let facts = EngineFacts::new(&db, None, None).with_providers(&live);
    assert_eq!(ask(&facts, a, 0), Ok(1.0));
    assert_eq!(ask(&facts, a, 1), Ok(0.0));
    assert_eq!(ask(&facts, b, 0), Ok(1.0));
    for i in 2..=7 {
        assert!(ask(&facts, a, i).is_err(), "{i}");
    }
    let scenario = scenario::console_scenario(&[
        "package-range.200.860.2=24.5",
        "package-range.200.860.3=31",
        "package-range.200.860.4=0",
        "package-range.200.860.5=1",
        "alias.862.4=none",
    ])
    .unwrap()
    .unwrap();
    let facts = facts.with_scenario(scenario);
    assert!(ask(&facts, a, 1).is_err());
    assert_eq!(ask(&facts, a, 2), Ok(1.0));
    assert_eq!(ask(&facts, a, 3), Ok(0.0));
    assert!(ask(&facts, b, 2).is_err());
    assert!(ask(&facts, a, 4).is_err());
    assert!(ask(&facts, a, 5).is_err());
    let c = live.inputs_mut().activity_mut();
    c.package_ranges.insert((a, p, 2), 25.0);
    c.package_ranges.insert((a, p, 3), f32::NAN);
    c.within.insert((a, p, 0), false);
    let facts = EngineFacts::new(&db, None, None).with_providers(&live);
    assert!(ask(&facts, a, 2).is_err());
    assert!(ask(&facts, a, 3).is_err());
    assert_eq!(ask(&facts, a, 0), Ok(0.0));
    live.inputs_mut().remove_reference(a);
    assert!(live.inputs_mut().activity_mut().package_ranges.is_empty());
    for bad in ["package-range.200.860.2=-1", "package-range.200.860.2=NaN"] {
        assert!(scenario::console_scenario(&[bad]).is_err());
    }
}

mod motion_snapshots {
    use super::*;
    use crate::actor_drive::ActorDrive;
    use crate::physics::{WalkIntent, WalkState};
    use crate::world::components::FormId as PlacedId;
    use bevy::prelude::Vec3;

    /// Recreate a single observed actor as components and compare its readings
    /// to the console scenario for every relevant call in the converted records.
    #[test]
    #[ignore = "needs a converted pack and a matching activity observation file"]
    fn replay_recorded_motion() {
        use condition_rules::Facts;
        let path = std::env::var("MUDCRAB_CONDITION_PACK").unwrap();
        let records = open_records(std::path::Path::new(&path)).unwrap();
        let subject = std::env::var("MUDCRAB_CONDITION_SUBJECT").unwrap();
        let actor = FormId(u32::from_str_radix(&subject, 16).unwrap());
        let raw =
            std::fs::read_to_string(std::env::var("MUDCRAB_CONDITION_SCENARIO_FILE").unwrap())
                .unwrap();
        let args: Vec<_> = raw.split_whitespace().collect();
        let scenario = scenario::console_scenario(&args).unwrap().unwrap();
        let mut world = World::new();
        let target = scenario
            .opponents
            .get(&actor)
            .map(|id| world.spawn(PlacedId(id.0)).id());
        assert!(target.is_some() || scenario.no_opponent.contains(&actor));
        let r = &scenario.inputs.activity().unwrap().references[&actor];
        let mut entity = world.spawn((
            CombatFocus(target),
            PathingAngles {
                target_offset: r.target_offset,
                target_angle: r.target_angle,
                current_angle: r.current_angle,
            },
        ));
        if actor.0 == PLAYER_REFERENCE {
            entity.insert(PlayerBody);
        } else {
            entity.insert(PlacedId(actor.0));
        }
        let captured = Moment::now(&mut world);
        let live = EngineFacts::new(&records, None, None).with_providers(&captured.providers);
        let direct = EngineFacts::new(&records, None, None).with_scenario(scenario);
        let scope = Scope {
            subject: Some(actor),
            target: Some(FormId(PLAYER_REFERENCE)),
            ..Scope::default()
        };
        let (mut angles, mut targets) = (0, 0);
        for owner in records.ids(Table::Items) {
            for row in records.conditions(owner).unwrap() {
                let test = crate::conditions::item(&row);
                let call = || Call { item: &test, scope };
                if test.run_on == RunOn::CombatTarget {
                    assert_eq!(live.run_on(call()).unwrap(), direct.run_on(call()).unwrap());
                    targets += 1;
                } else if test.run_on == RunOn::Subject && matches!(test.function, 620 | 622 | 684)
                {
                    assert_eq!(
                        Functions(&live).function(call()).unwrap(),
                        Functions(&direct).function(call()).unwrap()
                    );
                    angles += 1;
                }
            }
        }
        assert!(angles > 0 && targets > 0);
        println!(
            "motion replay matched {angles} angle readings and {targets} combat target bindings"
        );
    }

    #[test]
    fn player_walk_distinguishes_intent_from_actual_motion() {
        let sources = sources();
        let mut world = World::new();
        world.insert_resource(MoveMode::Walk);
        world.insert_resource(WalkIntent {
            wish_dir: Vec3::NEG_Z,
            target_speed: 120.0,
            ..Default::default()
        });
        let mut state = WalkState::default();
        state.horizontal_velocity = Vec3::new(3.0, 0.0, -4.0);
        world.spawn((PlayerBody, state));
        let read =
            |m: &Moment, f| read_input(&sources, m, Some(FormId(PLAYER_REFERENCE)), &item(f));
        let moving = Moment::now(&mut world);
        world.resource_mut::<WalkIntent>().wish_dir = Vec3::ZERO;
        let braking = Moment::now(&mut world);
        assert_eq!(read(&moving, 621), Ok(120.0));
        assert_eq!(read(&moving, 683), Ok(5.0));
        assert_eq!(read(&braking, 621), Ok(0.0));
        assert_eq!(read(&braking, 683), Ok(5.0));
        world.insert_resource(MoveMode::Noclip);
        assert!(read(&Moment::now(&mut world), 683).is_err());
        world.insert_resource(MoveMode::Walk);
        world.spawn(PlayerBody);
        assert!(read(&Moment::now(&mut world), 621).is_err());
    }

    #[test]
    fn a_drive_only_supplies_current_speed_when_translation_is_active() {
        let sources = sources();
        let mut world = World::new();
        let id = world.spawn((PlacedId(INSIDE), ActorDrive::new(23.0))).id();
        let ask = |m: &Moment, f| read_input(&sources, m, Some(FormId(INSIDE)), &item(f));
        let pending = Moment::now(&mut world);
        world.entity_mut(id).insert(Transform::default());
        let active = Moment::now(&mut world);
        assert_eq!(ask(&pending, 621), Ok(23.0));
        assert!(ask(&pending, 683).is_err());
        assert_eq!(ask(&active, 683), Ok(23.0));
        world.entity_mut(id).insert(ActorDrive::new(f32::NAN));
        assert!(ask(&Moment::now(&mut world), 621).is_err());
        world.entity_mut(id).insert(ActorDrive::new(0.0));
        assert_eq!(ask(&Moment::now(&mut world), 683), Ok(0.0));
        world.spawn((PlacedId(INSIDE), ActorDrive::new(3.0)));
        assert!(ask(&Moment::now(&mut world), 621).is_err());
    }

    #[test]
    fn pathing_angles_keep_axes_and_explicit_overrides_separate() {
        let sources = sources();
        let mut world = World::new();
        let reading = PathingAngles {
            target_offset: [None, Some(f32::NAN), Some(-25.0)],
            target_angle: [None, None, Some(90.0)],
            current_angle: [None, None, Some(45.0)],
        };
        world.spawn((PlacedId(INSIDE), reading));
        let ask = |m: &Moment, f, axis: u8| {
            let mut test = item(f);
            test.parameters[0].raw = Some(axis.into());
            read_input(&sources, m, Some(FormId(INSIDE)), &test)
        };
        let first = Moment::now(&mut world);
        assert_eq!(ask(&first, 620, b'Z'), Ok(-25.0));
        assert_eq!(ask(&first, 622, b'Z'), Ok(90.0));
        assert_eq!(ask(&first, 684, b'Z'), Ok(45.0));
        assert!(ask(&first, 619, b'Z').is_err());
        assert!(ask(&first, 620, b'X').is_err());
        assert!(ask(&first, 620, b'Y').is_err());
        world.spawn((PlacedId(INSIDE), reading));
        assert!(ask(&Moment::now(&mut world), 620, b'Z').is_err());
        let mut runtime = RuntimeConditions::default();
        runtime
            .inputs_mut()
            .activity_mut()
            .references
            .entry(FormId(INSIDE))
            .or_default()
            .target_offset[2] = Some(0.0);
        world.insert_resource(runtime);
        assert_eq!(ask(&Moment::now(&mut world), 620, b'Z'), Ok(0.0));
    }

    #[test]
    fn returning_to_an_opponent_requires_new_readings() {
        let mut world = World::new();
        let a = FormId(INSIDE);
        let b = FormId(OUTSIDE);
        let keyword = FormId(7);
        let first_target = world.spawn(PlacedId(b.0)).id();
        let second_target = world.spawn(PlacedId(0x333)).id();
        let owner = world
            .spawn((PlacedId(a.0), CombatFocus(Some(first_target))))
            .id();
        let publish = |runtime: &mut RuntimeConditions, value| {
            let c = runtime.inputs_mut().activity_mut();
            c.set_opponent(a, Some(b));
            c.combat_keywords.insert((a, keyword), value);
            c.combat_matches.insert((a, b), value);
            c.references.entry(a).or_default().combat_members = Some(2);
        };
        let mut runtime = RuntimeConditions::default();
        publish(&mut runtime, true);
        world.insert_resource(runtime);
        let first = Moment::now(&mut world);
        world
            .entity_mut(owner)
            .insert(CombatFocus(Some(second_target)));
        let changed = Moment::now(&mut world);
        world
            .entity_mut(owner)
            .insert(CombatFocus(Some(first_target)));
        let returned = Moment::now(&mut world);
        let before = first.providers.inputs.activity().unwrap();
        assert_eq!(before.combat_keywords.get(&(a, keyword)), Some(&true));
        for moment in [&changed, &returned] {
            let c = moment.providers.inputs.activity().unwrap();
            assert!(c.combat_keywords.is_empty());
            assert!(c.combat_matches.is_empty());
            assert_eq!(c.references[&a].combat_members, None);
        }
        let c = returned.providers.inputs.activity().unwrap();
        assert_eq!(c.selection(a), Some(Some(b)));
        publish(&mut world.resource_mut::<RuntimeConditions>(), false);
        let next = Moment::now(&mut world);
        assert_eq!(
            next.providers
                .inputs
                .activity()
                .unwrap()
                .combat_keywords
                .get(&(a, keyword)),
            Some(&false)
        );
        assert!(c.combat_keywords.is_empty());
    }

    #[test]
    fn combat_focus_distinguishes_empty_stale_duplicate_and_selected() {
        let sources = sources();
        let mut world = World::new();
        let target = world.spawn(PlacedId(OUTSIDE)).id();
        let actor = world
            .spawn((PlacedId(INSIDE), CombatFocus(Some(target))))
            .id();
        let player = world.spawn((PlayerBody, CombatFocus(Some(actor)))).id();
        let mut test = item(72);
        test.run_on = RunOn::CombatTarget;
        let resolve = |moment: &Moment, subject| {
            sources.facts(moment).run_on(Call {
                item: &test,
                scope: Scope {
                    subject: Some(FormId(subject)),
                    ..Scope::default()
                },
            })
        };
        let first = Moment::now(&mut world);
        world.despawn(target);
        let mut runtime = RuntimeConditions::default();
        let c = runtime.inputs_mut().activity_mut();
        c.set_opponent(FormId(INSIDE), Some(FormId(OUTSIDE)));
        c.combat_keywords.insert((FormId(INSIDE), FormId(7)), true);
        world.insert_resource(runtime);
        let stale = Moment::now(&mut world);
        assert_eq!(resolve(&first, INSIDE), Ok(Some(FormId(OUTSIDE))));
        assert_eq!(resolve(&first, PLAYER_REFERENCE), Ok(Some(FormId(INSIDE))));
        assert!(resolve(&stale, INSIDE).is_err());
        assert!(
            stale
                .providers
                .inputs
                .activity()
                .unwrap()
                .combat_keywords
                .is_empty()
        );
        world.entity_mut(actor).insert(CombatFocus(None));
        let empty = Moment::now(&mut world);
        assert_eq!(resolve(&empty, INSIDE), Ok(None));
        world.entity_mut(actor).insert(CombatFocus(Some(player)));
        assert_eq!(
            resolve(&Moment::now(&mut world), INSIDE),
            Ok(Some(FormId(PLAYER_REFERENCE)))
        );
        world.spawn((PlacedId(INSIDE), CombatFocus(None)));
        assert!(resolve(&Moment::now(&mut world), INSIDE).is_err());
    }
}

#[test]
fn an_open_shop_offers_services_only_to_its_hours_and_at_its_place() {
    use inventory_rules::trade::Shop;
    let sources = sources();
    let (here, elsewhere) = (0x540u32, 0x541u32);
    let offers = |faction, place: u32, hour| {
        let sells = 0x4000u32.to_le_bytes();
        let hours = [8, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let place = [1, place, 0].map(u32::to_le_bytes).concat();
        let fields: [(&[u8], &[u8]); 3] = [(b"DATA", &sells), (b"VENV", &hours), (b"PLVD", &place)];
        let shop = Shop::read(fields).unwrap();
        let mut live = RuntimeConditions {
            shops: Arc::new([(faction, shop)].into()),
            ..RuntimeConditions::default()
        };
        let people = &mut live.inputs_mut().activity_mut().references;
        people.entry(FormId(OUTSIDE)).or_default().interior_cell = Some(FormId(here));
        EngineFacts::new(&sources.connection, None, Some(hour))
            .with_providers(&live)
            .activity(FormId(OUTSIDE), Activity::OffersServices)
    };
    assert_eq!(offers(GUARDS, here, 12.0), Some(1.0));
    assert_ne!(offers(GUARDS, here, 21.0), Some(1.0));
    assert_ne!(offers(GUARDS, elsewhere, 12.0), Some(1.0));
    // A rank below zero is no membership.
    assert_ne!(offers(TRADERS, here, 12.0), Some(1.0));
}
