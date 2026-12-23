//! Rendu GPU (wgpu : Vulkan, DirectX 12, Metal, OpenGL) des triangles produits par gfx.rs.
//! Chaque image couleur du jeu est une cible agrandie (`N64_SCALE`) ; le combineur de couleurs et une
//! partie du mélangeur du RDP sont dans le shader.

use crate::gfx::{Draw, GpuVtx, Pass};
use crate::Host;
use n64rt::Table as HashMap;

/// Côtés de l'écran large, reflets de l'image (`combler`). r : ses bords (gauche, droit, haut, bas) ; e.x : pixels par point.
const REFLET: &str = r#"
struct R { r: vec4<f32>, e: vec4<f32> };
@group(0) @binding(0) var<uniform> u: R;
@group(0) @binding(1) var t: texture_2d<f32>;
@group(0) @binding(2) var s: sampler;
struct V { @builtin(position) p: vec4<f32>, @location(0) @interpolate(flat) uni: vec2<f32> };
/// Bord d'une seule couleur (logo sur fond uni) : 1. Cette couleur continue seule, le reflet montrerait un logo fantôme.
fn uni(x: f32) -> f32 {
    var a = vec3<f32>(1.0);
    var b = vec3<f32>(0.0);
    for (var i = 0; i < 32; i++) {
        let c = textureSampleLevel(t, s, vec2<f32>(x, mix(u.r.z, u.r.w, (f32(i) + 0.5) / 32.0)) / vec2<f32>(textureDimensions(t)), 0.0).rgb;
        a = min(a, c);
        b = max(b, c);
    }
    return f32(all(b - a < vec3<f32>(0.05)));
}
@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
    var o: V;
    o.p = vec4<f32>(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
    o.uni = vec2<f32>(uni(u.r.x + u.e.x), uni(u.r.y - 1.0 - u.e.x));
    return o;
}
@fragment fn fs(v: V) -> @location(0) vec4<f32> {
    let p = v.p;
    let r = u.r;
    if (select(v.uni.y, v.uni.x, p.x < r.x) > 0.5) {
        return textureLoad(t, vec2<i32>(i32(select(r.y - 1.0 - u.e.x, r.x + u.e.x, p.x < r.x)), i32(p.y)), 0);
    }
    let bord = select(r.y, r.x, p.x < r.x);
    let loin = abs(p.x - bord);
    // Aller et retour dans la partie peinte qui touche ce bord (e.y à gauche, e.z à droite).
    let zone = select(vec2<f32>(r.y - u.e.z, r.y), vec2<f32>(r.x, r.x + u.e.y), p.x < r.x);
    let l = zone.y - zone.x;
    let x = bord + (l - abs(loin % (2.0 * l) - l)) * select(-1.0, 1.0, p.x < r.x);
    let dedans = p.y > r.z && p.y < r.w;
    let pas = select(0.0, min(loin * 0.12, 5.0 * u.e.x), dedans);
    let taille = vec2<f32>(textureDimensions(t));
    // Un décalage par pixel : sans lui, l'écart entre les prises dessine une grille.
    let grain = fract(52.98 * fract(vec2<f32>(dot(p.xy, vec2<f32>(0.0671, 0.00584)), dot(p.yx, vec2<f32>(0.0671, 0.00584))))) - 0.5;
    var c = vec3<f32>(0.0);
    var n = 0.0;
    for (var i = -3; i <= 3; i++) {
        for (var j = -3; j <= 3; j++) {
            let k = exp(-f32(i * i + j * j) / 5.0);
            let g = vec2<f32>(f32(i), f32(j)) + grain;
            let q = vec2<f32>(clamp(x + g.x * pas, zone.x + 0.5, zone.y - 0.5), select(p.y, clamp(p.y + g.y * pas, r.z + 0.5, r.w - 0.5), dedans));
            c += k * textureSampleLevel(t, s, q / taille, 0.0).rgb;
            n += k;
        }
    }
    return vec4<f32>(c / n, 1.0);
}
"#;

/// Image de profondeur posée dans le tampon Z : l'échelle arrive par le numéro d'instance, le décalage par la largeur de la cible.
const POSE_Z: &str = r#"
struct V { @builtin(position) p: vec4<f32>, @location(0) @interpolate(flat) s: f32, @location(1) x: f32 };
@group(0) @binding(0) var t: texture_2d<f32>;
@vertex fn vs(@builtin(vertex_index) i: u32, @builtin(instance_index) s: u32) -> V {
    let q = vec2<f32>(f32(i & 1u) * 4.0 - 1.0, 1.0 - f32(i >> 1u) * 4.0);
    return V(vec4<f32>(q, 0.0, 1.0), f32(s), q.x);
}
@fragment fn fs(v: V) -> @builtin(frag_depth) f32 {
    let n = vec2<i32>(textureDimensions(t));
    // Milieu de la cible : là où l'abscisse de l'écran vaut 0.
    let demi = v.x / dpdx(v.x);
    let q = vec2<i32>(floor(vec2<f32>(demi / v.s + f32(n.x) / 2.0, v.p.y / v.s)));
    return textureLoad(t, clamp(q, vec2<i32>(0), n - 1), 0).r;
}
"#;

const SHADER: &str = r#"
struct D {
    prim: vec4<f32>, env: vec4<f32>, fog: vec4<f32>, blend: vec4<f32>,
    t0: vec4<f32>, t0s: vec4<f32>, t1: vec4<f32>, t1s: vec4<f32>,
    c0: vec4<u32>, a0: vec4<u32>, c1: vec4<u32>, a1: vec4<u32>,
    misc: vec4<u32>, lod: vec4<f32>, ext: vec4<f32>, bruit: vec4<f32>,
};
/// Mélangeur (misc.z), voir `melange` : premier cycle dans les bits 0 à 8, dernier cycle dans les bits 9 à 17.
@group(0) @binding(0) var<uniform> d: D;
@group(1) @binding(0) var tx0: texture_2d<f32>;
@group(1) @binding(1) var sm0: sampler;
@group(1) @binding(2) var tx1: texture_2d<f32>;
@group(1) @binding(3) var sm1: sampler;

// L'ombrage du RDP est linéaire à l'écran (pas de perspective, contrairement aux textures).
struct VO { @builtin(position) p: vec4<f32>, @location(0) @interpolate(linear) c: vec4<f32>, @location(1) st: vec2<f32>, @location(2) lim: vec2<f32> };

@vertex fn vs(@location(0) p: vec4<f32>, @location(1) c: vec4<f32>, @location(2) st: vec2<f32>, @location(3) lim: vec2<f32>, @builtin(instance_index) cote: u32) -> VO {
    var o: VO;
    // lod.w : resserrement horizontal de l'écran large (l'image 4:3 reste au centre, le monde déborde).
    o.p = vec4<f32>(p.x * d.lod.w, p.yzw);
    // Voiles plein écran, bandes de gauche (1) et de droite (2) : la 2e colonne du 4:3 étirée jusqu'au bord (bruit.z : 1 / largeur).
    // Papier peint : une copie de l'écran à gauche (3) et une à droite (4), la texture se répète.
    // Iris : deux copies agrandies (5 et 6) comblent les coins de l'écran large.
    if (cote > 4u) {
        o.p = vec4<f32>(o.p.xy * (0.6 + 0.1 * f32(cote)), p.zw);
    } else if (cote > 2u) {
        o.p.x = (p.x + select(2.0, -2.0, cote == 3u) * p.w) * d.lod.w;
    } else if (cote != 0u) {
        // bruit.w : marge du jeu, de ce bord du 4:3 à son image.
        let e = select(p.w, -p.w, cote == 1u);
        let c = 2.0 * d.bruit.z;
        o.p.x = e + (p.x - e * (1.0 - d.bruit.w - c)) / c * (1.0 - (1.0 - d.bruit.w) * d.lod.w);
        // Étirée, la profondeur s'arrondit autrement : un rien devant un décor posé à la même (fondus de A Bug's Life).
        o.p.z = max(p.z - 0.0005 * p.w, 0.0);
    }
    o.c = c;
    o.st = st;
    o.lim = lim;
    return o;
}

// 0 : filtrage de la console (3 points), 1 : 4 points (PC), 2 : texels nets. Remplacé à la création.
const FILTRE: u32 = 0u;

/// LOD_FRACTION du combineur : 1 sans niveaux de détail.
var<private> lod_frac: f32 = 1.0;

/// Bruit du RDP : un tirage par pixel de la console et par passage, le même d'une partie à l'autre et au centre du 16:9.
/// `hasard` sert à la comparaison alpha ; `grain` est NOISE du combineur : comme sur le RDP, 3 bits suivis de 100000 dans un
/// nombre de 9 bits où 0x180 et plus sont négatifs.
var<private> hasard: f32 = 0.0;
var<private> grain: f32 = 0.0;
fn tirer(p: vec2<f32>) {
    let q = vec2<i32>(floor((p - vec2<f32>(d.bruit.x, 0.0)) / d.lod.y));
    var h = u32(q.x) * 374761393u + u32(q.y) * 668265263u + u32(d.bruit.y) * 2246822519u;
    h = (h ^ (h >> 13u)) * 1274126177u;
    h = h ^ (h >> 16u);
    hasard = f32(h & 255u) / 256.0;
    let n = f32(h & 7u);
    grain = n / 4.0 + 0.125 - select(0.0, 2.0, n > 5.0);
}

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
    let v = textureSampleLevel(t, s, (c + off) / tp.zw, n);
    // Image déjà dessinée : en RDRAM, son alpha tient sur un bit.
    return select(v, vec4<f32>(v.rgb, step(0.5, v.a)), ts.w > 0.5);
}

/// Un étage du mélangeur (P x A + M x B). Quand M est la mémoire, la carte graphique l'ajoute : on rend P et son alpha.
fn melange(m: u32, c: vec4<f32>, ombre: f32) -> vec4<f32> {
    var p = array<vec3<f32>, 4>(c.rgb, c.rgb, d.blend.rgb, d.fog.rgb);
    var alphas = array<f32, 4>(c.a, d.fog.a, ombre, 0.0);
    let a = alphas[(m >> 2u) & 3u];
    let k = (m >> 4u) & 3u;
    let i = m & 3u;
    if (i == 1u) { return vec4<f32>(p[k], 1.0 - a); }
    if (k == 1u) { return vec4<f32>(p[i], a); }
    var b = array<f32, 4>(1.0 - a, 1.0, 1.0, 0.0);
    return vec4<f32>(min(p[i] * a + p[k] * b[(m >> 6u) & 3u], vec3<f32>(1.0)), c.a);
}

/// K4 ou K5, rangés dans misc.w.
fn conv(bit: u32) -> f32 { return f32(extractBits(i32(d.misc.w), bit, 9u)) / 255.0; }

fn rgb_ab(i: u32, comb: vec4<f32>, t0: vec4<f32>, t1: vec4<f32>, sh: vec4<f32>, b: bool) -> vec3<f32> {
    switch i {
        case 0u: { return comb.rgb; }
        case 1u: { return t0.rgb; }
        case 2u: { return t1.rgb; }
        case 3u: { return d.prim.rgb; }
        case 4u: { return sh.rgb; }
        case 5u: { return d.env.rgb; }
        case 6u: { return select(vec3<f32>(1.0), vec3<f32>(0.0), b); }
        case 7u: { return select(vec3<f32>(grain), vec3<f32>(conv(1u)), b); }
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
        case 15u: { return vec3<f32>(conv(10u)); }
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
    if ((d.misc.w & 1u) != 0u) { return d.prim; }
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
        // Image mise en gris : la somme des deux indices est déjà dans la première texture.
        if (d.t1s.w > 1.5) { t0 = vec4<f32>(vec3<f32>(dot(t0.rgb, d.t1s.xyz)), 1.0); t1 = vec4<f32>(0.0); }
    }
    if (d.c0.x == 7u || d.c1.x == 7u || d.misc.y == 3u) { tirer(o.p.xy); }
    var c = cycle(d.c0, d.a0, vec4<f32>(0.0), t0, t1, o.c);
    if (d.misc.x == 2u) { c = cycle(d.c1, d.a1, c, t1, t0, o.c); }
    // Alpha uni (objet qui s'efface) : pas un contour, seule la couverture nulle compte.
    let seuil = select(0.125, 0.5, fwidth(c.a) > 0.0);
    if (d.misc.y == 1u && c.a < d.blend.a) { discard; }
    if (d.misc.y == 2u && c.a < 0.125) { discard; }
    if (d.misc.y == 3u && c.a < hasard) { discard; }
    if (d.misc.y == 4u && c.a < seuil) { discard; }
    if ((d.misc.z & 256u) != 0u) { c = vec4<f32>(melange(d.misc.z, c, o.c.a).rgb, c.a); }
    if ((d.misc.z & 131072u) != 0u) { c = melange(d.misc.z >> 9u, c, o.c.a); }
    // L'image garde la couverture du pixel (pleine), pas l'alpha du combineur : un jeu qui relit l'image comme
    // texture la voit opaque (photos décodées de Bottom of the 9th).
    if ((d.misc.z & 262144u) != 0u) { c.a = 1.0; }
    return c;
}
"#;

/// Du 4:3 au 16:9.
pub const LARGE: f32 = 4.0 / 3.0;

pub struct Target {
    pub color: wgpu::Texture,
    pub w: u32,
    h: u32,
    /// Agrandissement au moment du dessin (le réglage a pu changer depuis).
    pub s: u32,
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
    /// Textures des packs (pack.rs), seulement s'il y en a un.
    hd: Option<crate::pack::Hd>,
    white: wgpu::TextureView,
    pub targets: HashMap<(u32, u32), Target>,
    /// Profondeur par adresse du tampon Z (le jeu l'efface en le dessinant comme image couleur).
    depths: HashMap<(u32, u32), (wgpu::Texture, u32)>,
    zclear: HashMap<u32, Vec<[f32; 4]>>,
    /// Images dont les bandes de l'écran large gardent la couleur d'un voile clair (fondu depuis le blanc).
    clairs: std::collections::HashSet<u32>,
    /// Images dont les côtés sont le reflet d'une image fixe.
    combles: std::collections::HashSet<u32>,
    /// Image que le jeu dessine ; y a-t-il déjà mis une vue en 3D ?
    en_cours: Option<u32>,
    vue_dans: bool,
    /// Pour combler les côtés des images fixes : le dessin, et une copie de l'image.
    fond: Option<(wgpu::RenderPipeline, wgpu::Texture)>,
    /// Pour poser une image de profondeur (`Pass::copie_z`).
    pose_z: Option<wgpu::RenderPipeline>,
    pub scale: u32,
    /// Écran large (`N64_LARGE=1`) : largeur des cibles multipliée par 4/3 pour passer du 4:3 au 16:9.
    pub wide: f32,
    filtre: u32,
    /// Dernière cible dessinée (adresse, largeur).
    pub last: Option<(u32, u32)>,
    /// Images et profondeurs dessinées : taille des points (1 : 8 bits, 2 : 16, 3 : 32) et colonnes touchées de chaque ligne.
    zones: HashMap<Zone, (u32, Lignes)>,
    /// Pour chaque page de RDRAM veillée, l'image qui y a été dessinée en dernier.
    proprio: Box<[Zone]>,
    /// Images relues de la carte graphique, tant qu'elles n'ont pas été redessinées.
    lues: HashMap<Zone, Lue>,
    /// Copie de l'image en cours de mise en gris (`copier`).
    copie: Option<wgpu::Texture>,
}

/// Image relue : tampon ouvert en lecture, largeur, hauteur, échelle et octets par ligne.
struct Lue {
    tampon: wgpu::Buffer,
    w: u32,
    h: u32,
    s: u32,
    pas: u32,
}

/// Adresse, largeur en points, tampon de profondeur ?
pub type Zone = (u32, u32, bool);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Uni {
    prim: [f32; 4],
    env: [f32; 4],
    fog: [f32; 4],
    /// Couleur du mélangeur ; alpha : seuil de transparence.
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
    /// Bruit : abscisse de l'image 4:3 dans la cible, numéro du passage ; puis 1 / largeur de l'image.
    bruit: [f32; 4],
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
        let c = crate::window::carte(None, false)?;
        Some(Renderer::with(c.device, c.queue))
    }

    fn shader(device: &wgpu::Device, filtre: u32) -> wgpu::ShaderModule {
        let mut src = SHADER.replace("const FILTRE: u32 = 0u;", &format!("const FILTRE: u32 = {filtre}u;"));
        if crate::pack::actif() {
            src = src.replace("fn sample(", "fn lire(") + crate::pack::SHADER;
        }
        device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("rdp"), source: wgpu::ShaderSource::Wgsl(src.into()) })
    }

    /// Réglages changés dans le menu pause : cibles refaites à la nouvelle taille, shader refait au nouveau filtre.
    fn suivre(&mut self) {
        use crate::window::OPTS;
        use std::sync::atomic::Ordering::Relaxed;
        let scale = OPTS.echelle.load(Relaxed).clamp(1, 8);
        let wide = if crate::retouches::large() { LARGE } else { 1.0 };
        if scale != self.scale || wide != self.wide {
            self.scale = scale;
            self.wide = wide;
            // Les images déjà dessinées restent à l'écran tant que le jeu ne les a pas refaites (sinon un éclair noir).
            self.depths.clear();
            self.clairs.clear();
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
        let mut r = Renderer { hd: crate::pack::Hd::new(&device, &queue), binds: HashMap::default(), vbuf, ubuf, ubind, uni: Vec::new(), tour: 0, device, queue, shader, layout, ubo_layout, tex_layout, pipelines: HashMap::default(), samplers, textures: HashMap::default(), octets: 0, white, targets: HashMap::default(), depths: HashMap::default(), zclear: HashMap::default(), clairs: Default::default(), combles: Default::default(), en_cours: None, vue_dans: false, fond: None, pose_z: None, scale: 0, wide: 0.0, filtre, last: None, zones: HashMap::default(), proprio: vec![(0, 0, false); crate::mem::RDRAM_SIZE >> n64rt::PAGE_SHIFT].into(), lues: HashMap::default(), copie: None };
        r.suivre();
        r
    }

    /// bit 0 : mélange alpha ; bit 1 : test de profondeur ; bit 2 : écriture de profondeur ; bit 3 : décalque ;
    /// bit 4 : mélange additif ; bit 5 : pixel ajouté à l'image assombrie.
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
                        blend: match key & 49 {
                            0 => None,
                            1 => Some(wgpu::BlendState::ALPHA_BLENDING),
                            b => {
                                use wgpu::{BlendComponent as C, BlendFactor::*, BlendOperation::Add};
                                let (src_factor, dst_factor) = if b == 17 { (SrcAlpha, One) } else { (One, OneMinusSrcAlpha) };
                                Some(wgpu::BlendState { color: C { src_factor, dst_factor, operation: Add }, alpha: C { src_factor: Zero, dst_factor: One, operation: Add } })
                            }
                        },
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
        let ok = self.targets.get(&(cimg, width)).is_some_and(|t| t.h >= h && t.w == w && t.s == s);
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
            let color = mk(wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING);
            self.targets.insert((cimg, width), Target { color, w, h, s, vu: 0 });
        }
        &self.targets[&(cimg, width)]
    }

    /// Garde l'état présent d'une cible, pour la lire pendant qu'on dessine dedans.
    pub fn copier(&mut self, cle: (u32, u32)) -> bool {
        let Some(t) = self.targets.get(&cle) else { return false };
        if self.copie.as_ref().is_none_or(|c| c.size() != t.color.size()) {
            self.copie = Some(self.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: t.color.size(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: t.color.format(),
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            }));
        }
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_texture(t.color.as_image_copy(), self.copie.as_ref().unwrap().as_image_copy(), t.color.size());
        self.queue.submit([enc.finish()]);
        true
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
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            self.depths.insert((zimg, width), (t, h));
        }
        (self.depths[&(zimg, width)].0.create_view(&Default::default()), !ok)
    }

    /// Dessine tous les passages d'une tâche en un seul envoi au GPU, avec des tampons gardés d'une image à l'autre.
    /// Rend les lignes touchées de chaque image et de chaque tampon de profondeur, dans l'ordre.
    pub fn draw_passes(&mut self, passes: &[Pass]) -> Vec<(Zone, u32, Lignes)> {
        let mut faits = Vec::new();
        self.suivre();
        if self.hd.as_mut().is_some_and(|p| p.recevoir(self.tour)) {
            self.binds.clear();
        }
        let s = self.scale as f32;
        // Côtés du 4:3 que le dessin peut dépasser : les deux en plein écran, un seul pour une moitié (vues à 3 et 4 joueurs) ou
        // une vue à côté d'un tableau de bord (F1 World Grand Prix 2).
        // À un ou deux points près : des jeux gardent une marge autour de leur image (scènes de fin de Super Mario 64).
        let cotes = |p: &Pass, d: &Draw| {
            let (a, b, l) = (d.state.scissor[0] - p.cadre[0], d.state.scissor[2] + p.width as f32 - p.cadre[1], p.width as f32);
            // Petite image hors écran (silhouettes de Conker, 64 x 64) : sa marge d'un point est voulue.
            if l < 256.0 {
                return (false, false);
            }
            let (g, dr) = (a <= 2.0, b >= l - 2.0);
            // Une découpe élargie par les retouches sort du 4:3 de ce côté.
            (g && (b >= l / 2.0 - 2.0 || a < -1.0), dr && (a <= l / 2.0 + 2.0 || b > l + 1.0))
        };
        let mut enc = self.device.create_command_encoder(&Default::default());
        let nd: usize = passes.iter().map(|p| p.draws.len()).sum();
        let nv: usize = passes.iter().map(|p| p.verts.len()).sum();
        self.reserver(nv as u64 * std::mem::size_of::<GpuVtx>() as u64, nd as u64 * UNI);
        let mut uni = std::mem::take(&mut self.uni);
        uni.clear();
        uni.resize(nd * UNI as usize, 0);
        let (mut un, mut vn) = (0usize, 0u64);
        for p in passes {
            if !p.clear_depth.is_empty() {
                self.zclear.entry(p.zimg).or_default().extend(&p.clear_depth);
                // Dès maintenant, même si la carte graphique n'efface qu'au prochain dessin : d'ici là, NBA Jam 2000 range ses
                // polices dans ce tampon.
                faits.push(((p.zimg, p.width, true), 2, touchees(p, &p.clear_depth, |_| false)));
            }
            if !p.copie_z.is_empty() {
                self.poser_z(&mut enc, p);
                continue;
            }
            // Un passage qui ne fait qu'effacer le tampon Z ne dessine rien en couleur.
            if (p.draws.iter().all(|d| d.state.solid) && !p.clear_depth.is_empty() && p.clear.is_none()) || (p.draws.is_empty() && p.clear.is_none()) {
                continue;
            }
            // Liste folle : une image plus grande que toute la RDRAM (8 Mo) épuiserait la mémoire de la carte graphique.
            if p.width as u64 * p.height as u64 * 2 > 8 << 20 {
                continue;
            }
            let (u0, v0) = (un, vn);
            un += p.draws.len();
            let vbytes = bytes(&p.verts);
            if !vbytes.is_empty() {
                self.queue.write_buffer(&self.vbuf, v0, vbytes);
                vn += vbytes.len() as u64;
            }
            let (tw, th, cview) = {
                let t = self.target(p.cimg, p.width, p.height);
                (t.w, t.h, t.color.create_view(&Default::default()))
            };
            let mut etats = Vec::with_capacity(p.draws.len());
            for (k, d) in p.draws.iter().enumerate() {
                let mut u = uniforms(d);
                // Texture prise dans une image dessinée : lue sur la carte graphique, côtés de l'écran large compris.
                for (i, t) in d.state.tex.iter().enumerate() {
                    let Some((t, tile)) = t else { continue };
                    let Some((cle, [x, y])) = t.cible else { continue };
                    let Some(c) = self.targets.get(&cle) else { continue };
                    let e = c.s as f32;
                    let tp = [tile.uls as f32 / 4.0 - x - (c.w as f32 / e - cle.1 as f32) / 2.0, tile.ult as f32 / 4.0 - y, c.w as f32 / e, c.h as f32 / e];
                    let ts = [1.0, 1.0, 0.0, 1.0];
                    if let Some([r, v, b]) = t.gris {
                        // Deux indices d'un octet par point.
                        if i == 0 {
                            (u.t0, u.t0s) = ([tile.uls as f32 / 8.0 + tp[0] - tile.uls as f32 / 4.0, tp[1], tp[2], tp[3]], [0.5, 1.0, 0.0, 1.0]);
                            u.ext[..2].fill(-1.0);
                        }
                        (u.t1, u.t1s) = ([0.0; 4], [r, v, b, 2.0]);
                        continue;
                    }
                    if i == 0 { (u.t0, u.t0s) = (tp, ts) } else { (u.t1, u.t1s) = (tp, ts) }
                    u.ext[i * 2..i * 2 + 2].fill(-1.0);
                }
                u.lod[1] = s;
                u.lod[3] = p.width as f32 * s / tw as f32;
                u.bruit = [(tw as f32 - p.width as f32 * s) / 2.0, (self.tour & 0xFFFF) as f32, 1.0 / p.width as f32, 2.0 * p.cadre[0] / p.width as f32];
                let o = (u0 + k) * UNI as usize;
                uni[o..o + std::mem::size_of::<Uni>()].copy_from_slice(bytes(std::slice::from_ref(&u)));
                let key = pipeline_key(d);
                self.pipeline(key);
                etats.push((key, self.textures_du_lot(d)));
            }
            let (dview, fresh) = self.depth(p.zimg, p.width, tw, th);
            let zclear = self.zclear.remove(&p.zimg).is_some() || fresh;
            let vue = |d: &Draw| cotes(p, d) != (false, false) && decor(p, d) && !voile(p, d);
            // Une image est souvent dessinée en plusieurs passages : la 3D d'abord, son calque ensuite. Le jeu passe à une autre
            // adresse pour la suivante.
            let nouvelle = p.width >= 256 && self.en_cours.replace(p.cimg) != Some(p.cimg) || p.clear.is_some();
            self.vue_dans &= !nouvelle;
            let fixe = if tw as f32 > p.width as f32 * s && p.marge == 0.0 { image_fixe(p, cotes, vue, self.vue_dans) } else { None };
            self.vue_dans |= p.width >= 256 && p.draws.iter().any(vue);
            // Une scène en 3D remplace l'image fixe : ce qu'elle laisse à découvert sur les côtés redevient noir.
            let reste = nouvelle && fixe.is_none() && self.combles.contains(&p.cimg) && p.draws.iter().any(|d| perspective(p, d));
            if reste || fixe.is_some() {
                self.combles.remove(&p.cimg);
            }
            // L'image suivante recouvre tout le 4:3 sans déborder : sur la console il ne reste rien du voile. Les bandes redeviennent noires.
            if reste || self.clairs.contains(&p.cimg) && fixe.is_none() && recouvre(p, &p.draws, cotes, (0.0, p.height.min(p.width * 3 / 4) as f32), 8).is_some() {
                self.clairs.remove(&p.cimg);
                let l = tw.saturating_sub(p.width * self.scale) / 2;
                let noir = [0, 0, 0, 255].repeat((l * th) as usize);
                for x in [0, tw - l].into_iter().filter(|_| l > 0) {
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo { texture: &self.targets[&(p.cimg, p.width)].color, mip_level: 0, origin: wgpu::Origin3d { x, y: 0, z: 0 }, aspect: wgpu::TextureAspect::All },
                        &noir,
                        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(l * 4), rows_per_image: Some(th) },
                        wgpu::Extent3d { width: l, height: th, depth_or_array_layers: 1 },
                    );
                }
            }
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
                self.fini(p, &mut faits);
                continue;
            }
            rp.set_vertex_buffer(0, self.vbuf.slice(v0..vn));
            // La cible fait au moins 240 lignes : la hauteur du passage est rapportée à celle de la cible.
            rp.set_viewport(0.0, 0.0, tw as f32, p.height.max(1) as f32 * s, 0.0, 1.0);
            // Image 4:3 au centre de la cible ; la 3D plein écran prend toute la largeur, les voiles s'y prolongent.
            let off = (tw as f32 - p.width as f32 * s) / 2.0;
            let retrait = crate::retouches::retrait();
            let mut avant = None;
            let (mut decoupe, mut lot) = (None, None);
            for (k, d) in p.draws.iter().enumerate() {
                let sc = d.state.scissor;
                // Bandes à dessiner, et ce que le shader y met (voir `cote` dans `vs`).
                let (mut bandes, mut n, mut genre) = ([[0; 4]; 3], 1, [0u32; 3]);
                if p.marge > 0.0 {
                    // Marge du jeu recouverte : la 3D et les aplats débordent du côté où leur découpe touche le bord.
                    let [g, ha, dr, ba] = if off > 0.0 && d.state.borde { crate::gfx::bords(sc, p.width as f32, p.height as f32, p.marge) } else { [false; 4] };
                    let x0 = (if g { 0.0 } else { sc[0] * s + off } as u32).min(tw);
                    let x1 = (if dr { tw as f32 } else { sc[2] * s + off } as u32).min(tw);
                    let y0 = if ha { 0 } else { ((sc[1] * s) as u32).min(th) };
                    let y1 = ((if ba { p.height as f32 } else { sc[3] } * s) as u32).min(th);
                    bandes[0] = [x0, y0, x1, y1];
                } else {
                    // Dans les deux formats, une découpe arrêtée un point avant le bord va jusqu'à lui : le téléviseur cachait la
                    // colonne laissée à la couleur d'effacement (trait bleu à droite des menus de Diddy Kong Racing).
                    let bords = cotes(p, d);
                    let (gauche, droit) = if off > 0.0 { bords } else { (false, false) };
                    let etire = gauche || droit;
                    let voile = etire && voile(p, d) && !(d.state.solid && recouvre(p, &p.draws[k + 1..], cotes, (sc[1], sc[3]), 5).is_some());
                    let iris = if voile && gauche && droit { iris(p, d, tw as f32 / (p.width as f32 * s)) } else { None };
                    let (iris, comble) = (iris.is_some(), iris != Some(false));
                    let papier = gauche && droit && !voile && papier(p, d);
                    let prolonge = d.state.rect && d.state.borde && d.state.tex[0].is_some();
                    let deborde = iris || papier || prolonge || !voile && !d.state.rect && !(d.state.plat_coupe && a_plat(p, d));
                    if voile && !iris && clair(p, d) {
                        self.clairs.insert(p.cimg);
                    } else if etire && deborde && !d.state.solid {
                        self.clairs.remove(&p.cimg);
                    }
                    // Image du jeu en train de rétrécir (génériques) : le débord part avec elle, sans saut.
                    let (part, milieu) = ((sc[2] - sc[0]) / p.width as f32, p.width as f32 / 2.0);
                    let e = if etire || !deborde || d.state.solid || retrait >= 1.0 {
                        [0.0; 2]
                    } else if sc[0] < milieu && sc[2] > milieu {
                        [off * ((part - retrait) / (1.0 - retrait)).max(0.0); 2]
                    } else if retrait == 0.0 {
                        // Vue d'une moitié de l'écran : du côté du bord seulement.
                        [(sc[2] <= milieu) as u32 as f32, (sc[0] >= milieu) as u32 as f32].map(|c| c * off * 2.0 * part)
                    } else {
                        [0.0; 2]
                    };
                    let centre = (
                        if gauche && deborde { if sc[0] < -1.0 { sc[0] * s + off } else { 0.0 } } else if bords.0 { off + p.cadre[0] * s } else { sc[0] * s + off - e[0] },
                        if droit && deborde { if sc[2] > p.width as f32 + 1.0 { sc[2] * s + off } else { tw as f32 } } else if bords.1 { off + p.cadre[1] * s } else { sc[2] * s + off + e[1] },
                    );
                    // Un voile s'arrête souvent une demi-colonne ou une colonne avant le bord (caché par le téléviseur) :
                    // la bande de droite reprend à la dernière colonne du 4:3.
                    let droite = off + (p.cadre[1] - if voile && !iris { 1.0 } else { 0.0 }) * s;
                    // De même à gauche : la bande déborde d'une colonne.
                    let debut = if gauche { off + p.cadre[0] * s + if voile && !iris { s } else { 0.0 } } else { 0.0 };
                    let x = [
                        if voile && !iris { (centre.0.max(debut), if droit { centre.1.min(droite) } else { centre.1 }) } else { centre },
                        (0.0, debut),
                        (if droit { droite } else { tw as f32 }, tw as f32),
                    ];
                    let (y0, y1) = (((sc[1] * s) as u32).min(th), ((sc[3] * s) as u32).min(th));
                    bandes = x.map(|(a, b)| [(a as u32).min(tw), y0, (b as u32).min(tw), y1]);
                    n = if (voile && comble) || papier { 3 } else { 1 };
                    genre = if iris { [0, 5, 5] } else if papier { [0, 3, 4] } else { [0, 1, 2] };
                }
                let (key, tex) = &etats[k];
                if avant != Some(*key) {
                    rp.set_pipeline(&self.pipelines[key]);
                    avant = Some(*key);
                }
                rp.set_bind_group(0, &self.ubind, &[((u0 + k) as u64 * UNI) as u32]);
                if lot != Some(tex) {
                    rp.set_bind_group(1, tex, &[]);
                    lot = Some(tex);
                }
                for ([x0, y0, x1, y1], cote) in bandes.into_iter().zip(genre).take(n) {
                    if x1 > x0 && y1 > y0 {
                        if decoupe != Some([x0, y0, x1, y1]) {
                            rp.set_scissor_rect(x0, y0, x1 - x0, y1 - y0);
                            decoupe = Some([x0, y0, x1, y1]);
                        }
                        rp.draw(d.first..d.first + d.count, cote..if cote == 5 { 7 } else { cote + 1 });
                    }
                }
                if fixe == Some(k) {
                    drop(rp);
                    self.combler(&mut enc, p, &p.draws[..=k]);
                    self.clairs.remove(&p.cimg);
                    self.combles.insert(p.cimg);
                    rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &cview, resolve_target: None, depth_slice: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &dview,
                            depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }),
                            stencil_ops: None,
                        }),
                        ..Default::default()
                    });
                    rp.set_vertex_buffer(0, self.vbuf.slice(v0..vn));
                    rp.set_viewport(0.0, 0.0, tw as f32, p.height.max(1) as f32 * s, 0.0, 1.0);
                    (avant, decoupe, lot) = (None, None, None);
                }
            }
            drop(rp);
            self.fini(p, &mut faits);
        }
        if un > 0 {
            self.queue.write_buffer(&self.ubuf, 0, &uni[..un * UNI as usize]);
        }
        self.uni = uni;
        self.queue.submit([enc.finish()]);
        faits
    }

    /// Met l'image `copie_z` dans le tampon de profondeur, ses colonnes de bord prolongées sur les côtés de l'écran large.
    fn poser_z(&mut self, enc: &mut wgpu::CommandEncoder, p: &Pass) {
        let (tw, th) = {
            let t = self.target(p.cimg, p.width, p.height);
            (t.w, t.h)
        };
        self.zclear.remove(&p.zimg);
        let (vue, _) = self.depth(p.zimg, p.width, tw, th);
        let taille = wgpu::Extent3d { width: p.width, height: p.copie_z.len() as u32 / p.width, depth_or_array_layers: 1 };
        let t = self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: taille,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let lignes = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(p.width * 4), rows_per_image: None };
        self.queue.write_texture(t.as_image_copy(), &bytes(&p.copie_z)[..(taille.width * taille.height * 4) as usize], lignes, taille);
        let pipeline = self.pose_z.get_or_insert_with(|| {
            let m = self.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("profondeur"), source: wgpu::ShaderSource::Wgsl(POSE_Z.into()) });
            self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: None,
                vertex: wgpu::VertexState { module: &m, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                fragment: Some(wgpu::FragmentState { module: &m, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[] }),
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState { format: wgpu::TextureFormat::Depth32Float, depth_write_enabled: Some(true), depth_compare: Some(wgpu::CompareFunction::Always), stencil: Default::default(), bias: Default::default() }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        });
        let groupe = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&t.create_view(&Default::default())) }],
        });
        let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &vue,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        // Un point de l'image couvre `scale` points de la cible, au milieu de celle-ci.
        let s = self.scale as f32;
        rp.set_viewport(0.0, 0.0, tw as f32, taille.height.min(th / self.scale) as f32 * s, 0.0, 1.0);
        rp.set_pipeline(pipeline);
        rp.set_bind_group(0, &groupe, &[]);
        rp.draw(0..3, self.scale..self.scale + 1);
    }

    /// Écran large : les côtés d'une image fixe sont comblés par son reflet, de plus en plus flou en s'éloignant.
    fn combler(&mut self, enc: &mut wgpu::CommandEncoder, p: &Pass, draws: &[Draw]) {
        let t = &self.targets[&(p.cimg, p.width)];
        let taille = t.color.size();
        if self.fond.as_ref().is_none_or(|(_, c)| c.size() != taille) {
            let c = self.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: taille,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let pipeline = self.fond.take().map(|f| f.0).unwrap_or_else(|| {
                let m = self.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("reflet"), source: wgpu::ShaderSource::Wgsl(REFLET.into()) });
                self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: None,
                    layout: None,
                    vertex: wgpu::VertexState { module: &m, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                    fragment: Some(wgpu::FragmentState { module: &m, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())] }),
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    multiview_mask: None,
                    cache: None,
                })
            });
            self.fond = Some((pipeline, c));
        }
        let (pipeline, copie) = self.fond.as_ref().unwrap();
        enc.copy_texture_to_texture(t.color.as_image_copy(), copie.as_image_copy(), taille);
        let gauche = (t.w - p.width * t.s) as f32 / 2.0;
        // Lignes de l'image : le flou n'y mêle pas le noir laissé au-dessus et au-dessous.
        let y = draws.iter().filter(|d| d.state.tex[0].is_some()).flat_map(|d| p.verts[d.first as usize..(d.first + d.count) as usize].iter().map(|v| ((1.0 - v.pos[1] / v.pos[3]) / 2.0 * p.height as f32).max(d.state.scissor[1]).min(d.state.scissor[3]) * t.s as f32)); // pas `clamp` : une découpe vide a ses bords inversés
        let [haut, bas] = y.fold([f32::MAX, 0.0f32], |[a, b], y| [a.min(y), b.max(y)]);
        let bas = bas.min((p.height * t.s) as f32);
        // Les trois premières colonnes sont souvent sales, le téléviseur les cachait (Conker) : le reflet les recouvre.
        let bords = [p.cadre[0] + 3.0, p.cadre[1] - 3.0].map(|x| (gauche + x * t.s as f32).round());
        let regl = self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 32, usage: wgpu::BufferUsages::UNIFORM, mapped_at_creation: true });
        if let Ok(mut m) = regl.slice(..).get_mapped_range_mut() {
            // Largeur peinte depuis chaque bord : plus loin, un trou que le jeu remplira après (papier du dossier de GoldenEye).
            let large = |bord: f32, sens: f32| {
                let peint = |x: f32, k: usize| draws.iter().any(|d| couvre(p, d, bord + sens * x, p.height as f32 * (k as f32 + 0.5) / 8.0));
                let rangs: Vec<usize> = (0..8).filter(|k| peint(12.5, *k)).collect();
                let n = (4..15).take_while(|i| rangs.iter().all(|k| peint(*i as f32 * 4.0 + 0.5, *k))).count();
                if n == 11 || n == 0 { bords[1] - bords[0] } else { (n as f32 * 4.0 + 4.0) * t.s as f32 }
            };
            m.copy_from_slice(bytes(&[bords[0], bords[1], haut.max(0.0).round(), bas.round(), t.s as f32, large(p.cadre[0], 1.0), large(p.cadre[1], -1.0), 0.0]));
        }
        regl.unmap();
        let groupe = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: regl.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&copie.create_view(&Default::default())) },
                // Bord en s et en t, texels adoucis.
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.samplers[17]) },
            ],
        });
        let vue = t.color.create_view(&Default::default());
        let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &vue, resolve_target: None, depth_slice: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
            ..Default::default()
        });
        rp.set_pipeline(pipeline);
        rp.set_bind_group(0, &groupe, &[]);
        for (a, b) in [(0, bords[0] as u32), (bords[1] as u32, t.w)] {
            if a < b {
                rp.set_scissor_rect(a, 0, b - a, t.h);
                rp.draw(0..3, 0..1);
            }
        }
    }

    fn fini(&mut self, p: &Pass, faits: &mut Vec<(Zone, u32, Lignes)>) {
        self.last = Some((p.cimg, p.width));
        self.tour += 1;
        if let Some(t) = self.targets.get_mut(&(p.cimg, p.width)) {
            t.vu = self.tour;
        }
        faits.push(((p.cimg, p.width, false), p.siz, touchees(p, if p.clear.is_some() { std::slice::from_ref(&p.efface) } else { &[] }, |_| true)));
        faits.push(((p.zimg, p.width, true), 2, touchees(p, &[], |d| pipeline_key(d) & 4 != 0)));
    }

    /// Les pages de RDRAM couvertes par ces lignes contiennent désormais cette image.
    fn marquer(&mut self, mem: &mut crate::mem::Mem, (cle, siz, neuves): (Zone, u32, Lignes)) {
        let (adr, w, _) = cle;
        // Adresse jamais posée par le jeu.
        if adr == 0 {
            return;
        }
        if neuves.is_empty() {
            return;
        }
        self.lues.remove(&cle);
        let zone = self.zones.entry(cle).or_default();
        if zone.0 != siz {
            *zone = (siz, Vec::new());
        }
        let pas = (w << siz) >> 1;
        for (y, &(a, b)) in neuves.iter().enumerate().filter(|(_, (a, b))| a < b) {
            let l = adr + y as u32 * pas;
            let (a, b) = (l + ((a << siz) >> 1), l + ((b << siz) >> 1));
            for p in (a >> n64rt::PAGE_SHIFT) as usize..=((b - 1) >> n64rt::PAGE_SHIFT) as usize {
                if p >= mem.veille.len() {
                    continue;
                }
                let d = (p << n64rt::PAGE_SHIFT) as u32;
                mem.verifier(p);
                if mem.veille[p] == 0 || self.proprio[p] != cle {
                    // Page réécrite depuis : ce qui y avait été dessiné avant ne compte plus.
                    let (y0, y1) = (d.saturating_sub(adr) / pas.max(1), (d + 4095).saturating_sub(adr) / pas.max(1));
                    zone.1.iter_mut().take(y1 as usize + 1).skip(y0 as usize).for_each(|l| *l = (w, 0));
                    self.proprio[p] = cle;
                    mem.dessin[p] = (4096, 0);
                }
                let (de, vers) = mem.dessin[p];
                mem.dessin[p] = (de.min(a.saturating_sub(d) as u16), vers.max((b - d).min(4096) as u16));
                if mem.veille[p] != 1 {
                    mem.veiller(p, 1);
                }
            }
        }
        if zone.1.len() < neuves.len() {
            zone.1.resize(neuves.len(), (w, 0));
        }
        for (l, n) in zone.1.iter_mut().zip(neuves) {
            *l = (l.0.min(n.0), l.1.max(n.1));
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
        let mut hd = [None, None];
        let mut garde = true;
        for i in 0..2 {
            if let Some((t, tile)) = &d.state.tex[i] {
                if t.cible.is_some() {
                    smp[i] = 9 + 2 * 3 + 2;
                    garde = false;
                    continue;
                }
                let mode = |c: u32, m: u32| if m == 0 { 2 } else if c & 1 != 0 { 1 } else { 0 };
                let filt = if (d.state.omh >> 12) & 3 != 0 && (d.state.omh >> 20) & 3 < 2 { 1 } else { 0 };
                smp[i] = filt * 9 + mode(tile.cms, tile.masks) * 3 + mode(tile.cmt, tile.maskt);
                hd[i] = self.hd.as_mut().and_then(|p| p.vue(t, self.tour));
                cle[i] = if hd[i].is_some() { !t.key } else { t.key };
            }
        }
        if let Some(b) = self.binds.get(&(cle, smp)).filter(|_| garde) {
            return b.clone();
        }
        let mut views = [self.white.clone(), self.white.clone()];
        for i in 0..2 {
            if let Some((t, _)) = &d.state.tex[i] {
                views[i] = match t.cible {
                    Some(_) if t.gris.is_some() => self.copie.as_ref().map_or(self.white.clone(), |c| c.create_view(&Default::default())),
                    Some((c, _)) => self.targets.get(&c).map_or(self.white.clone(), |c| c.color.create_view(&Default::default())),
                    None => hd[i].take().unwrap_or_else(|| self.texture(t)),
                };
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
        if garde {
            self.binds.insert((cle, smp), b.clone());
        }
        b
    }

    /// L'image dessinée en `a` : sa zone, la taille de ses points, et le point (colonne, ligne) s'il a été touché.
    fn point(&self, a: u32) -> Option<(Zone, u32, u32, u32)> {
        let z = self.proprio[(a >> n64rt::PAGE_SHIFT) as usize];
        let (siz, lignes) = self.zones.get(&z)?;
        let n = (a.checked_sub(z.0)? << 1) >> siz;
        let (x, y) = (n % z.1, n / z.1);
        let l = lignes.get(y as usize)?;
        (l.0 <= x && x < l.1).then_some((z, *siz, x, y))
    }

    pub fn dessine(&self, a: u32) -> bool {
        self.point(a).is_some()
    }

    /// Origine, dans une image couleur 16 bits, d'une texture prise en `a`.
    pub fn origine(&self, a: u32) -> Option<((u32, u32), [f32; 2])> {
        self.point(a).filter(|(z, siz, ..)| !z.2 && *siz == 2).map(|(z, _, x, y)| ((z.0, z.1), [x as f32, y as f32]))
    }

    /// Taille des points de l'image dessinée dans cette page.
    pub fn taille(&self, page: usize) -> Option<u32> {
        self.zones.get(&self.proprio[page]).map(|z| z.0)
    }

    /// Recopie en RDRAM, au format et à la résolution de la console, une page veillée. Seuls les points
    /// touchés le sont : le reste peut servir à autre chose (piles de fils de Toy Story 2, niveau chargé sur l'ancien tampon des
    /// menus de GoldenEye). L'image vient de la carte graphique en une fois ; les autres pages attendent d'être lues.
    pub fn relire(&mut self, mem: &mut crate::mem::Mem, page: usize) {
        let cle = self.proprio[page];
        let Some(&(siz, _)) = self.zones.get(&cle) else { return mem.veiller(page, 0) };
        // Effacement que la carte graphique n'a pas encore fait.
        let efface = if cle.2 { self.zclear.get(&cle.0).cloned().unwrap_or_default() } else { Vec::new() };
        if !self.lues.contains_key(&cle) {
            if std::env::var_os("N64_FBDBG").is_some() {
                eprintln!("[fb] relecture de {:x} (largeur {}, profondeur {}, points {siz}) pour la page {page:x}", cle.0, cle.1, cle.2);
            }
            let lue = if cle.2 {
                self.depths.get(&(cle.0, cle.1)).and_then(|(t, h)| self.lire(t, t.width(), *h, self.scale))
            } else {
                self.targets.get(&(cle.0, cle.1)).and_then(|t| self.lire(&t.color, t.w, (self.zones[&cle].1.len() as u32 * t.s).min(t.h), t.s))
            };
            match lue {
                Some(lue) => _ = self.lues.insert(cle, lue),
                None if efface.is_empty() => return mem.veiller(page, 0),
                None => {}
            }
        }
        let (lignes, lue) = (&self.zones[&cle].1, self.lues.get(&cle));
        let px = lue.and_then(|l| l.tampon.slice(..).get_mapped_range().ok());
        let (adr, w, prof) = cle;
        let etale = prof && crate::retouches::Z_LARGE.load(std::sync::atomic::Ordering::Relaxed);
        let (debut, fin) = ((page << n64rt::PAGE_SHIFT) as u32, ((page + 1) << n64rt::PAGE_SHIFT) as u32);
        let (n0, n1) = ((debut.saturating_sub(adr) << 1) >> siz, ((fin - adr) << 1) >> siz);
        for n in n0..n1 {
            let (x, y) = (n % w, n / w);
            let Some(l) = lignes.get(y as usize) else { break };
            if x < l.0 || x >= l.1 {
                continue;
            }
            let (fx, fy) = (x as f32, y as f32);
            let c: [u8; 4] = if efface.iter().any(|r| r[0] <= fx && fx < r[2] && r[1] <= fy && fy < r[3]) {
                1f32.to_le_bytes()
            } else {
                let (Some(lue), Some(px)) = (lue, &px) else { continue };
                let (tw, s) = (lue.w, lue.s);
                if (y + 1) * s > lue.h {
                    continue;
                }
                let col = if etale { (2 * x + 1) * tw / (2 * w) } else { (tw - w * s) / 2 + x * s + s / 2 };
                let o = ((y * s + s / 2) * lue.pas + col * 4) as usize;
                px[o..o + 4].try_into().unwrap()
            };
            let (v, bits) = if prof {
                (profondeur(f32::from_le_bytes(c)) as u32, 16)
            } else {
                let q = |i: usize| (c[i] >> 3) as u32;
                match siz {
                    1 => (c[0] as u32, 8),
                    2 => (q(0) << 11 | q(1) << 6 | q(2) << 1 | (c[3] >= 128) as u32, 16),
                    _ => (u32::from_be_bytes(c), 32),
                }
            };
            let a = adr + ((n << siz) >> 1);
            let sh = 32 - bits - 8 * (a & 3);
            let m = &mut mem.rdram[(a >> 2) as usize];
            *m = *m & !((u32::MAX >> (32 - bits)) << sh) | v << sh;
        }
        mem.veiller(page, mem.veille[page] + 1);
    }

    /// Lit l'image d'une cible (RGBA, à l'échelle) ; None si elle n'existe pas.
    pub fn read(&self, cimg: u32, width: u32, height: u32) -> Option<(u32, u32, Vec<u8>)> {
        let t = self.targets.get(&(cimg, width))?;
        let l = self.lire(&t.color, t.w, (height * t.s).min(t.h), t.s)?;
        let data = l.tampon.slice(..).get_mapped_range().ok()?;
        Some((l.w, l.h, data.chunks_exact(l.pas as usize).flat_map(|r| &r[..(l.w * 4) as usize]).copied().collect()))
    }

    /// Toute image restée sur la carte graphique est recopiée en RDRAM (état instantané).
    pub fn tout_relire(&mut self, mem: &mut crate::mem::Mem) {
        for p in 0..mem.veille.len() {
            mem.verifier(p);
            if crate::mem::a_relire(mem.veille[p]) {
                self.relire(mem, p);
            }
        }
    }

    /// Plus rien n'est dessiné : la RDRAM vient d'être remplacée.
    pub fn oublier(&mut self) {
        self.targets.clear();
        self.depths.clear();
        self.zones.clear();
        self.zclear.clear();
        self.lues.clear();
        self.binds.clear();
        self.clairs.clear();
        self.combles.clear();
    }

    /// Images dessinées, à leur définition, avec les pages de RDRAM qu'elles occupent. À une autre définition (réglage changé), ou au-delà
    /// de 4x, elles ne sont pas reprises : la RDRAM en a une copie à la définition de la console, le temps que le jeu redessine.
    pub fn etat(&mut self, f: &mut crate::etat::Flux, mem: &mut crate::mem::Mem) {
        self.suivre();
        type Cle = (u32, u32);
        let mut cibles: Vec<(Cle, (u32, u32, u32), u64)> = self.targets.iter().filter(|(k, t)| t.s <= 4 && self.proprio.iter().any(|p| (p.0, p.1, p.2) == (k.0, k.1, false))).map(|(k, t)| (*k, (t.w, t.h, t.s), t.vu)).collect();
        cibles.sort();
        let mut zones: Vec<(Cle, u32, Lignes)> = self.zones.iter().filter(|(k, _)| !k.2 && cibles.iter().any(|c| c.0 == (k.0, k.1))).map(|(k, z)| ((k.0, k.1), z.0, z.1.clone())).collect();
        zones.sort();
        let mut pages: Vec<(u32, Cle, (u16, u16), u8)> = (0..mem.veille.len()).filter(|&p| mem.veille[p] != 0 && !self.proprio[p].2).map(|p| (p as u32, (self.proprio[p].0, self.proprio[p].1), mem.dessin[p], mem.veille[p])).collect();
        crate::champs!(f, cibles, zones, pages, self.tour, self.last, self.en_cours, self.vue_dans);
        let mut ens = [&self.clairs, &self.combles].map(|e| e.iter().copied().collect::<Vec<u32>>());
        ens.iter_mut().for_each(|e| e.sort());
        crate::champs!(f, ens);
        if !f.lire {
            for ((a, w), (_, h, s), _) in cibles {
                let mut px = self.read(a, w, h / s).map_or(Vec::new(), |i| i.2);
                f.bloc(&mut px);
            }
            return;
        }
        self.oublier();
        let [clairs, combles] = ens;
        (self.clairs, self.combles) = (clairs.into_iter().collect(), combles.into_iter().collect());
        for (k, (w, h, s), vu) in cibles {
            let mut px: Vec<u8> = Vec::new();
            f.bloc(&mut px);
            if s != self.scale || w != ((k.1 * s) as f32 * self.wide).round() as u32 & !1 || px.len() != (w * h * 4) as usize {
                continue;
            }
            let t = self.target(k.0, k.1, h / s);
            if (t.w, t.h) != (w, h) {
                self.targets.remove(&k);
                continue;
            }
            let lignes = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: None };
            let taille = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
            self.queue.write_texture(self.targets[&k].color.as_image_copy(), &px, lignes, taille);
            self.targets.get_mut(&k).unwrap().vu = vu;
        }
        for (k, siz, lignes) in zones {
            if self.targets.contains_key(&k) {
                self.zones.insert((k.0, k.1, false), (siz, lignes));
            }
        }
        for (p, k, dessin, veille) in pages {
            if self.zones.contains_key(&(k.0, k.1, false)) && (p as usize) < mem.veille.len() {
                self.proprio[p as usize] = (k.0, k.1, false);
                mem.dessin[p as usize] = dessin;
                mem.veiller(p as usize, veille);
            }
        }
    }

    /// Les premières lignes d'une texture de 4 octets par point, dans un tampon lisible.
    fn lire(&self, t: &wgpu::Texture, w: u32, h: u32, s: u32) -> Option<Lue> {
        let pas = (w * 4).div_ceil(256) * 256;
        let tampon = self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (pas * h) as u64, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: t, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &tampon, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(pas), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);
        tampon.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        self.device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        Some(Lue { tampon, w, h, s, pas })
    }

    /// La cible affichée par le VI : celle dont l'image contient `origin`, d'abord de la largeur du VI (GoldenEye : 320 et 440 à la
    /// même adresse ; StarCraft 64 : l'ancien écran de 640 points, 640 octets après le début de l'image), sinon la dernière dessinée.
    /// Seulement si ses points ont la taille affichée (`siz`) : les films 32 bits de Resident Evil 2, faits en RDRAM, prennent la
    /// place d'images 16 bits.
    pub fn target_for(&self, origin: u32, width: u32, siz: u32) -> Option<(u32, u32)> {
        let meme = |k: &(u32, u32)| self.zones.get(&(k.0, k.1, false)).is_none_or(|z| z.0 == siz);
        self.targets.iter().filter(|(k @ (a, w), _)| origin >= *a && origin < a + w * 2 * 16 && meme(k)).max_by_key(|((a, w), t)| (*w == width, *a, t.vu)).map(|(k, _)| *k)
    }
}

/// Colonnes touchées de chaque ligne : [début, fin[.
type Lignes = Vec<(u32, u32)>;

/// Ce que les lots choisis du passage peuvent couvrir (cadre de leurs sommets, dans leur découpe), et ce que le jeu y a effacé.
fn touchees(p: &Pass, efface: &[[f32; 4]], choix: impl Fn(&Draw) -> bool) -> Lignes {
    let mut lignes = Lignes::new();
    let (w, h) = (p.width, p.height.max(1));
    let mut marque = |x0: f32, y0: f32, x1: f32, y1: f32| {
        // Le RDP compte en quarts de pixel : sans cet arrondi, un bord calculé à 40,000003 marquait une 41e ligne, et
        // la recopie écrasait ce qui suit l'image (curseur de Vigilante 8, rangé juste après une bande de 40 lignes).
        let [x0, y0, x1, y1] = [x0, y0, x1, y1].map(|v| (v * 4.0).round() / 4.0);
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
    for r in efface {
        marque(r[0], r[1], r[2], r[3]);
    }
    for d in p.draws.iter().filter(|d| choix(d)) {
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
    lignes
}

/// Valeur du tampon Z (3 bits d'exposant, 11 de mantisse, 2 de pente) rapportée à 0..1.
pub fn profondeur_lue(v: u16) -> f32 {
    let (e, m) = (v as u32 >> 13, v as u32 >> 2 & 0x7FF);
    ((0x40000 - (0x40000 >> e)) + (m << (6 - e.min(6)))) as f32 / 262143.0
}

/// Profondeur au format du tampon Z : 18 bits rangés en exposant (3 bits) et mantisse (11 bits), puis deux bits de pente laissés à zéro.
fn profondeur(d: f32) -> u16 {
    let z = (d.clamp(0.0, 1.0) * 262143.0) as u32;
    let e = (!(z << 14)).leading_zeros().min(7);
    ((e << 11 | (z >> 6u32.saturating_sub(e)) & 0x7FF) << 2) as u16
}

/// Réglages du mélangeur (P, A, M, B) qui donnent la couleur finale. En un cycle, il applique les réglages du
/// premier (le combineur, ceux du second) ; en deux cycles le premier sert au brouillard.
fn melangeur(s: &crate::gfx::DrawState) -> (u32, u32, u32, u32) {
    let c = s.oml << if (s.omh >> 20) & 3 == 0 { 0 } else { 2 };
    (c >> 30, (c >> 26) & 3, (c >> 22) & 3, (c >> 18) & 3)
}

/// 0 × pixel + 1 × mémoire : l'image ne change pas (cadres du menu de Shadows of the Empire).
const MEMOIRE_SEULE: (u32, u32, u32, u32) = (0, 3, 1, 2);

fn aplat(d: &Draw) -> bool {
    d.state.tex.iter().all(|t| t.is_none())
}

/// Texture transparente mise par un seul rectangle sur toute la largeur : toute l'image (éblouissement d'Aerofighter's Assault),
/// ou une bande où elle est très étirée (titre de The World Is Not Enough).
fn lueur(p: &Pass, d: &Draw) -> bool {
    let (s, v) = (&d.state, &p.verts[d.first as usize..(d.first + d.count) as usize]);
    s.rect && s.plein && !s.borde && d.count == 6 && !aplat(d) && pipeline_key(d) & 7 == 1
        && ((v[0].pos[1] - v[4].pos[1]) / 2.0 * p.height as f32 >= 0.95 * (s.scissor[3] - s.scissor[1]) || (v[4].st[0] - v[0].st[0]).abs() <= 0.25 * p.width as f32)
}

/// Texture d'un seul point (fondus et bandes de WinBack), ou triangles qui n'en étalent qu'un (fondus de A Bug's Life) : une couleur unie.
fn un_texel(p: &Pass, d: &Draw) -> bool {
    let v = &p.verts[d.first as usize..(d.first + d.count) as usize];
    let etendue = |k: usize| v.iter().map(|a| a.st[k]).fold([f32::MAX, f32::MIN], |[a, b], x| [a.min(x), b.max(x)]);
    !d.state.solid && !aplat(d) && d.state.tex.iter().flatten().all(|(t, _)| t.w * t.h == 1)
        || !d.state.rect && !d.state.solid && !aplat(d) && pipeline_key(d) & 5 != 5 && v.len() <= 12 && [etendue(0), etendue(1)].iter().all(|e| e[1] - e[0] < 1.0)
}

/// Dessin 2D sans texture ni profondeur : fond, fondu, flash ou volet. En écran large, ses bords se prolongent.
fn voile(p: &Pass, d: &Draw) -> bool {
    let v = &p.verts[d.first as usize..(d.first + d.count) as usize];
    (aplat(d) || lueur(p, d) || un_texel(p, d)) && (pipeline_key(d) & 2 == 0 || un_texel(p, d)) && v.iter().all(|a| a.pos[3] == v[0].pos[3])
        // Un rectangle plus étroit que sa découpe n'est pas un voile (fond noir derrière une image qui défile, montants du
        // cadre de Pilotwings 64), sauf si plusieurs se rejoignent sur les mêmes lignes. Une forme d'un seul côté non plus
        // (halo au bord droit de All-Star Baseball 2001) ; pour une vue d'une moitié d'écran, seul compte le bord que touche sa découpe.
        && if d.state.rect || d.state.solid { d.state.plein || rangs_pleins(p, d) } else { anneau(p, d) || [(-1.0, d.state.scissor[0] > p.cadre[0] + 1.0), (1.0, d.state.scissor[2] < p.cadre[1] - 2.0)].iter().all(|&(e, loin)| loin || borde(p, d, e) && v.iter().any(|v| e * v.pos[0] >= 0.98 * bord(p, e) * v.pos[3])) }
}

/// Ces dessins recouvrent-ils les deux bords du 4:3 sans en sortir, sur au moins `seuil` des huit hauteurs sondées ? Ce qui est
/// dessous ne se voit pas sur la console et ne doit pas rester sur les côtés (vert sous l'image de Mario Party 3, gris de California Speed).
/// Rend le rang du dessin qui achève de les recouvrir.
fn recouvre(p: &Pass, draws: &[Draw], cotes: impl Fn(&Pass, &Draw) -> (bool, bool), (y0, y1): (f32, f32), seuil: usize) -> Option<usize> {
    let mut vus = [false; 16];
    draws.iter().position(|d| {
        // Un voile translucide ne cache pas ce qui est dessous (panneau sombre sur le terrain de Mike Piazza's Strike Zone).
        if aplat(d) && !d.state.solid && pipeline_key(d) & 1 != 0 || cotes(p, d) != (false, false) && (decor(p, d) || voile(p, d) || papier(p, d)) {
            return false;
        }
        for (i, vu) in vus.iter_mut().enumerate().filter(|(_, vu)| !**vu) {
            // À 12 points du bord : les jeux laissent souvent une marge cachée par le téléviseur.
            *vu = couvre(p, d, if i < 8 { p.cadre[0] + 12.5 } else { p.cadre[1] - 12.5 }, y0 + (y1 - y0) * ((i % 8) as f32 + 0.5) / 8.0);
        }
        [&vus[..8], &vus[8..]].iter().all(|c| c.iter().filter(|v| **v).count() >= seuil)
    })
}

/// Dessin en 3D, vu en perspective.
fn perspective(p: &Pass, d: &Draw) -> bool {
    !d.state.rect && !d.state.solid && p.verts[d.first as usize].pos[3] != p.verts[(d.first + d.count - 1) as usize].pos[3]
}

/// Dessin qui peut dépasser du 4:3 : tout, sauf les rectangles, les aplats, et les images à plat qui restent dedans.
fn decor(p: &Pass, d: &Draw) -> bool {
    let v = &p.verts[d.first as usize..(d.first + d.count) as usize];
    !d.state.rect && !d.state.solid && !(d.state.plat_coupe && a_plat(p, d)) && !(d.state.tex[0].is_some() && v.iter().all(|a| a.pos[3] == v[0].pos[3] && a.pos[0].abs() <= 1.2 * a.pos[3]))
}

/// Écran large : rang du dessin après lequel une image fixe (menu, titre, logo, fond de ciel) recouvre le 4:3 d'un bord à l'autre
/// sans rien mettre sur les côtés. Un calque à trous posé sur la 3D (viseur, cabine) n'en est pas une.
fn image_fixe(p: &Pass, cotes: impl Fn(&Pass, &Draw) -> (bool, bool), vue: impl Fn(&Draw) -> bool, deja_vue: bool) -> Option<usize> {
    let h = p.height.min(p.width * 3 / 4) as f32;
    let prolonge = |d: &Draw| d.state.rect && d.state.borde && d.state.tex[0].is_some();
    let trous = |d: &Draw| (pipeline_key(d) & 49 != 0 || d.state.oml & 0x1003 != 0) && d.state.tex[0].as_ref().is_some_and(|(t, _)| t.rgba.chunks_exact(4).filter(|c| c[3] < 255).count() * 32 > t.rgba.len());
    let mut k = recouvre(p, &p.draws, &cotes, (0.0, h), 5)?;
    let fond = &p.draws[k].state;
    // Le reste de l'image (elle est souvent faite de bandes), jusqu'à la première vue en 3D.
    for (i, d) in p.draws.iter().enumerate().skip(k + 1).take_while(|(_, d)| !vue(d)) {
        let x = p.verts[d.first as usize..(d.first + d.count) as usize].iter().map(|v| (v.pos[0] / v.pos[3] + 1.0) / 2.0 * p.width as f32);
        let [a, b] = x.fold([f32::MAX, f32::MIN], |[a, b], x| [a.min(x), b.max(x)]);
        if (d.state.oml, d.state.omh, d.state.combine) == (fond.oml, fond.omh, fond.combine) && (a <= p.cadre[0] + 2.0 || b >= p.cadre[1] - 2.0) {
            k = i;
        }
    }
    let avant = &p.draws[..=k];
    (!avant.iter().any(prolonge) && (!avant.iter().any(trous) || !deja_vue && !avant.iter().any(vue))).then_some(k)
}

/// Bord de l'image du jeu de ce côté (-1 ou 1), entre 0 (le milieu) et 1 (le bord du 4:3).
fn bord(p: &Pass, e: f32) -> f32 {
    let l = p.width as f32;
    if e < 0.0 { 1.0 - 2.0 * p.cadre[0] / l } else { 2.0 * p.cadre[1] / l - 1.0 }
}

/// Colonnes de l'image du jeu : beaucoup laissent sur les côtés une marge noire de quelques points, que le cadre du téléviseur
/// cachait (AeroGauge, Airboarder 64). La 3D dit où elle commence, sauf si le jeu dessine un cadre dans cette marge.
fn cadre(p: &Pass) -> [f32; 2] {
    let l = p.width as f32;
    let vues = |f: fn(&Pass, &Draw) -> bool| p.draws.iter().filter(|d| f(p, d)).fold([l, 0.0], |[a, b], d| [d.state.scissor[0].min(a), d.state.scissor[2].max(b)]);
    let marge = 0.08 * l;
    let [g, d] = match vues(|p, d| perspective(p, d)) {
        // Pas de vue en 3D, ou un simple objet.
        [g, d] if g > marge || d < l - marge => vues(|_, d| !d.state.solid),
        c => c,
    };
    let dedans = |g: f32, d: f32| (g > 1.0 || d < l - 2.0) && g <= marge && d >= l - marge;
    let peint = |x: f32| (0..8).filter(|k| p.draws.iter().any(|q| q.state.tex[0].is_some() && couvre(p, q, x, p.height as f32 * (*k as f32 + 0.5) / 8.0))).count() >= 5;
    if l < 256.0 {
        return [0.0, l];
    }
    if dedans(g, d) {
        return if peint(g / 2.0) || peint((l + d) / 2.0) { [0.0, l] } else { [g, d] };
    }
    // Découpe entière, mais image fixe posée avec sa marge (menus d'Airboarder 64).
    let mut c = [l, 0.0f32];
    for q in p.draws.iter().filter(|q| q.state.tex[0].is_some()) {
        for v in &p.verts[q.first as usize..(q.first + q.count) as usize] {
            let x = (v.pos[0] / v.pos[3] + 1.0) / 2.0 * l;
            c = if v.pos[3] > 0.0 { [c[0].min(x), c[1].max(x)] } else { [0.0, l] };
        }
        if !dedans(c[0].max(1.1), c[1].min(l - 2.1)) && c[0] <= 1.0 {
            return [0.0, l];
        }
    }
    if dedans(c[0], c[1]) && peint(c[0] + 2.0) && peint(c[1] - 2.0) { c } else { [0.0, l] }
}

/// Bandes noires que le jeu peint sur les deux bords pour cacher ce que coupait le téléviseur (Aidyn Chronicles, Aerofighter's
/// Assault) : retirées en écran large, la 3D continue dessous.
fn liseres(p: &mut Pass) {
    let l = p.width as f32;
    let mut vus = [false; 2];
    let mut lots = Vec::new();
    for d in p.draws.iter().filter(|d| (d.state.solid || d.state.rect) && aplat(d)) {
        let noir = d.state.solid && d.state.prim[..3].iter().all(|c| *c < 0.05);
        for i in (d.first as usize..(d.first + d.count) as usize).step_by(6) {
            let (a, b) = (&p.verts[i].pos, &p.verts[i + 4].pos);
            let [x0, x1] = [a[0], b[0]].map(|x| (x + 1.0) / 2.0 * l);
            let cote = [x0 <= 1.0 && x1 > 1.0 && x1 <= 0.08 * l, x1 >= l - 2.0 && x0 < l - 2.0 && x0 >= 0.92 * l];
            let haut = (a[1] - b[1]) / 2.0 >= 0.6;
            // Filet d'un ou deux points au bord de l'image (Hey You, Pikachu!).
            if haut && x1 - x0 <= 2.5 && (x1 <= 0.08 * l || x0 >= 0.92 * l) {
                lots.push((i, true));
            } else if haut && noir && cote != [false; 2] {
                vus = [vus[0] || cote[0], vus[1] || cote[1]];
                lots.push((i, false));
            }
        }
    }
    // Aplat d'interface rangé juste à côté du 4:3 (carré rouge de Turok: Rage Wars) : caché en écran large aussi.
    for d in p.draws.iter().filter(|d| l >= 256.0 && aplat(d) && !d.state.rect && !d.state.solid && d.count <= 12) {
        let v = &mut p.verts[d.first as usize..(d.first + d.count) as usize];
        if v.iter().all(|a| a.pos[3] == v[0].pos[3]) {
            for t in v.chunks_exact_mut(3).filter(|t| [-1.0, 1.0].iter().any(|e| t.iter().all(|a| e * a.pos[0] >= a.pos[3]))) {
                t.fill(GpuVtx { pos: [0.0, 0.0, 0.0, t[0].pos[3]], ..Default::default() });
            }
        }
    }
    if l >= 256.0 {
        for (i, _) in lots.into_iter().filter(|(_, filet)| *filet || vus == [true; 2]) {
            p.verts[i..i + 6].fill(GpuVtx { pos: [0.0, 0.0, 0.0, 1.0], ..Default::default() });
        }
    }
}

/// Voile d'une autre couleur que le noir (couleur unie du jeu, ou couleur des sommets).
fn clair(p: &Pass, d: &Draw) -> bool {
    let vif = |c: &[f32]| c[..3].iter().any(|v| *v > 0.1);
    vif(&d.state.prim) || vif(&d.state.env) || p.verts[d.first as usize..(d.first + d.count) as usize].iter().any(|v| vif(&v.color))
}

/// Les rectangles du dessin se rejoignent-ils d'un bord à l'autre du 4:3, sur chaque rangée ?
fn rangs_pleins(p: &Pass, d: &Draw) -> bool {
    let mut rangs: Vec<(f32, f32)> = Vec::new();
    for r in p.verts[d.first as usize..(d.first + d.count) as usize].chunks_exact(6) {
        let w = r[0].pos[3];
        let large = (r[1].pos[0].min(w) - r[0].pos[0].max(-w)).max(0.0) / w;
        match rangs.iter_mut().find(|g| g.0 == r[0].pos[1]) {
            Some(g) => g.1 += large,
            None => rangs.push((r[0].pos[1], large)),
        }
    }
    rangs.iter().all(|g| g.1 >= 1.98 * (p.cadre[1] - p.cadre[0]) / p.width as f32)
}

/// Image dessinée sans perspective, un point pour une unité (w = 1, ou la demi-largeur de l'image) : interface, et non décor.
fn a_plat(p: &Pass, d: &Draw) -> bool {
    let w = p.width as f32 / 2.0;
    d.state.tex.iter().any(|t| t.is_some()) && p.verts[d.first as usize..(d.first + d.count) as usize].iter().all(|v| v.pos[3] == 1.0 || (v.pos[3] - w).abs() < 0.01)
}

/// De ce côté (-1 ou 1), le dessin s'arrête avant le bord du 4:3, y pose une arête verticale, ou en couvre toute la
/// hauteur. Sinon c'est une forme qui passe le bord (canon de GoldenEye, halo de Banjo-Kazooie) : elle déborde telle quelle.
fn borde(p: &Pass, d: &Draw, e: f32) -> bool {
    let v = &p.verts[d.first as usize..(d.first + d.count) as usize];
    let (c, sc) = (2.0 / p.width as f32, d.state.scissor);
    let x = |v: &GpuVtx| e * v.pos[0] / v.pos[3] / bord(p, e);
    let y = |v: &GpuVtx| v.pos[1] / v.pos[3];
    let arete = |a: &GpuVtx, b: &GpuVtx| (x(a) - 1.0).abs() <= 0.0125 && (x(a) - x(b)).abs() < c / 2.0 && (y(a) - y(b)).abs() > c;
    v.iter().all(|v| x(v) <= 1.0 - c)
        || v.chunks_exact(3).any(|t| arete(&t[0], &t[1]) || arete(&t[1], &t[2]) || arete(&t[2], &t[0]))
        || (0..8).all(|k| couvre(p, d, if e < 0.0 { p.cadre[0] + 1.5 } else { p.cadre[1] - 1.5 }, sc[1] + (sc[3] - sc[1]) * (k as f32 + 0.5) / 8.0))
}

/// Anneau transparent dedans et opaque dehors (volet rond), plus large que l'écran.
fn anneau(p: &Pass, d: &Draw) -> bool {
    let a = |f: &dyn Fn(&GpuVtx) -> bool| p.verts[d.first as usize..(d.first + d.count) as usize].iter().any(f);
    a(&|v| v.color[3] == 0.0) && a(&|v| v.color[3] == 1.0) && a(&|v| v.pos[0] < -v.pos[3]) && a(&|v| v.pos[0] > v.pos[3])
}

/// Volet rond ou en diagonale, transparent dedans et opaque dehors, qui dépasse déjà des bords de l'écran large : dessiné tel quel,
/// sauf quand il ne mord pas sur le 4:3 (le jeu le garde grand ouvert, coins compris, tant que la zone est affichée).
/// Rend `Some(vrai)` s'il couvre un coin du 4:3 sans aller jusqu'à celui de l'écran large, à combler.
fn iris(p: &Pass, d: &Draw, bord: f32) -> Option<bool> {
    let v = &p.verts[d.first as usize..(d.first + d.count) as usize];
    let cote = |e: f32| v.iter().any(|v| e * v.pos[0] >= bord * v.pos[3]);
    if d.state.rect || !anneau(p, d) || !cote(-1.0) || !cote(1.0) {
        return None;
    }
    let couvert = |x: f32, y: f32| v.chunks_exact(3).any(|t| {
        let c = |i: usize| {
            let (a, b) = (&t[i].pos, &t[(i + 1) % 3].pos);
            let (ax, ay, bx, by) = (a[0] / a[3], a[1] / a[3], b[0] / b[3], b[1] / b[3]);
            (bx - ax) * (y - ay) - (by - ay) * (x - ax)
        };
        let c = [c(0), c(1), c(2)];
        c.iter().all(|&e| e > 0.0) || c.iter().all(|&e| e < 0.0)
    });
    let coins = [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)].into_iter().filter(|&(x, y)| couvert(x, y));
    // Un peu en dedans : le coin exact peut tomber sur une arête commune à deux triangles.
    coins.map(|(x, y)| !couvert(0.998 * bord * x, 0.999 * y)).reduce(|a, b| a || b)
}

/// Fond 2D dont la texture se répète d'un bord à l'autre du 4:3 (menus de Diddy Kong Racing) : d'un seul tenant, ou
/// carrelé en rectangles tous pareils (rangée par rangée, parfois une sur deux par dessin).
fn papier(p: &Pass, d: &Draw) -> bool {
    let v = &p.verts[d.first as usize..(d.first + d.count) as usize];
    let Some((t, _)) = &d.state.tex[0] else { return false };
    let w = v[0].pos[3];
    if pipeline_key(d) & 6 != 0 || v.iter().any(|a| a.pos[3] != w) {
        return false;
    }
    let bornes = |v: &[GpuVtx], f: fn(&GpuVtx) -> f32| v.iter().map(f).fold((f32::MAX, f32::MIN), |(a, b), x| (a.min(x), b.max(x)));
    if !d.state.rect {
        let (x, s) = (bornes(v, |a| a.pos[0]), bornes(v, |a| a.st[0]));
        return x == (-w, w) && s.1 - s.0 > t.w as f32;
    }
    if pipeline_key(d) & 49 != 0 {
        return false;
    }
    let s0 = bornes(&v[..6], |a| a.st[0]);
    v.chunks_exact(6).all(|r| bornes(r, |a| a.st[0]) == s0 && r[1].pos[0] - r[0].pos[0] <= w) && rangs_pleins(p, d)
}

fn pipeline_key(d: &Draw) -> u8 {
    let s = &d.state;
    let oml = s.oml;
    let cycle = (s.omh >> 20) & 3;
    let mut k = 0u8;
    // Mélange : force_bl avec P = pixel, A = alpha du pixel, M = mémoire, B = 1 - A.
    let force_bl = oml & 0x4000 != 0;
    if cycle < 2 && force_bl {
        match melangeur(s) {
            (_, _, 1, 0) | (1, _, 0 | 2 | 3, 0) | MEMOIRE_SEULE => k |= 1,
            (0 | 2 | 3, _, 1, 2) => k |= 17,
            // Les explosions de Vigilante 8 assombrissent l'image par un masque (P = image, M = pixel) en s'y ajoutant (B = 1).
            (1, _, 0 | 2 | 3, 2) => k |= 33,
            _ => {}
        }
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
    if cycle < 2 && s.oml & 0x4000 != 0 && melangeur(s) == MEMOIRE_SEULE {
        *if cycle == 0 { &mut u.a0 } else { &mut u.a1 } = [7; 4];
    }
    // Comparaison d'alpha et CVG_X_ALPHA à la fois (textes des jeux de Boss, repères de la carte de Mario Kart 64, seuil 0) : le
    // plus sévère des deux.
    if cycle < 2 && s.oml & 0x1003 == 0x1001 {
        u.blend[3] = u.blend[3].max(0.125);
    }
    // Mélangeur, sauf ce que le combineur et la carte graphique rendent déjà : pixel tel quel, ou fondu avec la mémoire selon son alpha.
    let code = |(p, a, m, b): (u32, u32, u32, u32)| p | a << 2 | m << 4 | b << 6 | 256;
    let force = s.oml & 0x4000 != 0;
    let premier = (s.oml >> 30, (s.oml >> 26) & 3, (s.oml >> 22) & 3, (s.oml >> 18) & 3);
    let mut melange = 0;
    if cycle == 1 && premier.0 != 1 && premier.2 != 1 && !matches!(premier, (0, 3, 0, 2)) {
        melange = code(premier);
    }
    if cycle < 2 {
        melange |= match melangeur(s) {
            (0, 0, 1, _) | MEMOIRE_SEULE | (1, _, 1, _) | (_, _, 1, 1 | 3) if force => 0,
            m if force => code(m) << 9,
            // Sans mélange forcé, l'intérieur des surfaces reçoit P.
            (p @ (2 | 3), ..) => code((p, 3, p, 2)) << 9,
            _ => 0,
        };
    }
    u.misc = [
        if cycle == 1 { 2 } else { 1 },
        match s.oml & 3 {
            // En mode copie, c'est le bit d'alpha du texel qui décide, pas le seuil de BLEND (logos de NFL Quarterback Club 98).
            1 | 3 if cycle == 2 => 2,
            1 => 1,
            // Comparaison avec le bruit : transparence en pointillé (casquette d'invisibilité de Mario).
            3 if cycle < 2 => 3,
            // CVG_X_ALPHA : la couverture est multipliée par l'alpha ; nulle (alpha < 1/8), le RDP n'écrit ni la
            // couleur ni la profondeur, quel que soit le mélange (sprites de Paper Mario). Opaque et lissé (AA_EN sans FORCE_BL), l'interface vidéo
            // fond ensuite les pixels à demi couverts dans leurs voisins : le contour vu passe par la demi-couverture ;
            // coupé à 1/8, il suivrait les texels en escalier (pièces de Super Mario 64).
            _ if s.oml & 0x5008 == 0x1008 => 4,
            _ if s.oml & 0x1000 != 0 => 2,
            _ => 0,
        },
        melange | ((cycle < 2 && s.oml & 0x1000 == 0 && pipeline_key(d) & 1 == 0) as u32) << 18,
        // Aplat, puis K4 et K5 (G_SETCONVERT) sur neuf bits signés.
        s.solid as u32 | (s.conv[4] as u32 & 511) << 1 | (s.conv[5] as u32 & 511) << 10,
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

/// Un triangle du dessin passe-t-il devant le point (x, y) de l'image ?
fn couvre(p: &Pass, d: &Draw, x: f32, y: f32) -> bool {
    let c = d.state.scissor;
    let (px, py) = (x / p.width as f32 * 2.0 - 1.0, 1.0 - y / p.height as f32 * 2.0);
    // Un cadre qui touche le bord du 4:3 va jusqu'au bord de l'image large.
    (c[0] <= 1.0 || x >= c[0]) && (c[2] >= p.width as f32 - 2.0 || x < c[2]) && (c[1]..c[3]).contains(&y) && p.verts[d.first as usize..(d.first + d.count) as usize].chunks_exact(3).any(|t| {
        // Coordonnées homogènes : le point est dedans si les trois déterminants (et w) ont le même signe.
        let f = |a: &GpuVtx, b: &GpuVtx| {
            let (ax, ay, bx, by) = (a.pos[0] - px * a.pos[3], a.pos[1] - py * a.pos[3], b.pos[0] - px * b.pos[3], b.pos[1] - py * b.pos[3]);
            ax * by - ay * bx
        };
        let k = [f(&t[1], &t[2]), f(&t[2], &t[0]), f(&t[0], &t[1])];
        let w: f32 = (0..3).map(|i| k[i] * t[i].pos[3]).sum();
        w != 0.0 && k.iter().all(|v| v * w >= 0.0)
    })
}

/// Une tâche graphique vient d'être lue : ses passages partent au GPU.
pub fn submit(h: &mut Host) {
    let mut passes = std::mem::take(&mut h.gfx.passes);
    if crate::retouches::large() {
        for p in passes.iter_mut().filter(|p| p.marge == 0.0) {
            liseres(p);
            p.cadre = cadre(p);
        }
    }
    // Toutes les tâches graphiques de l'image demandée (un jeu peut en envoyer plusieurs par image).
    if std::env::var("N64_GFXDBG").ok().and_then(|v| v.parse::<u64>().ok()).is_some_and(|f| h.frame >= f && h.frame < f + 4) {
        for p in &passes {
            eprintln!("passe {:x} {}x{} fmt {} siz {} z {:x} clear {:?}/{} : {} dessins", p.cimg, p.width, p.height, p.fmt, p.siz, p.zimg, p.clear, p.clear_depth.len(), p.draws.len());
            // N64_PIXEL=x,y (points de la console) : seulement les dessins qui couvrent ce point.
            let point: Vec<f32> = std::env::var("N64_PIXEL").unwrap_or_default().split(',').filter_map(|v| v.parse().ok()).collect();
            for d in p.draws.iter().filter(|d| point.len() < 2 || couvre(p, d, point[0], point[1])) {
                let v = &p.verts[d.first as usize];
                let s = &d.state;
                if let Ok(dir) = std::env::var("N64_TEXDUMP") {
                    for (i, t) in s.tex.iter().enumerate() {
                        if let Some((t, tl)) = t {
                            let _ = std::fs::write(format!("{dir}/{:016x}_{}_{}x{}_f{}s{}.rgba", t.key, i, t.w, t.h, tl.fmt, tl.siz), &t.rgba[..]);
                        }
                    }
                }
                eprintln!("  {} sommets comb {:016x} omh {:08x} oml {:08x} tex {} t1 {} rect {} solid {} sc {:?} prim {:?} env {:?} v0 {:?} c {:?} st {:?} {:?} borde {} plein {} cle {}", d.count, s.combine, s.omh, s.oml, s.tex[0].as_ref().map(|t| format!("{}x{}", t.0.w, t.0.h)).unwrap_or_default(), s.tex[1].as_ref().map(|t| format!("{}x{}", t.0.w, t.0.h)).unwrap_or_default(), s.rect, s.solid, s.scissor, s.prim, s.env, v.pos, v.color, v.st, p.verts[(d.first + d.count - 2) as usize].st, s.borde, s.plein, pipeline_key(d));
            }
        }
    }
    if h.no_gpu {
        return;
    }
    if h.renderer.is_none() {
        h.renderer = Renderer::new();
        if h.renderer.is_none() {
            eprintln!("[rendu] aucune carte graphique utilisable");
            h.no_gpu = true;
        }
    }
    if let Some(r) = h.renderer.as_mut() {
        for f in r.draw_passes(&passes) {
            r.marquer(&mut h.mem, f);
        }
    }
    h.gfx.verts_libres.extend(passes.into_iter().map(|mut p| {
        p.verts.clear();
        p.verts
    }));
}

#[cfg(test)]
mod tests {
    /// Tampon Z : bornes, croissance, et retour (table de décodage du RDP) à la précision de l'exposant près.
    #[test]
    fn profondeur() {
        assert_eq!((super::profondeur(0.0), super::profondeur(1.0)), (0, 0xFFFC));
        let mut avant = 0;
        for z in (0..262144u32).step_by(37) {
            let v = super::profondeur(z as f32 / 262143.0) as u32;
            let (e, m) = (v >> 13, v >> 2 & 0x7FF);
            let base = [0, 0x20000, 0x30000, 0x38000, 0x3C000, 0x3E000, 0x3F000, 0x3F800][e as usize];
            let lu = base + (m << 6u32.saturating_sub(e));
            assert!(v >= avant && lu <= z + 1 && z < lu + 66, "{z:x} {v:x} {lu:x}");
            avant = v;
        }
    }
}
