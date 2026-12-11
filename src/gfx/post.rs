//! Post-processing: scene texture → glow (half res) → CRT composite onto the target.

use bytemuck::{Pod, Zeroable};

pub const MAX_REGIONS: usize = 16;

/// Effect kinds understood by `post.wgsl`.
pub mod kind {
    pub const CRT_OPEN: f32 = 1.0;
    pub const SCAN_RIGHT: f32 = 2.0;
    pub const SCAN_DOWN: f32 = 3.0;
    pub const GLITCH: f32 = 4.0;
    pub const FLASH: f32 = 5.0;
    pub const ALARM: f32 = 6.0;
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug, Default)]
pub struct Region {
    pub rect: [f32; 4],
    /// kind, progress, seed, intensity
    pub p: [f32; 4],
}

/// Uniforms for the post passes. Must match `struct Post` in post.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug)]
pub struct PostUniforms {
    pub head: [f32; 4],
    pub crt: [f32; 4],
    pub accent: [f32; 4],
    pub accent2: [f32; 4],
    pub info: [f32; 4],
    pub hidden: [f32; 4],
    pub cell: [f32; 4],
    /// Cursor trail: the cursor now and where it came from, as x, y (top, measured up from
    /// the bottom), w, h in pixels; then progress 0..1, on (1/0).
    pub cursor: [f32; 4],
    pub cursor_prev: [f32; 4],
    pub trail: [f32; 4],
    pub regions: [Region; MAX_REGIONS],
}

/// Tunables for the CRT look.
#[derive(Clone, Copy, Debug)]
pub struct Crt {
    pub scanlines: f32,
    pub glow: f32,
    pub curvature: f32,
    pub aberration: f32,
    pub vignette: f32,
}

impl Crt {
    /// `strength` scales the whole look (0 off, 1 default, 2 most); curvature is separate
    /// because it softens text.
    pub fn new(strength: f32, curvature: f32) -> Crt {
        let k = strength.clamp(0.0, 2.0);
        Crt {
            scanlines: 0.10 * k,
            glow: 0.45 * k,
            curvature: curvature.clamp(0.0, 0.3),
            aberration: 0.35 * k,
            vignette: 0.28 * k,
        }
    }
}

pub struct Post {
    glow_pipeline: wgpu::RenderPipeline,
    post_pipeline: wgpu::RenderPipeline,
    bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pub uniforms: wgpu::Buffer,
    format: wgpu::TextureFormat,
    pub scene_view: wgpu::TextureView,
    glow_view: wgpu::TextureView,
    /// The glow pass can't sample the texture it renders into, so its group has the scene twice.
    glow_group: wgpu::BindGroup,
    bind_group: wgpu::BindGroup,
}

impl Post {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat, w: u32, h: u32) -> Post {
        let shader = device.create_shader_module(wgpu::include_wgsl!("post.wgsl"));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("post uniforms"),
            size: std::mem::size_of::<PostUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                tex_entry(1),
                tex_entry(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_full"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let glow_pipeline = pipeline("fs_glow");
        let post_pipeline = pipeline("fs_post");
        let (scene_view, glow_view, glow_group, bind_group) =
            Self::targets(device, &bgl, &uniforms, &sampler, format, w, h);
        Post {
            glow_pipeline,
            post_pipeline,
            bgl,
            sampler,
            uniforms,
            format,
            scene_view,
            glow_view,
            glow_group,
            bind_group,
        }
    }

    fn targets(
        device: &wgpu::Device,
        bgl: &wgpu::BindGroupLayout,
        uniforms: &wgpu::Buffer,
        sampler: &wgpu::Sampler,
        format: wgpu::TextureFormat,
        w: u32,
        h: u32,
    ) -> (wgpu::TextureView, wgpu::TextureView, wgpu::BindGroup, wgpu::BindGroup) {
        let tex = |label, w: u32, h: u32| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let scene = tex("scene", w, h);
        let glow = tex("glow", w.div_ceil(2), h.div_ceil(2));
        let group = |second: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("post"),
                layout: bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&scene) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(second) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler) },
                ],
            })
        };
        let glow_group = group(&scene);
        let bind_group = group(&glow);
        (scene, glow, glow_group, bind_group)
    }

    pub fn resize(&mut self, device: &wgpu::Device, w: u32, h: u32) {
        let (s, g, gg, b) = Self::targets(device, &self.bgl, &self.uniforms, &self.sampler, self.format, w, h);
        self.scene_view = s;
        self.glow_view = g;
        self.glow_group = gg;
        self.bind_group = b;
    }

    /// Glow pass, then the composite onto `target`.
    pub fn encode(&self, enc: &mut wgpu::CommandEncoder, target: &wgpu::TextureView) {
        for (view, pipeline, group) in
            [(&self.glow_view, &self.glow_pipeline, &self.glow_group), (target, &self.post_pipeline, &self.bind_group)]
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("post"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    /// The shaders are only compiled at startup on the GPU; validate them here instead.
    #[test]
    fn shaders_validate() {
        for (name, src) in [("post.wgsl", include_str!("post.wgsl")), ("shader.wgsl", include_str!("shader.wgsl"))] {
            let module =
                naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(src)));
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
                .validate(&module)
                .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
    }

    #[test]
    fn uniforms_match_shader_size() {
        // 10 vec4s plus 16 regions of 2 vec4s each.
        assert_eq!(std::mem::size_of::<super::PostUniforms>(), (10 + 16 * 2) * 16);
    }
}
