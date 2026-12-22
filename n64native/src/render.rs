//! Rendu GPU (wgpu : Vulkan, DirectX 12, Metal, OpenGL) des triangles produits par gfx.rs.
//! Chaque image couleur du jeu est une cible agrandie (`N64_SCALE`) ; le combineur de couleurs et une
//! partie du mélangeur du RDP sont dans le shader.

use crate::gfx::{Draw, GpuVtx, Pass};
use crate::Host;
use std::collections::HashMap;

const SHADER: &str = r#"
struct D {
    prim: vec4<f32>, env: vec4<f32>, fog: vec4<f32>, blend: vec4<f32>,
    t0: vec4<f32>, t0s: vec4<f32>, t1: vec4<f32>, t1s: vec4<f32>,
    c0: vec4<u32>, a0: vec4<u32>, c1: vec4<u32>, a1: vec4<u32>,
    misc: vec4<u32>, lod: vec4<f32>, ext: vec4<f32>,
};
@group(0) @binding(0) var<uniform> d: D;
@group(1) @binding(0) var tx0: texture_2d<f32>;
@group(1) @binding(1) var sm0: sampler;
@group(1) @binding(2) var tx1: texture_2d<f32>;
@group(1) @binding(3) var sm1: sampler;

// L'ombrage du RDP est linéaire à l'écran (pas de perspective, contrairement aux textures).
struct VO { @builtin(position) p: vec4<f32>, @location(0) @interpolate(linear) c: vec4<f32>, @location(1) st: vec2<f32>, @location(2) lim: vec2<f32> };

@vertex fn vs(@location(0) p: vec4<f32>, @location(1) c: vec4<f32>, @location(2) st: vec2<f32>, @location(3) lim: vec2<f32>) -> VO {
    var o: VO;
    // lod.w : resserrement horizontal de l'écran large (l'image 4:3 reste au centre, le monde déborde).
    o.p = vec4<f32>(p.x * d.lod.w, p.yzw);
    o.c = c;
    o.st = st;
    o.lim = lim;
    return o;
}

// 0 : filtrage de la console (3 points), 1 : 4 points (PC), 2 : texels nets. Remplacé à la création.
const FILTRE: u32 = 0u;

/// LOD_FRACTION du combineur : 1 sans niveaux de détail.
var<private> lod_frac: f32 = 1.0;

/// Texture 0 à un niveau de détail : taille, échelle et blocage divisés par deux à chaque niveau.
fn niveau(st: vec2<f32>, lim: vec2<f32>, n: f32) -> vec4<f32> {
    let e = exp2(-n);
    let tp = vec4<f32>(d.t0.xy, max(floor(d.t0.zw * e), vec2<f32>(1.0)));
    let ext = select(vec2<f32>(-1.0), (d.ext.xy + 1.0) * e - 1.0, d.ext.xy >= vec2<f32>(0.0));
    return sample(tx0, sm0, st, tp, vec4<f32>(d.t0s.xy * e, d.t0s.zw), lim, ext, n);
}

fn sample(t: texture_2d<f32>, s: sampler, st: vec2<f32>, tp: vec4<f32>, ts: vec4<f32>, lim: vec2<f32>, ext: vec2<f32>, n: f32) -> vec4<f32> {
    // Blocage du RDP : à la taille du tile (pas à celle de la texture décodée), avant répétition ou miroir.
    var c = st * ts.xy - tp.xy;
    if (ext.x >= 0.0) { c.x = clamp(c.x, 0.0, ext.x); }
    if (ext.y >= 0.0) { c.y = clamp(c.y, 0.0, ext.y); }
    if (ts.z > 0.5 && FILTRE != 2u) {
        // Rectangle : le dernier texel couvert est le dernier qu'on lit (à la résolution de la console,
        // le RDP n'en lit pas plus loin ; agrandie, l'image mélangerait la ligne suivante : traits).
        var hi = vec2<f32>(1e9);
        if (lim.x > 0.0 || lim.y > 0.0) { hi = floor(lim * ts.xy - tp.xy - 0.001) + 0.5; }
        let f = fract(c);
        let b = min(floor(c) + 0.5, hi);
        let bx = min(b + vec2<f32>(1.0, 0.0), hi);
        let by = min(b + vec2<f32>(0.0, 1.0), hi);
        let bxy = min(b + vec2<f32>(1.0, 1.0), hi);
        let c0 = textureSampleLevel(t, s, b / tp.zw, n);
        let c1 = textureSampleLevel(t, s, bx / tp.zw, n);
        let c2 = textureSampleLevel(t, s, by / tp.zw, n);
        if (FILTRE == 1u) {
            let c3 = textureSampleLevel(t, s, bxy / tp.zw, n);
            return mix(mix(c0, c1, f.x), mix(c2, c3, f.x), f.y);
        }
        // Le RDP lisse avec 3 texels (triangle du coin le plus proche), pas 4 : même formule que GLideN64.
        if (f.x + f.y < 1.0) { return c0 + f.x * (c1 - c0) + f.y * (c2 - c0); }
        let c3 = textureSampleLevel(t, s, bxy / tp.zw, n);
        return c3 + (1.0 - f.x) * (c2 - c3) + (1.0 - f.y) * (c1 - c3);
    }
    if (ts.z > 0.5 && FILTRE == 2u) {
        return textureSampleLevel(t, s, (floor(c) + 0.5) / tp.zw, n);
    }
    let off = select(vec2<f32>(0.0), vec2<f32>(0.5), ts.z > 0.5);
    return textureSampleLevel(t, s, (c + off) / tp.zw, n);
}

fn rgb_ab(i: u32, comb: vec4<f32>, t0: vec4<f32>, t1: vec4<f32>, sh: vec4<f32>, b: bool) -> vec3<f32> {
    switch i {
        case 0u: { return comb.rgb; }
        case 1u: { return t0.rgb; }
        case 2u: { return t1.rgb; }
        case 3u: { return d.prim.rgb; }
        case 4u: { return sh.rgb; }
        case 5u: { return d.env.rgb; }
        case 6u: { return select(vec3<f32>(1.0), vec3<f32>(0.0), b); }
        case 7u: { return select(vec3<f32>(0.5), vec3<f32>(0.0), b); }
        default: { return vec3<f32>(0.0); }
    }
}
fn rgb_c(i: u32, comb: vec4<f32>, t0: vec4<f32>, t1: vec4<f32>, sh: vec4<f32>) -> vec3<f32> {
    switch i {
        case 0u: { return comb.rgb; }
        case 1u: { return t0.rgb; }
        case 2u: { return t1.rgb; }
        case 3u: { return d.prim.rgb; }
        case 4u: { return sh.rgb; }
        case 5u: { return d.env.rgb; }
        case 7u: { return vec3<f32>(comb.a); }
        case 8u: { return vec3<f32>(t0.a); }
        case 9u: { return vec3<f32>(t1.a); }
        case 10u: { return vec3<f32>(d.prim.a); }
        case 11u: { return vec3<f32>(sh.a); }
        case 12u: { return vec3<f32>(d.env.a); }
        case 13u: { return vec3<f32>(lod_frac); }
        case 14u: { return vec3<f32>(d.lod.x); }
        default: { return vec3<f32>(0.0); }
    }
}
fn rgb_d(i: u32, comb: vec4<f32>, t0: vec4<f32>, t1: vec4<f32>, sh: vec4<f32>) -> vec3<f32> {
    switch i {
        case 0u: { return comb.rgb; }
        case 1u: { return t0.rgb; }
        case 2u: { return t1.rgb; }
        case 3u: { return d.prim.rgb; }
        case 4u: { return sh.rgb; }
        case 5u: { return d.env.rgb; }
        case 6u: { return vec3<f32>(1.0); }
        default: { return vec3<f32>(0.0); }
    }
}
fn al(i: u32, comb: vec4<f32>, t0: vec4<f32>, t1: vec4<f32>, sh: vec4<f32>, c: bool) -> f32 {
    switch i {
        case 0u: { return select(comb.a, lod_frac, c); }
        case 1u: { return t0.a; }
        case 2u: { return t1.a; }
        case 3u: { return d.prim.a; }
        case 4u: { return sh.a; }
        case 5u: { return d.env.a; }
        case 6u: { return select(1.0, d.lod.x, c); }
        default: { return 0.0; }
    }
}
fn cycle(c: vec4<u32>, a: vec4<u32>, comb: vec4<f32>, t0: vec4<f32>, t1: vec4<f32>, sh: vec4<f32>) -> vec4<f32> {
    let rgb = (rgb_ab(c.x, comb, t0, t1, sh, false) - rgb_ab(c.y, comb, t0, t1, sh, true)) * rgb_c(c.z, comb, t0, t1, sh) + rgb_d(c.w, comb, t0, t1, sh);
    let alpha = (al(a.x, comb, t0, t1, sh, false) - al(a.y, comb, t0, t1, sh, false)) * al(a.z, comb, t0, t1, sh, true) + al(a.w, comb, t0, t1, sh, false);
    return clamp(vec4<f32>(rgb, alpha), vec4<f32>(0.0), vec4<f32>(1.0));
}

@fragment fn fs(o: VO) -> @location(0) vec4<f32> {
    if (d.misc.w == 1u) { return d.prim; }
    var t0 = vec4<f32>(1.0);
    var t1 = vec4<f32>(1.0);
    if (d.lod.z > 0.0) {
        // Texels parcourus par pixel de la console : niveau = partie entière du log2, fraction vers le suivant.
        let j = max(abs(dpdx(o.st)), abs(dpdy(o.st))) * d.lod.y;
        let l = max(max(j.x, j.y), 1.0);
        let n = min(floor(log2(l)), d.lod.z);
        lod_frac = select(l * exp2(-n) - 1.0, 1.0, n >= d.lod.z);
        t0 = niveau(o.st, o.lim, n);
        t1 = niveau(o.st, o.lim, min(n + 1.0, d.lod.z));
    } else {
        if (d.t0.z > 0.0) { t0 = sample(tx0, sm0, o.st, d.t0, d.t0s, o.lim, d.ext.xy, 0.0); }
        if (d.t1.z > 0.0) { t1 = sample(tx1, sm1, o.st, d.t1, d.t1s, o.lim, d.ext.zw, 0.0); } else { t1 = t0; }
    }
    var c = cycle(d.c0, d.a0, vec4<f32>(0.0), t0, t1, o.c);
    if (d.misc.x == 2u) { c = cycle(d.c1, d.a1, c, t1, t0, o.c); }
    // Brouillard du mélangeur (premier cycle : couleur du brouillard, alpha de l'ombrage).
    if (d.misc.z == 1u) { c = vec4<f32>(mix(c.rgb, d.fog.rgb, o.c.a), c.a); }
    if (d.misc.y == 1u && c.a < d.blend.a) { discard; }
    if (d.misc.y == 2u && c.a < 0.125) { discard; }
    return c;
}
"#;

pub struct Target {
    pub color: wgpu::Texture,
    pub w: u32,
    h: u32,
    /// Numéro du dernier passage dessiné dedans (plusieurs cibles peuvent partager une adresse).
    vu: u64,
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    shader: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    ubo_layout: wgpu::BindGroupLayout,
    tex_layout: wgpu::BindGroupLayout,
    pipelines: HashMap<u8, wgpu::RenderPipeline>,
    samplers: Vec<wgpu::Sampler>,
    textures: HashMap<u64, wgpu::TextureView>,
    octets: usize,
    /// Groupes (textures, échantillonneurs) déjà créés.
    binds: HashMap<([u64; 2], [usize; 2]), wgpu::BindGroup>,
    vbuf: wgpu::Buffer,
    ubuf: wgpu::Buffer,
    ubind: wgpu::BindGroup,
    uni: Vec<u8>,
    tour: u64,
    white: wgpu::TextureView,
    pub targets: HashMap<(u32, u32), Target>,
    /// Profondeur par adresse du tampon Z (le jeu l'efface en le dessinant comme image couleur).
    depths: HashMap<(u32, u32), (wgpu::Texture, u32)>,
    zclear: std::collections::HashSet<u32>,
    pub scale: u32,
    /// Écran large (`N64_LARGE=1`) : largeur des cibles multipliée par 4/3 pour passer du 4:3 au 16:9.
    pub wide: f32,
    filtre: u32,
    /// Dernière cible dessinée (adresse, largeur).
    pub last: Option<(u32, u32)>,
    /// Cibles 16 bits dessinées depuis leur dernière recopie en RDRAM : colonnes touchées de chaque ligne, et témoins
    /// de la RDRAM au moment du dessin.
    dirty: HashMap<(u32, u32), (Lignes, Vec<u32>)>,
}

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

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Uni {
    prim: [f32; 4],
    env: [f32; 4],
    fog: [f32; 4],
    blend: [f32; 4],
    t0: [f32; 4],
    t0s: [f32; 4],
    t1: [f32; 4],
    t1s: [f32; 4],
    c0: [u32; 4],
    a0: [u32; 4],
    c1: [u32; 4],
    a1: [u32; 4],
    misc: [u32; 4],
    lod: [f32; 4],
    /// Dernière coordonnée lisible des deux tiles (s, t), ou -1 sans blocage.
    ext: [f32; 4],
}
const UNI: u64 = 256;

fn bytes<T>(v: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
}

impl Renderer {
    pub fn new() -> Option<Renderer> {
        // En fenêtre, la carte graphique est celle de la fenêtre.
        if let Some((d, q)) = crate::window::SHARED.gpu.get() {
            return Some(Renderer::with(d.clone(), q.clone()));
        }
        let instance = wgpu::Instance::default();
        let adapter = crate::window::replis().iter().find_map(|&fallback| block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, force_fallback_adapter: fallback, ..Default::default() })).ok())?;
        eprintln!("[rendu] {}", adapter.get_info().name);
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_features: adapter.features() & wgpu::Features::DEPTH_CLIP_CONTROL, required_limits: adapter.limits(), ..Default::default() })).ok()?;
        Some(Renderer::with(device, queue))
    }

    fn shader(device: &wgpu::Device, filtre: u32) -> wgpu::ShaderModule {
        let src = SHADER.replace("const FILTRE: u32 = 0u;", &format!("const FILTRE: u32 = {filtre}u;"));
        device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("rdp"), source: wgpu::ShaderSource::Wgsl(src.into()) })
    }

    /// Réglages changés dans le menu pause : cibles refaites à la nouvelle taille, shader refait au nouveau filtre.
    fn suivre(&mut self) {
        use crate::window::OPTS;
        use std::sync::atomic::Ordering::Relaxed;
        let scale = OPTS.echelle.load(Relaxed).clamp(1, 8);
        let wide = if OPTS.large.load(Relaxed) { 4.0 / 3.0 } else { 1.0 };
        if scale != self.scale || wide != self.wide {
            self.scale = scale;
            self.wide = wide;
            self.targets.clear();
            self.depths.clear();
            self.last = None;
        }
        let f = OPTS.textures.load(Relaxed);
        if f != self.filtre {
            self.filtre = f;
            self.shader = Renderer::shader(&self.device, f);
            self.pipelines.clear();
        }
    }

    pub fn with(device: wgpu::Device, queue: wgpu::Queue) -> Renderer {
        let filtre = crate::window::OPTS.textures.load(std::sync::atomic::Ordering::Relaxed);
        let shader = Renderer::shader(&device, filtre);
        let ubo_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: None },
                count: None,
            }],
        });
        let tex_entry = |b: u32| wgpu::BindGroupLayoutEntry {
            binding: b,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let smp_entry = |b: u32| wgpu::BindGroupLayoutEntry { binding: b, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None };
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &[tex_entry(0), smp_entry(1), tex_entry(2), smp_entry(3)] });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&ubo_layout), Some(&tex_layout)], immediate_size: 0 });
        // Échantillonneurs : (mode s, mode t) × filtre ; mode 0 répétition, 1 miroir, 2 bord.
        let mut samplers = Vec::new();
        let am = [wgpu::AddressMode::Repeat, wgpu::AddressMode::MirrorRepeat, wgpu::AddressMode::ClampToEdge];
        for filt in [wgpu::FilterMode::Nearest, wgpu::FilterMode::Linear] {
            for s in am {
                for t in am {
                    samplers.push(device.create_sampler(&wgpu::SamplerDescriptor { address_mode_u: s, address_mode_v: t, mag_filter: filt, min_filter: filt, ..Default::default() }));
                }
            }
        }
        let white_t = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &white_t, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &[255; 4],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4), rows_per_image: Some(1) },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
        let white = white_t.create_view(&Default::default());
        let vbuf = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 1 << 20, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let (ubuf, ubind) = Renderer::uniformes(&device, &ubo_layout, 1 << 17);
        let mut r = Renderer { binds: HashMap::new(), vbuf, ubuf, ubind, uni: Vec::new(), tour: 0, device, queue, shader, layout, ubo_layout, tex_layout, pipelines: HashMap::new(), samplers, textures: HashMap::new(), octets: 0, white, targets: HashMap::new(), depths: HashMap::new(), zclear: Default::default(), scale: 0, wide: 0.0, filtre, last: None, dirty: Default::default() };
        r.suivre();
        r
    }

    /// bit 0 : mélange alpha ; bit 1 : test de profondeur ; bit 2 : écriture de profondeur ; bit 3 : décalque.
    fn pipeline(&mut self, key: u8) -> &wgpu::RenderPipeline {
        let (device, shader, layout) = (&self.device, &self.shader, &self.layout);
        self.pipelines.entry(key).or_insert_with(|| {
            let attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x2, 3 => Float32x2];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<GpuVtx>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attrs })],
                },
                // Les microcodes « NoN » ne coupent pas au plan proche : la profondeur est bornée, pas découpée
                // (sols proches de Banjo-Kazooie). shortcut: sans DEPTH_CLIP_CONTROL on garde le découpage.
                primitive: wgpu::PrimitiveState { unclipped_depth: device.features().contains(wgpu::Features::DEPTH_CLIP_CONTROL), ..Default::default() },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(key & 4 != 0),
                    depth_compare: Some(if key & 2 != 0 { wgpu::CompareFunction::LessEqual } else { wgpu::CompareFunction::Always }),
                    stencil: Default::default(),
                    bias: if key & 8 != 0 { wgpu::DepthBiasState { constant: -4, slope_scale: -1.0, clamp: 0.0 } } else { Default::default() },
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: if key & 1 != 0 { Some(wgpu::BlendState::ALPHA_BLENDING) } else { None },
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        })
    }

    fn texture(&mut self, t: &crate::gfx::Tex) -> wgpu::TextureView {
        if let Some(v) = self.textures.get(&t.key) {
            return v.clone();
        }
        let tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: t.w, height: t.h, depth_or_array_layers: 1 },
            mip_level_count: t.niv,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut o = 0;
        for n in 0..t.niv {
            let (w, h) = ((t.w >> n).max(1), (t.h >> n).max(1));
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: n, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                &t.rgba,
                wgpu::TexelCopyBufferLayout { offset: o, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            o += (w * h * 4) as u64;
        }
        let v = tex.create_view(&Default::default());
        // Textures gardées par la carte graphique : 128 Mo au plus.
        self.octets += t.rgba.len();
        if self.octets > 128 << 20 {
            self.octets = t.rgba.len();
            self.textures.clear();
            self.binds.clear();
        }
        self.textures.insert(t.key, v.clone());
        v
    }

    fn target(&mut self, cimg: u32, width: u32, height: u32) -> &Target {
        let s = self.scale;
        let (w, h) = (((width * s) as f32 * self.wide).round() as u32 & !1, height.max(240) * s);
        let ok = self.targets.get(&(cimg, width)).is_some_and(|t| t.h >= h);
        if !ok {
            let mk = |format, usage| {
                self.device.create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
            };
            let color = mk(wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING);
            self.targets.insert((cimg, width), Target { color, w, h, vu: 0 });
        }
        &self.targets[&(cimg, width)]
    }

    /// Tampon de profondeur (w, h à l'échelle) ; vrai si on vient de le créer.
    fn depth(&mut self, zimg: u32, width: u32, w: u32, h: u32) -> (wgpu::TextureView, bool) {
        // Même taille exacte que la cible couleur : wgpu refuse des attachements de tailles différentes.
        let ok = self.depths.get(&(zimg, width)).is_some_and(|(_, th)| *th == h);
        if !ok {
            let t = self.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            self.depths.insert((zimg, width), (t, h));
        }
        (self.depths[&(zimg, width)].0.create_view(&Default::default()), !ok)
    }

    /// Dessine tous les passages d'une tâche en un seul envoi au GPU, avec des tampons gardés d'une image à l'autre.
    pub fn draw_passes(&mut self, passes: &[Pass]) {
        self.suivre();
        let s = self.scale as f32;
        let full = |p: &Pass, d: &Draw| d.state.scissor[0] <= 0.0 && d.state.scissor[2] >= p.width as f32 - 1.0;
        let mut enc = self.device.create_command_encoder(&Default::default());
        let nd: usize = passes.iter().map(|p| p.draws.len()).sum();
        let nv: usize = passes.iter().map(|p| p.verts.len()).sum();
        self.reserver(nv as u64 * std::mem::size_of::<GpuVtx>() as u64, nd as u64 * UNI);
        let mut uni = std::mem::take(&mut self.uni);
        uni.clear();
        uni.resize(nd * UNI as usize, 0);
        let (mut un, mut vn) = (0usize, 0u64);
        for p in passes {
            if p.clear_depth {
                self.zclear.insert(p.zimg);
            }
            // Un passage qui ne fait qu'effacer le tampon Z ne dessine rien en couleur.
            if (p.draws.iter().all(|d| d.state.solid) && p.clear_depth && p.clear.is_none()) || (p.draws.is_empty() && p.clear.is_none()) {
                continue;
            }
            let (u0, v0) = (un, vn);
            un += p.draws.len();
            let vbytes = bytes(&p.verts);
            if !vbytes.is_empty() {
                self.queue.write_buffer(&self.vbuf, v0, vbytes);
                vn += vbytes.len() as u64;
            }
            let mut etats = Vec::with_capacity(p.draws.len());
            for (k, d) in p.draws.iter().enumerate() {
                let mut u = uniforms(d);
                u.lod[1] = s;
                // Les aplats qui couvrent l'écran (fonds, effacements) remplissent aussi les bandes latérales.
                u.lod[3] = if d.state.rect && d.state.solid && full(p, d) { 1.0 } else { 1.0 / self.wide };
                let o = (u0 + k) * UNI as usize;
                uni[o..o + std::mem::size_of::<Uni>()].copy_from_slice(bytes(std::slice::from_ref(&u)));
                let key = pipeline_key(d);
                self.pipeline(key);
                etats.push((key, self.textures_du_lot(d)));
            }
            let (tw, th, cview) = {
                let t = self.target(p.cimg, p.width, p.height);
                (t.w, t.h, t.color.create_view(&Default::default()))
            };
            let (dview, fresh) = self.depth(p.zimg, p.width, tw, th);
            let zclear = self.zclear.remove(&p.zimg) || fresh;
            let load = match p.clear {
                Some(c) => wgpu::LoadOp::Clear(wgpu::Color { r: c[0] as f64, g: c[1] as f64, b: c[2] as f64, a: 1.0 }),
                None => wgpu::LoadOp::Load,
            };
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &cview, resolve_target: None, depth_slice: None, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &dview,
                    depth_ops: Some(wgpu::Operations { load: if zclear { wgpu::LoadOp::Clear(1.0) } else { wgpu::LoadOp::Load }, store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if vbytes.is_empty() {
                drop(rp);
                self.fini(p);
                continue;
            }
            rp.set_vertex_buffer(0, self.vbuf.slice(v0..vn));
            // La cible fait au moins 240 lignes : la hauteur du passage est rapportée à celle de la cible.
            rp.set_viewport(0.0, 0.0, tw as f32, p.height.max(1) as f32 * s, 0.0, 1.0);
            // Image 4:3 au centre de la cible ; la 3D plein écran et les aplats plein écran prennent toute la largeur.
            let off = (tw as f32 - p.width as f32 * s) / 2.0;
            let mut avant = None;
            for (k, d) in p.draws.iter().enumerate() {
                let sc = d.state.scissor;
                let large = off > 0.0 && full(p, d) && (!d.state.rect || d.state.solid);
                let (sx0, sx1) = if large { (0.0, tw as f32) } else { (sc[0] * s + off, sc[2] * s + off) };
                let x0 = (sx0 as u32).min(tw);
                let y0 = ((sc[1] * s) as u32).min(th);
                let x1 = (sx1 as u32).min(tw);
                let y1 = ((sc[3] * s) as u32).min(th);
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                rp.set_scissor_rect(x0, y0, x1 - x0, y1 - y0);
                let (key, tex) = &etats[k];
                if avant != Some(*key) {
                    rp.set_pipeline(&self.pipelines[key]);
                    avant = Some(*key);
                }
                rp.set_bind_group(0, &self.ubind, &[((u0 + k) as u64 * UNI) as u32]);
                rp.set_bind_group(1, tex, &[]);
                rp.draw(d.first..d.first + d.count, 0..1);
            }
            drop(rp);
            self.fini(p);
        }
        if un > 0 {
            self.queue.write_buffer(&self.ubuf, 0, &uni[..un * UNI as usize]);
        }
        self.uni = uni;
        self.queue.submit([enc.finish()]);
    }

    fn fini(&mut self, p: &Pass) {
        self.last = Some((p.cimg, p.width));
        self.tour += 1;
        if let Some(t) = self.targets.get_mut(&(p.cimg, p.width)) {
            t.vu = self.tour;
        }
        if p.siz == 2 {
            touchees(p, &mut self.dirty.entry((p.cimg, p.width)).or_default().0);
        }
    }

    /// Agrandit les tampons de sommets et d'uniformes s'ils sont trop petits (doublés, jamais réduits).
    fn reserver(&mut self, v: u64, u: u64) {
        if self.vbuf.size() < v {
            self.vbuf = self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: v.next_power_of_two(), usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        }
        if self.ubuf.size() < u {
            (self.ubuf, self.ubind) = Renderer::uniformes(&self.device, &self.ubo_layout, u.next_power_of_two());
        }
    }

    fn uniformes(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, taille: u64) -> (wgpu::Buffer, wgpu::BindGroup) {
        let b = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: taille, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let g = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &b, offset: 0, size: std::num::NonZeroU64::new(std::mem::size_of::<Uni>() as u64) }) }],
        });
        (b, g)
    }

    /// Les deux textures et échantillonneurs d'un lot (gardés : un jeu reprend les mêmes à chaque image).
    fn textures_du_lot(&mut self, d: &Draw) -> wgpu::BindGroup {
        let mut smp = [0usize; 2];
        let mut cle = [0u64; 2];
        for i in 0..2 {
            if let Some((t, tile)) = &d.state.tex[i] {
                let mode = |c: u32, m: u32| if m == 0 { 2 } else if c & 1 != 0 { 1 } else { 0 };
                let filt = if (d.state.omh >> 12) & 3 != 0 && (d.state.omh >> 20) & 3 < 2 { 1 } else { 0 };
                smp[i] = filt * 9 + mode(tile.cms, tile.masks) * 3 + mode(tile.cmt, tile.maskt);
                cle[i] = t.key;
            }
        }
        if let Some(b) = self.binds.get(&(cle, smp)) {
            return b.clone();
        }
        let mut views = [self.white.clone(), self.white.clone()];
        for i in 0..2 {
            if let Some((t, _)) = &d.state.tex[i] {
                views[i] = self.texture(t);
            }
        }
        let b = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.tex_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&views[0]) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.samplers[smp[0]]) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&views[1]) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.samplers[smp[1]]) },
            ],
        });
        if self.binds.len() > 8192 {
            self.binds.clear();
        }
        self.binds.insert((cle, smp), b.clone());
        b
    }

    /// Recopie en RDRAM (RGBA 5551, résolution console) la cible modifiée qui contient `addr`, comme la console
    /// où l'image vit en mémoire : un jeu qui la relit comme texture voit ce qu'il a dessiné.
    pub fn fb_natif(&mut self, addr: u32, mem: &crate::mem::Mem) -> Option<Vec<(u32, Vec<u16>)>> {
        let s = self.scale.max(1);
        let (cimg, width) = *self.dirty.iter().filter(|((c, w), (l, _))| addr >= *c && addr < c + w * 2 * l.len() as u32).max_by_key(|(k, _)| self.targets.get(k).map_or(0, |t| t.vu))?.0;
        let (lignes, t) = self.dirty.remove(&(cimg, width))?;
        // Mémoire réécrite par le jeu depuis le dessin : l'image n'y est plus (niveau chargé sur l'ancien
        // tampon des menus de GoldenEye), la recopier détruirait ses données.
        if !temoins(mem, cimg, width, &lignes).eq(t) {
            return None;
        }
        let height = (lignes.len() as u32).min(self.targets.get(&(cimg, width))?.h / s);
        let (tw, _, px) = self.read(cimg, width, height)?;
        let off = (tw - width * s) / 2;
        let texel = |x: u32, y: u32| {
            let o = (((y * s + s / 2) * tw + off + x * s + s / 2) * 4) as usize;
            let c = |i: usize| (px[o + i] >> 3) as u16;
            c(0) << 11 | c(1) << 6 | c(2) << 1 | (px[o + 3] >= 128) as u16
        };
        // Seules les colonnes dessinées : le reste de la zone peut servir à autre chose (piles de fils de Toy Story 2).
        Some((0..height).zip(&lignes).filter(|(_, (a, b))| a < b).map(|(y, &(a, b))| (cimg + (y * width + a) * 2, (a..b).map(|x| texel(x, y)).collect())).collect())
    }

    /// Lit l'image d'une cible (RGBA, à l'échelle) ; None si elle n'existe pas.
    pub fn read(&self, cimg: u32, width: u32, height: u32) -> Option<(u32, u32, Vec<u8>)> {
        let t = self.targets.get(&(cimg, width))?;
        let (w, h) = (t.w, (height * self.scale).min(t.h));
        let row = (w * 4).div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (row * h) as u64, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &t.color, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let data = buf.slice(..).get_mapped_range().ok()?;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            out.extend_from_slice(&data[(y * row) as usize..(y * row + w * 4) as usize]);
        }
        Some((w, h, out))
    }

    /// La cible affichée par le VI : celle dont l'image contient `origin`. À la même adresse, celle de la largeur
    /// du VI (GoldenEye : 320 et 440), sinon la dernière dessinée.
    pub fn target_for(&self, origin: u32, width: u32) -> Option<(u32, u32)> {
        self.targets.iter().filter(|((a, w), _)| origin >= *a && origin < a + w * 2 * 16).max_by_key(|((a, w), t)| (*a, *w == width, t.vu)).map(|(k, _)| *k)
    }
}

/// Colonnes touchées de chaque ligne : [début, fin[.
type Lignes = Vec<(u32, u32)>;

/// Ajoute à `lignes` ce que les lots du passage peuvent couvrir (cadre de leurs sommets, dans leur découpe).
fn touchees(p: &Pass, lignes: &mut Lignes) {
    let (w, h) = (p.width, p.height.max(1));
    let mut marque = |x0: f32, y0: f32, x1: f32, y1: f32| {
        let (x0, y0) = (x0.max(0.0) as u32, y0.max(0.0) as u32);
        let (x1, y1) = ((x1.max(0.0).ceil() as u32).min(w), (y1.max(0.0).ceil() as u32).min(h));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        if lignes.len() < y1 as usize {
            lignes.resize(y1 as usize, (w, 0));
        }
        for l in &mut lignes[y0 as usize..y1 as usize] {
            *l = (l.0.min(x0), l.1.max(x1));
        }
    };
    if p.clear.is_some() {
        marque(0.0, 0.0, w as f32, h as f32);
        return;
    }
    for d in &p.draws {
        let c = d.state.scissor;
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for v in &p.verts[d.first as usize..(d.first + d.count) as usize] {
            // Sommet derrière la caméra : le triangle peut aller n'importe où dans la découpe.
            if v.pos[3] <= 0.0 {
                b = [f32::MIN, f32::MIN, f32::MAX, f32::MAX];
                break;
            }
            let (x, y) = ((v.pos[0] / v.pos[3] + 1.0) / 2.0 * w as f32, (1.0 - v.pos[1] / v.pos[3]) / 2.0 * h as f32);
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
        marque(b[0].max(c[0]), b[1].max(c[1]), b[2].min(c[2]), b[3].min(c[3]));
    }
}

/// Un mot de RDRAM tous les 256 octets de ce qui a été dessiné.
fn temoins<'a>(mem: &'a crate::mem::Mem, cimg: u32, width: u32, lignes: &'a Lignes) -> impl Iterator<Item = u32> + 'a {
    lignes.iter().enumerate().flat_map(move |(y, &(a, b))| (a..b).step_by(128).map(move |x| mem.r32((cimg + (y as u32 * width + x) * 2) & !3)))
}

fn pipeline_key(d: &Draw) -> u8 {
    let s = &d.state;
    let oml = s.oml;
    let cycle = (s.omh >> 20) & 3;
    let mut k = 0u8;
    // Mélange : force_bl avec P = pixel, A = alpha du pixel, M = mémoire, B = 1 - A. En un cycle, le mélangeur
    // applique les réglages du premier (le combineur, ceux du second) ; en deux cycles le premier sert au brouillard.
    let force_bl = oml & 0x4000 != 0;
    let c = oml << if cycle == 0 { 0 } else { 2 };
    let (p, a, m, b) = (c >> 30, (c >> 26) & 3, (c >> 22) & 3, (c >> 18) & 3);
    if cycle < 2 && force_bl && p == 0 && a == 0 && m == 1 && b == 0 {
        k |= 1;
    }
    if s.solid || cycle >= 2 {
        return k;
    }
    let zcmp = oml & 0x10 != 0;
    let zupd = oml & 0x20 != 0;
    let zmode = (oml >> 10) & 3;
    if zcmp && (s.zbuf || s.rect) {
        k |= 2;
    }
    if zupd && (s.zbuf || s.rect) {
        k |= 4;
    }
    if zmode == 3 {
        k |= 8;
    }
    k
}

fn uniforms(d: &Draw) -> Uni {
    let s = &d.state;
    let c = s.combine;
    let w0 = (c >> 32) as u32;
    let w1 = c as u32;
    let rgb_a0 = (w0 >> 20) & 0xF;
    let rgb_c0 = (w0 >> 15) & 0x1F;
    let a_a0 = (w0 >> 12) & 7;
    let a_c0 = (w0 >> 9) & 7;
    let rgb_a1 = (w0 >> 5) & 0xF;
    let rgb_c1 = w0 & 0x1F;
    let rgb_b0 = (w1 >> 28) & 0xF;
    let rgb_b1 = (w1 >> 24) & 0xF;
    let a_a1 = (w1 >> 21) & 7;
    let a_c1 = (w1 >> 18) & 7;
    let rgb_d0 = (w1 >> 15) & 7;
    let a_b0 = (w1 >> 12) & 7;
    let a_d0 = (w1 >> 9) & 7;
    let rgb_d1 = (w1 >> 6) & 7;
    let a_b1 = (w1 >> 3) & 7;
    let a_d1 = w1 & 7;
    let cycle = (s.omh >> 20) & 3;
    let fix = |x: u32, zero_at: u32| if x >= zero_at { 99 } else { x };
    let mut u = Uni {
        prim: s.prim,
        env: s.env,
        fog: s.fog,
        blend: s.blend,
        c0: [fix(rgb_a0, 8), fix(rgb_b0, 8), fix(rgb_c0, 16), rgb_d0],
        a0: [a_a0, a_b0, a_c0, a_d0],
        c1: [fix(rgb_a1, 8), fix(rgb_b1, 8), fix(rgb_c1, 16), rgb_d1],
        a1: [a_a1, a_b1, a_c1, a_d1],
        lod: [s.prim_lod, 1.0, 0.0, 1.0],
        ..Default::default()
    };
    // Copie de texture (mode copie) : le texel tel quel.
    if cycle == 2 {
        u.c0 = [1, 99, 6, 99];
        u.c0 = [99, 99, 99, 1];
        u.a0 = [7, 7, 7, 1];
    }
    // En un cycle, le RDP applique le second jeu de réglages ; les jeux mettent souvent les deux identiques.
    if cycle == 0 {
        u.c0 = u.c1;
        u.a0 = u.a1;
        u.c1 = [0, 0, 0, 0];
    }
    let p0 = (s.oml >> 30) & 3;
    let a0 = (s.oml >> 26) & 3;
    u.misc = [
        if cycle == 1 { 2 } else { 1 },
        match s.oml & 3 {
            1 => 1,
            // CVG_X_ALPHA : la couverture est multipliée par l'alpha ; nulle (alpha < 1/8), le RDP n'écrit ni la
            // couleur ni la profondeur, quel que soit le mélange (sprites de Paper Mario).
            _ if s.oml & 0x1000 != 0 => 2,
            _ => 0,
        },
        (cycle == 1 && p0 == 3 && a0 == 2) as u32,
        s.solid as u32,
    ];
    let shift = |sh: u32| if sh == 0 { 1.0 } else if sh <= 10 { 1.0 / (1u32 << sh) as f32 } else { (1u32 << (16 - sh)) as f32 };
    let filt = ((s.omh >> 12) & 3 != 0 && cycle < 2) as u32 as f32;
    u.lod[2] = s.tex[0].as_ref().map_or(0, |t| t.0.niv - 1) as f32;
    u.ext = [-1.0; 4];
    for i in 0..2 {
        if let Some((t, tile)) = &s.tex[i] {
            // Le mode copie ne bloque pas les coordonnées.
            if cycle < 2 {
                if tile.cms & 2 != 0 || tile.masks == 0 {
                    u.ext[i * 2] = (tile.lrs.wrapping_sub(tile.uls) & 0xFFF) as f32 / 4.0;
                }
                if tile.cmt & 2 != 0 || tile.maskt == 0 {
                    u.ext[i * 2 + 1] = (tile.lrt.wrapping_sub(tile.ult) & 0xFFF) as f32 / 4.0;
                }
            }
            let tp = [tile.uls as f32 / 4.0, tile.ult as f32 / 4.0, t.w as f32, t.h as f32];
            let ts = [shift(tile.shifts), shift(tile.shiftt), filt, 0.0];
            if i == 0 {
                u.t0 = tp;
                u.t0s = ts;
            } else {
                u.t1 = tp;
                u.t1s = ts;
            }
        }
    }
    u
}

/// Une tâche graphique vient d'être lue : ses passages partent au GPU.
pub fn submit(h: &mut Host) {
    let passes = std::mem::take(&mut h.gfx.passes);
    // Toutes les tâches graphiques de l'image demandée (un jeu peut en envoyer plusieurs par image).
    if std::env::var("N64_GFXDBG").ok().and_then(|v| v.parse::<u64>().ok()).is_some_and(|f| h.frame >= f && h.frame < f + 4) {
        for p in &passes {
            eprintln!("passe {:x} {}x{} fmt {} siz {} z {:x} clear {:?}/{} : {} dessins", p.cimg, p.width, p.height, p.fmt, p.siz, p.zimg, p.clear, p.clear_depth, p.draws.len());
            for d in p.draws.iter() {
                let v = &p.verts[d.first as usize];
                let s = &d.state;
                if let Ok(dir) = std::env::var("N64_TEXDUMP") {
                    for (i, t) in s.tex.iter().enumerate() {
                        if let Some((t, tl)) = t {
                            let _ = std::fs::write(format!("{dir}/{:016x}_{}_{}x{}_f{}s{}.rgba", t.key, i, t.w, t.h, tl.fmt, tl.siz), &t.rgba[..]);
                        }
                    }
                }
                eprintln!("  {} sommets comb {:016x} omh {:08x} oml {:08x} tex {} t1 {} rect {} solid {} sc {:?} prim {:?} env {:?} v0 {:?} c {:?}", d.count, s.combine, s.omh, s.oml, s.tex[0].as_ref().map(|t| format!("{}x{}", t.0.w, t.0.h)).unwrap_or_default(), s.tex[1].as_ref().map(|t| format!("{}x{}", t.0.w, t.0.h)).unwrap_or_default(), s.rect, s.solid, s.scissor, s.prim, s.env, v.pos, v.color);
            }
        }
    }
    if h.renderer.is_none() && !h.no_gpu {
        h.renderer = Renderer::new();
        if h.renderer.is_none() {
            eprintln!("[rendu] aucune carte graphique utilisable");
            h.no_gpu = true;
        }
    }
    if let Some(r) = h.renderer.as_mut() {
        r.draw_passes(&passes);
        for ((c, w), (l, t)) in r.dirty.iter_mut().filter(|(k, _)| passes.iter().any(|p| (p.cimg, p.width) == **k)) {
            *t = temoins(&h.mem, *c, *w, l).collect();
        }
    }
}
