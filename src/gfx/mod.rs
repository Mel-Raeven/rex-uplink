//! wgpu renderer: one instanced pipeline drawing rects and glyphs from an RGBA atlas.

pub mod font;
pub mod post;

use std::{collections::HashMap, sync::Arc};

use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};
use etagere::{AtlasAllocator, size2};
use winit::window::Window;

use font::{Fonts, Raster};
use post::{Post, PostUniforms};

pub const KIND_RECT: u32 = 0;
pub const KIND_MASK: u32 = 1;
pub const KIND_COLOR: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug)]
pub struct Inst {
    pub pos: [f32; 2],
    pub size: [f32; 2],
    pub uv: [f32; 4],
    pub color: [f32; 4],
    pub kind: u32,
}

impl Inst {
    pub fn rect(x: f32, y: f32, w: f32, h: f32, color: [f32; 4]) -> Inst {
        Inst { pos: [x, y], size: [w, h], uv: [0.0; 4], color, kind: KIND_RECT }
    }
}

#[derive(Clone, Copy)]
pub struct Glyph {
    pub left: f32,
    pub top: f32,
    pub w: f32,
    pub h: f32,
    pub uv: [f32; 4],
    pub color: bool,
}

const ATLAS: u32 = 2048;

pub struct Atlas {
    alloc: AtlasAllocator,
    map: HashMap<(char, u8), Option<Glyph>>,
    /// Set when the atlas was reset this frame; the caller should redraw.
    pub overflowed: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    screen: [f32; 2],
    atlas: [f32; 2],
}

pub struct Gpu {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    uniforms: wgpu::Buffer,
    atlas_tex: wgpu::Texture,
    instances: wgpu::Buffer,
    instance_cap: usize,
    pub atlas: Atlas,
    /// When set, the next frame is also written to this PNG (see `save_snapshot`).
    pub snapshot: Option<std::path::PathBuf>,
    post: Post,
}

impl Gpu {
    pub async fn new(window: Arc<Window>) -> Result<Gpu> {
        let size = window.inner_size();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            display: Some(Box::new(window.clone())),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = instance.create_surface(window.clone())?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .context("no GPU adapter")?;
        tracing::info!("GPU: {:?}", adapter.get_info().name);
        let (device, queue) =
            adapter.request_device(&wgpu::DeviceDescriptor { label: Some("uplink"), ..Default::default() }).await?;

        let caps = surface.get_capabilities(&adapter);
        // Prefer a non-sRGB format: we blend in sRGB space on purpose (see shader.wgsl).
        // Plain 8-bit first: Vulkan may list 10-bit or float formats earlier, which would change
        // the blending and break snapshot readback.
        let format = [wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureFormat::Rgba8Unorm]
            .into_iter()
            .find(|f| caps.formats.contains(f))
            .or_else(|| caps.formats.iter().copied().find(|f| *f == f.remove_srgb_suffix()))
            .unwrap_or(caps.formats[0]);
        let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
            wgpu::CompositeAlphaMode::PreMultiplied
        } else {
            caps.alpha_modes[0]
        };
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .context("surface not supported by adapter")?;
        config.format = format;
        config.alpha_mode = alpha_mode;
        // Mailbox never blocks: with FIFO, Mesa waits for a frame callback the compositor
        // doesn't send while the window is hidden, freezing the event loop. Frames are paced
        // by the app instead (see `about_to_wait`).
        config.present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::AutoVsync
        };
        tracing::info!(
            "{:?} backend, {:?}, present mode {:?} (formats {:?})",
            adapter.get_info().backend,
            format,
            config.present_mode,
            caps.formats
        );
        config.desired_maximum_frame_latency = 1;
        surface.configure(&device, &config);
        let post = Post::new(&device, format, config.width, config.height);

        let shader = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));
        let atlas_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("glyph atlas"),
            size: wgpu::Extent3d { width: ATLAS, height: ATLAS, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &atlas_tex.create_view(&wgpu::TextureViewDescriptor::default()),
                    ),
                },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("cells"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Inst>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4, 4 => Uint32
                    ],
                })],
            },
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let instance_cap = 16 * 1024;
        let instances = Self::instance_buffer(&device, instance_cap);

        Ok(Gpu {
            surface,
            device,
            queue,
            config,
            pipeline,
            bind_group,
            uniforms,
            atlas_tex,
            instances,
            instance_cap,
            atlas: Atlas {
                alloc: AtlasAllocator::new(size2(ATLAS as i32, ATLAS as i32)),
                map: HashMap::new(),
                overflowed: false,
            },
            snapshot: None,
            post,
        })
    }

    fn instance_buffer(device: &wgpu::Device, cap: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instances"),
            size: (cap * std::mem::size_of::<Inst>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        self.config.width = w.max(1);
        self.config.height = h.max(1);
        self.surface.configure(&self.device, &self.config);
        self.post.resize(&self.device, self.config.width, self.config.height);
    }

    /// Forget every glyph, such as after a font size change.
    pub fn reset_glyphs(&mut self) {
        self.atlas.alloc.clear();
        self.atlas.map.clear();
    }

    /// Look up a glyph, rasterizing and uploading it on first use.
    pub fn glyph(&mut self, fonts: &mut Fonts, c: char, style: u8) -> Option<Glyph> {
        if let Some(g) = self.atlas.map.get(&(c, style)) {
            return *g;
        }
        let g = fonts.rasterize(c, style).and_then(|r| self.upload(&r));
        if g.is_some() || !self.atlas.overflowed {
            self.atlas.map.insert((c, style), g);
        }
        g
    }

    fn upload(&mut self, r: &Raster) -> Option<Glyph> {
        let alloc = match self.atlas.alloc.allocate(size2(r.width as i32 + 1, r.height as i32 + 1)) {
            Some(a) => a,
            None => {
                // Full: start over. Glyphs re-rasterize lazily on the next frame.
                self.reset_glyphs();
                self.atlas.overflowed = true;
                return None;
            }
        };
        let (x, y) = (alloc.rectangle.min.x as u32, alloc.rectangle.min.y as u32);
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.atlas_tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            &r.rgba,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * r.width), rows_per_image: None },
            wgpu::Extent3d { width: r.width, height: r.height, depth_or_array_layers: 1 },
        );
        let (x, y) = (x as f32, y as f32);
        Some(Glyph {
            left: r.left as f32,
            top: r.top as f32,
            w: r.width as f32,
            h: r.height as f32,
            uv: [x, y, x + r.width as f32, y + r.height as f32],
            color: r.color,
        })
    }

    pub fn render(&mut self, insts: &[Inst], clear: [f32; 4], post: &PostUniforms) {
        // A snapshot renders offscreen, so it works even while the compositor isn't giving
        // the (hidden) window any frames.
        let snapshot = self.snapshot.take();
        let frame = if snapshot.is_some() {
            None
        } else {
            match self.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => Some(f),
                wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                    self.surface.configure(&self.device, &self.config);
                    return;
                }
                other => {
                    tracing::debug!("skipping frame: {other:?}");
                    return;
                }
            }
        };
        let offscreen;
        let texture: &wgpu::Texture = match &frame {
            Some(f) => &f.texture,
            None => {
                offscreen = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("snapshot target"),
                    size: wgpu::Extent3d {
                        width: self.config.width,
                        height: self.config.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: self.config.format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });
                &offscreen
            }
        };
        if insts.len() > self.instance_cap {
            self.instance_cap = insts.len().next_power_of_two();
            self.instances = Self::instance_buffer(&self.device, self.instance_cap);
        }
        self.queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(insts));
        let u = Uniforms {
            screen: [self.config.width as f32, self.config.height as f32],
            atlas: [ATLAS as f32, ATLAS as f32],
        };
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
        self.queue.write_buffer(&self.post.uniforms, 0, bytemuck::bytes_of(post));

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("main"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.post.scene_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear[0] as f64,
                            g: clear[1] as f64,
                            b: clear[2] as f64,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_vertex_buffer(0, self.instances.slice(..));
            pass.draw(0..4, 0..insts.len() as u32);
        }
        self.post.encode(&mut enc, &view);
        let readback = snapshot.map(|path| {
            let (w, h) = (self.config.width, self.config.height);
            let bpr = (w * 4).div_ceil(256) * 256;
            let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("snapshot"),
                size: (bpr * h) as u64,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bpr), rows_per_image: None },
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            (path, buf, bpr, w, h)
        });
        self.queue.submit([enc.finish()]);
        if let Some(f) = frame {
            self.queue.present(f);
        }
        if let Some((path, buf, bpr, w, h)) = readback
            && let Err(e) = self.save_snapshot(&path, &buf, bpr, w, h)
        {
            tracing::warn!("snapshot failed: {e:#}");
        }
    }

    /// Write a read-back frame to a PNG. Used for checking the UI without screen capture.
    fn save_snapshot(&self, path: &std::path::Path, buf: &wgpu::Buffer, bpr: u32, w: u32, h: u32) -> Result<()> {
        buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        self.device.poll(wgpu::PollType::wait_indefinitely())?;
        let data = buf.slice(..).get_mapped_range()?;
        let bgra = matches!(self.config.format, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for row in data.chunks(bpr as usize).take(h as usize) {
            for px in row[..(w * 4) as usize].as_chunks::<4>().0 {
                if bgra {
                    rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
                } else {
                    rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
        }
        let file = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut enc = png::Encoder::new(file, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(&rgba)?;
        tracing::info!("snapshot written to {}", path.display());
        Ok(())
    }
}
