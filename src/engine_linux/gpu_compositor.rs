//! Compositor del lienzo en la GPU (wgpu sobre Vulkan), fase 4.
//!
//! Cada fuente es un rectángulo con textura: los colores usan una textura
//! blanca de 1×1 teñida; la pantalla, el último fotograma de la captura; las
//! imágenes y los textos se rasterizan una vez (con `image` y cosmic-text) y se
//! guardan como texturas. Todo va en alfa premultiplicado. Como en Midulive,
//! cada fuente se encaja en su rectángulo sin deformarse (`contain`) y el
//! recorte elige qué parte de la textura se muestrea (`Crop::uv`).
//!
//! El lienzo se compone en una textura BGRA y se lee de vuelta para el
//! codificador y el preview. En una gráfica integrada la memoria es la misma,
//! así que la lectura cuesta poco; el siguiente paso es darle al codificador
//! la textura sin copiarla (DMA-BUF).

use super::capture::Frame;
use super::core::Frames;
use super::sys::PixelBuffer;
use crate::config::{Canvas, Effects, Mask, Scene, SourceKind, TransitionKind, contain};
use anyhow::{Context, Result, anyhow};
use std::sync::Arc;
use std::collections::HashMap;

const SHADER: &str = include_str!("compositor.wgsl");

/// Uniformes de un rectángulo: destino en NDC, región de la textura y tinte
/// (premultiplicado). Cada uno ocupa un hueco alineado del búfer.
#[repr(C)]
#[derive(Clone, Copy)]
struct Quad {
    dst: [f32; 4],
    uv: [f32; 4],
    color: [f32; 4],
    fx: Fx,
}

/// Efectos de un rectángulo, tal como los lee `compositor.wgsl`. En cero, la
/// imagen sin más.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Fx {
    /// Ancho y alto en píxeles de lienzo, radio de las esquinas y grosor del borde.
    shape: [f32; 4],
    /// Color del borde (su alfa no se usa).
    border: [f32; 4],
    /// Brillo, contraste, saturación y temperatura.
    adjust: [f32; 4],
    /// Modo (0 sin efectos, 1 con ellos, 2 sombra de la forma, 3 sombra de la
    /// silueta), aspecto (`Look`), segundos y lo que se difumina la sombra.
    mode: [f32; 4],
    /// Viñeta, nitidez, tolerancia del croma (0: sin croma) y borde animado (1).
    extra: [f32; 4],
    /// Color del croma (su alfa no se usa).
    key: [f32; 4],
}

impl Quad {
    fn bytes(&self) -> Vec<u8> {
        let fx = &self.fx;
        let floats = [self.dst, self.uv, self.color, fx.shape, fx.border, fx.adjust, fx.mode, fx.extra, fx.key];
        floats.iter().flatten().flat_map(|v| v.to_le_bytes()).collect()
    }
}

struct Tex {
    texture: wgpu::Texture,
    bind: wgpu::BindGroup,
    width: u32,
    height: u32,
    /// El fotograma que tiene dentro, para no volver a subir el mismo.
    frame: Option<Arc<Vec<u8>>>,
}

/// Desde este tamaño, un fotograma se sube por un búfer propio que se reutiliza.
const UPLOAD_POOL_MIN: u64 = 1 << 20;
/// Búferes de subida que se guardan listos, como mucho.
const UPLOAD_POOL_MAX: usize = 6;

/// Búferes de subida de los fotogramas grandes (cámaras, pantalla, vídeos,
/// páginas web). `Queue::write_texture` reserva memoria de la GPU nueva en
/// cada llamada y, según cómo caiga su reparto, el sistema tarda decenas de
/// milisegundos en prepararla (se vio con 8 MB por fotograma en Intel): aquí
/// se escriben siempre los mismos, que vuelven a mapearse cuando la GPU acaba.
#[derive(Default)]
struct Uploads {
    /// Mapeados y listos para escribir.
    ready: Arc<parking_lot::Mutex<Vec<wgpu::Buffer>>>,
    /// Usados en las órdenes aún sin enviar.
    used: Vec<wgpu::Buffer>,
    /// Las copias a las texturas, que se envían antes que el fotograma.
    encoder: Option<wgpu::CommandEncoder>,
}

impl Uploads {
    /// Tras enviar las órdenes: los búferes usados se piden de vuelta.
    fn recycle(&mut self) {
        for buffer in self.used.drain(..) {
            let (ready, back) = (self.ready.clone(), buffer.clone());
            buffer.slice(..).map_async(wgpu::MapMode::Write, move |result| {
                let mut ready = ready.lock();
                if result.is_ok() && ready.len() < UPLOAD_POOL_MAX {
                    ready.push(back);
                }
            });
        }
    }
}

/// Qué textura usa cada rectángulo (se resuelve después de preparar todas).
#[derive(Clone, PartialEq, Eq, Hash)]
enum TexKey {
    White,
    Screen,
    Camera(String),
    /// La cámara sin el fondo.
    Cutout(String),
    /// Su fondo, desenfocado.
    Backdrop(String),
    Video(u64),
    Image(String),
    Text(String, u32, u32),
    /// La escena entrante de un fundido cruzado, pintada aparte (una por lienzo).
    Incoming(Canvas),
    /// El lienzo ya pintado, para reducirlo al tamaño del preview.
    Canvas(Canvas),
    /// Tarjeta de cuenta atrás: texto y estilo.
    Card(String, String),
    /// Tarjeta del chat: mensaje, si ya tiene avatar, emojis con imagen, ancho y tamaño.
    Chat(u64, bool, usize, u32, u32),
    /// Tarjeta de una alerta: alerta, si ya tiene avatar, emojis con imagen, ancho y estilo.
    Alert(u64, bool, usize, u32, String),
    /// Columna de mensajes de una fuente «Chat»: id de la fuente, lienzo y versión.
    Feed(u64, Canvas, u64),
    /// Panel de fondo de una fuente «Chat»: tamaño y estilo.
    Panel(u32, u32, String),
    /// La repetición en marcha.
    Replay,
    /// Tarjeta de un rótulo, por id de la fuente.
    Third(u64),
}

/// La transición en curso: escena saliente, progreso (0..1) y tipo.
pub type Transition<'a> = Option<(&'a Scene, f32, TransitionKind)>;

/// Curva de los movimientos: arranca y frena con suavidad.
fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
}

/// Curva suave de los fundidos (la de Midulive).
fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

struct Target {
    view: wgpu::TextureView,
    /// Lienzo aparte para la escena entrante de un fundido cruzado.
    incoming: wgpu::TextureView,
    readback: Readback,
}

/// Una textura y el búfer por el que la CPU la lee.
struct Readback {
    texture: wgpu::Texture,
    buffer: wgpu::Buffer,
    width: u32,
    height: u32,
    padded_row: u32,
}

impl Readback {
    fn new(device: &wgpu::Device, texture: wgpu::Texture) -> Self {
        let (width, height) = (texture.width(), texture.height());
        let padded_row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("joelive-readback"),
            size: u64::from(padded_row) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self { texture, buffer, width, height, padded_row }
    }

    fn copy(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_row),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d { width: self.width, height: self.height, depth_or_array_layers: 1 },
        );
    }

    /// Pide el búfer; llega cuando la GPU termina.
    fn map(&self) -> std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        rx
    }

    fn read(&self, mapped: &std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>) -> Result<Vec<u8>> {
        mapped
            .recv_timeout(std::time::Duration::from_secs(2))
            .map_err(|e| anyhow!("sin respuesta de la GPU: {e}"))?
            .map_err(|e| anyhow!("no se pudo leer el lienzo: {e}"))?;
        let row = (self.width * 4) as usize;
        let mut out = vec![0u8; row * self.height as usize];
        {
            let mapped = self.buffer.slice(..).get_mapped_range().map_err(|e| anyhow!("no se pudo leer el lienzo: {e:?}"))?;
            for (y, dst) in out.chunks_exact_mut(row).enumerate() {
                let at = y * self.padded_row as usize;
                platform::mem::copy_from_gpu(&mapped[at..at + row], dst);
            }
        }
        self.buffer.unmap();
        Ok(out)
    }
}

/// Qué se quiere leer del lienzo. Leerlo cuesta más que pintarlo.
#[derive(Clone, Copy)]
pub struct Want {
    /// Entero, para codificarlo.
    pub full: bool,
    /// Reducido a este tamaño, para la ventana.
    pub preview: Option<(u32, u32)>,
}

/// Lo leído. Si nada ha cambiado, son los mismos búferes de la vez anterior.
#[derive(Clone, Default)]
pub struct Composed {
    pub full: Option<Arc<Vec<u8>>>,
    pub preview: Option<PixelBuffer>,
}

/// De qué salió el último lienzo: si coincide, no hace falta pintarlo.
#[derive(PartialEq)]
struct Signature {
    size: (u32, u32),
    /// Cuántas veces se había escrito en una textura.
    writes: u64,
    quads: Vec<u8>,
    keys: Vec<TexKey>,
    split: usize,
}

/// Lo propio de cada lienzo: dónde se pinta y lo último que se leyó de él.
#[derive(Default)]
struct Surface {
    target: Option<Target>,
    /// El lienzo reducido al tamaño del preview.
    small: Option<(wgpu::TextureView, Readback)>,
    last: Option<Signature>,
    last_read: Composed,
}

fn ix(canvas: Canvas) -> usize {
    match canvas {
        Canvas::Main => 0,
        Canvas::Vertical => 1,
    }
}

pub struct GpuCompositor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    texture_layout: wgpu::BindGroupLayout,
    uniform_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniform_stride: u64,
    uniforms: Option<(wgpu::Buffer, wgpu::BindGroup, u64)>,
    /// Por lienzo: [principal, vertical].
    surfaces: [Surface; 2],
    writes: std::cell::Cell<u64>,
    uploads: Uploads,
    started: std::time::Instant,
    textures: HashMap<TexKey, Option<Tex>>,
    /// Tarjetas de cuenta atrás guardadas, de la más antigua a la más nueva.
    cards: std::collections::VecDeque<TexKey>,
    /// Nombre de la GPU, para la barra de estado y el log.
    pub adapter: String,
    /// Dónde quedó el mensaje actual del chat en el último lienzo.
    pub chat_rect: Option<(f32, f32, f32, f32)>,
    /// Tamaño nativo (píxeles) de cada fuente con imagen del último lienzo,
    /// por id: lo usa «Ajustar al lienzo».
    pub native_sizes: HashMap<u64, (f32, f32)>,
    /// Estado de cada fuente «Chat», por id y lienzo (en cada uno tiene su tamaño).
    feeds: HashMap<(u64, Canvas), Feed>,
    /// Estado de cada rótulo, por id y lienzo (en cada uno se muestra u oculta aparte).
    thirds: HashMap<(u64, Canvas), Third>,
    /// La última canción pintada por cada fuente «Ahora suena».
    songs: HashMap<u64, crate::config::Track>,
    /// `JOELIVE_TIMINGS=1`: tiempo medio de cada fase, cada segundo.
    timings: Option<Timings>,
}

#[derive(Default)]
struct Timings {
    frames: u32,
    prepare: std::time::Duration,
    upload: std::time::Duration,
    submit: std::time::Duration,
    gpu_wait: std::time::Duration,
    copy_out: std::time::Duration,
    since: Option<std::time::Instant>,
}

impl Timings {
    fn report(&mut self) {
        let since = *self.since.get_or_insert_with(std::time::Instant::now);
        self.frames += 1;
        if since.elapsed() >= std::time::Duration::from_secs(1) {
            let n = self.frames.max(1);
            log::info!(
                "GPU por fotograma: preparar {:.2} ms (subir {:.2}, enviar {:.2}) · esperar a la GPU {:.2} ms · copiar {:.2} ms ({n} fotogramas)",
                self.prepare.as_secs_f64() * 1000.0 / f64::from(n),
                self.upload.as_secs_f64() * 1000.0 / f64::from(n),
                self.submit.as_secs_f64() * 1000.0 / f64::from(n),
                self.gpu_wait.as_secs_f64() * 1000.0 / f64::from(n),
                self.copy_out.as_secs_f64() * 1000.0 / f64::from(n),
            );
            *self = Timings::default();
        }
    }
}

impl GpuCompositor {
    pub fn new() -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            flags: wgpu::InstanceFlags::default(),
            backend_options: wgpu::BackendOptions::default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            display: None,
        });
        let adapter = futures_lite::future::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .map_err(|e| anyhow!("no hay GPU con Vulkan: {e}"))?;
        let info = adapter.get_info();
        let (device, queue) = futures_lite::future::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("joelive-compositor"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
        }))
        .context("no se pudo abrir la GPU")?;
        let uniform_stride =
            (std::mem::size_of::<Quad>() as u64).next_multiple_of(u64::from(device.limits().min_uniform_buffer_offset_alignment));

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("joelive-compositor"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("quad"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<Quad>() as u64),
                },
                count: None,
            }],
        });
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("texture"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("joelive-compositor"),
            bind_group_layouts: &[Some(&uniform_layout), Some(&texture_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("joelive-compositor"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("joelive-linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let mut compositor = Self {
            device,
            queue,
            pipeline,
            texture_layout,
            uniform_layout,
            sampler,
            uniform_stride,
            uniforms: None,
            surfaces: Default::default(),
            writes: Default::default(),
            uploads: Uploads::default(),
            started: std::time::Instant::now(),
            textures: HashMap::new(),
            cards: Default::default(),
            chat_rect: None,
            native_sizes: HashMap::new(),
            feeds: HashMap::new(),
            thirds: HashMap::new(),
            songs: HashMap::new(),
            adapter: info.name.clone(),
            timings: std::env::var_os("JOELIVE_TIMINGS").map(|_| Timings::default()),
        };
        let white = compositor.upload(1, 1, wgpu::TextureFormat::Rgba8Unorm, &[255, 255, 255, 255]);
        compositor.textures.insert(TexKey::White, Some(white));
        log::info!("Compositor en la GPU: {} ({:?})", info.name, info.backend);
        Ok(compositor)
    }

    fn upload(&self, width: u32, height: u32, format: wgpu::TextureFormat, data: &[u8]) -> Tex {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("joelive-source"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let tex = self.wrap(texture, width, height);
        self.write(&tex, data);
        tex
    }

    fn wrap(&self, texture: wgpu::Texture, width: u32, height: u32) -> Tex {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("joelive-source"),
            layout: &self.texture_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        Tex { texture, bind, width, height, frame: None }
    }

    fn write(&self, tex: &Tex, data: &[u8]) {
        self.writes.set(self.writes.get() + 1);
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(tex.width * 4), rows_per_image: Some(tex.height) },
            wgpu::Extent3d { width: tex.width, height: tex.height, depth_or_array_layers: 1 },
        );
    }

    /// Como `write`, para lo que cambia en cada fotograma: por un búfer que se reutiliza.
    fn write_frame(&mut self, tex: &Tex, data: &[u8]) {
        let row = tex.width * 4;
        let size = u64::from(row) * u64::from(tex.height);
        // Las copias desde un búfer piden filas alineadas; lo pequeño no merece la pena.
        if size < UPLOAD_POOL_MIN || row % wgpu::COPY_BYTES_PER_ROW_ALIGNMENT != 0 || data.len() as u64 != size {
            return self.write(tex, data);
        }
        let pooled = {
            let mut ready = self.uploads.ready.lock();
            ready.iter().position(|b| b.size() == size).map(|i| ready.swap_remove(i))
        };
        let buffer = pooled.unwrap_or_else(|| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("joelive-upload"),
                size,
                usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: true,
            })
        });
        match buffer.slice(..).get_mapped_range_mut() {
            Ok(mut mapped) => mapped.copy_from_slice(data),
            // No debería pasar; por el camino de siempre y el búfer se descarta.
            Err(_) => return self.write(tex, data),
        }
        buffer.unmap();
        self.writes.set(self.writes.get() + 1);
        let device = &self.device;
        let encoder = self.uploads.encoder.get_or_insert_with(|| {
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("joelive-uploads") })
        });
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(tex.height) },
            },
            wgpu::TexelCopyTextureInfo {
                texture: &tex.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d { width: tex.width, height: tex.height, depth_or_array_layers: 1 },
        );
        self.uploads.used.push(buffer);
    }

    fn ensure_target(&mut self, canvas: Canvas, width: u32, height: u32) {
        if self.surfaces[ix(canvas)].target.as_ref().is_some_and(|t| (t.readback.width, t.readback.height) == (width, height)) {
            return;
        }
        let texture = self.canvas_texture(width, height);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let canvas_tex = self.wrap(texture.clone(), width, height);
        self.textures.insert(TexKey::Canvas(canvas), Some(canvas_tex));
        let incoming = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("joelive-incoming"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let incoming_view = incoming.create_view(&wgpu::TextureViewDescriptor::default());
        let incoming_tex = self.wrap(incoming, width, height);
        self.textures.insert(TexKey::Incoming(canvas), Some(incoming_tex));
        let surface = &mut self.surfaces[ix(canvas)];
        surface.target = Some(Target { view, incoming: incoming_view, readback: Readback::new(&self.device, texture) });
        surface.last = None;
    }

    /// Suelta lo de un lienzo que deja de usarse (el vertical, al desactivarlo).
    pub fn release(&mut self, canvas: Canvas) {
        self.surfaces[ix(canvas)] = Surface::default();
        self.textures.remove(&TexKey::Canvas(canvas));
        self.textures.remove(&TexKey::Incoming(canvas));
        let old: Vec<TexKey> = self.feeds.iter().filter(|((_, c), _)| *c == canvas).map(|(_, feed)| feed.key.clone()).collect();
        for key in old {
            self.textures.remove(&key);
        }
        self.feeds.retain(|(_, c), _| *c != canvas);
        self.thirds.retain(|(_, c), _| *c != canvas);
    }

    fn canvas_texture(&self, width: u32, height: u32) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("joelive-canvas"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
    }

    fn ensure_small(&mut self, canvas: Canvas, (width, height): (u32, u32)) {
        if self.surfaces[ix(canvas)].small.as_ref().is_some_and(|(_, r)| (r.width, r.height) == (width, height)) {
            return;
        }
        let texture = self.canvas_texture(width, height);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.surfaces[ix(canvas)].small = Some((view, Readback::new(&self.device, texture)));
    }

    /// Búfer de uniformes con sitio para `count` rectángulos.
    fn ensure_uniforms(&mut self, count: u64) {
        let size = self.uniform_stride * count.max(8);
        if self.uniforms.as_ref().is_some_and(|(_, _, cap)| *cap >= size) {
            return;
        }
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("joelive-quads"),
            size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("joelive-quads"),
            layout: &self.uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(std::mem::size_of::<Quad>() as u64),
                }),
            }],
        });
        self.uniforms = Some((buffer, bind, size));
    }

    /// Sube el último fotograma de una captura (reutiliza la textura si no cambia de tamaño).
    fn update_frame(&mut self, key: TexKey, frame: &Frame) {
        let (w, h) = (frame.width as u32, frame.height as u32);
        let same_size = |t: &Tex| (t.width, t.height) == (w, h);
        let mut tex = match self.textures.remove(&key) {
            Some(Some(tex)) if same_size(&tex) => {
                if !tex.frame.as_ref().is_some_and(|f| Arc::ptr_eq(f, &frame.bgra)) {
                    self.write_frame(&tex, &frame.bgra);
                }
                tex
            }
            _ => self.upload(w, h, wgpu::TextureFormat::Bgra8Unorm, &frame.bgra),
        };
        tex.frame = Some(frame.bgra.clone());
        self.textures.insert(key, Some(tex));
    }

    fn ensure_image(&mut self, path: &str) {
        let key = TexKey::Image(path.to_string());
        if self.textures.contains_key(&key) {
            return;
        }
        let tex = match image::open(path) {
            Ok(img) => {
                let mut rgba = img.to_rgba8();
                premultiply(&mut rgba);
                Some(self.upload(rgba.width(), rgba.height(), wgpu::TextureFormat::Rgba8Unorm, &rgba))
            }
            Err(e) => {
                log::warn!("No se pudo abrir la imagen {path}: {e}");
                None
            }
        };
        self.textures.insert(key, tex);
    }

    fn ensure_text(&mut self, text: &str, size: f32, rgb: u32) {
        let key = TexKey::Text(text.to_string(), size.to_bits(), rgb);
        if self.textures.contains_key(&key) {
            return;
        }
        let tex = super::text::rasterize(text, &super::text::TextStyle::bold(size, rgb))
            .map(|b| self.upload(b.width, b.height, wgpu::TextureFormat::Rgba8Unorm, &b.rgba));
        self.textures.insert(key, tex);
    }

    /// Tarjeta de una cuenta atrás con su texto de ahora. Cambia cada segundo:
    /// sólo se guardan las últimas.
    fn ensure_card(&mut self, text: &str, style: &crate::config::CountdownStyle) -> TexKey {
        let key = TexKey::Card(text.to_string(), format!("{style:?}"));
        self.ensure_transient(key, || super::text::countdown_card(text, style))
    }

    /// Tarjeta de un mensaje del chat (se redibuja si llegan su avatar o sus emojis).
    fn ensure_chat(&mut self, chat: &crate::config::ChatHighlight, size: f32, wrap: f32) -> TexKey {
        let emotes = chat.emotes.iter().filter(|(_, b)| !b.is_empty()).count();
        let key = TexKey::Chat(chat.key, chat.avatar.is_some(), emotes, wrap.to_bits(), size.to_bits());
        self.ensure_transient(key, || super::text::chat_card(chat, size, wrap))
    }

    /// Tarjeta de una alerta de Twitch (se redibuja si llegan su avatar o sus emojis).
    fn ensure_alert(&mut self, alert: &crate::config::TwitchAlert, style: &crate::config::TwitchAlertStyle, wrap: f32) -> TexKey {
        let emotes = alert.emotes.iter().filter(|(_, b)| !b.is_empty()).count();
        let key = TexKey::Alert(alert.key, alert.avatar.is_some(), emotes, wrap.to_bits(), format!("{style:?}"));
        self.ensure_transient(key, || super::text::alert_card(alert, style, wrap))
    }

    /// Los rectángulos de una fuente «Chat»: su panel (si lo lleva) y la
    /// columna de mensajes, que se rehace cuando llegan y entra deslizándose.
    #[allow(clippy::too_many_arguments)]
    fn feed_quads(
        &mut self, (id, canvas): (u64, Canvas), style: &crate::config::ChatFeed, rect: (f32, f32, f32, f32), opacity: f32,
        frames: &Frames, (cw, ch): (f32, f32), quads: &mut Vec<(Quad, TexKey)>,
    ) {
        use crate::config::ChatBackground;
        let (mut x, mut y, mut w, mut h) = (rect.0.round(), rect.1.round(), rect.2.round(), rect.3.round());
        if style.background == ChatBackground::Panel && w >= 1.0 && h >= 1.0 {
            let key = TexKey::Panel(w as u32, h as u32, format!("{:?}", (style.bg_rgb, style.bg_radius.to_bits(), style.bg_opacity.to_bits())));
            if !self.textures.contains_key(&key) {
                let b = super::text::panel(w, h, style.bg_radius, style.bg_rgb, style.bg_opacity.clamp(0.0, 1.0));
                let tex = self.upload(b.width, b.height, wgpu::TextureFormat::Rgba8Unorm, &b.rgba);
                self.textures.insert(key.clone(), Some(tex));
            }
            quads.push((Quad { dst: ndc((x, y, w, h), cw, ch), uv: [0.0, 0.0, 1.0, 1.0], color: [opacity; 4], fx: Fx::default() }, key));
            let pad = (style.size * 0.6).round();
            (x, y, w, h) = (x + pad, y + pad, w - pad * 2.0, h - pad * 2.0);
        }
        if w < 1.0 || h < 1.0 {
            return;
        }
        let size = (w as u32, h as u32);
        let feed = self.feeds.entry((id, canvas)).or_insert_with(|| Feed::new(style));
        if let Some(column) = feed.update(style, size, &frames.messages, frames.live) {
            let new = TexKey::Feed(id, canvas, feed.version);
            let old = std::mem::replace(&mut feed.key, new.clone());
            self.textures.remove(&old);
            let tex = column.map(|b| self.upload(b.width, b.height, wgpu::TextureFormat::Rgba8Unorm, &b.rgba));
            self.textures.insert(new, tex);
        }
        let feed = &self.feeds[&(id, canvas)];
        if frames.live && feed.sample {
            return;
        }
        let Some(Some(tex)) = self.textures.get(&feed.key) else { return };
        let (iw, ih) = (tex.width as f32, tex.height as f32);
        let bottom = y + h;
        let top = bottom - ih + feed.entering * (1.0 - feed.entrance());
        // Nada sale de su caja.
        let (from, to) = ((y - top).max(0.0), (bottom - top).min(ih));
        if to <= from {
            return;
        }
        let dst = ndc((x, top + from, iw, to - from), cw, ch);
        quads.push((Quad { dst, uv: [0.0, from / ih, 1.0, to / ih], color: [opacity; 4], fx: Fx::default() }, feed.key.clone()));
    }

    /// El rótulo, pegado abajo a la izquierda de su caja: entra deslizándose
    /// desde la izquierda al mostrarlo y sale por donde vino al ocultarlo.
    fn lower_third_quads(
        &mut self, (id, canvas): (u64, Canvas), l: &crate::config::LowerThird, layout: &crate::config::Layout, visible: bool, opacity: f32,
        (cw, ch): (f32, f32), quads: &mut Vec<(Quad, TexKey)>,
    ) {
        let now = std::time::Instant::now();
        let third = self.thirds.entry((id, canvas)).or_insert_with(|| Third::new(visible, now));
        third.set(visible, now);
        let progress = third.progress(now);
        let drawn = format!("{l:?}");
        if third.drawn != drawn {
            third.drawn = drawn;
            let tex = super::text::lower_third_card(l).map(|b| self.upload(b.width, b.height, wgpu::TextureFormat::Rgba8Unorm, &b.rgba));
            self.textures.insert(TexKey::Third(id), tex);
        }
        if progress <= 0.0 {
            return;
        }
        let Some(Some(tex)) = self.textures.get(&TexKey::Third(id)) else { return };
        let (iw, ih) = (tex.width as f32, tex.height as f32);
        let fit = (layout.w / iw).min(layout.h / ih).min(1.0);
        let (w, h) = (iw * fit, ih * fit);
        let shown = 1.0 - (1.0 - progress).powi(3);
        let x = layout.x - (1.0 - shown) * (layout.x + w + 40.0);
        let y = layout.y + layout.h - h;
        let alpha = opacity * (progress * 2.0).min(1.0);
        quads.push((Quad { dst: ndc((x, y, w, h), cw, ch), uv: [0.0, 0.0, 1.0, 1.0], color: [alpha; 4], fx: Fx::default() }, TexKey::Third(id)));
    }

    /// Textura de algo que cambia a menudo (cuenta atrás, chat): se guardan las últimas.
    fn ensure_transient(&mut self, key: TexKey, draw: impl FnOnce() -> Option<super::text::Bitmap>) -> TexKey {
        if !self.textures.contains_key(&key) {
            let tex = draw().map(|b| self.upload(b.width, b.height, wgpu::TextureFormat::Rgba8Unorm, &b.rgba));
            self.textures.insert(key.clone(), tex);
            self.cards.push_back(key.clone());
            while self.cards.len() > 8 {
                if let Some(old) = self.cards.pop_front() {
                    self.textures.remove(&old);
                }
            }
        }
        key
    }

    /// Para los aspectos que se mueven solos (no crece sin fin: perdería precisión).
    fn seconds(&self) -> f32 {
        (self.started.elapsed().as_secs_f64() % 600.0) as f32
    }

    /// Un rectángulo por fuente visible de `scene` (prepara sus texturas).
    fn scene_quads(&mut self, scene: &Scene, canvas: Canvas, width: u32, height: u32, frames: &Frames) -> Vec<(Quad, TexKey)> {
        let has_screen = frames.screen.is_some();
        let mut quads: Vec<(Quad, TexKey)> = Vec::new();
        let (cw, ch) = (width as f32, height as f32);
        for source in &scene.sources {
            let layout = source.layout(canvas);
            if let SourceKind::LowerThird(l) = &source.kind {
                // Se sigue pintando oculto mientras sale.
                self.lower_third_quads((source.id, canvas), l, &layout, layout.visible, source.opacity.clamp(0.0, 1.0), (cw, ch), &mut quads);
                continue;
            }
            if let SourceKind::NowPlaying(style) = &source.kind {
                // Sin directo ni grabación, una de ejemplo: se ve dónde y cómo queda.
                let sample = || crate::config::Track { title: crate::i18n::tr("Título de la canción", "Song title").into(), artist: crate::i18n::tr("Artista", "Artist").into() };
                let track = frames.now_playing.clone().or_else(|| (!frames.live).then(sample));
                if let Some(track) = &track {
                    self.songs.insert(source.id, track.clone());
                }
                // Al parar la música se va con la última canción puesta.
                let Some(last) = self.songs.get(&source.id) else { continue };
                let third = style.with_track(last);
                let visible = layout.visible && track.is_some();
                self.lower_third_quads((source.id, canvas), &third, &layout, visible, source.opacity.clamp(0.0, 1.0), (cw, ch), &mut quads);
                continue;
            }
            // Los demás rótulos con datos: el tiempo y los últimos de Twitch.
            let labelled = match &source.kind {
                SourceKind::Weather(look) => {
                    let place = look.title.trim();
                    let report = frames.weather.get(place).cloned();
                    Some((look, report, super::weather::sample(place)))
                }
                SourceKind::LastFollower(look) | SourceKind::LastSubscriber(look) => {
                    use crate::i18n::tr;
                    let follower = matches!(source.kind, SourceKind::LastFollower(_));
                    let name = if follower { &frames.last_events.follower } else { &frames.last_events.subscriber };
                    let label = if follower { tr("Último seguidor", "Latest follower") } else { tr("Último suscriptor", "Latest subscriber") };
                    let lines = |name: &str| crate::config::Track { title: name.to_string(), artist: label.to_string() };
                    Some((look, (!name.is_empty()).then(|| lines(name)), lines(tr("Nombre", "Name"))))
                }
                _ => None,
            };
            if let Some((look, known, sample)) = labelled {
                // Sin datos y sin directo ni grabación, uno de ejemplo para colocarlo.
                let lines = known.or_else(|| (!frames.live).then_some(sample));
                if let Some(lines) = &lines {
                    self.songs.insert(source.id, lines.clone());
                }
                let Some(last) = self.songs.get(&source.id) else { continue };
                let third = look.with_lines(last);
                let visible = layout.visible && lines.is_some();
                self.lower_third_quads((source.id, canvas), &third, &layout, visible, source.opacity.clamp(0.0, 1.0), (cw, ch), &mut quads);
                continue;
            }
            if !layout.visible {
                continue;
            }
            let opacity = source.opacity.clamp(0.0, 1.0);
            let rect = (layout.x, layout.y, layout.w, layout.h);
            let key = match &source.kind {
                SourceKind::Color { rgb } => {
                    let c = |shift: u32| ((rgb >> shift) & 0xFF) as f32 / 255.0 * opacity;
                    let color = [c(16), c(8), c(0), opacity];
                    quads.push((Quad { dst: ndc(rect, cw, ch), uv: [0.0, 0.0, 1.0, 1.0], color, fx: Fx::default() }, TexKey::White));
                    continue;
                }
                SourceKind::Replay(_) => {
                    let (Some((_, shown)), Some(Some(tex))) = (&frames.replay, self.textures.get(&TexKey::Replay)) else { continue };
                    let (fit, _) = contain(rect, (tex.width as f32, tex.height as f32));
                    let color = [opacity * shown; 4];
                    quads.push((Quad { dst: ndc(fit, cw, ch), uv: [0.0, 0.0, 1.0, 1.0], color, fx: Fx::default() }, TexKey::Replay));
                    continue;
                }
                SourceKind::Visualizer(v) => {
                    let levels = frames.spectrum.unwrap_or([0.0; super::spectrum::BANDS]);
                    visualizer_quads(v, &levels, rect, opacity, (cw, ch), &mut quads);
                    continue;
                }
                SourceKind::Display { .. } | SourceKind::Window { .. } if has_screen => TexKey::Screen,
                // Sin el fondo en cuanto hay recorte (hasta entonces, la cámara tal cual).
                SourceKind::Camera { device_id } if source.effects.needs_cutout() && frames.cutouts.contains_key(device_id) => {
                    TexKey::Cutout(device_id.clone())
                }
                SourceKind::Camera { device_id } if frames.cameras.contains_key(device_id) => TexKey::Camera(device_id.clone()),
                SourceKind::Video { .. } | SourceKind::Browser(_) if frames.videos.contains_key(&source.id) => TexKey::Video(source.id),
                SourceKind::Image { path } => {
                    self.ensure_image(path);
                    TexKey::Image(path.clone())
                }
                SourceKind::Text { text, size, rgb } => {
                    self.ensure_text(text, *size, *rgb);
                    TexKey::Text(text.clone(), size.to_bits(), *rgb)
                }
                SourceKind::Countdown(countdown) => {
                    let text = countdown.display_text(crate::config::now_ms());
                    self.ensure_card(&text, &countdown.style)
                }
                SourceKind::Chat(style) => {
                    let Some(shown) = &frames.chat else { continue };
                    let key = self.ensure_chat(&shown.message, style.size, source.w.max(120.0));
                    let Some(Some(tex)) = self.textures.get(&key) else { continue };
                    let (iw, ih) = (tex.width as f32, tex.height as f32);
                    // Si no cabe en su rectángulo, se reduce; nunca se agranda.
                    let fit = (layout.w / iw).min(layout.h / ih).min(1.0);
                    let (w, h) = (iw * fit, ih * fit);
                    // En horizontal, pegado abajo a la izquierda (crece hacia arriba);
                    // en vertical, centrado.
                    let (x, y) = if height > width {
                        (layout.x + (layout.w - w) / 2.0, layout.y + (layout.h - h) / 2.0)
                    } else {
                        (layout.x, layout.y + layout.h - h)
                    };
                    if shown.current {
                        self.chat_rect = Some((x, y, w, h));
                    }
                    let y = y + shown.pose.drop * (h * 0.4).clamp(16.0, 64.0);
                    let alpha = opacity * shown.pose.opacity;
                    quads.push((Quad { dst: ndc((x, y, w, h), cw, ch), uv: [0.0, 0.0, 1.0, 1.0], color: [alpha; 4], fx: Fx::default() }, key));
                    continue;
                }
                SourceKind::ChatFeed(style) => {
                    self.feed_quads((source.id, canvas), style, (layout.x, layout.y, layout.w, layout.h), opacity, frames, (cw, ch), &mut quads);
                    continue;
                }
                SourceKind::TwitchAlerts(style) => {
                    let Some(shown) = frames.alert.as_ref().filter(|a| a.message.test || style.shows(a.message.event)) else { continue };
                    let key = self.ensure_alert(&shown.message, style, source.w.max(160.0));
                    let Some(Some(tex)) = self.textures.get(&key) else { continue };
                    let (iw, ih) = (tex.width as f32, tex.height as f32);
                    // Centrada en su rectángulo; si no cabe, se reduce.
                    let fit = (layout.w / iw).min(layout.h / ih).min(1.0);
                    let (w, h) = (iw * fit, ih * fit);
                    // Su imagen o su vídeo va encima, en el sitio que deja la tarjeta.
                    let media_key = TexKey::Video(super::alert_media::ALERT_MEDIA);
                    let gap = (h * 0.12).round();
                    // Sólo llega la de esta alerta: se va con ella.
                    let media = (!style.media_path.trim().is_empty())
                        .then(|| self.textures.get(&media_key).and_then(|t| t.as_ref()))
                        .flatten()
                        .map(|t| (t.width as f32, t.height as f32))
                        .filter(|_| layout.h - h - gap >= 24.0)
                        .map(|(mw, mh)| {
                            let fit = (layout.w / mw).min((layout.h - h - gap) / mh).min(1.0);
                            (mw * fit, mh * fit)
                        });
                    let total = h + media.map_or(0.0, |(_, mh)| mh + gap);
                    let top = layout.y + (layout.h - total) / 2.0 + shown.pose.drop * (h * 0.4).clamp(16.0, 64.0);
                    let alpha = opacity * shown.pose.opacity;
                    if let Some((mw, mh)) = media {
                        let dst = ndc((layout.x + (layout.w - mw) / 2.0, top, mw, mh), cw, ch);
                        quads.push((Quad { dst, uv: [0.0, 0.0, 1.0, 1.0], color: [alpha; 4], fx: Fx::default() }, media_key));
                    }
                    let x = layout.x + (layout.w - w) / 2.0;
                    let y = top + media.map_or(0.0, |(_, mh)| mh + gap);
                    quads.push((Quad { dst: ndc((x, y, w, h), cw, ch), uv: [0.0, 0.0, 1.0, 1.0], color: [alpha; 4], fx: Fx::default() }, key));
                    continue;
                }
                _ => continue,
            };
            let Some(Some(tex)) = self.textures.get(&key) else { continue };
            let native = (tex.width as f32, tex.height as f32);
            self.native_sizes.insert(source.id, native);
            let (fit, _) = contain(rect, layout.crop.visible(native));
            let uv = layout.crop.uv(native);
            // Con el fondo desenfocado: primero el fondo y encima la persona.
            if source.effects.blur_background
                && let TexKey::Cutout(id) = &key
                && self.textures.get(&TexKey::Backdrop(id.clone())).is_some_and(|t| t.is_some())
            {
                let fx = Effects { shadow: false, ..source.effects.clone() };
                effect_quads(&source.effects, fit, uv, opacity, self.seconds(), TexKey::Backdrop(id.clone()), (cw, ch), &mut quads);
                effect_quads(&fx, fit, uv, opacity, self.seconds(), key, (cw, ch), &mut quads);
                continue;
            }
            effect_quads(&source.effects, fit, uv, opacity, self.seconds(), key, (cw, ch), &mut quads);
        }
        quads
    }

    /// Compone la escena en un lienzo `width`×`height` y lo devuelve en BGRA.
    /// Durante una transición mezcla la escena saliente: fundido cruzado (la
    /// entrante se pinta aparte y se funde encima) o a negro y desde negro.
    pub fn compose(
        &mut self, scene: &Scene, transition: Transition<'_>, canvas: Canvas, (width, height): (u32, u32), frames: &Frames, want: Want,
    ) -> Result<Composed> {
        let t0 = std::time::Instant::now();
        self.chat_rect = None;
        self.ensure_target(canvas, width, height);
        if let Some(frame) = &frames.screen {
            self.update_frame(TexKey::Screen, frame);
        }
        for (id, frame) in &frames.cameras {
            self.update_frame(TexKey::Camera(id.clone()), frame);
        }
        for (id, frame) in &frames.cutouts {
            self.update_frame(TexKey::Cutout(id.clone()), &frame.person);
            match &frame.background {
                Some(background) => self.update_frame(TexKey::Backdrop(id.clone()), background),
                None => drop(self.textures.remove(&TexKey::Backdrop(id.clone()))),
            }
        }
        self.textures.retain(|key, _| !matches!(key, TexKey::Video(id) if !frames.videos.contains_key(id)));
        for (id, frame) in &frames.videos {
            self.update_frame(TexKey::Video(*id), frame);
        }
        match &frames.replay {
            Some((frame, _)) => self.update_frame(TexKey::Replay, frame),
            None => drop(self.textures.remove(&TexKey::Replay)),
        }
        let t_up = std::time::Instant::now();
        let full = [-1.0, 1.0, 1.0, -1.0];
        let whole = [0.0, 0.0, 1.0, 1.0];
        // Pase al lienzo aparte (sólo en el fundido cruzado) y pase al lienzo.
        let (incoming, quads): (Vec<(Quad, TexKey)>, Vec<(Quad, TexKey)>) = match transition {
            None => (Vec::new(), self.scene_quads(scene, canvas, width, height, frames)),
            Some((from, t, TransitionKind::Move)) => {
                let moved = scene.moved_from(from, ease_in_out(t), canvas);
                (Vec::new(), self.scene_quads(&moved, canvas, width, height, frames))
            }
            Some((from, t, TransitionKind::FadeToBlack)) => {
                let (shown, opacity) = if t < 0.5 { (from, 1.0 - ease(t * 2.0)) } else { (scene, ease(t * 2.0 - 1.0)) };
                let mut quads = self.scene_quads(shown, canvas, width, height, frames);
                let black = 1.0 - opacity;
                quads.push((Quad { dst: full, uv: whole, color: [0.0, 0.0, 0.0, black], fx: Fx::default() }, TexKey::White));
                (Vec::new(), quads)
            }
            Some((from, t, _)) => {
                let incoming = self.scene_quads(scene, canvas, width, height, frames);
                let mut quads = self.scene_quads(from, canvas, width, height, frames);
                quads.push((Quad { dst: full, uv: whole, color: [ease(t); 4], fx: Fx::default() }, TexKey::Incoming(canvas)));
                (incoming, quads)
            }
        };
        let crossfade = !incoming.is_empty() || matches!(transition, Some((_, _, TransitionKind::Fade | TransitionKind::Cut)));
        let split = incoming.len();
        let quads: Vec<(Quad, TexKey)> = incoming.into_iter().chain(quads).collect();
        // El último rectángulo no es de la escena: lleva el lienzo al preview.
        let to_preview = Quad { dst: full, uv: whole, color: [1.0; 4], fx: Fx::default() };
        let mut bytes = vec![0u8; (self.uniform_stride * (quads.len() as u64 + 1)) as usize];
        for (i, quad) in quads.iter().map(|(quad, _)| quad).chain([&to_preview]).enumerate() {
            let at = i * self.uniform_stride as usize;
            let data = quad.bytes();
            bytes[at..at + data.len()].copy_from_slice(&data);
        }
        // Más grande que el lienzo no aporta nada.
        let preview = want.preview.map(|(w, h)| (w.clamp(1, width), h.clamp(1, height)));
        let small = preview.filter(|size| *size != (width, height));
        let want_full = want.full || (preview.is_some() && small.is_none());
        let signature = Signature {
            size: (width, height),
            writes: self.writes.get(),
            quads: bytes,
            keys: quads.iter().map(|(_, key)| key.clone()).collect(),
            split,
        };
        let surface = &mut self.surfaces[ix(canvas)];
        if surface.last.as_ref() != Some(&signature) {
            surface.last_read = Composed::default();
        }
        let have_preview = |size| surface.last_read.preview.as_ref().is_some_and(|p| (p.width() as u32, p.height() as u32) == size);
        if (!want_full || surface.last_read.full.is_some()) && preview.is_none_or(have_preview) && surface.last.as_ref() == Some(&signature) {
            let same = surface.last_read.clone();
            // Lo subido para una textura que este lienzo no usa no se queda sin enviar.
            if let Some(uploads) = self.uploads.encoder.take() {
                self.queue.submit(std::iter::once(uploads.finish()));
                self.uploads.recycle();
            }
            return Ok(same);
        }
        // Si algo falla a medias, el siguiente se pinta entero.
        surface.last = None;
        if let Some(size) = small {
            self.ensure_small(canvas, size);
        }
        self.ensure_uniforms(quads.len() as u64 + 1);
        let (uniform_buffer, uniform_bind, _) = self.uniforms.as_ref().expect("uniformes creados");
        self.queue.write_buffer(uniform_buffer, 0, &signature.quads);
        let surface = &self.surfaces[ix(canvas)];
        let target = surface.target.as_ref().expect("lienzo creado");
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("joelive-frame") });
        let passes: &[(&wgpu::TextureView, std::ops::Range<usize>)] = if crossfade {
            &[(&target.incoming, 0..split), (&target.view, split..quads.len())]
        } else {
            &[(&target.view, 0..quads.len())]
        };
        for (view, range) in passes {
            let mut pass = begin_pass(&mut encoder, view);
            pass.set_pipeline(&self.pipeline);
            for i in range.clone() {
                let Some(Some(tex)) = self.textures.get(&quads[i].1) else { continue };
                pass.set_bind_group(0, uniform_bind, &[(i as u64 * self.uniform_stride) as u32]);
                pass.set_bind_group(1, &tex.bind, &[]);
                pass.draw(0..6, 0..1);
            }
        }
        if want_full {
            target.readback.copy(&mut encoder);
        }
        let small = small.and(surface.small.as_ref());
        if let (Some((view, readback)), Some(Some(tex))) = (small, self.textures.get(&TexKey::Canvas(canvas))) {
            let mut pass = begin_pass(&mut encoder, view);
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, uniform_bind, &[(quads.len() as u64 * self.uniform_stride) as u32]);
            pass.set_bind_group(1, &tex.bind, &[]);
            pass.draw(0..6, 0..1);
            drop(pass);
            readback.copy(&mut encoder);
        }
        let t_sub = std::time::Instant::now();
        // Primero lo subido: el fotograma lee esas texturas.
        let uploads = self.uploads.encoder.take().map(|uploads| uploads.finish());
        let submission = self.queue.submit(uploads.into_iter().chain([encoder.finish()]));
        self.uploads.recycle();
        let t1 = std::time::Instant::now();
        let full_ready = want_full.then(|| target.readback.map());
        let small_ready = small.map(|(_, readback)| (readback, readback.map()));
        self.device
            .poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: Some(std::time::Duration::from_secs(2)) })
            .map_err(|e| anyhow!("la GPU no terminó el fotograma: {e}"))?;
        let t2 = std::time::Instant::now();
        let mut out = Composed::default();
        if let Some(ready) = full_ready {
            out.full = Some(Arc::new(target.readback.read(&ready)?));
        }
        out.preview = match small_ready {
            Some((readback, ready)) => {
                Some(PixelBuffer::new(readback.width as usize, readback.height as usize, Arc::new(readback.read(&ready)?)))
            }
            None => out.full.clone().filter(|_| preview.is_some()).map(|full| PixelBuffer::new(width as usize, height as usize, full)),
        };
        if let Some(t) = self.timings.as_mut() {
            t.prepare += t1 - t0;
            t.upload += t_up - t0;
            t.submit += t1 - t_sub;
            t.gpu_wait += t2 - t1;
            t.copy_out += t2.elapsed();
            t.report();
        }
        let surface = &mut self.surfaces[ix(canvas)];
        surface.last = Some(signature);
        surface.last_read = out.clone();
        Ok(out)
    }

    /// El lienzo entero, para las pruebas.
    #[cfg(test)]
    fn pixels(
        &mut self, scene: &Scene, transition: Transition<'_>, canvas: Canvas, width: u32, height: u32, frames: &Frames,
    ) -> Result<Vec<u8>> {
        let out = self.compose(scene, transition, canvas, (width, height), frames, Want { full: true, preview: None })?;
        Ok(out.full.expect("lienzo pedido").to_vec())
    }
}

/// Las barras de un visualizador. En silencio queda una línea fina.
fn visualizer_quads(
    v: &crate::config::Visualizer, levels: &super::spectrum::Levels, (x, y, w, h): (f32, f32, f32, f32), opacity: f32,
    (cw, ch): (f32, f32), quads: &mut Vec<(Quad, TexKey)>,
) {
    let count = v.bars.clamp(*crate::config::Visualizer::BARS.start(), *crate::config::Visualizer::BARS.end());
    let step = w / count as f32;
    let bar_w = (step * 0.7).max(1.0);
    let channel = |rgb: u32, shift: u32| ((rgb >> shift) & 0xFF) as f32 / 255.0;
    for i in 0..count {
        let t = i as f32 / (count - 1) as f32;
        let mix = |shift| (channel(v.rgb, shift) * (1.0 - t) + channel(v.end_rgb, shift) * t) * opacity;
        let level = super::spectrum::bar(levels, i as usize, count as usize);
        // A píxeles enteros: el borde no tiembla.
        let bar_h = (level * h).round().max(3.0).min(h);
        let top = match v.style {
            crate::config::VisualizerStyle::Bars => y + h - bar_h,
            crate::config::VisualizerStyle::Centered => y + ((h - bar_h) / 2.0).round(),
        };
        let left = x + i as f32 * step + (step - bar_w) / 2.0;
        let color = [mix(16), mix(8), mix(0), opacity];
        quads.push((Quad { dst: ndc((left, top, bar_w, bar_h), cw, ch), uv: [0.0, 0.0, 1.0, 1.0], color, fx: Fx::default() }, TexKey::White));
    }
}

/// La imagen de una fuente con sus efectos, y debajo su sombra.
#[allow(clippy::too_many_arguments)]
fn effect_quads(
    effects: &Effects, (x, y, w, h): (f32, f32, f32, f32), uv: [f32; 4], opacity: f32, seconds: f32, key: TexKey, (cw, ch): (f32, f32),
    quads: &mut Vec<(Quad, TexKey)>,
) {
    let plain = Effects { remove_background: false, blur_background: false, ..effects.clone() };
    if plain == (Effects { blur: plain.blur, fast_cutout: plain.fast_cutout, ..Effects::default() }) || w < 1.0 || h < 1.0 {
        quads.push((Quad { dst: ndc((x, y, w, h), cw, ch), uv, color: [opacity; 4], fx: Fx::default() }, key));
        return;
    }
    let [mut u0, mut v0, mut u1, mut v1] = uv;
    let (mut x, mut y, mut w, mut h) = (x, y, w, h);
    let mut radius = 0.0;
    match effects.mask {
        Mask::None => {}
        Mask::Rounded => radius = effects.radius.clamp(0.0, w.min(h) / 2.0),
        // Un círculo de verdad, en el centro de la imagen.
        Mask::Circle => {
            let d = w.min(h);
            let (du, dv) = ((u1 - u0) * (1.0 - d / w) / 2.0, (v1 - v0) * (1.0 - d / h) / 2.0);
            (u0, u1, v0, v1) = (u0 + du, u1 - du, v0 + dv, v1 - dv);
            (x, y) = (x + (w - d) / 2.0, y + (h - d) / 2.0);
            (w, h, radius) = (d, d, d / 2.0);
        }
    }
    if effects.mirror {
        (u0, u1) = (u1, u0);
    }
    let uv = [u0, v0, u1, v1];
    let rgb = |color: u32| [16, 8, 0].map(|shift| ((color >> shift) & 0xFF) as f32 / 255.0);
    let [br, bg, bb] = rgb(effects.border_rgb);
    let [kr, kg, kb] = rgb(effects.chroma_rgb);
    let border_width = effects.border_width.clamp(0.0, w.min(h) / 2.0);
    let turning = effects.border_animated && border_width > 0.0;
    let fx = Fx {
        shape: [w, h, radius, border_width],
        border: [br, bg, bb, 1.0],
        adjust: [effects.brightness, effects.contrast, effects.saturation, effects.temperature],
        mode: [1.0, effects.look as u8 as f32, if effects.look.is_animated() || turning { seconds } else { 0.0 }, 0.0],
        extra: [
            effects.vignette,
            effects.sharpen,
            // Nunca 0 con el croma puesto: es lo que lo enciende.
            if effects.chroma { effects.chroma_tolerance.max(0.01) } else { 0.0 },
            f32::from(u8::from(turning)),
        ],
        key: [kr, kg, kb, 1.0],
    };
    if effects.shadow {
        let blur = (w.min(h) * 0.05).clamp(6.0, 48.0);
        // Lo que tiene transparencia proyecta su silueta; lo demás, su forma.
        let outline = effects.mask == Mask::None && matches!(key, TexKey::Cutout(_) | TexKey::Image(_));
        let grown = (x - blur * 1.5, y - blur * 1.5 + blur * 0.45, w + blur * 3.0, h + blur * 3.0);
        let shadow = Fx { mode: [if outline { 3.0 } else { 2.0 }, 0.0, 0.0, blur], ..fx };
        quads.push((Quad { dst: ndc(grown, cw, ch), uv, color: [opacity * 0.55; 4], fx: shadow }, key.clone()));
    }
    quads.push((Quad { dst: ndc((x, y, w, h), cw, ch), uv, color: [opacity; 4], fx }, key));
}

fn begin_pass<'a>(encoder: &'a mut wgpu::CommandEncoder, view: &wgpu::TextureView) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("joelive-canvas"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// Rectángulo del lienzo (píxeles) en coordenadas de recorte de la GPU.
fn ndc((x, y, w, h): (f32, f32, f32, f32), cw: f32, ch: f32) -> [f32; 4] {
    [x / cw * 2.0 - 1.0, 1.0 - y / ch * 2.0, (x + w) / cw * 2.0 - 1.0, 1.0 - (y + h) / ch * 2.0]
}

fn premultiply(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = u16::from(px[3]);
        for c in &mut px[..3] {
            *c = ((u16::from(*c) * a + 127) / 255) as u8;
        }
    }
}

/// Lo que tarda un rótulo en entrar y en salir.
const THIRD_IN: std::time::Duration = std::time::Duration::from_millis(600);
const THIRD_OUT: std::time::Duration = std::time::Duration::from_millis(400);

/// Si un rótulo está a la vista y cuánto ha entrado.
struct Third {
    shown: bool,
    since: std::time::Instant,
    /// Cuánto había entrado (0..1) al cambiar.
    from: f32,
    /// El rótulo de la textura que tiene (para rehacerla si cambia).
    drawn: String,
}

impl Third {
    /// La primera vez que se ve, ya está en su sitio (o fuera): no se anima
    /// al abrir la app ni al cambiar de escena.
    fn new(shown: bool, now: std::time::Instant) -> Self {
        Self { shown, since: now, from: if shown { 1.0 } else { 0.0 }, drawn: String::new() }
    }

    fn progress(&self, now: std::time::Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.since).as_secs_f32();
        if self.shown {
            (self.from + elapsed / THIRD_IN.as_secs_f32()).min(1.0)
        } else {
            (self.from - elapsed / THIRD_OUT.as_secs_f32()).max(0.0)
        }
    }

    /// Al mostrarlo u ocultarlo, sigue desde donde esté.
    fn set(&mut self, shown: bool, now: std::time::Instant) {
        if shown != self.shown {
            self.from = self.progress(now);
            self.shown = shown;
            self.since = now;
        }
    }
}

/// Lo que tardan en entrar los mensajes nuevos de una fuente «Chat».
const FEED_SLIDE: std::time::Duration = std::time::Duration::from_millis(250);
/// Lo mínimo entre una tanda de mensajes y la siguiente: con un chat muy
/// rápido, los que llegan mientras tanto entran juntos.
const FEED_STEP: std::time::Duration = std::time::Duration::from_millis(500);

/// Una fuente «Chat»: los últimos mensajes en columna (el más nuevo abajo).
/// Cada mensaje se dibuja una vez; la columna sólo se rehace cuando cambian.
struct Feed {
    style: crate::config::ChatFeed,
    size: (u32, u32),
    live: bool,
    messages: Option<Arc<Vec<crate::config::ChatMessage>>>,
    /// Mensajes ya dibujados, para la siguiente columna.
    rows: Vec<(crate::config::ChatMessage, Option<Arc<super::text::Bitmap>>)>,
    /// Claves de los que se ven y si son los de ejemplo.
    keys: Vec<u64>,
    sample: bool,
    /// Alto de los que acaban de entrar (con su separación).
    entering: f32,
    since: std::time::Instant,
    key: TexKey,
    version: u64,
}

impl Feed {
    fn new(style: &crate::config::ChatFeed) -> Self {
        Self {
            style: style.clone(),
            size: (0, 0),
            live: false,
            messages: None,
            rows: Vec::new(),
            keys: Vec::new(),
            sample: false,
            entering: 0.0,
            since: std::time::Instant::now() - FEED_STEP,
            key: TexKey::Feed(0, Canvas::Main, 0),
            version: 0,
        }
    }

    /// Cuánto han entrado los mensajes nuevos: de 0 a 1, frenando al final.
    fn entrance(&self) -> f32 {
        if self.entering <= 0.0 {
            return 1.0;
        }
        let t = (self.since.elapsed().as_secs_f32() / FEED_SLIDE.as_secs_f32()).min(1.0);
        1.0 - (1.0 - t).powi(3)
    }

    /// Rehace la columna si toca. `Some` con la nueva (o `Some(None)` si se queda vacía).
    fn update(
        &mut self, style: &crate::config::ChatFeed, size: (u32, u32), messages: &Arc<Vec<crate::config::ChatMessage>>, live: bool,
    ) -> Option<Option<super::text::Bitmap>> {
        let restyled = self.style != *style || self.size != size;
        let changed = live != self.live || !self.messages.as_ref().is_some_and(|m| Arc::ptr_eq(m, messages));
        let due = restyled || (changed && self.since.elapsed() >= FEED_STEP && self.entrance() >= 1.0);
        if !due {
            return None;
        }
        if restyled {
            // Con otro estilo o ancho, los mensajes se vuelven a dibujar y entran sin animación.
            self.rows.clear();
            self.keys.clear();
        }
        self.style = style.clone();
        self.size = size;
        self.live = live;
        self.messages = Some(messages.clone());
        self.version += 1;
        Some(self.build(messages))
    }

    fn build(&mut self, messages: &[crate::config::ChatMessage]) -> Option<super::text::Bitmap> {
        let style = self.style.clone();
        let wanted = |m: &&crate::config::ChatMessage| style.platforms.includes(m.platform);
        let sample = !self.live && !messages.iter().any(|m| wanted(&m));
        let samples;
        let messages = if sample {
            samples = super::text::sample_messages();
            samples.as_slice()
        } else {
            messages
        };
        let shown = (sample == self.sample && !self.keys.is_empty()).then(|| std::mem::take(&mut self.keys));
        let newest = shown.as_ref().map(|keys| keys.iter().copied().max().unwrap_or(0));
        let (width, limit, gap) = (self.size.0, self.size.1, style.gap.max(0.0).round() as u32);
        let mut cache = std::mem::take(&mut self.rows);
        // Del más nuevo al más antiguo: los que caben y, si entra alguno, los que se van.
        let (mut column, mut rows, mut keys) = (Vec::new(), Vec::new(), Vec::new());
        let (mut height, mut entering) = (0u32, 0u32);
        let mut full = false;
        for message in messages.iter().rev().filter(wanted) {
            let key = message.content.key;
            let was_shown = shown.as_ref().is_some_and(|keys| keys.contains(&key));
            if full && !was_shown {
                continue;
            }
            let row = match cache.iter().position(|(m, _)| m == message) {
                Some(i) => cache.swap_remove(i),
                None => (message.clone(), super::text::feed_message(message, &style, width as f32).map(Arc::new)),
            };
            if let Some(image) = row.1.clone() {
                let h = image.height.min(limit);
                full |= !keys.is_empty() && height + h > limit;
                if !full {
                    height += h + gap;
                    entering += if newest.is_some_and(|newest| key > newest) { h + gap } else { 0 };
                    keys.push(key);
                    column.push(image);
                } else if was_shown && entering > 0 {
                    // Sigue en la columna para salir por arriba mientras entran los nuevos.
                    column.push(image);
                }
            }
            rows.push(row);
            if full && entering == 0 {
                break;
            }
        }
        self.rows = rows;
        self.keys = keys;
        self.sample = sample;
        self.entering = entering as f32;
        self.since = std::time::Instant::now();
        let refs: Vec<&super::text::Bitmap> = column.iter().map(|b| b.as_ref()).collect();
        super::text::feed_column(&refs, width, gap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Crop, Source};
    use super::super::segment::Cutout;

    /// Color de fondo, imagen con transparencia recortada y texto: comprueba
    /// píxeles concretos y deja el lienzo en `JOELIVE_TEST_PNG` si se pide.
    #[test]
    fn composes_color_image_and_text() {
        let Ok(mut gpu) = GpuCompositor::new() else {
            eprintln!("sin GPU con Vulkan: prueba omitida");
            return;
        };
        let (w, h) = (640u32, 360u32);
        let dir = std::env::temp_dir().join(format!("joelive-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Imagen 100×50: mitad izquierda roja opaca, mitad derecha verde al 50 %.
        let img = image::RgbaImage::from_fn(100, 50, |x, _| if x < 50 { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([0, 255, 0, 128]) });
        let path = dir.join("half.png");
        img.save(&path).unwrap();

        let mut scene = Scene::new("test");
        let mut bg = Source::new("fondo", SourceKind::Color { rgb: 0x0000FF }, (w, h));
        bg.opacity = 1.0;
        scene.sources.push(bg);
        let mut pic = Source::new("imagen", SourceKind::Image { path: path.to_string_lossy().into() }, (w, h));
        (pic.x, pic.y, pic.w, pic.h) = (20.0, 20.0, 200.0, 100.0);
        scene.sources.push(pic.clone());
        // La misma imagen recortada a su mitad roja, encajada en un cuadrado.
        pic.crop = Crop { left: 0.0, top: 0.0, right: 50.0, bottom: 0.0 };
        (pic.x, pic.y, pic.w, pic.h) = (300.0, 20.0, 100.0, 100.0);
        scene.sources.push(pic);
        let mut text = Source::new("texto", SourceKind::Text { text: "Joelive".into(), size: 64.0, rgb: 0xFFFFFF }, (w, h));
        (text.x, text.y) = (20.0, 200.0);
        scene.sources.push(text);
        // Cuenta atrás parada (5:00) con su caja redondeada, a su tamaño.
        let countdown = crate::config::Countdown::default();
        let (cw, chh) = super::super::compositor::countdown_size(&countdown).unwrap();
        let mut timer = Source::new("cuenta", SourceKind::Countdown(countdown), (w, h));
        (timer.x, timer.y, timer.w, timer.h) = (w as f32 - cw * 0.5 - 10.0, h as f32 - chh * 0.5 - 10.0, cw * 0.5, chh * 0.5);
        scene.sources.push(timer);

        let out = gpu.pixels(&scene, None, Canvas::Main, w, h, &Frames::default()).unwrap();
        let px = |x: u32, y: u32| {
            let at = ((y * w + x) * 4) as usize;
            [out[at], out[at + 1], out[at + 2]] // B, G, R
        };
        if let Some(png) = std::env::var_os("JOELIVE_TEST_PNG") {
            let rgba: Vec<u8> = out.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
            image::RgbaImage::from_raw(w, h, rgba).unwrap().save(png).unwrap();
        }
        let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 3);
        assert!(near(px(600, 20), [255, 0, 0]), "fondo azul: {:?}", px(600, 20));
        assert!(near(px(60, 70), [0, 0, 255]), "mitad roja de la imagen: {:?}", px(60, 70));
        // Verde al 50 % sobre azul: G ≈ 128, B ≈ 127.
        let blend = px(180, 70);
        assert!(blend[1].abs_diff(128) <= 4 && blend[0].abs_diff(127) <= 4 && blend[2] <= 3, "verde translúcido: {blend:?}");
        // Recorte: sólo la mitad roja, encajada (50×50 → 100×100) en x 300..400.
        assert!(near(px(350, 70), [0, 0, 255]), "recorte: {:?}", px(350, 70));
        assert!(near(px(395, 70), [0, 0, 255]), "recorte sin verde: {:?}", px(395, 70));
        // Texto: algún píxel blanco en su caja, ninguno fuera.
        let white = |x0, y0, x1, y1| (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| px(x, y) == [255, 255, 255]).count();
        assert!(white(20, 200, 300, 290) > 500, "texto blanco en su sitio");
        assert_eq!(white(320, 200, 640, 360 - (chh * 0.5) as u32 - 12), 0, "nada de texto fuera de su caja");
        // La caja de la cuenta atrás oscurece el fondo; dentro hay texto blanco.
        let (tx, ty) = (w - 10 - (cw * 0.5) as u32, h - 10 - (chh * 0.5) as u32);
        assert!(px(tx + 30, ty + 4)[0] < 200, "fondo de la cuenta atrás: {:?}", px(tx + 30, ty + 4));
        assert!(white(tx, ty, w - 10, h - 10) > 50, "texto de la cuenta atrás");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Fundido cruzado y fundido a negro: color a mitad de transición, con
    /// una fuente de la escena entrante solapada que no debe transparentarse.
    #[test]
    fn transitions_mix_both_scenes() {
        let Ok(mut gpu) = GpuCompositor::new() else {
            eprintln!("sin GPU con Vulkan: prueba omitida");
            return;
        };
        let (w, h) = (64u32, 36u32);
        let mut from = Scene::new("azul");
        from.sources.push(Source::new("fondo", SourceKind::Color { rgb: 0x0000FF }, (w, h)));
        let mut to = Scene::new("roja");
        to.sources.push(Source::new("fondo", SourceKind::Color { rgb: 0xFF0000 }, (w, h)));
        to.sources.push(Source::new("encima", SourceKind::Color { rgb: 0xFF0000 }, (w, h)));
        let px = |out: &[u8]| [out[2], out[1], out[0]]; // R, G, B del primer píxel
        let at = |gpu: &mut GpuCompositor, t: f32, kind| px(&gpu.pixels(&to, Some((&from, t, kind)), Canvas::Main, w, h, &Frames::default()).unwrap());

        let mid = at(&mut gpu, 0.5, TransitionKind::Fade);
        assert!(mid[0].abs_diff(128) <= 3 && mid[2].abs_diff(127) <= 3 && mid[1] == 0, "mitad del fundido: {mid:?}");
        let start = at(&mut gpu, 0.0, TransitionKind::Fade);
        assert_eq!(start, [0, 0, 255], "al empezar, la saliente");
        let quarter = at(&mut gpu, 0.25, TransitionKind::FadeToBlack);
        assert!(quarter[0] == 0 && quarter[2].abs_diff(128) <= 3, "a negro, a medias: {quarter:?}");
        assert_eq!(at(&mut gpu, 0.5, TransitionKind::FadeToBlack), [0, 0, 0], "en negro a mitad");
        let late = at(&mut gpu, 0.75, TransitionKind::FadeToBlack);
        assert!(late[2] == 0 && late[0].abs_diff(128) <= 3, "desde negro, a medias: {late:?}");
        assert_eq!(px(&gpu.pixels(&to, None, Canvas::Main, w, h, &Frames::default()).unwrap()), [255, 0, 0], "sin transición, la entrante");
    }

    /// Mensaje del chat: tarjeta abajo a la izquierda de su rectángulo, con
    /// la inicial en el círculo, un emoji y el texto partido en líneas.
    #[test]
    fn chat_card_sits_at_the_bottom_left() {
        let Ok(mut gpu) = GpuCompositor::new() else {
            eprintln!("sin GPU con Vulkan: prueba omitida");
            return;
        };
        let (w, h) = (960u32, 540u32);
        let mut emote = Vec::new();
        image::RgbaImage::from_pixel(28, 28, image::Rgba([255, 200, 0, 255]))
            .write_to(&mut std::io::Cursor::new(&mut emote), image::ImageFormat::Png)
            .unwrap();
        let text = "Hola Joelive :) este mensaje es largo y tiene que partirse en varias líneas dentro de la tarjeta";
        let at = text.find(":)").unwrap();
        let message = crate::config::ChatHighlight {
            key: 7,
            name: "joedoe".into(),
            color: 0x9146FF,
            text: text.into(),
            emotes: vec![(at..at + 2, std::sync::Arc::new(emote))],
            ..Default::default()
        };
        let mut scene = Scene::new("chat");
        scene.sources.push(Source::new("fondo", SourceKind::Color { rgb: 0x2E7D32 }, (w, h)));
        let mut chat = Source::new("chat", SourceKind::Chat(crate::config::ChatOverlayStyle::default()), (w, h));
        (chat.x, chat.y, chat.w, chat.h) = (40.0, 100.0, 560.0, 400.0);
        scene.sources.push(chat);
        let frames = Frames {
            chat: Some(super::super::core::ShownChat {
                message: std::sync::Arc::new(message),
                pose: super::super::core::ChatPose { drop: 0.0, opacity: 1.0 },
                current: true,
            }),
            ..Frames::default()
        };
        let out = gpu.pixels(&scene, None, Canvas::Main, w, h, &frames).unwrap();
        if let Some(png) = std::env::var_os("JOELIVE_TEST_PNG") {
            let rgba: Vec<u8> = out.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
            image::RgbaImage::from_raw(w, h, rgba).unwrap().save(png).unwrap();
        }
        let (x, y, cw, chh) = gpu.chat_rect.expect("la tarjeta está colocada");
        assert_eq!(x, 40.0, "pegada a la izquierda");
        assert!((y + chh - 500.0).abs() < 0.5, "pegada abajo: {y} + {chh}");
        assert!(cw <= 560.0 && chh > 150.0, "partida en varias líneas: {cw}×{chh}");
        let px = |x: u32, y: u32| {
            let at = ((y * w + x) * 4) as usize;
            [out[at + 2], out[at + 1], out[at]]
        };
        let middle = px((x + 10.0) as u32, (y + chh / 2.0) as u32);
        assert!(middle.iter().all(|c| *c < 60), "fondo oscuro de la tarjeta: {middle:?}");
        let yellow = (y as u32..(y + chh) as u32)
            .flat_map(|py| (x as u32..(x + cw) as u32).map(move |px| (px, py)))
            .filter(|&(a, b)| { let [r, g, bl] = px(a, b); r > 240 && g > 180 && g < 220 && bl < 30 })
            .count();
        assert!(yellow > 300, "el emoji se ve ({yellow} píxeles)");
    }

    #[test]
    fn twitch_alert_card_is_centered_and_test_alerts_follow_the_filter() {
        let Ok(mut gpu) = GpuCompositor::new() else { return };
        let (w, h) = (960u32, 540u32);
        let alert = crate::config::TwitchAlert {
            key: 3,
            event: crate::config::TwitchAlertEvent::Subscription,
            name: "joedoe".into(),
            color: 0xFF4500,
            title: "Suscripción de nivel 1 · 5 meses".into(),
            text: "¡Gracias por los directos!".into(),
            ..Default::default()
        };
        let mut scene = Scene::new("alertas");
        scene.sources.push(Source::new("fondo", SourceKind::Color { rgb: 0x2E7D32 }, (w, h)));
        let style = crate::config::TwitchAlertStyle::default();
        let mut source = Source::new("alertas", SourceKind::TwitchAlerts(style), (w, h));
        (source.x, source.y, source.w, source.h) = (0.0, 0.0, w as f32, h as f32);
        scene.sources.push(source);
        let shown = |alert: crate::config::TwitchAlert| super::super::core::Shown {
            message: std::sync::Arc::new(alert),
            pose: super::super::core::ChatPose { drop: 0.0, opacity: 1.0 },
            current: true,
        };
        let frames = Frames { alert: Some(shown(alert.clone())), ..Frames::default() };
        let out = gpu.pixels(&scene, None, Canvas::Main, w, h, &frames).unwrap();
        if let Some(png) = std::env::var_os("JOELIVE_TEST_PNG") {
            let rgba: Vec<u8> = out.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
            image::RgbaImage::from_raw(w, h, rgba).unwrap().save(png).unwrap();
        }
        let px = |out: &[u8], x: u32, y: u32| {
            let at = ((y * w + x) * 4) as usize;
            [out[at + 2], out[at + 1], out[at]]
        };
        let green = [0x2E, 0x7D, 0x32];
        assert_eq!(px(&out, 5, 5), green, "la esquina queda libre");
        assert_ne!(px(&out, w / 2, h / 2), green, "la tarjeta está en el centro");
        // Si el estilo no muestra suscripciones, no sale (salvo que sea de prueba).
        let SourceKind::TwitchAlerts(style) = &mut scene.sources[1].kind else { unreachable!() };
        style.subscriptions = false;
        let out = gpu.pixels(&scene, None, Canvas::Main, w, h, &frames).unwrap();
        assert_eq!(px(&out, w / 2, h / 2), green, "oculta por el filtro");
        let test = Frames { alert: Some(shown(crate::config::TwitchAlert { test: true, ..alert })), ..Frames::default() };
        let out = gpu.pixels(&scene, None, Canvas::Main, w, h, &test).unwrap();
        assert_ne!(px(&out, w / 2, h / 2), green, "la de prueba se ve siempre");
    }

    #[test]
    fn chat_feed_shows_samples_off_air_and_slides_new_messages_in() {
        use crate::config::{ChatFeed, ChatHighlight, ChatMessage, Platform};
        let Ok(mut gpu) = GpuCompositor::new() else { return };
        let (w, h) = (1280u32, 720u32);
        let mut scene = Scene::new("chat");
        scene.sources.push(Source::new("fondo", SourceKind::Color { rgb: 0x2E7D32 }, (w, h)));
        // Los cuatro estilos, uno al lado del otro.
        for (ix, (_, preset)) in ChatFeed::PRESETS.into_iter().enumerate() {
            let mut feed = Source::new("chat", SourceKind::ChatFeed(ChatFeed::default().with_preset(preset)), (w, h));
            feed.id = 100 + ix as u64;
            (feed.x, feed.y, feed.w, feed.h) = (20.0 + ix as f32 * 315.0, 40.0, 300.0, 640.0);
            scene.sources.push(feed);
        }
        let px = |out: &[u8], x: u32, y: u32| {
            let at = ((y * w + x) * 4) as usize;
            [out[at + 2], out[at + 1], out[at]]
        };
        let green = [0x2E, 0x7D, 0x32];
        let changed = |out: &[u8], x0: u32| (x0..x0 + 300).flat_map(|x| (40..680).map(move |y| (x, y))).filter(|&(x, y)| px(out, x, y) != green).count();
        let empty = Frames::default();
        let out = gpu.pixels(&scene, None, Canvas::Main, w, h, &empty).unwrap();
        if let Some(png) = std::env::var_os("JOELIVE_TEST_FEED_PNG") {
            let rgba: Vec<u8> = out.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
            image::RgbaImage::from_raw(w, h, rgba).unwrap().save(png).unwrap();
        }
        for ix in 0..4 {
            assert!(changed(&out, 20 + ix * 315) > 2000, "estilo {ix}: se ven los de ejemplo");
        }
        // En directo, los de ejemplo no salen (el panel del estilo 1 sí).
        let live = Frames { live: true, ..Frames::default() };
        let out = gpu.pixels(&scene, None, Canvas::Main, w, h, &live).unwrap();
        assert_eq!(changed(&out, 20), 0, "sin ejemplos en directo");
        // Un mensaje de verdad aparece; uno nuevo entra deslizándose desde abajo.
        let msg = |key: u64, text: &str| ChatMessage {
            platform: Platform::Twitch,
            content: std::sync::Arc::new(ChatHighlight { key, name: "joedoe".into(), color: 0x9146FF, text: text.into(), ..Default::default() }),
        };
        std::thread::sleep(FEED_STEP);
        let one = Frames { live: true, messages: Arc::new(vec![msg(1, "hola")]), ..Frames::default() };
        let out = gpu.pixels(&scene, None, Canvas::Main, w, h, &one).unwrap();
        assert!(changed(&out, 20) > 500, "el mensaje se ve");
        std::thread::sleep(FEED_STEP);
        let two = Frames { live: true, messages: Arc::new(vec![msg(1, "hola"), msg(2, "¿qué tal?")]), ..Frames::default() };
        gpu.pixels(&scene, None, Canvas::Main, w, h, &two).unwrap();
        let feed = &gpu.feeds[&(100, Canvas::Main)];
        assert!(feed.entering > 0.0 && feed.entrance() < 1.0, "el nuevo está entrando");
        assert_eq!(feed.keys, vec![2, 1]);
    }

    #[test]
    fn visualizer_bars_follow_the_sound() {
        let Ok(mut gpu) = GpuCompositor::new() else { return };
        let (w, h) = (640u32, 360u32);
        let mut scene = Scene::new("música");
        let v = crate::config::Visualizer { bars: 8, rgb: 0xFF0000, end_rgb: 0x0000FF, ..Default::default() };
        let mut source = Source::new("barras", SourceKind::Visualizer(v), (w, h));
        source.set_rect((0.0, 160.0, 640.0, 200.0));
        scene.sources.push(source);
        let mut levels = [0.0; crate::engine::spectrum::BANDS];
        levels[..12].fill(1.0);
        levels[84..].fill(0.5);
        let frames = Frames { spectrum: Some(levels), ..Frames::default() };
        let out = gpu.pixels(&scene, None, Canvas::Main, w, h, &frames).unwrap();
        // BGR en el centro de la barra `i`.
        let at = |out: &[u8], i: u32, y: u32| {
            let p = ((y * w + i * 80 + 40) * 4) as usize;
            [out[p], out[p + 1], out[p + 2]]
        };
        assert_eq!(at(&out, 0, 165), [0, 0, 255], "graves a tope, en rojo");
        assert_eq!(at(&out, 7, 355), [255, 0, 0], "agudos en azul");
        assert_eq!(at(&out, 7, 240), [0, 0, 0], "sólo hasta la mitad");
        assert_eq!(at(&out, 3, 340), [0, 0, 0], "las demás, abajo");
        assert_ne!(at(&out, 3, 358), [0, 0, 0], "queda la línea");
        let Some(SourceKind::Visualizer(v)) = scene.sources.first_mut().map(|s| &mut s.kind) else { unreachable!() };
        v.style = crate::config::VisualizerStyle::Centered;
        let out = gpu.pixels(&scene, None, Canvas::Main, w, h, &frames).unwrap();
        assert_eq!(at(&out, 7, 355), [0, 0, 0], "desde el centro");
        assert_ne!(at(&out, 7, 260), [0, 0, 0]);
    }

    #[test]
    fn lower_third_slides_out_when_hidden_and_back_in_when_shown() {
        let Ok(mut gpu) = GpuCompositor::new() else { return };
        let (w, h) = (1280u32, 720u32);
        let mut scene = Scene::new("rótulo");
        scene.sources.push(Source::new("fondo", SourceKind::Color { rgb: 0x2E7D32 }, (w, h)));
        let third = crate::config::LowerThird { title: "Jose Vera".into(), subtitle: "Haciendo Joelive en Rust".into(), ..Default::default() };
        scene.sources.push(Source::new("rótulo", SourceKind::LowerThird(third), (w, h)));
        let green = [0x2E, 0x7D, 0x32];
        // Lo más a la izquierda y a la derecha que se pinta en la fila del medio del rótulo.
        let span = |gpu: &mut GpuCompositor, scene: &Scene| -> Option<(u32, u32)> {
            let out = gpu.pixels(scene, None, Canvas::Main, w, h, &Frames::default()).unwrap();
            if let Some(png) = std::env::var_os("JOELIVE_TEST_THIRD_PNG") {
                let rgba: Vec<u8> = out.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
                image::RgbaImage::from_raw(w, h, rgba).unwrap().save(png).unwrap();
            }
            let y = h - 48 - 40;
            let xs: Vec<u32> = (0..w).filter(|&x| {
                let at = ((y * w + x) * 4) as usize;
                [out[at + 2], out[at + 1], out[at]] != green
            }).collect();
            Some((*xs.first()?, *xs.last()?))
        };
        let (left, right) = span(&mut gpu, &scene).expect("se ve en reposo");
        assert!(left >= 40 && left <= 50 && right > 300, "abajo a la izquierda: {left}..{right}");
        // Oculto: a medias está más a la izquierda; al acabar, no está.
        scene.sources[1].visible = false;
        span(&mut gpu, &scene);
        std::thread::sleep(THIRD_OUT / 2);
        let (_, moving) = span(&mut gpu, &scene).expect("aún sale");
        assert!(moving < right, "se va hacia la izquierda: {moving} < {right}");
        std::thread::sleep(THIRD_OUT);
        assert_eq!(span(&mut gpu, &scene), None, "fuera");
        // Visible otra vez: entra y acaba en su sitio.
        scene.sources[1].visible = true;
        span(&mut gpu, &scene);
        std::thread::sleep(THIRD_IN + std::time::Duration::from_millis(50));
        assert_eq!(span(&mut gpu, &scene), Some((left, right)), "de vuelta en su sitio");
    }

    #[test]
    fn move_transition_slides_a_shared_source() {
        let Ok(mut gpu) = GpuCompositor::new() else { return };
        let (w, h) = (640u32, 360u32);
        let scene = |x: f32| {
            let mut scene = Scene::new("s");
            let mut s = Source::new("cuadro", SourceKind::Color { rgb: 0xFF0000 }, (w, h));
            (s.x, s.y, s.w, s.h) = (x, 130.0, 100.0, 100.0);
            scene.sources.push(s);
            scene
        };
        let (from, to) = (scene(0.0), scene(540.0));
        let red_at = |out: &[u8], x: u32| out[((180 * w + x) * 4 + 2) as usize] > 200;
        let mid = gpu.pixels(&to, Some((&from, 0.5, TransitionKind::Move)), Canvas::Main, w, h, &Frames::default()).unwrap();
        assert!(red_at(&mid, 320), "a mitad, en el centro");
        assert!(!red_at(&mid, 50) && !red_at(&mid, 590), "ni en el principio ni en el final");
        let start = gpu.pixels(&to, Some((&from, 0.0, TransitionKind::Move)), Canvas::Main, w, h, &Frames::default()).unwrap();
        assert!(red_at(&start, 50) && !red_at(&start, 590), "empieza donde estaba");
    }

    /// Con «Quitar el fondo», la cámara se pinta recortada (lo transparente deja
    /// ver lo de debajo); sin él, tal cual.
    #[test]
    fn camera_without_background_uses_the_cutout() {
        let Ok(mut gpu) = GpuCompositor::new() else { return };
        let (w, h) = (64u32, 36u32);
        let solid = |bgra: [u8; 4]| super::super::capture::Frame {
            width: 16,
            height: 9,
            bgra: std::sync::Arc::new(bgra.repeat(16 * 9)),
        };
        let mut scene = Scene::new("s");
        scene.sources.push(Source::new("fondo", SourceKind::Color { rgb: 0x00FF00 }, (w, h)));
        let mut camera = Source::new("cámara", SourceKind::Camera { device_id: "cam".into() }, (w, h));
        (camera.x, camera.y, camera.w, camera.h) = (0.0, 0.0, w as f32, h as f32);
        scene.sources.push(camera);
        let mut frames = Frames::default();
        frames.cameras.insert("cam".into(), solid([0, 0, 255, 255]));
        frames.cutouts.insert("cam".into(), Cutout { person: solid([0, 0, 0, 0]), background: Some(solid([255, 0, 0, 255])) });
        let green_at_center = |out: &[u8]| {
            let at = ((18 * w + 32) * 4) as usize;
            out[at + 1] > 200 && out[at + 2] < 50
        };
        let out = gpu.pixels(&scene, None, Canvas::Main, w, h, &frames).unwrap();
        assert!(!green_at_center(&out), "sin el efecto, la cámara tapa el fondo");
        scene.sources[1].effects.remove_background = true;
        let out = gpu.pixels(&scene, None, Canvas::Main, w, h, &frames).unwrap();
        assert!(green_at_center(&out), "con el efecto, se ve lo de debajo");
        scene.sources[1].effects.blur_background = true;
        let out = gpu.pixels(&scene, None, Canvas::Main, w, h, &frames).unwrap();
        assert!(out[((18 * w + 32) * 4) as usize] > 200, "al desenfocar, detrás de la persona sale su fondo");
    }

    /// Cada efecto se ve en el lienzo.
    #[test]
    fn source_effects_change_the_picture() {
        use crate::config::Look;
        let Ok(mut gpu) = GpuCompositor::new() else { return };
        let (w, h) = (320u32, 180u32);
        // Mitad izquierda azul oscuro y mitad derecha naranja.
        let bgra: Vec<u8> = (0..160 * 90).flat_map(|i| if i % 160 < 80 { [120, 40, 20, 255] } else { [30, 130, 220, 255] }).collect();
        let frame = super::super::capture::Frame { width: 160, height: 90, bgra: Arc::new(bgra) };
        let mut camera = Source::new("cámara", SourceKind::Camera { device_id: "cam".into() }, (w, h));
        (camera.x, camera.y, camera.w, camera.h) = (80.0, 45.0, 160.0, 90.0);
        let mut frames = Frames::default();
        frames.cameras.insert("cam".into(), frame);
        let mut draw = |edit: &dyn Fn(&mut Effects)| {
            let mut scene = Scene::new("s");
            scene.sources.push(Source::new("fondo", SourceKind::Color { rgb: 0x00FF00 }, (w, h)));
            let mut camera = camera.clone();
            edit(&mut camera.effects);
            scene.sources.push(camera);
            let out = gpu.pixels(&scene, None, Canvas::Main, w, h, &frames).unwrap();
            move |x: u32, y: u32| -> [i32; 3] {
                let at = ((y * w + x) * 4) as usize;
                // RGB.
                [out[at + 2], out[at + 1], out[at]].map(i32::from)
            }
        };
        let (blue, orange, green) = ([20, 40, 120], [220, 130, 30], [0, 255, 0]);
        let near = |a: [i32; 3], b: [i32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 6);
        let plain = draw(&|_| {});
        assert!(near(plain(100, 90), blue) && near(plain(220, 90), orange) && near(plain(82, 47), blue));
        let mirror = draw(&|fx| fx.mirror = true);
        assert!(near(mirror(100, 90), orange) && near(mirror(220, 90), blue));
        // El círculo mide 90 de alto, en el centro: sus lados y esquinas dejan ver el fondo.
        let circle = draw(&|fx| fx.mask = Mask::Circle);
        assert!(near(circle(90, 90), green) && near(circle(118, 48), green) && near(circle(140, 90), blue));
        let rounded = draw(&|fx| (fx.mask, fx.radius) = (Mask::Rounded, 30.0));
        assert!(near(rounded(82, 47), green) && near(rounded(82, 90), blue));
        let border = draw(&|fx| (fx.border_width, fx.border_rgb) = (8.0, 0xFF00FF));
        assert!(near(border(84, 90), [255, 0, 255]) && near(border(100, 90), blue));
        let shadow = draw(&|fx| fx.shadow = true);
        assert!(shadow(160, 139)[1] < 200 && near(shadow(100, 90), blue) && near(shadow(10, 10), green));
        let bright = draw(&|fx| fx.brightness = 0.6);
        assert!(bright(100, 90)[2] > 150, "{:?}", bright(100, 90));
        let flat = draw(&|fx| fx.saturation = -1.0);
        let gray = |c: [i32; 3]| (c[0] - c[1]).abs() <= 2 && (c[1] - c[2]).abs() <= 2;
        assert!(gray(flat(220, 90)));
        let warm = draw(&|fx| fx.temperature = 1.0);
        assert!(warm(100, 90)[2] < 110 && warm(100, 90)[0] > 21);
        assert!(gray(draw(&|fx| fx.look = Look::BlackWhite)(220, 90)));
        // Viñeta: el centro igual, las esquinas más oscuras.
        let vignette = draw(&|fx| fx.vignette = 1.0);
        assert!(near(vignette(120, 90), plain(120, 90)) && vignette(84, 49)[2] < 80, "{:?}", vignette(84, 49));
        // Nitidez: lo liso no cambia; junto al corte entre colores, sí.
        let sharp = draw(&|fx| fx.sharpen = 1.0);
        assert!(near(sharp(100, 90), blue) && near(sharp(220, 90), orange));
        assert!((155..166).any(|x| !near(sharp(x, 90), plain(x, 90))));
        // Croma: el color elegido deja ver el fondo; el otro sigue ahí.
        let keyed = draw(&|fx| (fx.chroma, fx.chroma_rgb) = (true, 0x142878));
        assert!(near(keyed(100, 90), green) && near(keyed(220, 90), orange), "{:?} {:?}", keyed(100, 90), keyed(220, 90));
        // Borde animado: el mismo borde, pero no de un solo tono.
        let ring = draw(&|fx| (fx.border_width, fx.border_rgb, fx.border_animated) = (8.0, 0xFF00FF, true));
        assert!(near(ring(100, 90), blue) && !near(ring(84, 90), blue));
        assert!(!near(ring(84, 90), ring(236, 90)) || !near(ring(160, 49), ring(160, 131)));
        for look in Look::ALL.into_iter().skip(1) {
            let styled = draw(&|fx| fx.look = look);
            assert!((80..240).step_by(5).any(|x| !near(styled(x, 90), plain(x, 90))), "{look:?} no cambia nada");
            assert!(near(styled(70, 90), green), "{look:?} se sale de la fuente");
        }
    }

    /// Sin cambios no se vuelve a leer nada, y el preview sale a su tamaño.
    #[test]
    fn reuses_the_canvas_until_something_changes() {
        let Ok(mut gpu) = GpuCompositor::new() else {
            eprintln!("sin GPU: prueba omitida");
            return;
        };
        let size = (640, 360);
        let mut scene = Scene::new("test");
        scene.sources.push(Source::new("fondo", SourceKind::Color { rgb: 0x204080 }, size));
        scene.sources.push(Source::new("vídeo", SourceKind::Video { path: "x".into(), looping: true, muted: true }, size));
        let id = scene.sources[1].id;
        let frame = |b: u8| Frame { width: 2, height: 2, bgra: Arc::new([b, 0, 0, 255].repeat(4)) };
        let mut frames = Frames::default();
        frames.videos.insert(id, frame(200));
        let small = Want { full: false, preview: Some((320, 180)) };
        let mut read = |scene: &Scene, frames: &Frames, want| gpu.compose(scene, None, Canvas::Main, size, frames, want).unwrap();

        let first = read(&scene, &frames, small);
        assert!(first.full.is_none(), "sin emitir no se lee entero");
        let preview = first.preview.unwrap();
        assert_eq!((preview.width(), preview.height()), (320, 180));
        // El vídeo es cuadrado: se mira en el centro.
        let center = |p: &PixelBuffer| p.bgra()[(90 * 320 + 160) * 4..][..4].to_vec();
        assert_eq!(center(&preview), [200, 0, 0, 255]);
        assert!(read(&scene, &frames, small).preview.unwrap().same(&preview), "nada ha cambiado");

        // Al empezar a emitir se pide entero, aunque la escena siga igual.
        let both = read(&scene, &frames, Want { full: true, ..small });
        let full = both.full.unwrap();
        assert_eq!(full.len(), 640 * 360 * 4);
        assert!(Arc::ptr_eq(&read(&scene, &frames, Want { full: true, preview: None }).full.unwrap(), &full));

        // Otro fotograma, u otra posición, sí se pintan.
        frames.videos.insert(id, frame(100));
        let next = read(&scene, &frames, small).preview.unwrap();
        assert_eq!(center(&next), [100, 0, 0, 255]);
        scene.sources[1].visible = false;
        let next = read(&scene, &frames, small).preview.unwrap();
        assert_eq!(center(&next), [0x80, 0x40, 0x20, 255]);
    }

    /// Cada lienzo tiene su tamaño, sus posiciones y su propia memoria: pintar
    /// uno no obliga a repintar el otro.
    #[test]
    fn main_and_vertical_canvases_live_side_by_side() {
        let Ok(mut gpu) = GpuCompositor::new() else {
            eprintln!("sin GPU: prueba omitida");
            return;
        };
        let (main, vertical) = ((640, 360), (360, 640));
        let mut scene = Scene::new("test");
        let mut source = Source::new("color", SourceKind::Color { rgb: 0xFF0000 }, main);
        source.set_rect((0.0, 0.0, 320.0, 360.0));
        // En vertical, sólo la mitad de abajo.
        let mut layout = source.layout(Canvas::Main);
        (layout.x, layout.y, layout.w, layout.h) = (0.0, 320.0, 360.0, 320.0);
        source.set_layout(Canvas::Vertical, layout);
        scene.sources.push(source);
        let frames = Frames::default();
        let want = Want { full: true, preview: Some((180, 320)) };
        let px = |out: &[u8], w: usize, x: usize, y: usize| out[(y * w + x) * 4..][..3].to_vec();
        let red = vec![0, 0, 255];

        let h = gpu.compose(&scene, None, Canvas::Main, main, &frames, want).unwrap();
        let v = gpu.compose(&scene, None, Canvas::Vertical, vertical, &frames, want).unwrap();
        let (h_full, v_full) = (h.full.unwrap(), v.full.unwrap());
        assert_eq!((h_full.len(), v_full.len()), (640 * 360 * 4, 360 * 640 * 4));
        assert_eq!((px(&h_full, 640, 100, 100), px(&h_full, 640, 500, 100)), (red.clone(), vec![0, 0, 0]));
        assert_eq!((px(&v_full, 360, 100, 100), px(&v_full, 360, 100, 500)), (vec![0, 0, 0], red.clone()));
        let preview = v.preview.unwrap();
        assert_eq!((preview.width(), preview.height()), (180, 320));
        assert_eq!(preview.bgra()[(250 * 180 + 50) * 4..][..3], red[..]);

        // Sin cambios, cada uno devuelve lo suyo sin volver a leerlo.
        let again = gpu.compose(&scene, None, Canvas::Main, main, &frames, want).unwrap();
        assert!(Arc::ptr_eq(&again.full.unwrap(), &h_full));
        let again = gpu.compose(&scene, None, Canvas::Vertical, vertical, &frames, want).unwrap();
        assert!(Arc::ptr_eq(&again.full.unwrap(), &v_full));

        // Un fundido cruzado en cada lienzo mezcla sus dos escenas.
        let mut blue = Scene::new("azul");
        blue.sources.push(Source::new("azul", SourceKind::Color { rgb: 0x0000FF }, main));
        let whole = crate::config::Layout { w: 360.0, h: 640.0, ..blue.sources[0].layout(Canvas::Main) };
        blue.sources[0].set_layout(Canvas::Vertical, whole);
        let mid = gpu.compose(&blue, Some((&scene, 0.5, TransitionKind::Fade)), Canvas::Vertical, vertical, &frames, want).unwrap();
        let mixed = px(&mid.full.unwrap(), 360, 100, 500);
        assert!(mixed[0] > 90 && mixed[2] > 90, "{mixed:?}");

        // Al soltar el vertical, el principal sigue como estaba.
        gpu.release(Canvas::Vertical);
        let again = gpu.compose(&scene, None, Canvas::Main, main, &frames, want).unwrap();
        assert!(Arc::ptr_eq(&again.full.unwrap(), &h_full));
    }
}
