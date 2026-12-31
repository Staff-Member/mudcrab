//! An actor's skin tone (`NPC_/QNAM`) and its race's skin textures on the `skin_tint` surfaces of
//! its body, hands and feet.
//!
//! The game hands each NPC's skin tone to the body's lighting shader as its tint colour, which
//! blends it into the diffuse ([`crate::skin_material`], `SKIN_TINT`). The converted body GLB is
//! shared by every actor of a sex and its labelled materials by every instance of the GLB, so the
//! tone cannot live in the loaded material. Instead each tinted surface below an actor is switched
//! to a material derived from its own with the actor's tone set, the way
//! [`crate::emittance`] derives a reference's emissive materials.
//!
//! Derived materials are shared per (model material, tone), so actors with the same tone keep
//! batching together, and the loaded scene is never changed: streaming preparation and readiness
//! read the scene asset and the native base material (`NifNativeMaterialSource`), which keep the
//! model's own material, and a derived material reuses that material's images.
//!
//! An actor without a tone keeps the model's material with `SKIN_TINT` clear.
//!
//! # Skin textures
//!
//! Most races draw the human body model, and clothing shows human skin where it leaves some bare.
//! The race's own armature names the texture set of its skin (`ARMA/NAM0` male, `NAM1` female):
//! fur, scales, old or diseased skin. The derived material takes that set's textures. A surface
//! counts as body or hands by the file name of the skin texture its model carries, because that is
//! what a clothing model says about its bare parts; heads, scars and hair carry other textures and
//! keep them. The model's own skin stays until all textures of the set have loaded.
use crate::skin_material::SkyrimSkinFlags;
use crate::skin_material::{SkinTintSurface, SkyrimSkinDepthMaterial, SkyrimSkinMaterial};
use bevy::{
    app::SceneSpawnerSystems,
    asset::LoadState,
    gltf::DefaultGltfImageSampler,
    image::{ImageLoaderSettings, ImageSampler, ImageSamplerDescriptor},
    prelude::*,
};
use shared::texture_aliases::{SRGB_TEXTURE_SUFFIX, converted_record_texture_path};
use std::{collections::HashMap, marker::PhantomData};

/// Register after `NifMaterialPlugin`, which marks the surfaces this applies to.
pub struct ActorSkinTonePlugin;

impl Plugin for ActorSkinTonePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(SpawnScene, load_actor_skin_images);
        add_skin_tone_systems::<SkyrimSkinMaterial>(app);
        add_skin_tone_systems::<SkyrimSkinDepthMaterial>(app);
    }
}

fn add_skin_tone_systems<M: TintedSkinMaterial>(app: &mut App) {
    app.init_resource::<SkinToneMaterials<M>>()
        .add_systems(
            SpawnScene,
            apply_actor_skin_tone::<M>
                .after(SceneSpawnerSystems::WorldInstanceSpawn)
                .after(load_actor_skin_images),
        )
        .add_systems(Update, forget_freed_materials::<M>);
}

trait TintedSkinMaterial: Material {
    fn skin(&self) -> &SkyrimSkinMaterial;
    fn skin_mut(&mut self) -> &mut SkyrimSkinMaterial;
}

impl TintedSkinMaterial for SkyrimSkinMaterial {
    fn skin(&self) -> &SkyrimSkinMaterial {
        self
    }

    fn skin_mut(&mut self) -> &mut SkyrimSkinMaterial {
        self
    }
}

impl TintedSkinMaterial for SkyrimSkinDepthMaterial {
    fn skin(&self) -> &SkyrimSkinMaterial {
        &self.base
    }

    fn skin_mut(&mut self) -> &mut SkyrimSkinMaterial {
        &mut self.base
    }
}

/// An actor's body skin tone: `NPC_/QNAM` as RGB in 0..1 on the encoded scale the record stores.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct ActorSkinTone(pub Vec3);

impl ActorSkinTone {
    /// A tone from a catalog row's three channels; `None` unless all are finite.
    pub fn new(rgb: [f32; 3]) -> Option<Self> {
        let tone = Vec3::from_array(rgb);
        tone.is_finite().then_some(Self(tone))
    }
}

/// One race's skin textures for the body or the hands, as paths into the pack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkinTextureSet {
    pub diffuse: String,
    /// A model-space (`_msn`) normal map.
    pub normal: String,
    pub specular: Option<String>,
}

impl SkinTextureSet {
    /// The set of a `TXST` record's paths. `None` when the pack lacks its diffuse or its
    /// model-space normal map: half a skin would mix two races.
    pub fn from_record(
        diffuse: Option<&str>,
        normal: Option<&str>,
        specular: Option<&str>,
        exists: impl Fn(&str) -> bool,
    ) -> Option<Self> {
        let converted = |path: Option<&str>| converted_record_texture_path(path?);
        let diffuse = converted(diffuse)?;
        let diffuse = format!(
            "{}{SRGB_TEXTURE_SUFFIX}.ktx2",
            diffuse.strip_suffix(".ktx2")?
        );
        let normal = converted(normal).filter(|path| path.ends_with("_msn.ktx2"))?;
        (exists(&diffuse) && exists(&normal)).then(|| Self {
            diffuse,
            normal,
            specular: converted(specular).filter(|path| exists(path)),
        })
    }

    /// Whether this is the skin the human models carry themselves.
    pub fn is_plain_human(&self) -> bool {
        let folder = |path: &str| {
            path.strip_prefix("textures/actors/character/")
                .and_then(|path| path.split_once('/'))
                .is_some_and(|(folder, _)| matches!(folder, "male" | "female"))
        };
        // silent-ok: a split always yields a first part.
        let name = |path: &str| path.rsplit('/').next().unwrap_or_default().to_owned();
        let named = |path: &str, parts: [&str; 2]| {
            let name = name(path);
            parts.iter().any(|part| name.contains(part))
        };
        folder(&self.diffuse)
            && folder(&self.normal)
            && named(&self.diffuse, ["body_1.", "hands_1."])
            // A set may change the gloss alone.
            && self.specular.as_deref().is_none_or(|specular| {
                folder(specular) && named(specular, ["body_1_s.", "hands_1_s."])
            })
    }
}

/// The skin textures an actor's race puts over the model's own.
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub struct ActorSkinTextures {
    /// The body and the feet.
    pub body: Option<SkinTextureSet>,
    pub hands: Option<SkinTextureSet>,
}

/// The images of one [`SkinTextureSet`].
#[derive(Clone)]
struct SkinImages {
    diffuse: Handle<Image>,
    normal: Handle<Image>,
    specular: Option<Handle<Image>>,
}

impl SkinImages {
    /// Requests the images the way a model that names them would, since Bevy keeps one image per
    /// path with the settings of its first request.
    fn load(server: &AssetServer, set: &SkinTextureSet, sampler: &ImageSamplerDescriptor) -> Self {
        let load = |path: &str, srgb: bool| {
            let sampler = sampler.clone();
            server
                .load_builder()
                .with_settings(move |settings: &mut ImageLoaderSettings| {
                    settings.is_srgb = srgb;
                    settings.sampler = ImageSampler::Descriptor(sampler.clone());
                })
                .load(path.to_owned())
        };
        Self {
            diffuse: load(&set.diffuse, true),
            normal: load(&set.normal, false),
            specular: set.specular.as_deref().map(|path| load(path, false)),
        }
    }

    fn handles(&self) -> impl Iterator<Item = &Handle<Image>> {
        [&self.diffuse, &self.normal]
            .into_iter()
            .chain(&self.specular)
    }

    fn apply(&self, material: &mut SkyrimSkinMaterial) {
        material.base.base_color_texture = Some(self.diffuse.clone());
        let extension = &mut material.extension;
        extension.model_space_normal = Some(self.normal.clone());
        extension.specular.clone_from(&self.specular);
        extension.settings.flags &= !SkyrimSkinFlags::SPECULAR_MAP;
        if self.specular.is_some() {
            extension.settings.flags |= SkyrimSkinFlags::SPECULAR_MAP;
        }
    }
}

/// The images of an actor's [`ActorSkinTextures`] while they load and while the actor lives.
#[derive(Component)]
struct ActorSkinImages {
    body: Option<SkinImages>,
    hands: Option<SkinImages>,
    /// Every image has loaded.
    ready: bool,
}

/// Which of the actor's sets replaces the skin that `material` carries.
fn skin_images<'a>(
    images: &'a ActorSkinImages,
    material: &SkyrimSkinMaterial,
) -> Option<&'a SkinImages> {
    let path = material.base.base_color_texture.as_ref()?.path()?;
    let path = path.path();
    if !path.starts_with("textures/actors/character") {
        return None;
    }
    let name = path.file_name()?.to_str()?;
    if name.contains("body") {
        images.body.as_ref()
    } else if name.contains("hand") {
        images.hands.as_ref()
    } else {
        None
    }
}

/// Requests the images of a new actor's skin and marks them once all have loaded. A set with an
/// image that fails to load is reported and dropped, so the model's own skin stays.
fn load_actor_skin_images(
    mut commands: Commands,
    server: Res<AssetServer>,
    sampler: Option<Res<DefaultGltfImageSampler>>,
    added: Query<(Entity, &ActorSkinTextures), Changed<ActorSkinTextures>>,
    mut loading: Query<&mut ActorSkinImages>,
) {
    for (actor, textures) in &added {
        let sampler = crate::object_materials::swap_image_sampler(sampler.as_deref());
        let load = |set: &Option<SkinTextureSet>| {
            set.as_ref()
                .map(|set| SkinImages::load(&server, set, &sampler))
        };
        commands.entity(actor).insert(ActorSkinImages {
            body: load(&textures.body),
            hands: load(&textures.hands),
            ready: false,
        });
    }
    for mut images in &mut loading {
        if images.ready {
            continue;
        }
        let mut pending = false;
        // Only the step to `ready` counts as a change, which `apply_actor_skin_tone` waits for.
        let ActorSkinImages { body, hands, .. } = images.bypass_change_detection();
        for slot in [body, hands] {
            let failed = slot.iter().flat_map(SkinImages::handles).find_map(|image| {
                match server.load_state(image) {
                    LoadState::Loaded => None,
                    LoadState::Failed(error) => Some(error),
                    _ => {
                        pending = true;
                        None
                    }
                }
            });
            if let Some(error) = failed {
                warn_once!("an actor keeps human skin: {error}");
                *slot = None;
            }
        }
        if !pending {
            images.ready = true;
        }
    }
}

/// The material a surface drew with before its actor's tone was applied, so a later application
/// starts from the model's material instead of a derived one.
#[derive(Component, Clone)]
struct SkinToneSourceMaterial<M: Material>(Handle<M>);

/// What tells one derived material from another of the same model material: the tone's bits and the
/// diffuse and normal map of the skin texture set.
type DerivedSkin = (
    Option<[u32; 3]>,
    Option<(AssetId<Image>, AssetId<Image>, Option<AssetId<Image>>)>,
);

/// One material per model material, tone and skin texture set. The cache holds ids, not handles: a
/// derived material is freed with the last surface that draws with it, as a cell unloads, and
/// [`forget_freed_materials`] then drops its entry.
#[derive(Resource)]
struct SkinToneMaterials<M: Material = SkyrimSkinMaterial>(
    HashMap<(AssetId<M>, DerivedSkin), AssetId<M>>,
);

impl<M: Material> Default for SkinToneMaterials<M> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

type SkinTintSurfaces<'world, 'state, M> = Query<
    'world,
    'state,
    (
        Entity,
        &'static mut MeshMaterial3d<M>,
        Option<&'static SkinToneSourceMaterial<M>>,
    ),
    With<SkinTintSurface>,
>;

/// Marks an actor with a surface whose model material had not loaded when its scene was
/// instantiated, so [`apply_actor_skin_tone`] tries again once a material arrives.
#[derive(Component)]
struct AwaitingSkinToneMaterial<M: Material = SkyrimSkinMaterial>(PhantomData<M>);

/// Actors with a tone or skin textures to visit: a newly instantiated model or head, one whose skin
/// images have loaded, or one still waiting for a material.
type TonedActors<'world, 'state, M> = Query<
    'world,
    'state,
    (
        Entity,
        Option<&'static ActorSkinTone>,
        Option<Ref<'static, ActorSkinImages>>,
        Ref<'static, Children>,
        Has<AwaitingSkinToneMaterial<M>>,
    ),
    (
        Or<(With<ActorSkinTone>, With<ActorSkinImages>)>,
        Or<(
            Changed<Children>,
            Changed<ActorSkinImages>,
            With<AwaitingSkinToneMaterial<M>>,
        )>,
    ),
>;

/// Gives every `skin_tint` surface below a newly instantiated actor model its actor's tone and
/// its race's skin textures.
///
/// An actor gains a child the moment Bevy writes its converted scene below it, so
/// `Changed<Children>` on such an actor is the frame its surfaces exist. A surface whose material
/// has not loaded yet is left as it is and its actor waits for a material to arrive.
fn apply_actor_skin_tone<M: TintedSkinMaterial>(
    mut commands: Commands,
    actors: TonedActors<M>,
    descendants: Query<&Children>,
    mut surfaces: SkinTintSurfaces<M>,
    mut materials: ResMut<Assets<M>>,
    mut cache: ResMut<SkinToneMaterials<M>>,
    mut material_events: MessageReader<AssetEvent<M>>,
) {
    let material_arrived = material_events.read().any(|event| {
        matches!(
            event,
            AssetEvent::Added { .. } | AssetEvent::LoadedWithDependencies { .. }
        )
    });
    for (actor, tone, images, children, awaiting) in &actors {
        let images_ready = images.as_ref().is_some_and(DetectChanges::is_changed);
        if !children.is_changed() && !images_ready && !material_arrived {
            continue;
        }
        let mut missing = false;
        let tone = tone.map(|tone| tone.0);
        let tone_key = tone.map(|tone| tone.to_array().map(f32::to_bits));
        let images = images.as_deref().filter(|images| images.ready);
        for descendant in descendants.iter_descendants(actor) {
            let Ok((surface, mut material, source)) = surfaces.get_mut(descendant) else {
                continue;
            };
            let source = match source {
                Some(source) => source.0.clone(),
                None => {
                    commands
                        .entity(surface)
                        .insert(SkinToneSourceMaterial(material.0.clone()));
                    material.0.clone()
                }
            };
            let Some(model) = materials.get(&source) else {
                missing = true;
                continue;
            };
            let skin = images.and_then(|images| skin_images(images, model.skin()));
            if skin.is_none() && tone.is_none() {
                continue;
            }
            let skin_key = skin.map(|skin| {
                (
                    skin.diffuse.id(),
                    skin.normal.id(),
                    skin.specular.as_ref().map(Handle::id),
                )
            });
            let key = (source.id(), (tone_key, skin_key));
            let cached = cache
                .0
                .get(&key)
                .and_then(|&derived| materials.get_strong_handle(derived));
            let derived = match cached {
                Some(derived) => derived,
                None => {
                    let Some(mut derived) = materials.get(&source).cloned() else {
                        continue;
                    };
                    if let Some(skin) = skin {
                        skin.apply(derived.skin_mut());
                    }
                    if let Some(tone) = tone {
                        derived.skin_mut().extension.settings.set_skin_tint(tone);
                    }
                    let derived = materials.add(derived);
                    cache.0.insert(key, derived.id());
                    derived
                }
            };
            if material.0 != derived {
                material.0 = derived;
            }
        }
        match (missing, awaiting) {
            (true, false) => {
                commands
                    .entity(actor)
                    .insert(AwaitingSkinToneMaterial::<M>(PhantomData));
            }
            (false, true) => {
                commands
                    .entity(actor)
                    .remove::<AwaitingSkinToneMaterial<M>>();
            }
            _ => {}
        }
    }
}

/// Drops the cache entries of materials Bevy has freed.
fn forget_freed_materials<M: Material>(
    mut events: MessageReader<AssetEvent<M>>,
    mut cache: ResMut<SkinToneMaterials<M>>,
) {
    for event in events.read() {
        if let AssetEvent::Removed { id } = event {
            cache
                .0
                .retain(|(source, _), derived| source != id && derived != id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<SkyrimSkinMaterial>()
            .init_resource::<SkinToneMaterials>()
            .add_systems(
                Update,
                (
                    apply_actor_skin_tone::<SkyrimSkinMaterial>,
                    forget_freed_materials::<SkyrimSkinMaterial>,
                )
                    .chain(),
            );
        app
    }

    fn skin(app: &mut App) -> Handle<SkyrimSkinMaterial> {
        let mut material = SkyrimSkinMaterial::default();
        material.extension.settings.flags = SkyrimSkinFlags::MODEL_SPACE_NORMALS;
        app.world_mut()
            .resource_mut::<Assets<SkyrimSkinMaterial>>()
            .add(material)
    }

    fn handle(app: &App, entity: Entity) -> Handle<SkyrimSkinMaterial> {
        app.world()
            .get::<MeshMaterial3d<SkyrimSkinMaterial>>(entity)
            .unwrap()
            .0
            .clone()
    }

    fn settings(app: &App, entity: Entity) -> crate::skin_material::SkyrimSkinSettings {
        app.world()
            .resource::<Assets<SkyrimSkinMaterial>>()
            .get(&handle(app, entity))
            .unwrap()
            .extension
            .settings
            .clone()
    }

    #[test]
    fn actor_tint_preserves_the_wrapped_depth_state() {
        use crate::nif_depth::{DECAL, DEPTH_TEST, NifDepthState, depth_material};
        let mut app = app();
        app.init_asset::<SkyrimSkinDepthMaterial>()
            .init_resource::<SkinToneMaterials<SkyrimSkinDepthMaterial>>()
            .add_systems(Update, apply_actor_skin_tone::<SkyrimSkinDepthMaterial>);
        let state =
            NifDepthState::from_material(DEPTH_TEST | DECAL, 0, AlphaMode::Blend, Some([6, 0]))
                .unwrap();
        let source = app
            .world_mut()
            .resource_mut::<Assets<SkyrimSkinDepthMaterial>>()
            .add(depth_material(SkyrimSkinMaterial::default(), state));
        let body = app
            .world_mut()
            .spawn((MeshMaterial3d(source.clone()), SkinTintSurface))
            .id();
        app.world_mut()
            .spawn(ActorSkinTone(Vec3::splat(0.5)))
            .add_child(body);
        app.update();

        let handle = app
            .world()
            .get::<MeshMaterial3d<SkyrimSkinDepthMaterial>>(body)
            .unwrap();
        let materials = app.world().resource::<Assets<SkyrimSkinDepthMaterial>>();
        let derived = materials.get(&handle.0).unwrap();
        assert_ne!(handle.0, source);
        assert_eq!(derived.extension.state, state);
        assert_ne!(
            derived.base.extension.settings.flags & SkyrimSkinFlags::SKIN_TINT,
            0
        );
    }

    /// An actor with a model below it: one `skin_tint` surface and one untinted skin surface (a
    /// FaceGen head, say) sharing its material.
    fn actor(
        app: &mut App,
        tone: Option<[f32; 3]>,
        material: &Handle<SkyrimSkinMaterial>,
    ) -> (Entity, Entity, Entity) {
        let world = app.world_mut();
        let body = world
            .spawn((MeshMaterial3d(material.clone()), SkinTintSurface))
            .id();
        let head = world.spawn(MeshMaterial3d(material.clone())).id();
        let root = world.spawn_empty().add_children(&[body, head]).id();
        let mut actor = world.spawn_empty();
        if let Some(tone) = tone.and_then(ActorSkinTone::new) {
            actor.insert(tone);
        }
        let actor = actor.add_child(root).id();
        (actor, body, head)
    }

    const ALVOR: [f32; 3] = [198.0 / 255.0, 176.0 / 255.0, 168.0 / 255.0];

    #[test]
    fn the_tone_reaches_only_the_skin_tint_surface() {
        let mut app = app();
        let material = skin(&mut app);
        let (_, body, head) = actor(&mut app, Some(ALVOR), &material);
        app.update();
        let body_settings = settings(&app, body);
        assert_ne!(body_settings.flags & SkyrimSkinFlags::SKIN_TINT, 0);
        assert_eq!(
            body_settings.tint_color,
            Vec3::from_array(ALVOR).extend(1.0)
        );
        assert_eq!(
            handle(&app, head),
            material,
            "the head keeps the model's material"
        );
        let model = app
            .world()
            .resource::<Assets<SkyrimSkinMaterial>>()
            .get(&material)
            .unwrap();
        assert_eq!(
            model.extension.settings.flags & SkyrimSkinFlags::SKIN_TINT,
            0,
            "the shared material is not changed in place"
        );
    }

    #[test]
    fn a_race_puts_its_own_skin_on_the_body_and_the_hands_once_it_has_loaded() {
        let mut app = app();
        app.init_asset::<Image>();
        let server = app.world().resource::<AssetServer>().clone();
        let folder = "textures/actors/character";
        let mut surface = |name: &str| {
            let mut material = SkyrimSkinMaterial::default();
            material.base.base_color_texture = Some(server.load(format!("{folder}/{name}.ktx2")));
            app.world_mut()
                .resource_mut::<Assets<SkyrimSkinMaterial>>()
                .add(material)
        };
        let models = [
            surface("male/malebody_1"),
            surface("male/malehands_1"),
            surface("male/facedetails/faceleftsidegash06"),
        ];
        let image = |name: &str| server.load::<Image>(format!("{folder}/{name}.ktx2"));
        let fur = |name: &str| SkinImages {
            diffuse: image(name),
            normal: image(&format!("{name}_msn")),
            specular: None,
        };
        let (body, hands) = (fur("khajiitmale/bodymale"), fur("khajiitmale/handsmale"));
        let surfaces = models.clone().map(|model| {
            app.world_mut()
                .spawn((MeshMaterial3d(model), SkinTintSurface))
                .id()
        });
        let actor = app
            .world_mut()
            .spawn(ActorSkinImages {
                body: Some(body.clone()),
                hands: Some(hands.clone()),
                ready: false,
            })
            .add_children(&surfaces)
            .id();
        app.update();
        assert_eq!(surfaces.map(|surface| handle(&app, surface)), models);

        app.world_mut()
            .get_mut::<ActorSkinImages>(actor)
            .unwrap()
            .ready = true;
        app.update();
        let materials = app.world().resource::<Assets<SkyrimSkinMaterial>>();
        for (surface, skin) in surfaces.into_iter().zip([&body, &hands]) {
            let drawn = materials.get(&handle(&app, surface)).unwrap();
            assert_eq!(drawn.base.base_color_texture, Some(skin.diffuse.clone()));
            assert_eq!(
                drawn.extension.model_space_normal,
                Some(skin.normal.clone())
            );
            assert_eq!(
                drawn.extension.settings.flags & SkyrimSkinFlags::SKIN_TINT,
                0
            );
        }
        assert_eq!(handle(&app, surfaces[2]), models[2], "a scar is no skin");
    }

    #[test]
    fn actors_share_a_material_per_tone() {
        let mut app = app();
        let material = skin(&mut app);
        let (_, first, _) = actor(&mut app, Some(ALVOR), &material);
        let (_, second, _) = actor(&mut app, Some(ALVOR), &material);
        let (_, other, _) = actor(&mut app, Some([0.866_667; 3]), &material);
        app.update();
        assert_eq!(handle(&app, first), handle(&app, second));
        assert_ne!(handle(&app, first), handle(&app, other));
        assert_ne!(handle(&app, first), material);
    }

    #[test]
    fn an_actor_without_a_tone_keeps_the_model_material() {
        let mut app = app();
        let material = skin(&mut app);
        let (_, body, _) = actor(&mut app, None, &material);
        app.update();
        assert_eq!(handle(&app, body), material);
        assert!(ActorSkinTone::new([0.5, f32::NAN, 0.5]).is_none());
    }

    #[test]
    fn a_later_change_below_the_actor_starts_again_from_the_model_material() {
        let mut app = app();
        let material = skin(&mut app);
        let (actor, body, _) = actor(&mut app, Some(ALVOR), &material);
        app.update();
        let derived = handle(&app, body);
        let extra = app.world_mut().spawn_empty().id();
        app.world_mut().entity_mut(actor).add_child(extra);
        app.update();
        assert_eq!(handle(&app, body), derived, "no second derivation");
    }

    #[test]
    fn a_surface_whose_material_loads_late_gets_the_tone_when_it_arrives() {
        let mut app = app();
        let late = app
            .world()
            .resource::<Assets<SkyrimSkinMaterial>>()
            .reserve_handle();
        let (placed, body, _) = actor(&mut app, Some(ALVOR), &late);
        app.update();
        assert_eq!(handle(&app, body), late);
        assert!(
            app.world()
                .get::<AwaitingSkinToneMaterial>(placed)
                .is_some()
        );
        app.world_mut()
            .resource_mut::<Assets<SkyrimSkinMaterial>>()
            .insert(&late, SkyrimSkinMaterial::default())
            .unwrap();
        for _ in 0..3 {
            app.update();
        }
        assert_ne!(settings(&app, body).flags & SkyrimSkinFlags::SKIN_TINT, 0);
        assert!(
            app.world()
                .get::<AwaitingSkinToneMaterial>(placed)
                .is_none()
        );
    }

    #[test]
    fn a_derived_material_is_freed_with_its_last_surface() {
        let mut app = app();
        let material = skin(&mut app);
        let (placed, body, _) = actor(&mut app, Some(ALVOR), &material);
        app.update();
        let derived = handle(&app, body).id();
        app.world_mut().entity_mut(placed).despawn();
        for _ in 0..3 {
            app.update();
        }
        assert!(
            !app.world()
                .resource::<Assets<SkyrimSkinMaterial>>()
                .contains(derived)
        );
        assert!(app.world().resource::<SkinToneMaterials>().0.is_empty());
    }
}
