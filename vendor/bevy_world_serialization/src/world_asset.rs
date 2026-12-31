use alloc::{boxed::Box, vec::Vec};
use core::{alloc::Layout, any::TypeId, ptr::NonNull};

use crate::reflect_utils::clone_reflect_value;
use crate::{DynamicWorld, WorldInstanceSpawnError};
use bevy_asset::Asset;
use bevy_ecs::resource::IS_RESOURCE;
use bevy_ecs::{
    archetype::Archetype,
    component::{ComponentCloneBehavior, ComponentId},
    entity::{Entity, EntityHashMap, SceneEntityMapper},
    entity_disabling::DefaultQueryFilters,
    ptr::OwningPtr,
    reflect::{AppTypeRegistry, ReflectComponent, ReflectResource},
    relationship::RelationshipHookMode,
    world::{EntityWorldMut, World},
};
use bevy_reflect::{Reflect, ReflectFromReflect, TypePath, TypeRegistration, TypeRegistry};

/// A composition of [`World`] objects.
///
/// To spawn a [`WorldAsset`], you can use either:
/// * [`WorldInstanceSpawner::spawn`](crate::WorldInstanceSpawner::spawn)
/// * adding the [`WorldAssetRoot`](crate::components::WorldAssetRoot) component to an entity.
#[derive(Asset, TypePath, Debug)]
pub struct WorldAsset {
    /// The world, containing its entities and resources.
    pub world: World,
}

impl WorldAsset {
    /// Creates a new [`WorldAsset`] with the given world.
    pub fn new(world: World) -> Self {
        Self { world }
    }

    /// Create a new [`WorldAsset`] from a given dynamic world.
    pub fn from_dynamic_world(
        dynamic_world: &DynamicWorld,
        type_registry: &TypeRegistry,
    ) -> Result<WorldAsset, WorldInstanceSpawnError> {
        let mut world = World::new();
        let mut entity_map = EntityHashMap::default();
        dynamic_world.write_to_world_with(&mut world, &mut entity_map, type_registry)?;

        Ok(Self { world })
    }

    /// Clone the [`WorldAsset`].
    ///
    /// This method will return a [`WorldInstanceSpawnError`] if a type either is not registered in the
    /// provided [`AppTypeRegistry`] or doesn't reflect the [`Component`](bevy_ecs::component::Component) trait.
    pub fn clone_with(
        &self,
        type_registry: &AppTypeRegistry,
    ) -> Result<WorldAsset, WorldInstanceSpawnError> {
        let mut new_world = World::new();
        let mut entity_map = EntityHashMap::default();
        self.write_to_world_with(&mut new_world, &mut entity_map, type_registry)?;
        Ok(Self { world: new_world })
    }

    /// Write the entities and their corresponding components to the given world.
    ///
    /// This method will return a [`WorldInstanceSpawnError`] if a type either is not registered in the
    /// provided [`AppTypeRegistry`] or doesn't reflect the [`Component`](bevy_ecs::component::Component) trait.
    pub fn write_to_world_with(
        &self,
        world: &mut World,
        entity_map: &mut EntityHashMap<Entity>,
        type_registry: &AppTypeRegistry,
    ) -> Result<(), WorldInstanceSpawnError> {
        let type_registry = type_registry.read();

        let self_dqf_id = self
            .world
            .components()
            .get_id(TypeId::of::<DefaultQueryFilters>());

        // Resources archetype
        for (component_id, source_entity) in self.world.resource_entities().iter() {
            if Some(component_id) == self_dqf_id {
                continue;
            }
            if !world
                .get_entity(source_entity)
                .ok()
                .is_some_and(|entity_ref| entity_ref.contains_id(component_id))
            {
                continue;
            }

            let component_info = self
                .world
                .components()
                .get_info(component_id)
                .expect("component_ids in archetypes should have ComponentInfo");

            let type_id = component_info
                .type_id()
                .expect("reflected resources must have a type_id");

            let registration = type_registry.get(type_id).ok_or_else(|| {
                WorldInstanceSpawnError::UnregisteredType {
                    std_type_name: component_info.name(),
                }
            })?;
            registration.data::<ReflectResource>().ok_or_else(|| {
                WorldInstanceSpawnError::UnregisteredResource {
                    type_path: registration.type_info().type_path().to_string(),
                }
            })?;
            // reflect_resource existing, implies that reflect_component also exists
            let reflect_component = registration
                .data::<ReflectComponent>()
                .expect("ReflectComponent is depended on ReflectResource");

            // check if the resource already exists in the other world, if not spawn it
            let destination_entity =
                if let Some(entity) = world.resource_entities().get(component_id) {
                    entity
                } else {
                    world.spawn_empty().id()
                };

            reflect_component.copy(
                &self.world,
                world,
                source_entity,
                destination_entity,
                &type_registry,
            );
        }

        // Ensure that all source world entities have been allocated in the destination
        // world before handling components that may contain references that need mapping.
        for archetype in self.world.archetypes().iter() {
            if archetype.contains(IS_RESOURCE) {
                continue;
            }
            for scene_entity in archetype.entities() {
                entity_map
                    .entry(scene_entity.id())
                    .or_insert_with(|| world.spawn_empty().id());
            }
        }

        for archetype in self.world.archetypes().iter() {
            if archetype.contains(IS_RESOURCE) {
                continue;
            }
            if archetype.is_empty() {
                continue;
            }
            // mudcrab: changed. Bevy looked every component up again for every entity, and inserted them
            // one by one. Each insert moves the entity to another table, about nine times for a mesh.
            // Here the parts of an archetype are looked up once, and an entity gets all but its
            // relationships in one insert.
            let parts = self.parts(archetype, world, &type_registry)?;
            for scene_entity in archetype.entities() {
                let entity = *entity_map
                    .get(&scene_entity.id())
                    .expect("should have previously spawned an entity");
                let source = self.world.entity(scene_entity.id());
                // If a component references entities in the source world, it is updated to the
                // entities in the destination world.
                SceneEntityMapper::world_scope(entity_map, world, |world, mapper| {
                    // A copy into entities that an earlier one filled changes their components in
                    // place, as in Bevy.
                    let filled = world.entity(entity).archetype().component_count() != 0;
                    let mut together = Vec::with_capacity(parts.len());
                    let mut single = Vec::new();
                    for part in &parts {
                        let Some(component) = part.reflect.reflect(source) else {
                            continue;
                        };
                        if part.together
                            && !filled
                            && let Some(mut value) = clone_concrete(component, part.registration)
                        {
                            part.reflect.map_entities(value.as_mut(), mapper);
                            together.push((part, value));
                        } else {
                            single.push((part, component));
                        }
                    }
                    let mut entity = world.entity_mut(entity);
                    insert_together(&mut entity, together);
                    for (part, component) in single {
                        part.reflect.apply_or_insert_mapped(
                            &mut entity,
                            clone_reflect_value(component.as_partial_reflect(), part.registration)
                                .as_partial_reflect(),
                            &type_registry,
                            mapper,
                            RelationshipHookMode::Skip,
                        );
                    }
                });
            }
        }

        Ok(())
    }

    // mudcrab: added.
    /// The components of `archetype` that a copy of its entities gets.
    fn parts<'a>(
        &self,
        archetype: &Archetype,
        world: &mut World,
        type_registry: &'a TypeRegistry,
    ) -> Result<Vec<Part<'a>>, WorldInstanceSpawnError> {
        let mut parts = Vec::new();
        for component_id in archetype.iter_components() {
            let component_info = self
                .world
                .components()
                .get_info(component_id)
                .expect("component_ids in archetypes should have ComponentInfo");
            if matches!(
                *component_info.clone_behavior(),
                ComponentCloneBehavior::Ignore
            ) {
                continue;
            }
            let type_id = component_info.type_id().unwrap();
            let registration = type_registry.get(type_id).ok_or_else(|| {
                WorldInstanceSpawnError::UnregisteredType {
                    std_type_name: component_info.name(),
                }
            })?;
            let reflect = registration.data::<ReflectComponent>().ok_or_else(|| {
                WorldInstanceSpawnError::UnregisteredComponent {
                    type_path: registration.type_info().type_path().to_string(),
                }
            })?;
            parts.push(Part {
                registration,
                reflect,
                id: reflect.register_component(world),
                layout: component_info.layout(),
                // The hooks of a relationship must not run, because both of its sides are copied.
                // Only the insert of a single component can leave them out.
                together: component_info.relationship_accessor().is_none(),
            });
        }
        Ok(parts)
    }
}

// mudcrab: added.
/// One component type of an archetype that is copied.
struct Part<'a> {
    registration: &'a TypeRegistration,
    reflect: &'a ReflectComponent,
    /// Its id in the destination world.
    id: ComponentId,
    /// The layout of the component's type.
    layout: Layout,
    /// Whether it can be inserted with others.
    together: bool,
}

// mudcrab: added.
/// A copy of `value` in its own type, or `None` when only a dynamic copy can be made.
fn clone_concrete(
    value: &dyn Reflect,
    registration: &TypeRegistration,
) -> Option<Box<dyn Reflect>> {
    value
        .reflect_clone()
        .ok()
        .or_else(|| {
            registration
                .data::<ReflectFromReflect>()
                .and_then(|from_reflect| from_reflect.from_reflect(value.as_partial_reflect()))
        })
        .filter(|copy| copy.as_any().type_id() == registration.type_id())
}

// mudcrab: added.
/// Inserts components in one step. Each value has the type of its part.
#[expect(
    unsafe_code,
    reason = "Bevy inserts components of types known at run time by pointer only."
)]
fn insert_together(entity: &mut EntityWorldMut, values: Vec<(&Part, Box<dyn Reflect>)>) {
    if values.is_empty() {
        return;
    }
    let ids: Vec<ComponentId> = values.iter().map(|(part, _)| part.id).collect();
    let values: Vec<(NonNull<u8>, Layout)> = values
        .into_iter()
        .map(|(part, value)| {
            assert_eq!(value.as_any().type_id(), part.registration.type_id());
            // The box is given up here: the insert moves the component out of it.
            let value = NonNull::from(Box::leak(value)).cast::<u8>();
            (value, part.layout)
        })
        .collect();
    // SAFETY: `register_component` of the destination world gave the ids. The assertion above makes
    // each pointer refer to a valid value of the id's type, which nothing else uses any more.
    unsafe {
        entity.insert_by_ids(
            &ids,
            values.iter().map(|(value, _)| OwningPtr::new(*value)),
        );
    }
    for (value, layout) in values {
        if layout.size() != 0 {
            // SAFETY: The value was in a box of its type, so the global allocator gave out this memory
            // with this layout. The component was moved out, so nothing is left to drop.
            unsafe { alloc::alloc::dealloc(value.as_ptr(), layout) };
        }
    }
}
