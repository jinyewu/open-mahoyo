//! wgpu Metal 2D layer compositor and WGSL shaders.
//! Owned by Claude.
//!
//! - [`Compositor`]: device-level pipelines, lazy `AssetId` texture cache, UI overlay; draws a
//!   [`SceneSnapshot`] into any texture view (window surface or offscreen).
//! - [`Renderer`]: owns the Metal surface for a window (resize / HiDPI / letterbox).
//! - [`geometry`]: pure viewport math (unit tested without a GPU).

pub mod geometry;

pub use geometry::{Viewport, draw_order, quad_corners};

use bytemuck::{Pod, Zeroable};
use mahoyo_core::{AssetId, AssetSource, BlendMode, ColorRgba, RgbaImage, SceneSnapshot};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use thiserror::Error;
use tracing::{debug, info, warn};

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("no supported GPU adapter available")]
    NoAdapter,
    #[error("failed to create surface: {0}")]
    Surface(#[from] wgpu::CreateSurfaceError),
    #[error("failed to request device: {0}")]
    Device(#[from] wgpu::RequestDeviceError),
    #[error("surface out of memory")]
    OutOfMemory,
}

/// Creates the native primary-backend wgpu instance (Metal on macOS, Vulkan on Linux, DX12/Vulkan on Windows).
pub fn native_instance() -> wgpu::Instance {
    wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends: wgpu::Backends::PRIMARY,
        ..Default::default()
    })
}

/// Minimal executor for wgpu futures (they resolve immediately on native backends).
pub fn block_on<F: Future>(fut: F) -> F::Output {
    let mut fut = std::pin::pin!(fut);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}

async fn request_device(
    adapter: &wgpu::Adapter,
) -> Result<(wgpu::Device, wgpu::Queue), RenderError> {
    Ok(adapter
        .request_device(
            &wgpu::DeviceDescriptor {
                label: Some("open-mahoyo-device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        )
        .await?)
}

/// Headless Metal device (for tests and offscreen tooling).
pub async fn headless_device() -> Result<(wgpu::Device, wgpu::Queue), RenderError> {
    let instance = native_instance();
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
        })
        .await
        .ok_or(RenderError::NoAdapter)?;
    request_device(&adapter).await
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct Vertex {
    pos: [f32; 2],
    uv: [f32; 2],
    color: [f32; 4],
}

const VERTEX_ATTRS: [wgpu::VertexAttribute; 3] =
    wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4];

/// Fixed-function blend state for premultiplied shader output.
pub fn blend_state(mode: BlendMode) -> wgpu::BlendState {
    use wgpu::{BlendComponent as C, BlendFactor as F, BlendOperation as Op};
    let over_alpha = C {
        src_factor: F::One,
        dst_factor: F::OneMinusSrcAlpha,
        operation: Op::Add,
    };
    let color = match mode {
        // Cs + Cd(1 - As)
        BlendMode::Normal => over_alpha,
        // Cs + Cd
        BlendMode::Add => C {
            src_factor: F::One,
            dst_factor: F::One,
            operation: Op::Add,
        },
        // Cs·Cd + Cd(1 - As)  ==  lerp(Cd, cs·Cd, as)
        BlendMode::Multiply => C {
            src_factor: F::Dst,
            dst_factor: F::OneMinusSrcAlpha,
            operation: Op::Add,
        },
        // Cs + Cd(1 - Cs)
        BlendMode::Screen => C {
            src_factor: F::One,
            dst_factor: F::OneMinusSrc,
            operation: Op::Add,
        },
    };
    wgpu::BlendState {
        color,
        alpha: over_alpha,
    }
}

const BLEND_MODES: [BlendMode; 4] = [
    BlendMode::Normal,
    BlendMode::Add,
    BlendMode::Multiply,
    BlendMode::Screen,
];

fn blend_index(mode: BlendMode) -> usize {
    match mode {
        BlendMode::Normal => 0,
        BlendMode::Add => 1,
        BlendMode::Multiply => 2,
        BlendMode::Screen => 3,
    }
}

/// Linear-space vertex color from an sRGB-authored tint, alpha scaled by `opacity`.
fn vertex_color(c: ColorRgba, opacity: f32) -> [f32; 4] {
    use geometry::srgb_to_linear as lin;
    [
        lin(c.r),
        lin(c.g),
        lin(c.b),
        (c.a * opacity).clamp(0.0, 1.0),
    ]
}

struct GpuTexture {
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    width: u32,
    height: u32,
    last_used: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum TexKey {
    White,
    Overlay,
    Video,
    Asset(AssetId),
}

struct DrawCmd {
    key: TexKey,
    blend: usize,
    first_vertex: u32,
}

/// Evict cached textures unused for this many frames once the cache grows past the soft cap.
const EVICT_AFTER_FRAMES: u64 = 600;
const CACHE_SOFT_CAP: usize = 192;

/// Device-level 2D compositor. Independent of any window.
pub struct Compositor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    target_format: wgpu::TextureFormat,
    pipelines: Vec<wgpu::RenderPipeline>,
    bind_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    white: GpuTexture,
    overlay: Option<GpuTexture>,
    overlay_visible: bool,
    video: Option<GpuTexture>,
    video_visible: bool,
    cache: HashMap<AssetId, GpuTexture>,
    failed: HashSet<AssetId>,
    vertex_buf: wgpu::Buffer,
    vertex_cap: u64,
    frame: u64,
}

impl Compositor {
    pub fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        target_format: wgpu::TextureFormat,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("open-mahoyo-layer-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let tex_entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mahoyo-texture-layout"),
            entries: &[
                tex_entry(
                    0,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                tex_entry(
                    1,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("open-mahoyo-pipeline-layout"),
            bind_group_layouts: &[&bind_layout],
            push_constant_ranges: &[],
        });
        let pipelines = BLEND_MODES
            .iter()
            .map(|&mode| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(&format!("open-mahoyo-pipeline-{mode:?}")),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_main"),
                        compilation_options: Default::default(),
                        buffers: &[wgpu::VertexBufferLayout {
                            array_stride: std::mem::size_of::<Vertex>() as u64,
                            step_mode: wgpu::VertexStepMode::Vertex,
                            attributes: &VERTEX_ATTRS,
                        }],
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs_main"),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: target_format,
                            blend: Some(blend_state(mode)),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview: None,
                    cache: None,
                })
            })
            .collect();
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("open-mahoyo-linear-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let vertex_cap = 64 * 6 * std::mem::size_of::<Vertex>() as u64;
        let vertex_buf = Self::make_vertex_buffer(&device, vertex_cap);
        let mut this = Self {
            white: Self::upload_raw(
                &device,
                &queue,
                &bind_layout,
                &sampler,
                1,
                1,
                &[255; 4],
                "white",
            ),
            device,
            queue,
            target_format,
            pipelines,
            bind_layout,
            sampler,
            overlay: None,
            overlay_visible: false,
            video: None,
            video_visible: false,
            cache: HashMap::new(),
            failed: HashSet::new(),
            vertex_buf,
            vertex_cap,
            frame: 0,
        };
        this.white.last_used = u64::MAX;
        this
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn target_format(&self) -> wgpu::TextureFormat {
        self.target_format
    }

    pub fn cached_textures(&self) -> usize {
        self.cache.len()
    }

    fn make_vertex_buffer(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("open-mahoyo-vertices"),
            size,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn upload_raw(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        width: u32,
        height: u32,
        rgba: &[u8],
        label: &str,
    ) -> GpuTexture {
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        write_rgba(queue, &texture, width, height, rgba);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });
        GpuTexture {
            _texture: texture,
            bind_group,
            width,
            height,
            last_used: 0,
        }
    }

    fn upload(&self, width: u32, height: u32, rgba: &[u8], label: &str) -> GpuTexture {
        Self::upload_raw(
            &self.device,
            &self.queue,
            &self.bind_layout,
            &self.sampler,
            width,
            height,
            rgba,
            label,
        )
    }

    /// Ensures `id` is resident; returns its pixel size, or `None` if it failed to load.
    pub fn ensure_texture(&mut self, id: &AssetId, assets: &dyn AssetSource) -> Option<(u32, u32)> {
        if let Some(t) = self.cache.get_mut(id) {
            t.last_used = self.frame;
            return Some((t.width, t.height));
        }
        if self.failed.contains(id) {
            return None;
        }
        let max = self.device.limits().max_texture_dimension_2d;
        match assets.load_image(id) {
            Ok(img) if img.width == 0 || img.height == 0 || img.width > max || img.height > max => {
                warn!(asset = %id, w = img.width, h = img.height, "image size unsupported by GPU; skipping");
                self.failed.insert(id.clone());
                None
            }
            Ok(img) => {
                let mut tex = self.upload(img.width, img.height, &img.pixels, id.as_str());
                tex.last_used = self.frame;
                debug!(asset = %id, w = img.width, h = img.height, "uploaded texture");
                let size = (tex.width, tex.height);
                self.cache.insert(id.clone(), tex);
                Some(size)
            }
            Err(err) => {
                warn!(asset = %id, %err, "failed to load layer texture; layer will be skipped");
                self.failed.insert(id.clone());
                None
            }
        }
    }

    /// Drops a cached texture (e.g. after the asset changed) and clears its failure mark.
    pub fn invalidate(&mut self, id: &AssetId) {
        self.cache.remove(id);
        self.failed.remove(id);
    }

    pub fn clear_cache(&mut self) {
        self.cache.clear();
        self.failed.clear();
    }

    /// Replaces the top-level UI/dialogue overlay (straight-alpha RGBA, stretched over the
    /// whole 1920x1080 canvas). Reuses the GPU texture when the size is unchanged.
    pub fn set_overlay(&mut self, width: u32, height: u32, rgba: &[u8]) {
        if width == 0 || height == 0 || rgba.len() != (width * height * 4) as usize {
            warn!(
                width,
                height,
                len = rgba.len(),
                "invalid overlay buffer ignored"
            );
            return;
        }
        match &self.overlay {
            Some(t) if t.width == width && t.height == height => {
                write_rgba(&self.queue, &t._texture, width, height, rgba);
            }
            _ => self.overlay = Some(self.upload(width, height, rgba, "open-mahoyo-ui-overlay")),
        }
        self.overlay_visible = true;
    }

    pub fn set_overlay_visible(&mut self, visible: bool) {
        self.overlay_visible = visible && self.overlay.is_some();
    }

    /// Shows a decoded movie frame (any size; aspect-fitted into the 16:9 canvas) on top of
    /// the scene layers. The GPU texture is reused while the frame size stays the same.
    pub fn update_video_frame(&mut self, frame: &RgbaImage) {
        let (w, h) = (frame.width, frame.height);
        let max = self.device.limits().max_texture_dimension_2d;
        if w == 0 || h == 0 || w > max || h > max {
            warn!(w, h, "invalid video frame ignored");
            return;
        }
        match &self.video {
            Some(t) if t.width == w && t.height == h => {
                write_rgba(&self.queue, &t._texture, w, h, &frame.pixels);
            }
            _ => self.video = Some(self.upload(w, h, &frame.pixels, "open-mahoyo-video-frame")),
        }
        self.video_visible = true;
    }

    /// Hides the movie and restores the scene layers (the texture is kept for reuse).
    pub fn clear_video_frame(&mut self) {
        self.video_visible = false;
    }

    pub fn has_video_frame(&self) -> bool {
        self.video_visible && self.video.is_some()
    }

    fn texture(&self, key: &TexKey) -> Option<&GpuTexture> {
        match key {
            TexKey::White => Some(&self.white),
            TexKey::Overlay => self.overlay.as_ref(),
            TexKey::Video => self.video.as_ref(),
            TexKey::Asset(id) => self.cache.get(id),
        }
    }

    /// Records the full scene into `view` (a `target_w x target_h` texture of
    /// `target_format`): black bars, letterboxed clear color, sorted layers, fade, UI overlay.
    pub fn encode(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        target_w: u32,
        target_h: u32,
        scene: &SceneSnapshot,
        assets: &dyn AssetSource,
    ) {
        self.frame += 1;
        let mut verts: Vec<Vertex> = Vec::with_capacity((scene.layers.len() + 3) * 6);
        let mut cmds: Vec<DrawCmd> = Vec::with_capacity(scene.layers.len() + 3);
        let full = [
            [0.0, 0.0],
            [geometry::LOGICAL_W, 0.0],
            [geometry::LOGICAL_W, geometry::LOGICAL_H],
            [0.0, geometry::LOGICAL_H],
        ];

        let full_uv = geometry::corner_uvs(geometry::FULL_UV, 1.0, 1.0);
        let mut push = |verts: &mut Vec<Vertex>,
                        key: TexKey,
                        blend: BlendMode,
                        corners: [[f32; 2]; 4],
                        uv: [[f32; 2]; 4],
                        color: [f32; 4]| {
            if color[3] <= 0.0 {
                return;
            }
            cmds.push(DrawCmd {
                key,
                blend: blend_index(blend),
                first_vertex: verts.len() as u32,
            });
            for i in [0, 1, 2, 0, 2, 3] {
                verts.push(Vertex {
                    pos: corners[i],
                    uv: uv[i],
                    color,
                });
            }
        };

        // Canvas background (clear_color) inside the letterbox.
        push(
            &mut verts,
            TexKey::White,
            BlendMode::Normal,
            full,
            full_uv,
            vertex_color(scene.clear_color, 1.0),
        );

        for layer in draw_order(&scene.layers) {
            let Some((w, h)) = self.ensure_texture(&layer.texture, assets) else {
                continue;
            };
            let uv = geometry::resolve_uv(layer.uv_rect);
            let (cw, ch) = geometry::cropped_size(w as f32, h as f32, uv);
            push(
                &mut verts,
                TexKey::Asset(layer.texture.clone()),
                layer.blend,
                quad_corners(&layer.transform, cw, ch),
                geometry::corner_uvs(uv, w as f32, h as f32),
                vertex_color(layer.tint, layer.opacity),
            );
        }

        push(
            &mut verts,
            TexKey::White,
            BlendMode::Normal,
            full,
            full_uv,
            vertex_color(scene.fade_overlay, 1.0),
        );
        if let Some(video) = self.video.as_ref().filter(|_| self.video_visible) {
            // Movies own the whole canvas: black backdrop, then the aspect-fitted frame.
            push(
                &mut verts,
                TexKey::White,
                BlendMode::Normal,
                full,
                full_uv,
                [0.0, 0.0, 0.0, 1.0],
            );
            push(
                &mut verts,
                TexKey::Video,
                BlendMode::Normal,
                geometry::fit_canvas(video.width as f32, video.height as f32),
                full_uv,
                [1.0; 4],
            );
        }
        if self.overlay_visible && self.overlay.is_some() {
            push(
                &mut verts,
                TexKey::Overlay,
                BlendMode::Normal,
                full,
                full_uv,
                [1.0; 4],
            );
        }

        let bytes: &[u8] = bytemuck::cast_slice(&verts);
        if bytes.len() as u64 > self.vertex_cap {
            self.vertex_cap = (bytes.len() as u64).next_power_of_two();
            self.vertex_buf = Self::make_vertex_buffer(&self.device, self.vertex_cap);
        }
        if !bytes.is_empty() {
            self.queue.write_buffer(&self.vertex_buf, 0, bytes);
        }

        let vp = Viewport::letterbox(target_w, target_h);
        let (sx, sy, sw, sh) = vp.scissor(target_w, target_h);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("open-mahoyo-composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_viewport(vp.x, vp.y, vp.width, vp.height, 0.0, 1.0);
            pass.set_scissor_rect(sx, sy, sw, sh);
            pass.set_vertex_buffer(0, self.vertex_buf.slice(..));
            let mut current_blend = usize::MAX;
            for cmd in &cmds {
                let Some(tex) = self.texture(&cmd.key) else {
                    continue;
                };
                if cmd.blend != current_blend {
                    pass.set_pipeline(&self.pipelines[cmd.blend]);
                    current_blend = cmd.blend;
                }
                pass.set_bind_group(0, &tex.bind_group, &[]);
                pass.draw(cmd.first_vertex..cmd.first_vertex + 6, 0..1);
            }
        }
        self.evict_stale();
    }

    fn evict_stale(&mut self) {
        if self.cache.len() <= CACHE_SOFT_CAP {
            return;
        }
        let frame = self.frame;
        let before = self.cache.len();
        self.cache
            .retain(|_, t| frame.saturating_sub(t.last_used) < EVICT_AFTER_FRAMES);
        debug!(
            evicted = before - self.cache.len(),
            "texture cache eviction"
        );
    }
}

fn write_rgba(queue: &wgpu::Queue, texture: &wgpu::Texture, width: u32, height: u32, rgba: &[u8]) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}

/// Window-bound renderer: Metal surface + [`Compositor`].
pub struct Renderer {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    overlay_format: wgpu::TextureFormat,
    compositor: Compositor,
    adapter_info: wgpu::AdapterInfo,
}

/// Outcome of [`Renderer::render`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStatus {
    Presented,
    /// Surface was lost/outdated/timed out; the frame was skipped (and the surface reconfigured).
    Skipped,
}

impl Renderer {
    /// Creates a Metal surface for `target` (e.g. `Arc<winit::window::Window>`) at the given
    /// physical size.
    pub async fn new(
        target: impl Into<wgpu::SurfaceTarget<'static>>,
        width: u32,
        height: u32,
    ) -> Result<Self, RenderError> {
        let instance = native_instance();
        let surface = instance.create_surface(target)?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface: Some(&surface),
            })
            .await
            .ok_or(RenderError::NoAdapter)?;
        let adapter_info = adapter.get_info();
        info!(name = %adapter_info.name, backend = ?adapter_info.backend, "selected GPU adapter");
        let (device, queue) = request_device(&adapter).await?;

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .or_else(|| caps.formats.first().copied())
            .unwrap_or(wgpu::TextureFormat::Bgra8UnormSrgb);
        let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
            wgpu::CompositeAlphaMode::Opaque
        } else {
            caps.alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto)
        };
        let supports_view_formats = adapter
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS);
        let overlay_format = if supports_view_formats && format.is_srgb() {
            format.remove_srgb_suffix()
        } else {
            format
        };
        let view_formats = if overlay_format != format {
            vec![overlay_format]
        } else {
            vec![]
        };
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width.max(1),
            height: height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats,
        };
        surface.configure(&device, &config);
        Ok(Self {
            surface,
            config,
            overlay_format,
            compositor: Compositor::new(device, queue, format),
            adapter_info,
        })
    }

    pub fn adapter_info(&self) -> &wgpu::AdapterInfo {
        &self.adapter_info
    }

    pub fn compositor(&mut self) -> &mut Compositor {
        &mut self.compositor
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    /// Current letterbox viewport in physical pixels (for input mapping).
    pub fn viewport(&self) -> Viewport {
        Viewport::letterbox(self.config.width, self.config.height)
    }

    /// Call on window resize / scale-factor change with the new physical size.
    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if (width, height) == (self.config.width, self.config.height) {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface
            .configure(self.compositor.device(), &self.config);
    }

    pub fn set_overlay(&mut self, width: u32, height: u32, rgba: &[u8]) {
        self.compositor.set_overlay(width, height, rgba);
    }

    pub fn set_overlay_visible(&mut self, visible: bool) {
        self.compositor.set_overlay_visible(visible);
    }

    pub fn update_video_frame(&mut self, frame: &RgbaImage) {
        self.compositor.update_video_frame(frame);
    }

    pub fn clear_video_frame(&mut self) {
        self.compositor.clear_video_frame();
    }

    pub fn has_video_frame(&self) -> bool {
        self.compositor.has_video_frame()
    }

    pub fn device(&self) -> &wgpu::Device {
        self.compositor.device()
    }

    pub fn queue(&self) -> &wgpu::Queue {
        self.compositor.queue()
    }

    pub fn surface_format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    /// Non-sRGB texture view format for gamma-space UI overlays (such as `egui`).
    pub fn overlay_format(&self) -> wgpu::TextureFormat {
        self.overlay_format
    }

    pub fn render(
        &mut self,
        scene: &SceneSnapshot,
        assets: &dyn AssetSource,
    ) -> Result<FrameStatus, RenderError> {
        self.render_with_overlay(scene, assets, |_, _, _, _, _, _, _| {})
    }

    /// Composites `scene` and then invokes `draw_overlay` on the same command encoder before present.
    pub fn render_with_overlay<F>(
        &mut self,
        scene: &SceneSnapshot,
        assets: &dyn AssetSource,
        draw_overlay: F,
    ) -> Result<FrameStatus, RenderError>
    where
        F: FnOnce(
            &wgpu::Device,
            &wgpu::Queue,
            &mut wgpu::CommandEncoder,
            &wgpu::TextureView,
            wgpu::TextureFormat,
            u32,
            u32,
        ),
    {
        let frame = match self.surface.get_current_texture() {
            Ok(f) => f,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface
                    .configure(self.compositor.device(), &self.config);
                return Ok(FrameStatus::Skipped);
            }
            Err(wgpu::SurfaceError::OutOfMemory) => return Err(RenderError::OutOfMemory),
            Err(err) => {
                warn!(%err, "surface acquire failed; skipping frame");
                return Ok(FrameStatus::Skipped);
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder =
            self.compositor
                .device()
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("open-mahoyo-frame"),
                });
        let (w, h) = (self.config.width, self.config.height);
        self.compositor
            .encode(&mut encoder, &view, w, h, scene, assets);
        let overlay_view = if self.overlay_format != self.config.format {
            Some(frame.texture.create_view(&wgpu::TextureViewDescriptor {
                format: Some(self.overlay_format),
                ..Default::default()
            }))
        } else {
            None
        };
        draw_overlay(
            self.compositor.device(),
            self.compositor.queue(),
            &mut encoder,
            overlay_view.as_ref().unwrap_or(&view),
            self.overlay_format,
            w,
            h,
        );
        self.compositor.queue().submit([encoder.finish()]);
        frame.present();
        Ok(FrameStatus::Presented)
    }

    /// Clears the surface to `clear` and invokes `draw_overlay` (used for the Launcher screen).
    pub fn render_clear_with_overlay<F>(
        &mut self,
        clear: ColorRgba,
        draw_overlay: F,
    ) -> Result<FrameStatus, RenderError>
    where
        F: FnOnce(
            &wgpu::Device,
            &wgpu::Queue,
            &mut wgpu::CommandEncoder,
            &wgpu::TextureView,
            wgpu::TextureFormat,
            u32,
            u32,
        ),
    {
        let frame = match self.surface.get_current_texture() {
            Ok(f) => f,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface
                    .configure(self.compositor.device(), &self.config);
                return Ok(FrameStatus::Skipped);
            }
            Err(wgpu::SurfaceError::OutOfMemory) => return Err(RenderError::OutOfMemory),
            Err(err) => {
                warn!(%err, "surface acquire failed; skipping frame");
                return Ok(FrameStatus::Skipped);
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder =
            self.compositor
                .device()
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("open-mahoyo-launcher-frame"),
                });
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("open-mahoyo-clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear.r as f64,
                            g: clear.g as f64,
                            b: clear.b as f64,
                            a: clear.a as f64,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
        }
        let (w, h) = (self.config.width, self.config.height);
        let overlay_view = if self.overlay_format != self.config.format {
            Some(frame.texture.create_view(&wgpu::TextureViewDescriptor {
                format: Some(self.overlay_format),
                ..Default::default()
            }))
        } else {
            None
        };
        draw_overlay(
            self.compositor.device(),
            self.compositor.queue(),
            &mut encoder,
            overlay_view.as_ref().unwrap_or(&view),
            self.overlay_format,
            w,
            h,
        );
        self.compositor.queue().submit([encoder.finish()]);
        frame.present();
        Ok(FrameStatus::Presented)
    }
}

#[cfg(test)]
mod gpu_tests {
    //! Offscreen Metal tests: render into a texture and read pixels back. Skipped (pass)
    //! when no Metal adapter is available (e.g. headless CI).
    use super::*;
    use mahoyo_core::{AssetError, Layer, LayerId, RgbaImage, Transform2D};
    use std::sync::Arc;

    struct SolidSource;

    impl AssetSource for SolidSource {
        fn read_bytes(&self, id: &AssetId) -> Result<Arc<[u8]>, AssetError> {
            Err(AssetError::NotFound(id.0.clone()))
        }
        fn load_image(&self, id: &AssetId) -> Result<RgbaImage, AssetError> {
            let px: [u8; 4] = match id.as_str() {
                "red" => [255, 0, 0, 255],
                "grey" => [128, 128, 128, 255],
                "stack" => return Ok(stack_image()),
                _ => return Err(AssetError::NotFound(id.0.clone())),
            };
            RgbaImage::new(4, 4, px.repeat(16))
        }
        fn exists(&self, id: &AssetId) -> bool {
            matches!(id.as_str(), "red" | "grey" | "stack")
        }
    }

    /// 4x8 "language stack": 2-row stripes red / green / blue / (white | black halves).
    fn stack_image() -> RgbaImage {
        let mut px = Vec::new();
        for y in 0..8 {
            for x in 0..4 {
                px.extend_from_slice(match (y / 2, x / 2) {
                    (0, _) => &[255, 0, 0, 255],
                    (1, _) => &[0, 255, 0, 255],
                    (2, _) => &[0, 0, 255, 255],
                    (_, 0) => &[255, 255, 255, 255],
                    _ => &[0, 0, 0, 255],
                });
            }
        }
        RgbaImage::new(4, 8, px).unwrap()
    }

    /// Layer whose cropped region is stretched to exactly cover the 1920x1080 canvas.
    fn crop_layer(uv: Option<[f32; 4]>, crop_w: f32, crop_h: f32) -> Layer {
        Layer {
            texture: AssetId::new("stack"),
            transform: Transform2D {
                scale_x: 1920.0 / crop_w,
                scale_y: 1080.0 / crop_h,
                ..Default::default()
            },
            uv_rect: uv,
            ..layer(1, "stack", 0, 0.0, BlendMode::Normal)
        }
    }

    fn assert_uniform(out: &[u8], expected: [u8; 4], what: &str) {
        for (x, y) in [
            (0, 0),
            (W - 1, 0),
            (0, H - 1),
            (W - 1, H - 1),
            (W / 2, H / 2),
            (W / 2, 0),
            (0, H / 2),
        ] {
            let p = px(out, W, x, y);
            assert!(
                close(p, expected),
                "{what}: pixel ({x},{y}) = {p:?}, expected {expected:?}"
            );
        }
    }

    #[test]
    fn uv_rect_crops_exactly_without_bleeding() {
        let Some(mut comp) = compositor() else { return };
        let scene = |l: Layer| SceneSnapshot {
            clear_color: ColorRgba::WHITE,
            layers: vec![l],
            ..Default::default()
        };
        // Third stripe (blue) of the stack: neighbouring red/green/white rows must not bleed.
        let out = render(
            &mut comp,
            &scene(crop_layer(Some([0.0, 0.5, 1.0, 0.75]), 4.0, 2.0)),
            W,
            H,
        );
        assert_uniform(&out, [0, 0, 255, 255], "blue stripe crop");
        // Bottom-right quadrant: only the black half of the last stripe.
        let out = render(
            &mut comp,
            &scene(crop_layer(Some([0.5, 0.75, 1.0, 1.0]), 2.0, 2.0)),
            W,
            H,
        );
        assert_uniform(&out, [0, 0, 0, 255], "black corner crop");
        // No crop: full texture, top stripe red and bottom-left white.
        let out = render(&mut comp, &scene(crop_layer(None, 4.0, 8.0)), W, H);
        assert!(close(px(&out, W, W / 2, 2), [255, 0, 0, 255]));
        assert!(close(px(&out, W, 2, H - 2), [255, 255, 255, 255]));
        assert!(close(px(&out, W, W - 2, H - 2), [0, 0, 0, 255]));
    }

    #[test]
    fn uv_rect_sets_layer_size_to_cropped_region() {
        let Some(mut comp) = compositor() else { return };
        // Unscaled crop of 2x2 texels → a 2x2 logical quad (0.2 px at this target size),
        // scaled 10x → 20x20 logical px == 2x2 target px at the top-left.
        let mut l = crop_layer(Some([0.0, 0.0, 0.5, 0.25]), 1.0, 1.0);
        l.transform.scale_x = 10.0;
        l.transform.scale_y = 10.0;
        let scene = SceneSnapshot {
            clear_color: ColorRgba::WHITE,
            layers: vec![l],
            ..Default::default()
        };
        let out = render(&mut comp, &scene, W, H);
        assert!(close(px(&out, W, 0, 0), [255, 0, 0, 255]));
        assert!(close(px(&out, W, 1, 1), [255, 0, 0, 255]));
        assert!(
            close(px(&out, W, 3, 3), [255, 255, 255, 255]),
            "quad ends at 2px"
        );
    }

    #[test]
    fn video_frame_covers_scene_and_clears() {
        let Some(mut comp) = compositor() else { return };
        let scene = SceneSnapshot {
            clear_color: ColorRgba::WHITE,
            layers: vec![layer(1, "red", 0, 0.0, BlendMode::Normal)],
            ..Default::default()
        };
        // 16:9 frame (like 1280x720 / 1920x1080) fills the canvas.
        let green = RgbaImage::new(16, 9, [0, 255, 0, 255].repeat(16 * 9)).unwrap();
        comp.update_video_frame(&green);
        assert!(comp.has_video_frame());
        let out = render(&mut comp, &scene, W, H);
        assert_uniform(&out, [0, 255, 0, 255], "16:9 video");
        // 4:3 frame is pillarboxed with black inside the canvas (scene hidden).
        let magenta = RgbaImage::new(4, 3, [255, 0, 255, 255].repeat(12)).unwrap();
        comp.update_video_frame(&magenta);
        let out = render(&mut comp, &scene, W, H);
        assert!(
            close(px(&out, W, 3, H / 2), [0, 0, 0, 255]),
            "pillar is black"
        );
        assert!(close(px(&out, W, W / 2, H / 2), [255, 0, 255, 255]));
        // Clearing restores the scene layers.
        comp.clear_video_frame();
        assert!(!comp.has_video_frame());
        let out = render(&mut comp, &scene, W, H);
        assert!(close(px(&out, W, 10, 50), [255, 0, 0, 255]));
        assert!(close(px(&out, W, 180, 50), [255, 255, 255, 255]));
    }

    const W: u32 = 192;
    const H: u32 = 108;

    fn layer(id: u32, tex: &str, z: i32, x: f32, blend: BlendMode) -> Layer {
        Layer {
            id: LayerId(id),
            texture: AssetId::new(tex),
            z,
            // 4x4 texture scaled to cover a 960x1080 half of the canvas.
            transform: Transform2D {
                x,
                scale_x: 240.0,
                scale_y: 270.0,
                ..Default::default()
            },
            opacity: 1.0,
            tint: ColorRgba::WHITE,
            blend,
            visible: true,
            uv_rect: None,
        }
    }

    fn render(comp: &mut Compositor, scene: &SceneSnapshot, w: u32, h: u32) -> Vec<u8> {
        let device = comp.device().clone();
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test-target"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (w * h * 4) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        comp.encode(&mut enc, &view, w, h, scene, &SolidSource);
        enc.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: Some(h),
                },
            },
            target.size(),
        );
        comp.queue().submit([enc.finish()]);
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::Maintain::Wait);
        readback.slice(..).get_mapped_range().to_vec()
    }

    fn px(buf: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * w + x) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    fn close(a: [u8; 4], b: [u8; 4]) -> bool {
        a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 3)
    }

    fn compositor() -> Option<Compositor> {
        match block_on(headless_device()) {
            Ok((d, q)) => Some(Compositor::new(d, q, wgpu::TextureFormat::Rgba8UnormSrgb)),
            Err(err) => {
                eprintln!("skipping GPU test: {err}");
                None
            }
        }
    }

    #[test]
    fn composites_layers_clear_color_fade_and_overlay() {
        let Some(mut comp) = compositor() else { return };
        let mut scene = SceneSnapshot {
            clear_color: ColorRgba {
                r: 0.0,
                g: 0.0,
                b: 1.0,
                a: 1.0,
            },
            layers: vec![
                layer(1, "red", 0, 0.0, BlendMode::Normal),
                layer(2, "missing", 1, 0.0, BlendMode::Normal),
            ],
            ..Default::default()
        };
        let out = render(&mut comp, &scene, W, H);
        assert!(
            close(px(&out, W, 10, 50), [255, 0, 0, 255]),
            "left half is the red layer"
        );
        assert!(
            close(px(&out, W, 180, 50), [0, 0, 255, 255]),
            "right half is clear color"
        );
        assert_eq!(
            comp.cached_textures(),
            1,
            "missing asset skipped, not cached"
        );

        // Full black fade at 100% covers everything.
        scene.fade_overlay = ColorRgba::BLACK;
        let out = render(&mut comp, &scene, W, H);
        assert!(close(px(&out, W, 10, 50), [0, 0, 0, 255]));

        // UI overlay draws above the fade.
        comp.set_overlay(2, 1, &[255, 255, 255, 255, 0, 0, 0, 0]);
        let out = render(&mut comp, &scene, W, H);
        assert!(close(px(&out, W, 5, 50), [255, 255, 255, 255]));
    }

    #[test]
    fn letterbox_bars_stay_black() {
        let Some(mut comp) = compositor() else { return };
        let scene = SceneSnapshot {
            clear_color: ColorRgba::WHITE,
            ..Default::default()
        };
        // 256x108 target → 192 wide canvas pillarboxed by 32px bars.
        let out = render(&mut comp, &scene, 256, 108);
        assert!(close(px(&out, 256, 5, 50), [0, 0, 0, 255]));
        assert!(close(px(&out, 256, 128, 50), [255, 255, 255, 255]));
        assert!(close(px(&out, 256, 250, 50), [0, 0, 0, 255]));
    }

    #[test]
    fn blend_modes_add_multiply_screen() {
        let Some(mut comp) = compositor() else { return };
        let grey_bg = ColorRgba {
            r: 0.5,
            g: 0.5,
            b: 0.5,
            a: 1.0,
        };
        let cases = [
            (BlendMode::Add, [255, 128, 128]),
            (BlendMode::Multiply, [128, 0, 0]),
            (BlendMode::Screen, [255, 128, 128]),
        ];
        for (mode, expected_left) in cases {
            let scene = SceneSnapshot {
                clear_color: grey_bg,
                layers: vec![layer(1, "red", 0, 0.0, mode)],
                ..Default::default()
            };
            let out = render(&mut comp, &scene, W, H);
            let p = px(&out, W, 10, 50);
            for c in 0..3 {
                // Blending happens in linear space; allow sRGB rounding slack.
                assert!(
                    p[c].abs_diff(expected_left[c]) <= 40,
                    "{mode:?}: got {p:?}, expected ~{expected_left:?}"
                );
            }
            assert!(
                close(px(&out, W, 180, 50), [128, 128, 128, 255]),
                "{mode:?} untouched half"
            );
        }
    }
}
