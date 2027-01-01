//! Draws the interface on the graphics card.

use crate::{
    ShowsInterface,
    pages::{Blend, MOST_PAGES, PAGE, Pages, Quad, Work},
};
use bevy::{
    asset::{embedded_asset, load_embedded_asset},
    core_pipeline::{
        FullscreenShader,
        schedule::{Core3d, Core3dSystems},
        upscaling::upscaling,
    },
    mesh::VertexBufferLayout,
    prelude::*,
    render::{
        ExtractSchedule, MainWorld, Render, RenderApp, RenderStartup, RenderSystems,
        diagnostic::RecordDiagnostics,
        extract_component::ExtractComponentPlugin,
        render_resource::{
            BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries,
            BlendComponent, BlendFactor, BlendOperation, BlendState, BufferInitDescriptor,
            BufferUsages, CachedRenderPipelineId, ColorTargetState, ColorWrites, Extent3d,
            FragmentState, LoadOp, Operations, Origin3d, PipelineCache, PrimitiveState,
            PrimitiveTopology, RawBufferVec, RenderPassColorAttachment, RenderPassDescriptor,
            RenderPipelineDescriptor, ShaderStages, SpecializedRenderPipeline,
            SpecializedRenderPipelines, StoreOp, TexelCopyBufferLayout, TexelCopyTextureInfo,
            Texture, TextureAspect, TextureDescriptor, TextureDimension, TextureFormat,
            TextureSampleType, TextureUsages, TextureView, TextureViewDescriptor,
            TextureViewDimension, VertexFormat, VertexState, VertexStepMode,
            binding_types::{texture_2d, texture_2d_array, uniform_buffer},
        },
        renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
        view::{ExtractedView, ViewTarget},
    },
    shader::Shader,
    ui_render::ui_pass,
};

const PICTURE: TextureFormat = TextureFormat::Rgba8Unorm;

pub struct InterfacePassPlugin;

impl Plugin for InterfacePassPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "interface.wgsl");
        app.add_plugins(ExtractComponentPlugin::<ShowsInterface>::default());
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .init_resource::<SpecializedRenderPipelines<Pipelines>>()
            .init_resource::<NextWork>()
            .init_resource::<OnCard>()
            .add_systems(RenderStartup, start)
            .add_systems(ExtractSchedule, take_work)
            .add_systems(
                Render,
                (
                    choose_pipelines.in_set(RenderSystems::Prepare),
                    send.in_set(RenderSystems::PrepareResources),
                ),
            )
            .add_systems(
                Core3d,
                draw.after(Core3dSystems::PostProcess)
                    .before(ui_pass)
                    .before(upscaling),
            );
    }
}

#[derive(Resource, Default)]
struct NextWork(Option<Work>);

fn take_work(mut main: ResMut<MainWorld>, mut next: ResMut<NextWork>) {
    let Some(mut pages) = main.get_resource_mut::<Pages>() else {
        return;
    };
    let Some(mut work) = pages.bypass_change_detection().take() else {
        return;
    };
    // The last one can still wait for its pipelines, and its pictures are not sent again.
    if let Some(old) = next.0.take() {
        work.uploads.splice(0..0, old.uploads);
    }
    next.0 = Some(work);
}

#[derive(Resource)]
struct Pipelines {
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
    lay: BindGroupLayoutDescriptor,
    over: BindGroupLayoutDescriptor,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Step {
    Lay(Blend),
    Over(TextureFormat),
}

fn start(mut commands: Commands, fullscreen: Res<FullscreenShader>, assets: Res<AssetServer>) {
    let exact = || TextureSampleType::Float { filterable: false };
    commands.insert_resource(Pipelines {
        shader: load_embedded_asset!(assets.as_ref(), "interface.wgsl"),
        fullscreen: fullscreen.clone(),
        lay: BindGroupLayoutDescriptor::new(
            "interface_lay_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::VERTEX_FRAGMENT,
                (texture_2d_array(exact()), uniform_buffer::<Vec4>(false)),
            ),
        ),
        over: BindGroupLayoutDescriptor::new(
            "interface_over_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (texture_2d(exact()), texture_2d(exact())),
            ),
        ),
    });
}

fn blend_state(blend: Blend) -> BlendState {
    let part = |src_factor, dst_factor| BlendComponent {
        src_factor,
        dst_factor,
        operation: BlendOperation::Add,
    };
    let over = part(BlendFactor::One, BlendFactor::OneMinusSrcAlpha);
    let (color, alpha) = match blend {
        Blend::Normal => (over, over),
        // It brightens what is under it, the frame too, so it must not cover anything.
        Blend::Add => (
            part(BlendFactor::One, BlendFactor::One),
            part(BlendFactor::Zero, BlendFactor::One),
        ),
        Blend::Multiply => (part(BlendFactor::Dst, BlendFactor::OneMinusSrcAlpha), over),
        Blend::Screen => (part(BlendFactor::One, BlendFactor::OneMinusSrc), over),
    };
    BlendState { color, alpha }
}

impl SpecializedRenderPipeline for Pipelines {
    type Key = Step;

    fn specialize(&self, step: Step) -> RenderPipelineDescriptor {
        let (layout, vertex, entry, format, blend, topology) = match step {
            Step::Lay(blend) => {
                let formats = [VertexFormat::Float32x4; 5];
                let quad =
                    VertexBufferLayout::from_vertex_formats(VertexStepMode::Instance, formats);
                let vertex = VertexState {
                    shader: self.shader.clone(),
                    entry_point: Some("corner".into()),
                    buffers: vec![quad],
                    ..default()
                };
                let topology = PrimitiveTopology::TriangleStrip;
                let blend = Some(blend_state(blend));
                (&self.lay, vertex, "lay", PICTURE, blend, topology)
            }
            Step::Over(format) => {
                let vertex = self.fullscreen.to_vertex_state();
                let topology = PrimitiveTopology::TriangleList;
                (&self.over, vertex, "over", format, None, topology)
            }
        };
        RenderPipelineDescriptor {
            label: Some(format!("interface_{entry}").into()),
            layout: vec![layout.clone()],
            vertex,
            primitive: PrimitiveState {
                topology,
                ..default()
            },
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                entry_point: Some(entry.into()),
                targets: vec![Some(ColorTargetState {
                    format,
                    blend,
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            ..default()
        }
    }
}

#[derive(Component)]
struct OverPipeline(CachedRenderPipelineId, TextureFormat);

fn choose_pipelines(
    mut commands: Commands,
    pipelines: Res<Pipelines>,
    cache: Res<PipelineCache>,
    mut special: ResMut<SpecializedRenderPipelines<Pipelines>>,
    views: Query<(Entity, &ExtractedView, Option<&OverPipeline>), With<ShowsInterface>>,
) {
    for (entity, view, old) in &views {
        let format = view.target_format;
        if old.is_none_or(|old| old.1 != format) {
            let id = special.specialize(&cache, &pipelines, Step::Over(format));
            commands.entity(entity).insert(OverPipeline(id, format));
        }
    }
}

/// What lies on the graphics card.
#[derive(Resource, Default)]
struct OnCard {
    pages: Option<Texture>,
    /// The laid interface, and its size.
    picture: Option<(TextureView, UVec2)>,
    /// What is to be laid in this frame.
    next: Option<Next>,
    /// Whether the picture has anything in it.
    has_any: bool,
}

struct Next {
    quads: RawBufferVec<Quad>,
    runs: Vec<(CachedRenderPipelineId, u32)>,
    bind: BindGroup,
    covers: bool,
}

fn pages(device: &RenderDevice) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some("interface_pages"),
        size: Extent3d {
            width: PAGE,
            height: PAGE,
            depth_or_array_layers: MOST_PAGES,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: PICTURE,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn picture(device: &RenderDevice, size: UVec2) -> TextureView {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("interface_picture"),
        size: Extent3d {
            width: size.x,
            height: size.y,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: PICTURE,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    texture.create_view(&TextureViewDescriptor::default())
}

/// Sends new pictures and quads, once everything that draws them is there.
fn send(
    mut next: ResMut<NextWork>,
    mut card: ResMut<OnCard>,
    pipelines: Res<Pipelines>,
    cache: Res<PipelineCache>,
    mut special: ResMut<SpecializedRenderPipelines<Pipelines>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
) {
    let Some(work) = &next.0 else { return };
    let most = device.limits().max_texture_dimension_2d;
    if work.size.max_element() > most {
        return;
    }
    let card = &mut *card;
    // Nothing is made before something is to be seen.
    if work.quads.is_empty() && card.picture.is_none() {
        card.has_any = false;
        if work.uploads.is_empty() {
            next.0 = None;
        }
        return;
    }
    let runs = work.runs.iter().map(|(blend, count)| {
        let id = special.specialize(&cache, &pipelines, Step::Lay(*blend));
        (id, *count)
    });
    let runs: Vec<_> = runs.collect();
    let is_ready = |id| cache.get_render_pipeline(id).is_some();
    if !runs.iter().all(|(id, _)| is_ready(*id)) {
        return;
    }
    let Some(work) = next.0.take() else { return };
    let sheet = card.pages.get_or_insert_with(|| pages(&device));
    for upload in &work.uploads {
        let size = Extent3d {
            width: upload.size.x,
            height: upload.size.y,
            depth_or_array_layers: 1,
        };
        let to = TexelCopyTextureInfo {
            texture: sheet,
            mip_level: 0,
            origin: Origin3d {
                x: upload.at.x,
                y: upload.at.y,
                z: upload.page,
            },
            aspect: TextureAspect::All,
        };
        let rows = TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(upload.size.x * 4),
            rows_per_image: None,
        };
        queue.write_texture(to, &upload.bytes, rows, size);
    }
    let view = sheet.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..default()
    });
    if card
        .picture
        .as_ref()
        .is_none_or(|(_, size)| *size != work.size)
    {
        card.picture = Some((picture(&device, work.size), work.size));
    }
    let size = work.size.as_vec2();
    let bytes: Vec<u8> = [size.x, size.y, 0.0, 0.0]
        .iter()
        .flat_map(|part: &f32| part.to_le_bytes())
        .collect();
    let screen = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("interface_screen"),
        contents: &bytes,
        usage: BufferUsages::UNIFORM,
    });
    let mut quads = RawBufferVec::new(BufferUsages::VERTEX);
    quads.extend(work.quads);
    quads.write_buffer(&device, &queue);
    let bind = device.create_bind_group(
        "interface_lay",
        &cache.get_bind_group_layout(&pipelines.lay),
        &BindGroupEntries::sequential((&view, screen.as_entire_binding())),
    );
    let covers = work.covers;
    card.has_any = covers || !runs.is_empty();
    card.next = Some(Next {
        quads,
        runs,
        bind,
        covers,
    });
}

fn attachment(view: &TextureView, under: LinearRgba) -> RenderPassColorAttachment<'_> {
    RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: Operations {
            load: LoadOp::Clear(under.into()),
            store: StoreOp::Store,
        },
    }
}

fn describe<'a>(
    label: &'static str,
    attachments: &'a [Option<RenderPassColorAttachment<'a>>],
) -> RenderPassDescriptor<'a> {
    RenderPassDescriptor {
        label: Some(label),
        color_attachments: attachments,
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    }
}

fn draw(
    view: ViewQuery<(&ViewTarget, &OverPipeline), With<ShowsInterface>>,
    mut card: ResMut<OnCard>,
    pipelines: Res<Pipelines>,
    cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, over) = view.into_inner();
    let card = &mut *card;
    let Some((picture, _)) = &card.picture else {
        return;
    };
    if let Some(next) = card.next.take() {
        let under = match next.covers {
            true => LinearRgba::BLACK,
            false => LinearRgba::NONE,
        };
        let attachments = [Some(attachment(picture, under))];
        let descriptor = describe("interface_lay", &attachments);
        let mut pass = ctx.command_encoder().begin_render_pass(&descriptor);
        if let Some(quads) = next.quads.buffer() {
            pass.set_bind_group(0, &next.bind, &[]);
            pass.set_vertex_buffer(0, *quads.slice(..));
            let mut first = 0;
            for (id, count) in &next.runs {
                if let Some(pipeline) = cache.get_render_pipeline(*id) {
                    pass.set_pipeline(pipeline);
                    pass.draw(0..4, first..first + count);
                }
                first += count;
            }
        }
    }
    if !card.has_any {
        return;
    }
    let Some(pipeline) = cache.get_render_pipeline(over.0) else {
        return;
    };
    let frame = target.post_process_write();
    let bind = ctx.render_device().create_bind_group(
        "interface_over",
        &cache.get_bind_group_layout(&pipelines.over),
        &BindGroupEntries::sequential((frame.source, picture)),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let attachments = [Some(attachment(frame.destination, LinearRgba::NONE))];
    let descriptor = describe("interface_over", &attachments);
    let mut pass = ctx.command_encoder().begin_render_pass(&descriptor);
    let span = diagnostics.pass_span(&mut pass, "interface");
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &bind, &[]);
    pass.draw(0..3, 0..1);
    span.end(&mut pass);
}
