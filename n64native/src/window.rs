//! Fenêtre native : affiche la dernière image du VI, lit le clavier et les manettes.
//! Le jeu tourne sur son propre fil ; il partage avec la fenêtre la carte graphique (wgpu) et l'état ci-dessous.

use crate::pif;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

/// Image à afficher : une cible du rendu GPU (texture, partie visible) ou une image lue en RDRAM.
pub enum Image {
    /// Texture, premier point visible, largeur et hauteur visibles (à l'échelle du rendu), image en 16:9.
    Gpu(wgpu::Texture, [u32; 2], u32, u32, bool),
    Cpu(Vec<u8>, u32, u32),
}

pub struct Shared {
    /// Manette 1 : boutons | x << 16 | y << 24.
    pub pad: AtomicU32,
    /// Dernière image, et la correction gamma demandée au VI par le jeu.
    pub image: Mutex<Option<(Image, bool)>>,
    pub gpu: OnceLock<(wgpu::Device, wgpu::Queue)>,
    pub quit: AtomicBool,
    /// Prévenue par le fil du jeu à chaque nouvelle image.
    pub fenetre: OnceLock<Arc<Window>>,
}

/// Réglages modifiables en jeu (menu pause), lus par le rendu et la fenêtre.
pub struct Opts {
    pub echelle: AtomicU32,
    pub large: AtomicBool,
    /// Filtrage des textures : 0 console (3 points), 1 lissées (4 points), 2 nettes.
    pub textures: AtomicU32,
    /// Mise à l'échelle de l'image jusqu'à la fenêtre : lissée ou nette.
    pub lisse: AtomicBool,
    pub pause: AtomicBool,
    /// Accessoire branché dans la manette : Rumble Pak au lieu du Controller Pak.
    pub rumble: AtomicBool,
    /// Moteur du Rumble Pak allumé par le jeu.
    pub vibre: AtomicBool,
}

pub static OPTS: Opts = Opts { echelle: AtomicU32::new(2), large: AtomicBool::new(false), textures: AtomicU32::new(0), lisse: AtomicBool::new(true), pause: AtomicBool::new(false), rumble: AtomicBool::new(false), vibre: AtomicBool::new(false) };

/// Réglages de départ, donnés par le lanceur (variables d'environnement).
pub fn init_opts() {
    let v = |k: &str| std::env::var(k).ok().and_then(|s| s.parse::<u32>().ok());
    OPTS.echelle.store(v("N64_SCALE").unwrap_or(2).clamp(1, 8), Ordering::Relaxed);
    OPTS.large.store(v("N64_LARGE") == Some(1), Ordering::Relaxed);
    OPTS.textures.store(v("N64_TEXTURES").unwrap_or(0).min(2), Ordering::Relaxed);
    OPTS.lisse.store(v("N64_FILTRE") != Some(0), Ordering::Relaxed);
    OPTS.rumble.store(v("N64_RUMBLE") == Some(1), Ordering::Relaxed);
}

pub static SHARED: Shared = Shared { pad: AtomicU32::new(0), image: Mutex::new(None), gpu: OnceLock::new(), quit: AtomicBool::new(false), fenetre: OnceLock::new() };

const SHADER: &str = r#"
struct P { uv: vec4<f32>, gamma: vec4<f32> };
@group(0) @binding(0) var t: texture_2d<f32>;
@group(0) @binding(1) var s: sampler;
@group(0) @binding(2) var<uniform> p: P;
struct O { @builtin(position) p: vec4<f32>, @location(0) uv: vec2<f32> };
@vertex fn vs(@builtin(vertex_index) i: u32) -> O {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: O;
    o.p = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    o.uv = uv;
    return o;
}
@fragment fn fs(o: O) -> @location(0) vec4<f32> {
    let c = textureSampleLevel(t, s, o.uv * p.uv.xy + p.uv.zw, 0.0).rgb;
    return vec4<f32>(select(c, sqrt(c), p.gamma.x > 0.0), 1.0);
}
"#;

/// Carte graphique ouverte, et la surface de la fenêtre s'il y en a une.
pub struct Carte {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub surface: Option<wgpu::Surface<'static>>,
}

/// Première interface graphique qui marche : Vulkan, Direct3D 12, OpenGL, puis le rendu logiciel. Une seule est
/// ouverte à la fois (les ouvrir toutes double le temps de démarrage), et un pilote ancien ou abîmé n'empêche pas de jouer.
/// `econome` : la carte qui consomme le moins (lanceur). N64_RENDU=vulkan|dx12|gl impose l'interface, N64_LOGICIEL=1 le rendu logiciel.
pub fn carte(fenetre: Option<&Arc<Window>>, econome: bool) -> Option<Carte> {
    use wgpu::{Backends, PowerPreference};
    let voulu = std::env::var("N64_RENDU").unwrap_or_default();
    let logiciel = std::env::var("N64_LOGICIEL").as_deref() == Ok("1");
    let essai = |b: Backends, logiciel: bool| -> Option<Carte> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends: b, ..wgpu::InstanceDescriptor::new_without_display_handle() });
        let surface = match fenetre {
            Some(f) => Some(instance.create_surface(f.clone()).ok()?),
            None => None,
        };
        let power_preference = if econome { PowerPreference::LowPower } else { PowerPreference::HighPerformance };
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference, compatible_surface: surface.as_ref(), force_fallback_adapter: logiciel, ..Default::default() })).ok()?;
        let i = adapter.get_info();
        if !logiciel && i.device_type == wgpu::DeviceType::Cpu {
            return None;
        }
        // Limites de la carte elle-même : les vieilles cartes refusent les limites par défaut de wgpu.
        match block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_features: adapter.features() & wgpu::Features::DEPTH_CLIP_CONTROL, required_limits: adapter.limits(), ..Default::default() })) {
            Ok((device, queue)) => {
                eprintln!("[rendu] {} ({:?})", i.name, i.backend);
                Some(Carte { instance, adapter, device, queue, surface })
            }
            Err(e) => {
                eprintln!("[rendu] {} ({:?}) refusée : {e}", i.name, i.backend);
                None
            }
        }
    };
    let ordre: Vec<Backends> = [("vulkan", Backends::VULKAN), ("dx12", Backends::DX12), ("gl", Backends::GL)].into_iter().filter(|(n, _)| voulu.is_empty() || voulu == *n).map(|(_, b)| b).collect();
    let vraie = if logiciel { None } else { ordre.iter().find_map(|&b| essai(b, false)) };
    vraie.or_else(|| [Backends::DX12, Backends::VULKAN, Backends::GL].into_iter().find_map(|b| essai(b, true)))
}

/// Message à l'écran : le programme n'a pas de console, une erreur au démarrage serait invisible.
pub fn alerte(texte: &str) {
    eprintln!("{texte}");
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn MessageBoxW(h: usize, texte: *const u16, titre: *const u16, genre: u32) -> i32;
        }
        let w = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        unsafe { MessageBoxW(0, w(texte).as_ptr(), w("ultranative").as_ptr(), 0x10) };
    }
}

pub const SANS_CARTE: &str = "Aucune carte graphique utilisable.\n\nultranative a besoin de Direct3D 12, de Vulkan ou d'OpenGL 3.3. Mets à jour le pilote de ta carte graphique, puis réessaie.";

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}

struct Gpu {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    /// Mise à l'échelle nette puis lissée.
    samplers: [wgpu::Sampler; 2],
    params: wgpu::Buffer,
    cpu: Option<(wgpu::Texture, u32, u32)>,
    egui: egui::Context,
    egui_win: egui_winit::State,
    egui_rend: egui_wgpu::Renderer,
}

impl Gpu {
    fn new(window: Arc<Window>) -> Gpu {
        let Some(Carte { adapter, device, queue, surface: Some(surface), .. }) = carte(Some(&window), false) else {
            alerte(SANS_CARTE);
            std::process::exit(6);
        };
        let size = window.inner_size();
        let mut config = surface.get_default_config(&adapter, size.width.max(1), size.height.max(1)).expect("surface incompatible");
        // Les images du jeu sont déjà en couleurs de l'écran : pas de conversion sRGB à l'écriture.
        config.format = config.format.remove_srgb_suffix();
        config.present_mode = wgpu::PresentMode::AutoVsync;
        surface.configure(&device, &config);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(config.format.into())] }),
            multiview_mask: None,
            cache: None,
        });
        let smp = |f| device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: f, min_filter: f, ..Default::default() });
        let samplers = [smp(wgpu::FilterMode::Nearest), smp(wgpu::FilterMode::Linear)];
        let egui = egui::Context::default();
        crate::pause::polices(&egui);
        let egui_win = egui_winit::State::new(egui.clone(), egui::ViewportId::ROOT, &window, Some(window.scale_factor() as f32), None, None);
        let egui_rend = egui_wgpu::Renderer::new(&device, config.format, Default::default());
        let params = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 32, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        Gpu { window, surface, device, queue, config, pipeline, samplers, params, cpu: None, egui, egui_win, egui_rend }
    }

    fn resize(&mut self, w: u32, h: u32) {
        self.config.width = w.max(1);
        self.config.height = h.max(1);
        self.surface.configure(&self.device, &self.config);
    }

    /// Rectangle 4:3 (16:9 pour une image large) centré dans la fenêtre.
    fn rect(&self, large: bool) -> (f32, f32, f32, f32) {
        let (ww, wh) = (self.config.width as f32, self.config.height as f32);
        let ar = if large { 16.0 } else { 4.0 };
        let k = (ww / ar).min(wh / 3.0);
        let (w, h) = (ar * k, 3.0 * k);
        ((ww - w) / 2.0, (wh - h) / 2.0, w, h)
    }

    fn draw(&mut self, p: &mut crate::pause::Pause, cmd: crate::pause::Cmd) -> crate::pause::Action {
        let mut act = crate::pause::Action::Rien;
        let img = SHARED.image.lock().unwrap().as_ref().map(|(i, gamma)| match i {
            Image::Gpu(t, o, w, h, l) => (Some(t.clone()), None, *o, *w, *h, *l, *gamma),
            Image::Cpu(px, w, h) => (None, Some(px.clone()), [0, 0], *w, *h, false, *gamma),
        });
        let large = img.as_ref().is_some_and(|i| i.5);
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return act;
            }
            _ => return act,
        };
        let view = frame.texture.create_view(&Default::default());
        let mut enc = self.device.create_command_encoder(&Default::default());
        let bind = img.and_then(|(gt, px, [x0, y0], w, h, _, gamma)| {
            let tex = match (gt, px) {
                (Some(t), _) => t,
                (None, Some(px)) => {
                    if !self.cpu.as_ref().is_some_and(|c| c.1 == w && c.2 == h) {
                        let t = self.device.create_texture(&wgpu::TextureDescriptor {
                            label: None,
                            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu::TextureFormat::Rgba8Unorm,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                            view_formats: &[],
                        });
                        self.cpu = Some((t, w, h));
                    }
                    let t = self.cpu.as_ref().unwrap().0.clone();
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo { texture: &t, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                        &px,
                        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
                        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    );
                    t
                }
                _ => return None,
            };
            let uv = [w as f32 / tex.width() as f32, h as f32 / tex.height() as f32, x0 as f32 / tex.width() as f32, y0 as f32 / tex.height() as f32, gamma as u32 as f32, 0.0, 0.0, 0.0];
            self.queue.write_buffer(&self.params, 0, &uv.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
            let tv = tex.create_view(&Default::default());
            Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&tv) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.samplers[OPTS.lisse.load(Ordering::Relaxed) as usize]) },
                    wgpu::BindGroupEntry { binding: 2, resource: self.params.as_entire_binding() },
                ],
            }))
        });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
                ..Default::default()
            });
            if let Some(b) = &bind {
                let (x, y, w, h) = self.rect(large);
                pass.set_viewport(x, y, w, h, 0.0, 1.0);
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, b, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        let mut finies = Default::default();
        if p.ouvert || p.etats.anime() {
            let plein = self.window.fullscreen().is_some();
            let input = self.egui_win.take_egui_input(&self.window);
            let (x, y, w, h) = self.rect(large);
            let k = self.egui_win.egui_ctx().pixels_per_point();
            let image = egui::Rect::from_min_size(egui::pos2(x, y) / k, egui::vec2(w, h) / k);
            let out = self.egui.run_ui(input, |ui| {
                if p.ouvert {
                    act = p.ui(ui.ctx(), cmd, plein);
                }
                p.etats.animer(ui.ctx(), image);
            });
            self.egui_win.handle_platform_output(&self.window, out.platform_output);
            let jobs = self.egui.tessellate(out.shapes, out.pixels_per_point);
            let sd = egui_wgpu::ScreenDescriptor { size_in_pixels: [self.config.width, self.config.height], pixels_per_point: out.pixels_per_point };
            for (id, ds) in &out.textures_delta.set {
                for d in ds {
                    self.egui_rend.update_texture(&self.device, &self.queue, *id, d);
                }
            }
            self.egui_rend.update_buffers(&self.device, &self.queue, &mut enc, &jobs, &sd);
            {
                let pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
                    ..Default::default()
                });
                self.egui_rend.render(&mut pass.forget_lifetime(), &jobs, &sd);
            }
            finies = out.textures_delta.free.clone();
        }
        self.queue.submit([enc.finish()]);
        // Après l'envoi : cette image se sert peut-être encore d'une texture lâchée pendant qu'elle était préparée.
        for id in &finies {
            self.egui_rend.free_texture(id);
        }
        self.queue.present(frame);
        act
    }
}

/// Clavier (positions physiques) → boutons de la manette.
fn key_button(k: KeyCode) -> Option<u16> {
    Some(match k {
        KeyCode::KeyX => pif::A,
        KeyCode::KeyC => pif::B,
        KeyCode::KeyZ | KeyCode::ShiftLeft => pif::Z,
        KeyCode::Enter => pif::START,
        KeyCode::KeyA => pif::L,
        KeyCode::KeyS => pif::R,
        KeyCode::KeyI => pif::CU,
        KeyCode::KeyK => pif::CD,
        KeyCode::KeyJ => pif::CL,
        KeyCode::KeyL => pif::CR,
        KeyCode::KeyT => pif::DU,
        KeyCode::KeyG => pif::DD,
        KeyCode::KeyF => pif::DL,
        KeyCode::KeyH => pif::DR,
        _ => return None,
    })
}

struct App {
    start: Option<Box<dyn FnOnce() + Send>>,
    title: String,
    gpu: Option<Gpu>,
    gilrs: Option<gilrs::Gilrs>,
    keys: u16,
    arrows: [bool; 4],
    pause: crate::pause::Pause,
    /// Commandes du menu reçues depuis la dernière image.
    cmd: crate::pause::Cmd,
    /// Boutons de la manette à l'image précédente (fronts pour le menu).
    prec: u32,
    /// N64_MENU=secondes (essais) : ouvre le menu pause tout seul.
    menu_auto: Option<std::time::Instant>,
    /// Vibration de la manette PC (moteur du Rumble Pak), créée à la première vibration.
    effet: Option<gilrs::ff::Effect>,
    vibre: bool,
}

impl App {
    fn pad(&mut self) {
        let mut buttons = self.keys;
        let (mut x, mut y) = (0i32, 0i32);
        let mut select = false;
        let a = &self.arrows;
        x += (a[3] as i32 - a[2] as i32) * 80;
        y += (a[0] as i32 - a[1] as i32) * 80;
        if let Some(g) = &mut self.gilrs {
            while g.next_event().is_some() {}
            if let Some((_, gp)) = g.gamepads().next() {
                use gilrs::{Axis, Button};
                for (b, n) in [
                    (Button::South, pif::A),
                    (Button::West, pif::B),
                    (Button::East, pif::B),
                    (Button::LeftTrigger2, pif::Z),
                    (Button::Start, pif::START),
                    (Button::LeftTrigger, pif::L),
                    (Button::RightTrigger, pif::R),
                    (Button::RightTrigger2, pif::R),
                    (Button::DPadUp, pif::DU),
                    (Button::DPadDown, pif::DD),
                    (Button::DPadLeft, pif::DL),
                    (Button::DPadRight, pif::DR),
                ] {
                    if gp.is_pressed(b) {
                        buttons |= n;
                    }
                }
                select = gp.is_pressed(Button::Select) || gp.is_pressed(Button::Mode);
                let (rx, ry) = (gp.value(Axis::RightStickX), gp.value(Axis::RightStickY));
                for (on, n) in [(ry > 0.5, pif::CU), (ry < -0.5, pif::CD), (rx < -0.5, pif::CL), (rx > 0.5, pif::CR)] {
                    if on {
                        buttons |= n;
                    }
                }
                let (lx, ly) = (gp.value(Axis::LeftStickX), gp.value(Axis::LeftStickY));
                // Zone morte, puis l'amplitude d'un stick N64 (±80 environ).
                let dz = |v: f32| if v.abs() < 0.12 { 0.0 } else { (v - v.signum() * 0.12) / 0.88 };
                if lx.abs() > 0.12 || ly.abs() > 0.12 {
                    x = (dz(lx) * 80.0).round() as i32;
                    y = (dz(ly) * 80.0).round() as i32;
                }
            }
        }
        // Menu : boutons et stick de la manette en fronts montants (bit 16 : Select/Back, ouvre le menu).
        let mut b = buttons as u32 | (select as u32) << 16;
        for (on, n) in [(y > 40, pif::DU), (y < -40, pif::DD), (x < -40, pif::DL), (x > 40, pif::DR)] {
            if on {
                b |= n as u32;
            }
        }
        let front = b & !self.prec;
        self.prec = b;
        if front & (1 << 16) != 0 {
            self.pause.ouvrir(!self.pause.ouvert);
        } else if self.pause.ouvert {
            let f = |n: u16| front & n as u32 != 0;
            let c = &mut self.cmd;
            c.haut |= f(pif::DU);
            c.bas |= f(pif::DD);
            c.gauche |= f(pif::DL);
            c.droite |= f(pif::DR);
            c.a |= f(pif::A);
            c.b |= f(pif::B) || f(pif::START);
        }
        self.vibrer();
        let v = buttons as u32 | ((x.clamp(-128, 127) as i8 as u8 as u32) << 16) | ((y.clamp(-128, 127) as i8 as u8 as u32) << 24);
        SHARED.pad.store(if self.pause.ouvert { 0 } else { v }, Ordering::Relaxed);
    }
}

impl App {
    /// Le moteur du Rumble Pak fait vibrer les manettes qui le peuvent (arrêté pendant la pause).
    fn vibrer(&mut self) {
        let v = OPTS.vibre.load(Ordering::Relaxed) && !self.pause.ouvert;
        if v == self.vibre {
            return;
        }
        self.vibre = v;
        let Some(g) = &mut self.gilrs else { return };
        if self.effet.is_none() {
            use gilrs::ff::{BaseEffect, BaseEffectType, EffectBuilder, Replay, Ticks};
            let ids: Vec<_> = g.gamepads().filter(|(_, p)| p.is_ff_supported()).map(|(id, _)| id).collect();
            if ids.is_empty() {
                return;
            }
            let long = Replay { play_for: Ticks::from_ms(600_000), ..Default::default() };
            let mut b = EffectBuilder::new();
            for kind in [BaseEffectType::Strong { magnitude: 48_000 }, BaseEffectType::Weak { magnitude: 48_000 }] {
                b.add_effect(BaseEffect { kind, scheduling: long, ..Default::default() });
            }
            self.effet = b.gamepads(&ids).finish(g).ok();
        }
        if let Some(e) = &self.effet {
            let _ = if v { e.play() } else { e.stop() };
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gpu.is_some() {
            return;
        }
        let mut attrs = Window::default_attributes().with_title(self.title.clone()).with_inner_size(winit::dpi::LogicalSize::new(960, 720));
        if std::env::var("N64_PLEIN").as_deref() == Ok("1") {
            attrs = attrs.with_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
        }
        let window = Arc::new(el.create_window(attrs).expect("fenêtre"));
        let _ = SHARED.fenetre.set(window.clone());
        let g = Gpu::new(window);
        let _ = SHARED.gpu.set((g.device.clone(), g.queue.clone()));
        self.gpu = Some(g);
        if let Some(start) = self.start.take() {
            // Pile large : le code recompilé appelle en natif ; les fils N64 ont leurs propres piles.
            std::thread::Builder::new().name("n64".into()).stack_size(256 << 20).spawn(start).expect("fil du jeu");
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, ev: WindowEvent) {
        if self.pause.ouvert {
            if let Some(g) = &mut self.gpu {
                let _ = g.egui_win.on_window_event(&g.window, &ev);
            }
        }
        match ev {
            WindowEvent::CloseRequested => quit(el),
            WindowEvent::Resized(s) => {
                if let Some(g) = &mut self.gpu {
                    g.resize(s.width, s.height);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(k) = event.physical_key else { return };
                let down = event.state == ElementState::Pressed;
                if self.pause.ouvert && down {
                    let c = &mut self.cmd;
                    match k {
                        KeyCode::ArrowUp => c.haut = true,
                        KeyCode::ArrowDown => c.bas = true,
                        KeyCode::ArrowLeft => c.gauche = true,
                        KeyCode::ArrowRight => c.droite = true,
                        KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space | KeyCode::KeyX => c.a = true,
                        KeyCode::KeyC | KeyCode::Backspace => c.b = true,
                        _ => {}
                    }
                }
                match k {
                    KeyCode::Escape if down && !event.repeat => {
                        self.pause.ouvrir(!self.pause.ouvert);
                        self.keys = 0;
                        self.arrows = [false; 4];
                    }
                    _ if self.pause.ouvert => {}
                    KeyCode::F5 | KeyCode::F7 if down && !event.repeat => crate::etat::demander(self.pause.etats.place, k == KeyCode::F7),
                    KeyCode::F11 if down => {
                        if let Some(g) = &self.gpu {
                            let plein = g.window.fullscreen().is_some();
                            g.window.set_fullscreen(if plein { None } else { Some(winit::window::Fullscreen::Borderless(None)) });
                        }
                    }
                    KeyCode::ArrowUp => self.arrows[0] = down,
                    KeyCode::ArrowDown => self.arrows[1] = down,
                    KeyCode::ArrowLeft => self.arrows[2] = down,
                    KeyCode::ArrowRight => self.arrows[3] = down,
                    _ => {
                        if let Some(b) = key_button(k) {
                            if down {
                                self.keys |= b;
                            } else {
                                self.keys &= !b;
                            }
                        }
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                self.pad();
                if self.menu_auto.is_some_and(|t| t <= std::time::Instant::now()) {
                    self.menu_auto = None;
                    self.pause.ouvrir(true);
                }
                if let Some(g) = &mut self.gpu {
                    let cmd = std::mem::take(&mut self.cmd);
                    match g.draw(&mut self.pause, cmd) {
                        crate::pause::Action::Rien => {}
                        crate::pause::Action::Reprendre => self.pause.ouvrir(false),
                        crate::pause::Action::Quitter => quit(el),
                        crate::pause::Action::PleinEcran(v) => g.window.set_fullscreen(if v { Some(winit::window::Fullscreen::Borderless(None)) } else { None }),
                    }
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        // Une image du jeu demande elle-même son affichage ; le menu pause, lui, est redessiné en continu.
        // Entre deux, la manette est relue toutes les 4 ms et la machine se repose.
        if self.pause.ouvert || self.menu_auto.is_some() || self.pause.etats.anime() {
            el.set_control_flow(ControlFlow::Poll);
            if let Some(g) = &self.gpu {
                g.window.request_redraw();
            }
        } else {
            self.pad();
            el.set_control_flow(ControlFlow::WaitUntil(std::time::Instant::now() + std::time::Duration::from_millis(4)));
            if self.pause.ouvert {
                el.set_control_flow(ControlFlow::Poll);
            }
        }
    }
}

/// Fermeture : le fil du jeu écrit les sauvegardes à sa prochaine image, puis quitte.
fn quit(el: &ActiveEventLoop) {
    SHARED.quit.store(true, Ordering::Relaxed);
    std::thread::sleep(std::time::Duration::from_millis(400));
    el.exit();
}

/// Ouvre la fenêtre ; `start` lance le jeu sur son fil une fois la carte graphique prête.
pub fn run(title: String, dir: std::path::PathBuf, start: Box<dyn FnOnce() + Send>) {
    let el = EventLoop::new().expect("boucle d'événements");
    let jeu = title.trim_start_matches("N64 natif — ").to_string();
    let mut app = App { start: Some(start), title, gpu: None, gilrs: gilrs::Gilrs::new().ok(), keys: 0, arrows: [false; 4], pause: crate::pause::Pause::new(jeu, dir), cmd: Default::default(), prec: 0, effet: None, vibre: false, menu_auto: std::env::var("N64_MENU").ok().and_then(|s| s.parse().ok()).map(|s| std::time::Instant::now() + std::time::Duration::from_secs(s)) };
    el.run_app(&mut app).expect("fenêtre");
    std::process::exit(0);
}
