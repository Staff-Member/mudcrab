//! Checks the vendored `wgpu-core` change that looks at the textures of a bind group once per pass:
//! a texture still reads as zero before its first contents and after a render pass discards it.
//! The test opens a headless device (no window) and needs an adapter, so it is ignored by default.
//! Run it with `cargo test -p engine texture_init_gpu -- --ignored`.

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const ONE: wgpu::Extent3d = wgpu::Extent3d {
    width: 1,
    height: 1,
    depth_or_array_layers: 1,
};
const SHADER: &str = "
@group(0) @binding(0) var source: texture_2d<f32>;
@vertex fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4(f32(i & 1u) * 4.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fragment() -> @location(0) vec4<f32> {
    return textureLoad(source, vec2(0), 0);
}";

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
}

impl Gpu {
    fn open() -> Self {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = bevy::tasks::block_on(
            instance.request_adapter(&wgpu::RequestAdapterOptions::default()),
        )
        .expect("a GPU adapter");
        let (device, queue) =
            bevy::tasks::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a GPU device");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(FORMAT.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            device,
            queue,
            pipeline,
        }
    }

    fn texture(&self, usage: wgpu::TextureUsages) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: ONE,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage,
            view_formats: &[],
        })
    }

    fn group(&self, texture: &wgpu::Texture) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(
                    &texture.create_view(&Default::default()),
                ),
            }],
        })
    }

    /// Clears a texture in a pass of its own.
    fn clear(&self, texture: &wgpu::Texture, color: wgpu::Color, store: wgpu::StoreOp) {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.pass(&mut encoder, texture, color, store);
        self.queue.submit([encoder.finish()]);
    }

    fn pass<'a>(
        &self,
        encoder: &'a mut wgpu::CommandEncoder,
        target: &wgpu::Texture,
        color: wgpu::Color,
        store: wgpu::StoreOp,
    ) -> wgpu::RenderPass<'a> {
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.create_view(&Default::default()),
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(color),
                    store,
                },
            })],
            ..Default::default()
        })
    }

    /// What a draw reads through the group. The group is bound twice in the pass.
    fn read(&self, group: &wgpu::BindGroup) -> [u8; 4] {
        let target =
            self.texture(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = self.pass(
                &mut encoder,
                &target,
                wgpu::Color::WHITE,
                wgpu::StoreOp::Store,
            );
            pass.set_pipeline(&self.pipeline);
            for _ in 0..2 {
                pass.set_bind_group(0, group, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            ONE,
        );
        self.queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |result| result.unwrap());
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            })
            .unwrap();
        let data = buffer.slice(..).get_mapped_range();
        [data[0], data[1], data[2], data[3]]
    }
}

#[test]
#[ignore = "needs a GPU adapter; run with --ignored"]
fn texture_init_gpu_survives_checking_a_group_once() {
    let gpu = Gpu::open();
    let validation = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);

    // An ordinary texture: zero, then its contents, however often the group is used.
    let plain = gpu.texture(wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
    let group = gpu.group(&plain);
    assert_eq!(gpu.read(&group), [0; 4]);
    for color in [[1, 2, 3, 4], [5, 6, 7, 8]] {
        gpu.queue.write_texture(
            plain.as_image_copy(),
            &color,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: None,
            },
            ONE,
        );
        assert_eq!(gpu.read(&group), color);
        assert_eq!(gpu.read(&group), color);
    }

    // A render target loses its contents to every discard, also after its group was settled once.
    let target =
        gpu.texture(wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT);
    let group = gpu.group(&target);
    for _ in 0..2 {
        gpu.clear(&target, wgpu::Color::GREEN, wgpu::StoreOp::Store);
        assert_eq!(gpu.read(&group), [0, 255, 0, 255]);
        assert_eq!(gpu.read(&group), [0, 255, 0, 255]);
        gpu.clear(&target, wgpu::Color::GREEN, wgpu::StoreOp::Discard);
        assert_eq!(gpu.read(&group), [0; 4]);
    }

    let error = bevy::tasks::block_on(validation.pop());
    assert!(error.is_none(), "{error:?}");
}
