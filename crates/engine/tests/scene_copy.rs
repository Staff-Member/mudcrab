//! Checks the copy of a loaded scene that `vendor/bevy_world_serialization` makes for each placement.
//! That crate is not a member of the workspace, so its change is tested here.

use bevy::{
    ecs::{
        entity::{EntityHashMap, MapEntities},
        reflect::ReflectMapEntities,
    },
    prelude::*,
    world_serialization::WorldAsset,
};

/// Owns memory, so a value that is dropped twice or never shows up.
#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component)]
struct Text(String, Vec<u32>);

#[derive(Component, Reflect, Clone, Default, PartialEq, Debug)]
#[reflect(Component)]
struct Marker;

#[derive(Component, Reflect, Clone, PartialEq, Debug, MapEntities)]
#[reflect(Component, MapEntities)]
struct Target(#[entities] Entity);

/// Has no `Clone` reflection, so it is copied field by field.
#[derive(Component, Reflect, PartialEq, Debug)]
#[reflect(Component)]
#[require(Marker)]
struct Plain {
    number: f32,
}

#[test]
fn a_copy_has_every_component_and_points_into_the_new_world() {
    let registry = AppTypeRegistry::default();
    {
        let mut types = registry.write();
        types.register::<Text>();
        types.register::<Marker>();
        types.register::<Target>();
        types.register::<Plain>();
        types.register::<Name>();
        types.register::<ChildOf>();
        types.register::<Children>();
    }
    let mut source = World::new();
    let root = source.spawn((Name::new("root"), Marker)).id();
    let children: Vec<Entity> = (0..3_u16)
        .map(|index| {
            source
                .spawn((
                    ChildOf(root),
                    Text("child".into(), vec![u32::from(index); 5]),
                    Target(root),
                    Plain {
                        number: f32::from(index),
                    },
                ))
                .id()
        })
        .collect();
    let scene = WorldAsset::new(source);

    let mut world = World::new();
    // Other ids than in the source, for components and entities.
    world.register_component::<Plain>();
    world.spawn_empty();
    for _ in 0..2 {
        let mut map = EntityHashMap::default();
        scene
            .write_to_world_with(&mut world, &mut map, &registry)
            .unwrap();
        assert_eq!(world.get::<Name>(map[&root]).unwrap().as_str(), "root");
        assert!(world.get::<Marker>(map[&root]).is_some());
        let copies: Vec<Entity> = children.iter().map(|child| map[child]).collect();
        assert_eq!(&**world.get::<Children>(map[&root]).unwrap(), copies);
        for (child, copy) in children.iter().zip(copies) {
            assert_eq!(scene.world.get::<Text>(*child), world.get::<Text>(copy));
            assert_eq!(scene.world.get::<Plain>(*child), world.get::<Plain>(copy));
            assert_eq!(world.get::<Target>(copy), Some(&Target(map[&root])));
            assert_eq!(world.get::<ChildOf>(copy), Some(&ChildOf(map[&root])));
            assert!(world.get::<Marker>(copy).is_some());
        }
    }
}
