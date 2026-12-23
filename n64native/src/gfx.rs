//! Tâches graphiques en natif : les listes d'affichage des microcodes F3D, F3DEX, F3DEX2 (S2DEX à venir)
//! sont lues directement et transformées en triangles pour le rendu GPU (voir render.rs).
//! Rien ne tourne sur un RSP : le travail du microcode est réécrit ici.

use crate::*;

#[path = "gfx_studios.rs"]
mod studios;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ucode {
    F3d,
    /// Première version de F3D (Wave Race 64, Shadows of the Empire) : sommets tous les 40 octets au lieu de
    /// 10 mots, donc indices de triangles multipliés par 5, nombre de sommets sur 7 bits, et un quadrilatère.
    F3dbeta,
    F3dex,
    F3dex2,
    S2dex,
    S2dex2,
    /// Perfect Dark : F3D modifié, sommets de 12 octets et couleurs dans une table (GLideN64 : F3DPD).
    F3dpd,
    /// Conker's Bad Fur Day (« F3DEXBG ») : F3DEX2 avec TRI4, 80 sommets, normales dans un tampon à part.
    F3dex2Cbfd,
    /// Diddy Kong Racing / Jet Force Gemini et Mickey's Speedway (GLideN64 : F3DDKR, F3DJFG) : base F3D, matrices,
    /// sommets (10 octets) et triangles (16 octets) envoyés par DMA.
    F3ddkr,
    F3djfg,
    /// Hey You, Pikachu! : F3DEX2 dont les coordonnées de texture passent par une matrice 2 x 2 (GLideN64 : F3DAM).
    F3dam,
    /// Dark Rift : objets complets au lieu de commandes (gfx_studios.rs).
    Turbo3d,
    /// Star Wars: Rogue Squadron (Factor 5) : base F3D, listes en blocs chaînés (gfx_studios.rs).
    F5rogue,
    /// Battle for Naboo, Indiana Jones (Factor 5) : mêmes blocs, microcode à mémoire de travail (gfx_studios.rs).
    F5naboo,
    /// World Driver Championship et Stunt Racer 64 (GLideN64 : ZSortBOSS) : triangles déjà projetés et triés, calculs
    /// en DMEM et son dans la même tâche (gfx_studios.rs).
    Boss,
    Unknown,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub struct Tile {
    pub fmt: u32,
    pub siz: u32,
    pub line: u32,
    pub tmem: u32,
    pub pal: u32,
    pub cms: u32,
    pub cmt: u32,
    pub masks: u32,
    pub maskt: u32,
    pub shifts: u32,
    pub shiftt: u32,
    pub uls: u32,
    pub ult: u32,
    pub lrs: u32,
    pub lrt: u32,
}

impl crate::etat::Etat for Tile {
    fn passer(&mut self, f: &mut crate::etat::Flux) {
        crate::champs!(f, self.fmt, self.siz, self.line, self.tmem, self.pal, self.cms, self.cmt, self.masks, self.maskt, self.shifts, self.shiftt, self.uls, self.ult, self.lrs, self.lrt);
    }
}

#[derive(Clone, Copy, Default)]
struct V {
    clip: [f32; 4],
    color: [f32; 4],
    st: [f32; 2],
}

/// Un sommet envoyé au GPU.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct GpuVtx {
    pub pos: [f32; 4],
    pub color: [f32; 4],
    /// Coordonnées de texture en texels du tile (avant décalage uls/ult).
    pub st: [f32; 2],
    /// Rectangles : fin (exclue) des coordonnées lues, pour que le lissage agrandi ne prenne pas la ligne
    /// suivante de la texture (traits entre les bandes d'une image 2D). 0 : pas de limite.
    pub lim: [f32; 2],
}

/// Texture d'un tile, décodée depuis la TMEM.
#[derive(Clone)]
pub struct Tex {
    pub key: u64,
    pub w: u32,
    pub h: u32,
    /// Niveaux de détail à la suite dans `rgba`, chacun moitié du précédent (1 : texture simple).
    pub niv: u32,
    pub rgba: std::sync::Arc<Vec<u8>>,
    /// Image de pack qui la remplace (pack.rs) ; 0 : aucune.
    pub hd: u32,
    /// Texture prise dans une image déjà dessinée, lue sur la carte graphique : l'image, et son point à l'origine du tile.
    pub cible: Option<((u32, u32), [f32; 2])>,
    /// Image relue pendant qu'on dessine dedans et mise en gris (fin d'Ocarina of Time) : poids du rouge, du vert et du bleu.
    pub gris: Option<[f32; 3]>,
}

/// Dernier chargement en TMEM pris dans une image déjà dessinée : place, ligne et étendue en TMEM, image et point d'origine.
struct Prise {
    tmem: u32,
    line: u32,
    mots: u32,
    taille: [f32; 2],
    cible: ((u32, u32), [f32; 2]),
}

/// État de dessin d'un lot de triangles.
#[derive(Clone)]
pub struct DrawState {
    pub combine: u64,
    pub omh: u32,
    pub oml: u32,
    pub prim: [f32; 4],
    pub env: [f32; 4],
    pub fog: [f32; 4],
    pub blend: [f32; 4],
    pub prim_lod: f32,
    pub prim_depth: f32,
    pub conv: [i32; 6],
    pub zbuf: bool,
    pub tex: [Option<(Tex, Tile)>; 2],
    pub scissor: [f32; 4],
    /// Rectangle 2D (texrect/fillrect) en pixels de l'image.
    pub rect: bool,
    /// Écran large : les dessins à plat (sans perspective) restent dans le 4:3. Les menus de Diddy Kong Racing garent leurs panneaux
    /// juste à côté de l'écran ou les y laissent coupés.
    pub plat_coupe: bool,
    /// Rectangle qui couvre sa découpe d'un bord à l'autre (écran large : seuls ceux-là peuvent être des voiles).
    pub plein: bool,
    /// Couleur unie (fillrect en mode remplissage) : `prim`.
    pub solid: bool,
    /// Marge du jeu recouverte (large.rs) : la découpe qui touche un bord de l'image déborde avec elle (3D, rectangles sans texture).
    pub borde: bool,
}

pub struct Draw {
    pub state: DrawState,
    pub first: u32,
    pub count: u32,
}

/// Tout ce qui est dessiné dans une même image couleur.
pub struct Pass {
    pub cimg: u32,
    pub width: u32,
    pub height: u32,
    pub fmt: u32,
    pub siz: u32,
    pub zimg: u32,
    pub verts: Vec<GpuVtx>,
    pub draws: Vec<Draw>,
    pub clear: Option<[f32; 4]>,
    /// Partie du tampon Z que le jeu efface (points de ce tampon).
    pub clear_depth: Vec<[f32; 4]>,
    /// Image de profondeur que le jeu recopie dans son tampon Z (décors de Resident Evil 2) : valeurs de 0 à 1, par lignes de `width`.
    pub copie_z: Vec<f32>,
    /// Partie de l'image vraiment effacée par `clear` : une découpe plus haute, posée ensuite, agrandit le passage.
    pub efface: [f32; 4],
    /// Marge noire laissée par le jeu et recouverte en écran large (large.rs).
    pub marge: f32,
    /// Première colonne de l'image du jeu et fin de la dernière, sa marge noire enlevée (écran large, voir `cadre` dans render.rs).
    pub cadre: [f32; 2],
}

/// Ce que le microcode attend du processeur au milieu d'une tâche.
pub enum Attente {
    /// Saut d'une commande sur elle-même : le processeur construit encore la suite et effacera ce saut (Gauntlet
    /// Legends). Adresse du saut et pile.
    Saut(u32, Vec<u32>),
    /// Boss : signal 3 levé, le processeur le baisse.
    Signal,
    /// Boss : liste principale finie, la secondaire démarre au signal 0.
    Secondaire,
}

#[derive(Default)]
pub struct Gfx {
    /// Suivi des chargements pour les packs de textures (pack.rs), seulement s'il y en a un.
    pub suivi: Option<Box<crate::pack::Suivi>>,
    pub ucode: Option<Ucode>,
    ucode_addr: u32,
    seg: [u32; 16],
    mv: Vec<[[f32; 4]; 4]>,
    proj: [[f32; 4]; 4],
    mvp: [[f32; 4]; 4],
    mvp_dirty: bool,
    verts: Vec<V>,
    vp_scale: [f32; 3],
    vp_trans: [f32; 3],
    /// gSPClipRatio(FRUSTRATIO_1) : le microcode coupe les triangles au cadre de la vue, pas à deux fois sa taille.
    au_cadre: bool,
    /// Réglage de départ du microcode : au cadre pour F3D et F3DEX 1, deux fois sa taille pour F3DEX2.
    cadre_defaut: bool,
    geom: u32,
    num_lights: usize,
    /// Couleur, direction, puis position, kc, kl, kq (lumière ponctuelle quand kc != 0).
    lights: [[f32; 12]; 8],
    lookat: [[f32; 3]; 2],
    fog_mul: f32,
    fog_off: f32,
    tex_on: bool,
    tex_tile: usize,
    /// Dernier niveau de détail (gSPTexture).
    tex_niveau: usize,
    tex_scale: [f32; 2],
    half1: u32,
    half2: u32,
    /// Triangle du RDP envoyé brut par la liste (F3D : RDPHALF_1 puis RDPHALF_CONT/2, ciel de GoldenEye).
    brut: Vec<u32>,
    omh: u32,
    oml: u32,
    combine: u64,
    prim: [f32; 4],
    env: [f32; 4],
    fog: [f32; 4],
    blend: [f32; 4],
    fill: u32,
    prim_lod: f32,
    prim_depth: f32,
    /// G_SETCONVERT : K0 à K5 (textures YUV).
    conv: [i32; 6],
    scissor: [f32; 4],
    timg: (u32, u32, u32, u32),
    cimg: (u32, u32, u32, u32),
    zimg: u32,
    pub tiles: [Tile; 8],
    /// Matrice 2D des objets S2DEX : A, B, C, D, X, Y, BaseScaleX, BaseScaleY.
    obj_mtx: [f32; 8],
    /// Microcode Sprite2D (Wipeout 64) : image posée par la commande 0x09, puis échelle et miroirs. Même texte que F3D :
    /// seule cette commande le distingue, 0xBE et 0xBD changent alors de sens.
    sprite: Option<(u32, [f32; 2], [bool; 2])>,
    /// Table des couleurs de sommets de Perfect Dark (commande 0x07).
    color_base: u32,
    /// Tampon des normales de Conker (2 octets par sommet, la 3e composante est dans le drapeau du sommet).
    normal_base: u32,
    /// État DKR/JFG : décalages DMA (matrices, sommets), 4 matrices, indice courant, panneau, sommet suivant,
    /// listes à nombre de commandes (profondeur de pile, reste).
    dkr_off: (u32, u32),
    dkr_mtx: [[[f32; 4]; 4]; 4],
    dkr_cur: usize,
    dkr_bill: bool,
    dkr_vi: usize,
    dkr_count: Vec<(usize, u32)>,
    /// DKR 0x02 : table de décalages des textures animées (adresse, décalage courant, indice).
    dkr_tex: (u32, u32, u32),
    pub tmem: Vec<u8>,
    tex_cache: n64rt::Table<u64, Tex>,
    tex_octets: usize,
    prise: Option<Prise>,
    /// Image en cours de mise en gris, bande par bande : prochaine ligne à lire dans la copie déjà faite.
    gris: Option<u32>,
    /// Premières et dernières coordonnées (s puis t) lues par le rectangle en cours.
    lu: Option<[[f32; 2]; 2]>,
    /// Change à chaque écriture en TMEM ; les textures déjà lues restent valables tant qu'il ne bouge pas.
    tmem_gen: u32,
    /// Dernière texture lue par tile : (tile, tmem_gen, mode TLUT, texture).
    tex_memo: [Option<(Tile, u32, u32, Tex)>; 8],
    /// Écran large : dessins gardés dans leur découpe exacte.
    centre: bool,
    /// Écran large : rectangles texturés qui débordent.
    deborde: bool,
    /// Écran large : lignes couvertes par les étoiles en cours de tracé, et dernière liste appelée (adresse, matrice).
    etoiles: Option<[f32; 2]>,
    appel: (u32, [[f32; 4]; 4]),
    /// Écran large : la dalle de panorama en cours se raccorde à sa voisine au lieu de s'arrêter à son dernier texel.
    raccord: bool,
    /// Écran large : marge noire du jeu, en points (large.rs).
    marge: f32,
    /// Rien n'a changé l'état de dessin depuis le dernier triangle : le suivant rejoint le même lot.
    meme_etat: bool,
    /// Tâche arrêtée en attendant le processeur.
    pub attente: Option<Attente>,
    boss: studios::Boss,
    /// Matrice de texture de F3DAM : gSPTexture, translation, seconde ligne.
    am: [u32; 3],
    /// SYNC_FULL rencontré (microcode Boss).
    sync: bool,
    pub passes: Vec<Pass>,
    /// Tableaux de sommets rendus par le rendu, repris par les passages suivants (rien à réallouer à chaque image).
    pub verts_libres: Vec<Vec<GpuVtx>>,
    pub tasks: u64,
    pub tris: u64,
    /// Rectangles texturés (jeux et écrans en 2D).
    pub rects: u64,
}

fn rgba16(v: u32) -> [f32; 4] {
    [((v >> 11) & 31) as f32 / 31.0, ((v >> 6) & 31) as f32 / 31.0, ((v >> 1) & 31) as f32 / 31.0, 1.0]
}

fn rgba32(v: u32) -> [f32; 4] {
    [(v >> 24) as f32 / 255.0, ((v >> 16) & 0xFF) as f32 / 255.0, ((v >> 8) & 0xFF) as f32 / 255.0, (v & 0xFF) as f32 / 255.0]
}

fn mul(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut r = [[0.0; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            r[i][j] = (0..4).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

const IDENT: [[f32; 4]; 4] = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

impl Gfx {
    fn init(&mut self) {
        if self.tmem.is_empty() {
            self.tmem = vec![0; 4096];
            self.mv = vec![IDENT];
            self.proj = IDENT;
            self.verts = vec![V::default(); 80];
            self.scissor = [0.0, 0.0, 320.0, 240.0];
        }
    }
    /// Registres du RDP et du microcode qui durent d'une liste à l'autre. Pris entre deux tâches : le reste est refait par la suivante.
    pub fn etat(&mut self, f: &mut crate::etat::Flux) {
        self.init();
        crate::champs!(
            f, self.seg, self.proj, self.vp_scale, self.vp_trans, self.geom, self.num_lights, self.lights, self.lookat, self.fog_mul, self.fog_off, self.tex_on, self.tex_tile,
            self.tex_niveau, self.tex_scale, self.half1, self.half2, self.omh, self.oml, self.combine, self.prim, self.env, self.fog, self.blend, self.fill, self.prim_lod, self.prim_depth,
            self.conv, self.scissor, self.timg, self.cimg, self.zimg, self.tiles, self.obj_mtx, self.sprite, self.color_base, self.normal_base, self.dkr_off, self.dkr_mtx, self.dkr_cur,
            self.dkr_bill, self.dkr_vi, self.dkr_tex, self.am, self.tasks, self.tris, self.rects,
        );
        f.octets(&mut self.tmem);
        if f.lire {
            (self.ucode, self.attente, self.prise, self.lu, self.etoiles) = (None, None, None, None, None);
            (self.mvp_dirty, self.meme_etat, self.sync) = (true, false, false);
            self.passes.clear();
            self.dkr_count.clear();
            self.tmem_gen = self.tmem_gen.wrapping_add(1);
        }
    }

    fn seg(&self, a: u32) -> u32 {
        (self.seg[((a >> 24) & 15) as usize].wrapping_add(a & 0xFF_FFFF)) & 0x7F_FFFF
    }
}

fn rd32(h: &Host, a: u32) -> u32 {
    h.mem.r32(a & 0x7F_FFFC)
}
fn rd16(h: &Host, a: u32) -> u16 {
    h.mem.r16(a & 0x7F_FFFE)
}
fn rd8(h: &Host, a: u32) -> u8 {
    h.mem.r8(a & 0x7F_FFFF)
}

/// Repère le microcode par le texte de sa section de données.
/// Table de découpe des données du microcode : (1, 0, 0, r), (0, 1, 0, r)… où r est le rapport de gSPClipRatio.
fn coupe_au_cadre(h: &Host, data: u32) -> bool {
    (0..0x200).step_by(8).any(|k| [0, 4, 8, 12].map(|o| rd32(h, data + k + o)) == [0x1_0000, 1, 1, 1])
}

fn detect(h: &Host, data: u32, size: u32) -> Ucode {
    let n = size.clamp(0x100, 0x1000);
    let bytes: Vec<u8> = (0..n).map(|k| rd8(h, data + k)).collect();
    let t = String::from_utf8_lossy(&bytes).to_string();
    if std::env::var_os("N64_UCODE").is_some() {
        let lisible: String = t.chars().map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '.' }).collect();
        for m in ["RSP", "S2DEX", "F3D"] {
            if let Some(i) = lisible.find(m) {
                eprintln!("[ucode] {data:08x}+{size:x} : …{}", &lisible[i..(i + 60).min(lisible.len())]);
            }
        }
    }
    // Le nom qui suit « RSP Gfx ucode » fait foi : le bloc lu peut contenir les noms d'autres microcodes
    // (Ocarina : F3DZEX suivi plus loin de S2DEX).
    let t = match t.find("RSP Gfx ucode ") {
        Some(i) => t[i..(i + 64).min(t.len())].to_string(),
        None => t,
    };
    let v2 = t.contains("fifo 2.") || t.contains("xbus 2.") || t.contains("F3DZEX") || t.contains("F3DEX2");
    if t.contains("F3DEXBG") {
        Ucode::F3dex2Cbfd
    } else if t.contains("S2DEX") {
        if v2 { Ucode::S2dex2 } else { Ucode::S2dex }
    } else if t.contains("F3DAM") {
        Ucode::F3dam
    } else if ["F3DEX", "F3DLX", "F3DLP", "F3DZEX", "L3DEX", "F3DFLX"].iter().any(|k| t.contains(k)) {
        if v2 { Ucode::F3dex2 } else { Ucode::F3dex }
    } else if t.contains("RSP SW Version: 2.0") || t.contains("RSP Gfx ucode F3D") {
        // Même texte que F3D : c'est la table des commandes (la plus vieille des deux bases de code) qui les sépare.
        if rd16(h, data + 0xBE) == 0x109C { Ucode::F3dbeta } else { Ucode::F3d }
    } else {
        // Microcodes sans nom : reconnus à l'empreinte de leurs données.
        let empreinte = |o: &[u8]| o.iter().fold(n64rt::HASH0, |a, &b| (a ^ b as u64).wrapping_mul(0x100_0000_01b3));
        let e = empreinte(&bytes);
        if std::env::var_os("N64_UCODE").is_some() {
            eprintln!("[ucode] {data:08x}+{size:x} sans nom, empreinte {e:016x}");
        }
        match e {
            0xbc9b_ca51_d783_53ab => Ucode::F3dpd,
            0xe626_d05b_871d_c316 => Ucode::F3ddkr,
            0x8501_83ff_30fd_fc54 => Ucode::F3djfg,
            0x2469_0f2a_12a6_1088 => Ucode::Turbo3d,
            // Factor 5 annonce 0x800 octets, dont seuls les 0x100 premiers sont au microcode.
            _ if empreinte(&bytes[..0x100]) == 0x710a_4c04_d8d1_5db9 => Ucode::F5rogue,
            0xe635_56bd_c608_0fc2 | 0x2c4b_b7c3_de27_e2f1 => Ucode::F5naboo,
            0x891b_6086_0e80_688d => Ucode::Boss,
            _ => Ucode::Unknown,
        }
    }
}

/// G_LOAD_UCODE : le jeu change de microcode au milieu d'une liste (Yoshi's Story passe de F3DEX à S2DEX).
/// Le code est en w1, les données en RDPHALF_1, leur taille - 1 dans w0.
fn load_ucode(g: &mut Gfx, h: &Host, w0: u32, w1: u32) {
    let code = g.seg(w1);
    // Conker : son G_LOAD_UCODE ne fait qu'activer l'éclairage avancé, le format des commandes reste CBFD.
    if g.ucode == Some(Ucode::F3dex2Cbfd) {
        return;
    }
    if code != g.ucode_addr {
        // Microcode non reconnu (DKR envoie un 0xAF aux données incohérentes) : on garde le courant.
        let u = detect(h, g.seg(g.half1), (w0 & 0xFFFF) + 1);
        if u != Ucode::Unknown {
            g.ucode_addr = code;
            g.ucode = Some(u);
            g.cadre_defaut = coupe_au_cadre(h, g.seg(g.half1));
        }
    }
}

pub fn task(h: &mut Host) {
    let sp = |h: &Host, o: u32| h.mem.spmem[(o >> 2) as usize];
    let ucode = sp(h, 0xFD0) & 0x7F_FFFF;
    let udata = sp(h, 0xFD8) & 0x7F_FFFF;
    let usz = sp(h, 0xFDC);
    let dl = sp(h, 0xFF0) & 0x7F_FFFF;
    // Tâche rendue au planificateur pendant une attente (OS_TASK_YIELDED) : elle reprend où elle était.
    if sp(h, 0xFC4) & 1 != 0 && h.gfx.attente.is_some() {
        return reprendre(h);
    }
    let mut g = std::mem::take(&mut h.gfx);
    g.init();
    g.attente = None;
    if g.ucode_addr != ucode || g.ucode.is_none() {
        g.ucode_addr = ucode;
        let u = detect(h, udata, usz);
        if g.ucode != Some(u) {
            eprintln!("[gfx] microcode {u:?} (code {ucode:08x}, données {udata:08x})");
        }
        g.ucode = Some(u);
        g.cadre_defaut = coupe_au_cadre(h, udata);
    }
    g.tasks += 1;
    g.marge = crate::large::marge(h);
    g.mv.truncate(1);
    g.mv[0] = IDENT;
    g.mvp_dirty = true;
    g.au_cadre = g.cadre_defaut;
    // Directions de reflet par défaut, rechargées avec les données du microcode (F3D/F3DEX 1 : s suit Y, t suit X).
    const X: [f32; 3] = [1.0, 0.0, 0.0];
    const Y: [f32; 3] = [0.0, 1.0, 0.0];
    g.lookat = if matches!(g.ucode, Some(Ucode::F3dex2 | Ucode::F3dam | Ucode::F3dex2Cbfd | Ucode::S2dex2)) { [X, Y] } else { [Y, X] };
    match g.ucode {
        Some(Ucode::Turbo3d) => studios::turbo3d(&mut g, h, dl),
        Some(Ucode::F5rogue) => studios::rogue(&mut g, h, dl),
        Some(Ucode::F5naboo) => studios::naboo(&mut g, h, dl),
        Some(Ucode::Boss) => studios::boss(&mut g, h),
        _ => run_dl(&mut g, h, dl, Vec::new()),
    }
    conclure(g, h);
}

/// Le processeur a fait ce que la tâche attendait : elle continue.
pub fn reprendre(h: &mut Host) {
    let mut g = std::mem::take(&mut h.gfx);
    match g.attente.take() {
        Some(Attente::Saut(pc, pile)) => run_dl(&mut g, h, pc, pile),
        Some(_) => studios::boss_suite(&mut g, h),
        None => {}
    }
    conclure(g, h);
}

/// Fin (ou arrêt) d'une tâche : envoi au GPU et date de fin du dessin.
fn conclure(mut g: Gfx, h: &mut Host) {
    let saut = matches!(g.attente, Some(Attente::Saut(..)));
    // Pas d'interruption sans synchronisation complète dans la liste : Blast Corps envoie trois tâches par image, dont une seule la porte.
    let sync = std::mem::take(&mut g.sync) || matches!(g.ucode, None | Some(Ucode::Unknown));
    h.gfx = g;
    if saut {
        return;
    }
    let t = crate::cycles();
    crate::render::submit(h);
    h.temps[2] += crate::cycles() - t;
    // Comme la console, la fin du dessin arrive plus tard (≈ 2 ms) : Banjo-Kazooie pose son drapeau
    // « image en cours » après avoir lancé la tâche et ignore une fin signalée avant.
    if !sync {
        return;
    }
    if h.rsp.dp_status & 2 != 0 {
        h.io.dp_gele = true;
    } else {
        // Le dessin de la tâche d'avant se termine toujours avant celui-ci.
        if h.io.dp_next != u64::MAX {
            h.raise(crate::MI_DP);
        }
        h.io.dp_next = h.now() + h.io.vi_period / 12;
        h.avancer(h.io.dp_next);
    }
}

/// Commandes RDP envoyées directement par le processeur (DP_START..DP_END).
pub fn rdp_direct(h: &mut Host) {
    let (s, e) = (h.rsp.dp_start, h.rsp.dp_end);
    if e <= s || h.rsp.dp_status & 1 != 0 {
        return;
    }
    let mut g = std::mem::take(&mut h.gfx);
    g.init();
    g.meme_etat = false;
    let mut a = s;
    let mut sync = false;
    while a + 8 <= e {
        let w0 = rd32(h, a);
        let w1 = rd32(h, a + 4);
        a += 8;
        let op = (w0 >> 24) & 0x3F | 0xC0;
        if trace_dl() == Some(h.frame as u64) {
            eprintln!("[rdp] {:08x} {w0:08x} {w1:08x}", a - 8);
        }
        sync |= op == 0xE9;
        if matches!(op, 0xC8..=0xCF) {
            let m: Vec<u32> = (0..mots_tri(w0) as u32).map(|k| rd32(h, a - 8 + k * 4)).collect();
            a += m.len() as u32 * 4 - 8;
            tri_rdp(&mut g, h, &m);
            continue;
        }
        if op == 0xE4 || op == 0xE5 {
            g.half1 = rd32(h, a);
            g.half2 = rd32(h, a + 4);
            a += 8;
        }
        rdp_cmd(&mut g, h, op, w0, w1);
    }
    h.gfx = g;
    crate::render::submit(h);
    // Synchronisation complète : interruption DP un peu plus tard, comme pour une tâche graphique.
    if sync {
        if h.rsp.dp_status & 2 != 0 {
            h.io.dp_gele = true;
        } else {
            h.io.dp_next = h.now() + h.io.vi_period / 12;
            h.avancer(h.io.dp_next);
        }
    }
}

// ---------------------------------------------------------------- liste d'affichage

/// N64_DL=n : journal des commandes et sommets DKR de la liste n (diagnostic).
fn trace_dl() -> Option<u64> {
    static T: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("N64_DL").ok().and_then(|v| v.parse().ok()))
}

fn run_dl(g: &mut Gfx, h: &mut Host, start: u32, mut stack: Vec<u32>) {
    let mut pc = start;
    g.dkr_count.clear();
    g.brut.clear();
    g.dkr_off = (0, 0);
    g.sprite = None;
    let mut guard = 0u32;
    g.meme_etat = false;
    // Listes comptées en cours (G_SPECIAL_1) : adresse de fin et suite.
    let mut comptees: Vec<(u32, u32)> = Vec::new();
    loop {
        while let Some((_, suite)) = comptees.pop_if(|c| c.0 == pc) {
            pc = suite;
        }
        let u = g.ucode.unwrap_or(Ucode::Unknown);
        guard += 1;
        if guard > 300_000 {
            eprintln!("[gfx] liste d'affichage sans fin ({pc:08x})");
            return;
        }
        let w0 = rd32(h, pc);
        let w1 = rd32(h, pc + 4);
        let op = w0 >> 24;
        let ici = pc;
        if trace_dl() == Some(h.frame as u64) {
            eprintln!("[dl] {:08x} {w0:08x} {w1:08x} pile {}", pc, stack.len());
        }
        pc += 8;
        // Seules les commandes de sommets, de triangles, de matrice et de saut laissent l'état de dessin intact.
        g.meme_etat &= match u {
            Ucode::F3dex2 | Ucode::F3dam => op < 0x10,
            Ucode::F3dex2Cbfd => op < 0x20,
            Ucode::F3d | Ucode::F3dbeta | Ucode::F3dex | Ucode::F3dpd => matches!(op, 0x01 | 0x03 | 0x04 | 0x06 | 0xB1 | 0xB5 | 0xBF),
            _ => false,
        };
        if op >= 0xE4 {
            if op == 0xE4 || op == 0xE5 {
                // Les deux commandes suivantes (RDPHALF) portent s, t, dsdx, dtdy.
                // La première manque quand s, t n'ont pas changé depuis : le microcode les garde (lettres d'All-Star Baseball).
                // Les premiers jeux envoient les deux sous les noms B3 et B2 (Pilotwings 64).
                // Sans la seconde, le microcode ne dessine rien (carré gris de WinBack, dont les deux mots suivent sans commande).
                match (rd32(h, pc) >> 24, rd32(h, pc + 8) >> 24) {
                    (0xB4 | 0xE1, _) | (0xB3, 0xB2) => {
                        g.half1 = rd32(h, pc + 4);
                        pc += 8;
                    }
                    (0xB3 | 0xF1, _) => {}
                    _ => continue,
                }
                g.half2 = rd32(h, pc + 4);
                pc += 8;
            }
            rdp_cmd(g, h, op, w0, w1);
            if g.dkr_count.is_empty() {
                continue;
            }
        }
        let go = match u {
            _ if op >= 0xE4 => true,
            // F3DEX2 2.08 : liste de w0 commandes, sans fin de liste (textures et modes de Cruis'n Exotica).
            Ucode::F3dex2 if op == 0xD5 && (1..=0xFFFF).contains(&(w0 & 0xFF_FFFF)) && w1 != 0 && comptees.len() < 16 => {
                let a = g.seg(w1);
                comptees.push((a + (w0 & 0xFFFF) * 8, pc));
                pc = a;
                true
            }
            Ucode::F3dex2 | Ucode::F3dam | Ucode::F3dex2Cbfd => f3dex2(g, h, op, w0, w1, &mut pc, &mut stack),
            Ucode::S2dex | Ucode::S2dex2 => s2dex(g, h, op, w0, w1, &mut pc, &mut stack),
            _ => gbi1(g, h, u, op, w0, w1, &mut pc, &mut stack),
        };
        if !go {
            return;
        }
        if pc == ici && matches!(op, 0x06 | 0xDE) {
            g.attente = Some(Attente::Saut(pc, stack));
            return;
        }
        // Liste comptée (DKR 0x07) : chaque commande lue à son niveau décompte ; une liste finie avant s'efface.
        while g.dkr_count.last().is_some_and(|&(d, _)| d > stack.len()) {
            g.dkr_count.pop();
        }
        if let Some((d, n)) = g.dkr_count.last_mut() {
            if *d == stack.len() && !(op == 0x07 && matches!(u, Ucode::F3ddkr | Ucode::F3djfg)) {
                *n -= 1;
                if *n == 0 {
                    g.dkr_count.pop();
                    if !end_dl(&mut pc, &mut stack) {
                        return;
                    }
                }
            }
        }
    }
}

fn end_dl(pc: &mut u32, stack: &mut Vec<u32>) -> bool {
    match stack.pop() {
        Some(r) => {
            *pc = r;
            true
        }
        None => false,
    }
}

fn branch(g: &Gfx, pc: &mut u32, stack: &mut Vec<u32>, w0: u32, w1: u32, at: u32) {
    if (w0 >> at) & 0xFF == 0 && stack.len() < 64 {
        stack.push(*pc);
    }
    *pc = g.seg(w1);
}

/// Écran large : panorama fait de deux dalles côte à côte (la même liste appelée deux fois, décalée de sa largeur), assez
/// pour le 4:3 seulement. On prolonge la frise d'une dalle de chaque côté. `pc` : suite de la liste, qui annonce la seconde.
fn panorama(g: &mut Gfx, h: &mut Host, w1: u32, pc: u32) {
    if !crate::large::lylat_large(h) {
        return;
    }
    let m = *g.mv.last().unwrap();
    // Décalage d'une dalle à l'autre, si c'en est un.
    let ecart = |p: [[f32; 4]; 4], n: [[f32; 4]; 4]| {
        let d = [0, 1, 2].map(|k| n[3][k] - p[3][k]);
        let t = (0..3).map(|k| d[k] * n[0][k]).sum::<f32>() / n[0][..3].iter().map(|v| v * v).sum::<f32>();
        (p[..3] == n[..3] && crate::large::dalle(t)).then_some(d)
    };
    let (a, p) = std::mem::replace(&mut g.appel, (w1, m));
    // Première dalle : suivent une matrice et la même liste.
    let suite = rd32(h, pc) >> 24 == 1 && rd32(h, pc + 8) >> 24 == 6 && rd32(h, pc + 12) == w1;
    let suivante = if suite { ecart(m, read_mtx(h, g.seg(rd32(h, pc + 4)))) } else { None };
    if let Some(d) = suivante.filter(|_| g.scissor[1] <= g.marge) {
        // Certains ciels s'arrêtent dans la marge du haut : dessous, le même un peu plus haut.
        let (sc, proj) = (g.scissor, g.proj);
        let mut r = IDENT;
        r[3][1] = g.marge / (0.375 * g.cimg.2 as f32);
        g.scissor[1] = 0.0;
        g.scissor[3] = sc[1];
        g.proj = mul(&proj, &r);
        dalles(g, h, w1, m, d, &[-1.0, 0.0, 1.0, 2.0]);
        (g.scissor, g.proj) = (sc, proj);
    }
    g.raccord = suivante.is_some();
    if let Some(d) = (a == w1).then(|| ecart(p, m)).flatten() {
        dalles(g, h, w1, m, d, &[-2.0, 1.0]);
        g.raccord = true;
    }
}

/// Dalles de panorama posées à `rangs` décalages de `m`.
fn dalles(g: &mut Gfx, h: &mut Host, w1: u32, m: [[f32; 4]; 4], d: [f32; 3], rangs: &[f32]) {
    for k in rangs {
        g.raccord = true;
        let mut n = m;
        for c in 0..3 {
            n[3][c] += k * d[c];
        }
        *g.mv.last_mut().unwrap() = n;
        g.mvp_dirty = true;
        run_dl(g, h, g.seg(w1), Vec::new());
    }
    *g.mv.last_mut().unwrap() = m;
    g.mvp_dirty = true;
}

/// Écran large : fond peint d'un seul morceau à la taille du 4:3. Les côtés reçoivent son reflet, qui le continue sans
/// couture ; le centre ne change pas. L'axe est au bord de l'image visible : certains fonds s'arrêtent juste après.
fn miroir(g: &mut Gfx, h: &mut Host, w1: u32, agrandi: f32) {
    let (sc, proj, w, v) = (g.scissor, g.proj, g.cimg.2 as f32, g.marge);
    let m = w / 32.0;
    g.centre = true;
    for (cote, x0, x1) in [(0.0, m, w - m), (2.0 * m / w - 1.0, -w / 6.0, m), (1.0 - 2.0 * m / w, w - m, w * 7.0 / 6.0)] {
        g.scissor = [x0, sc[1] - v, x1, sc[3] + v];
        if cote != 0.0 {
            let mut r = IDENT;
            r[0][0] = -agrandi;
            r[3][0] = (1.0 + agrandi) * cote;
            g.proj = mul(&proj, &r);
        }
        g.mvp_dirty = true;
        run_dl(g, h, g.seg(w1), Vec::new());
    }
    (g.scissor, g.proj, g.centre, g.mvp_dirty) = (sc, proj, false, true);
}

#[allow(clippy::too_many_arguments)]
fn gbi1(g: &mut Gfx, h: &mut Host, u: Ucode, op: u32, w0: u32, w1: u32, pc: &mut u32, stack: &mut Vec<u32>) -> bool {
    let ex = !matches!(u, Ucode::F3d | Ucode::F3dbeta | Ucode::F3dpd | Ucode::F3ddkr | Ucode::F3djfg);
    let pd = u == Ucode::F3dpd;
    if matches!(u, Ucode::F3ddkr | Ucode::F3djfg) && dkr(g, h, u, op, w0, w1, pc, stack) {
        return true;
    }
    let beta = u == Ucode::F3dbeta;
    let tri_div = if ex { 2 } else if beta { 5 } else { 10 };
    match op {
        0x00 => {}
        0x01 => {
            let p = (w0 >> 16) & 0xFF;
            matrix(g, h, w1, p & 1 != 0, p & 2 != 0, p & 4 != 0);
        }
        0x03 => {
            let idx = (w0 >> 16) & 0xFF;
            let a = g.seg(w1);
            match idx {
                0x80 => viewport(g, h, a),
                0x82 => g.lookat[1] = read_lookat(h, a),
                0x84 => g.lookat[0] = read_lookat(h, a),
                0x86..=0x94 => g.lights[((idx - 0x86) / 2) as usize] = read_light(h, a),
                // G_MV_MATRIX_1 (gSPForceMatrix) : matrice combinée posée telle quelle (les 3 suivants la complètent).
                0x98 if !ex => {
                    g.mvp = read_mtx(h, a);
                    g.mvp_dirty = false;
                }
                _ => {}
            }
        }
        0x04 => {
            let a = g.seg(w1);
            let (v0, n) = if beta { (((w0 >> 16) & 0xFF) as usize / 5, ((w0 >> 9) & 0x7F) as usize) } else if ex { (((w0 >> 16) & 0xFF) as usize / 2, ((w0 >> 10) & 0x3F) as usize) } else { (((w0 >> 16) & 0xF) as usize, (((w0 >> 20) & 0xF) + 1) as usize) };
            load_vtx(g, h, a, v0, n);
        }
        0x06 => {
            if crate::retouches::large() {
                if let Some(k) = crate::large::fond(h, w1, g.seg(w1)) {
                    miroir(g, h, w1, k);
                    return true;
                }
                panorama(g, h, w1, *pc);
            }
            branch(g, pc, stack, w0, w1, 16);
        }
        0x07 if pd => g.color_base = g.seg(w1),
        0x09 if !pd => g.sprite = Some((g.seg(w1), [1.0; 2], [false; 2])),
        0xBE if g.sprite.is_some() => {
            if let Some((_, ech, miroir)) = &mut g.sprite {
                *ech = [w1 >> 16, w1 & 0xFFFF].map(|v| v as f32 / 1024.0);
                *miroir = [w0 >> 8 & 0xFF != 0, w0 & 0xFF != 0];
            }
        }
        0xBD if g.sprite.is_some() => sprite2d(g, h, w1),
        // TRI4 de Rare (Perfect Dark, GoldenEye en F3D) : quatre triangles, indices sur 4 bits (x et y dans w1, z dans w0).
        0xB1 if pd || u == Ucode::F3d => {
            let n = |v: u32, sh: u32| ((v >> sh) & 15) as usize;
            for (a, b, c) in [(n(w1, 0), n(w1, 4), n(w0, 0)), (n(w1, 8), n(w1, 12), n(w0, 4)), (n(w1, 16), n(w1, 20), n(w0, 8)), (n(w1, 24), n(w1, 28), n(w0, 12))] {
                if a != b || b != c {
                    tri(g, h, a, b, c);
                }
            }
        }
        0xAF => load_ucode(g, h, w0, w1),
        0xB0 => *pc = g.seg(g.half1),
        0xB1 if ex => {
            tri(g, h, ((w0 >> 16) & 0xFF) as usize / 2, ((w0 >> 8) & 0xFF) as usize / 2, (w0 & 0xFF) as usize / 2);
            tri(g, h, ((w1 >> 16) & 0xFF) as usize / 2, ((w1 >> 8) & 0xFF) as usize / 2, (w1 & 0xFF) as usize / 2);
        }
        0xB2 | 0xB3 if !ex => {
            g.half2 = w1;
            if !g.brut.is_empty() || matches!(g.half1 >> 24 & 0x3F, 0x08..=0x0F) {
                g.brut.extend([g.half1, w1]);
                if g.brut.len() == mots_tri(g.brut[0]) {
                    let m = std::mem::take(&mut g.brut);
                    tri_rdp(g, h, &m);
                }
            }
        }
        0xB2 => modifier_sommet(g, (w0 >> 16) & 0xFF, (w0 & 0xFFFF) as usize / 2, w1),
        0xB3 => g.half2 = w1,
        0xB4 => g.half1 = w1,
        0xB5 if ex || beta => {
            let [a, b, c, d] = [24, 16, 8, 0].map(|k| ((w1 >> k) & 0xFF) as usize / tri_div);
            tri(g, h, a, b, c);
            tri(g, h, a, c, d);
        }
        0xB6 => g.geom &= !w1,
        0xB7 => g.geom |= w1,
        0xB8 => {
            g.raccord = false;
            return end_dl(pc, stack);
        }
        0xB9 | 0xBA => {
            let shift = (w0 >> 8) & 0xFF;
            let len = w0 & 0xFF;
            let mask = ((((1u64 << len) - 1) << shift) & 0xFFFF_FFFF) as u32;
            if op == 0xB9 {
                g.oml = (g.oml & !mask) | (w1 & mask);
            } else {
                g.omh = (g.omh & !mask) | (w1 & mask);
            }
        }
        0xBB => {
            g.tex_on = w0 & 0xFF != 0;
            g.tex_tile = ((w0 >> 8) & 7) as usize;
            g.tex_niveau = ((w0 >> 11) & 7) as usize;
            g.tex_scale = [(w1 >> 16) as f32 / 65536.0, (w1 & 0xFFFF) as f32 / 65536.0];
        }
        0xBC => moveword(g, w0 & 0xFF, (w0 >> 8) & 0xFFFF, w1, false),
        0xBD => {
            if g.mv.len() > 1 {
                g.mv.pop();
                g.mvp_dirty = true;
            }
        }
        0xBE => {}
        0xBF => tri(g, h, ((w1 >> 16) & 0xFF) as usize / tri_div, ((w1 >> 8) & 0xFF) as usize / tri_div, (w1 & 0xFF) as usize / tri_div),
        0xC0 => {}
        _ => {
            if h.cfg.log {
                eprintln!("[gfx] commande {op:02x} inconnue ({u:?})");
            }
        }
    }
    true
}

fn f3dex2(g: &mut Gfx, h: &mut Host, op: u32, w0: u32, w1: u32, pc: &mut u32, stack: &mut Vec<u32>) -> bool {
    let t3 = |w: u32| (((w >> 16) & 0xFF) as usize / 2, ((w >> 8) & 0xFF) as usize / 2, (w & 0xFF) as usize / 2);
    let cb = g.ucode == Some(Ucode::F3dex2Cbfd);
    let am = g.ucode == Some(Ucode::F3dam);
    match op {
        // TRI4 de Conker (0x10..0x1F) : douze indices sur 5 bits (GLideN64, F3DEX2CBFD_Tri4).
        0x10..=0x1F if cb => {
            let f = |v: u32, sh: u32| ((v >> sh) & 31) as usize;
            let t = [
                (f(w0, 23), f(w0, 18), ((((w0 >> 15) & 7) << 2) | (w1 >> 30)) as usize),
                (f(w0, 10), f(w0, 5), f(w0, 0)),
                (f(w1, 25), f(w1, 20), f(w1, 15)),
                (f(w1, 10), f(w1, 5), f(w1, 0)),
            ];
            for (a, b, c) in t {
                if a != b || b != c {
                    tri(g, h, a, b, c);
                }
            }
        }
        0xD7 if am => {
            g.am[0] = w1;
            g.tex_on = w0 & 0xFF != 0;
            g.tex_tile = ((w0 >> 8) & 7) as usize;
            g.tex_niveau = ((w0 >> 11) & 7) as usize;
        }
        0xDB if am && matches!(w0 & 0xFF_FFFF, 0x08_000C | 0x08_0010) => g.am[(w0 as usize & 0x1F) / 4 - 2] = w1,
        0xDB if cb && (w0 >> 16) & 0xFF == 0x02 => g.num_lights = (w1 / 48) as usize,
        0xDC if cb && matches!(w0 & 0xFF, 0x0A | 0x0E) => {
            let a = g.seg(w1);
            if w0 & 0xFF == 0x0E {
                g.normal_base = a;
            } else {
                // Lumières de 48 octets : 0 et 1 = lookat, ensuite les lumières.
                let n = (((w0 >> 5) & 0x3FFF) / 48) as usize;
                if n < 2 {
                    g.lookat[n] = read_lookat(h, a);
                } else if n - 2 < 8 {
                    g.lights[n - 2] = read_light(h, a);
                }
            }
        }
        0x00 | 0x03 => {}
        0x02 => modifier_sommet(g, (w0 >> 16) & 0xFF, (w0 & 0xFFFF) as usize / 2, w1),
        0x01 => {
            let n = ((w0 >> 12) & 0xFF) as usize;
            let end = ((w0 >> 1) & 0x7F) as usize;
            load_vtx(g, h, g.seg(w1), end.saturating_sub(n), n);
        }
        0x04 => *pc = g.seg(g.half1),
        0x05 => {
            let (a, b, c) = t3(w0);
            tri(g, h, a, b, c);
        }
        0x06 | 0x07 => {
            let (a, b, c) = t3(w0);
            tri(g, h, a, b, c);
            let (a, b, c) = t3(w1);
            tri(g, h, a, b, c);
        }
        0xD7 => {
            g.tex_on = w0 & 0xFF != 0;
            g.tex_tile = ((w0 >> 8) & 7) as usize;
            g.tex_niveau = ((w0 >> 11) & 7) as usize;
            g.tex_scale = [(w1 >> 16) as f32 / 65536.0, (w1 & 0xFFFF) as f32 / 65536.0];
        }
        0xD8 => {
            for _ in 0..(w1 / 64).max(1) {
                if g.mv.len() > 1 {
                    g.mv.pop();
                }
            }
            g.mvp_dirty = true;
        }
        0xD9 => g.geom = (g.geom & (w0 & 0xFF_FFFF)) | w1,
        0xDA => {
            let p = (w0 & 0xFF) ^ 1;
            matrix(g, h, w1, p & 4 != 0, p & 2 != 0, p & 1 != 0);
        }
        0xDB => moveword(g, (w0 >> 16) & 0xFF, w0 & 0xFFFF, w1, true),
        0xDC => {
            let idx = w0 & 0xFF;
            let off = ((w0 >> 8) & 0xFF) * 8;
            let a = g.seg(w1);
            match idx {
                0x08 => viewport(g, h, a),
                // G_MV_LIGHT : lookat X/Y en 0 et 24, puis la lumière n (à partir de 1) en 24 + 24 n.
                0x0A => {
                    if off >= 48 {
                        let i = ((off - 48) / 24) as usize;
                        if i < 8 {
                            g.lights[i] = read_light(h, a);
                        }
                    } else {
                        g.lookat[(off / 24) as usize & 1] = read_lookat(h, a);
                    }
                }
                _ => {}
            }
        }
        0xDD => load_ucode(g, h, w0, w1),
        0xE0 => {}
        0xDE => branch(g, pc, stack, w0, w1, 16),
        0xDF => return end_dl(pc, stack),
        0xE1 => g.half1 = w1,
        0xE2 | 0xE3 => {
            let len = (w0 & 0xFF) + 1;
            let shift = 32u32.saturating_sub(((w0 >> 8) & 0xFF) + len);
            let mask = ((((1u64 << len) - 1) << shift) & 0xFFFF_FFFF) as u32;
            if op == 0xE2 {
                g.oml = (g.oml & !mask) | (w1 & mask);
            } else {
                g.omh = (g.omh & !mask) | (w1 & mask);
            }
        }
        _ => {
            if h.cfg.log {
                eprintln!("[gfx] commande {op:02x} inconnue (F3DEX2)");
            }
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn s2dex(g: &mut Gfx, h: &mut Host, op: u32, w0: u32, w1: u32, pc: &mut u32, stack: &mut Vec<u32>) -> bool {
    // Numéros des commandes 2D : S2DEX (GBI1) puis S2DEX2 (GBI2), d'après gs2dex.h.
    let v2 = g.ucode == Some(Ucode::S2dex2);
    let (bg1, bgc, orect, ospr, omov, otx, otx_spr, otx_rect, otx_rect_r, orect_r) =
        if v2 { (0x09, 0x0A, 0x01, 0x02, 0xDC, 0x05, 0x06, 0x07, 0x08, 0xDA) } else { (0x01, 0x02, 0x03, 0x04, 0x05, 0xC1, 0xC2, 0xC3, 0xC4, 0xB2) };
    let a = g.seg(w1);
    match op {
        _ if op == bg1 => obj_bg(g, h, a, true),
        _ if op == bgc => obj_bg(g, h, a, false),
        _ if op == orect => obj_sprite(g, h, a, 0),
        _ if op == orect_r => obj_sprite(g, h, a, 1),
        _ if op == ospr => obj_sprite(g, h, a, 2),
        _ if op == omov => {
            let long = if v2 { (w0 >> 19) & 0x1F >= 2 } else { (w0 & 0xFFFF) + 1 >= 24 };
            let f = |o: u32| rd32(h, a + o) as i32 as f32 / 65536.0;
            let s = |o: u32| rd16(h, a + o) as i16 as f32 / 4.0;
            let u = |o: u32| rd16(h, a + o) as f32 / 1024.0;
            g.obj_mtx = if long { [f(0), f(4), f(8), f(12), s(16), s(18), u(20), u(22)] } else { [g.obj_mtx[0], g.obj_mtx[1], g.obj_mtx[2], g.obj_mtx[3], s(0), s(2), u(4), u(6)] };
        }
        _ if op == otx => obj_txtr(g, h, a),
        _ if op == otx_spr => {
            obj_txtr(g, h, a);
            obj_sprite(g, h, a + 24, 2);
        }
        _ if op == otx_rect => {
            obj_txtr(g, h, a);
            obj_sprite(g, h, a + 24, 0);
        }
        _ if op == otx_rect_r => {
            obj_txtr(g, h, a);
            obj_sprite(g, h, a + 24, 1);
        }
        // shortcut: G_SELECT_DL et G_OBJ_RENDERMODE ignorés (aucun jeu testé n'en dépend), à faire si un jeu les lit.
        0xB0 | 0xB1 if !v2 => {}
        0x04 | 0x0B if v2 => {}
        _ if v2 => return f3dex2(g, h, op, w0, w1, pc, stack),
        _ => return gbi1(g, h, Ucode::S2dex, op, w0, w1, pc, stack),
    }
    true
}

/// G_OBJ_LOADTXTR : bloc, tuile ou palette chargés en TMEM (uObjTxtr, 24 octets).
fn obj_txtr(g: &mut Gfx, h: &mut Host, a: u32) {
    let kind = rd32(h, a);
    let img = g.seg(rd32(h, a + 4));
    let (p, q) = (rd16(h, a + 8) as u32, rd16(h, a + 10) as u32);
    let r = rd16(h, a + 12) as u32;
    // Tuile 7 de chargement, comme le microcode (16 bits par texel côté chargement).
    let t = &mut g.tiles[7];
    *t = Tile { siz: 2, tmem: p, ..Tile::default() };
    match kind {
        0x0000_1033 => {
            g.timg = (0, 2, 1, img);
            load_block(g, h, 0, (7 << 24) | ((((q + 1) * 4 - 1) & 0xFFF) << 12) | (r & 0xFFF));
        }
        0x00FC_1034 => {
            let (w, rows) = (q + 1, (r + 1) >> 2);
            g.tiles[7].line = w >> 2;
            g.timg = (0, 2, w, img);
            load_tile(g, h, 0, (7 << 24) | (((w - 1) << 2) << 12) | (rows.max(1) - 1) << 2);
        }
        0x0000_0030 => {
            g.timg = (0, 2, 1, img);
            load_tlut(g, h, 0, (7 << 24) | ((q << 2) << 12));
        }
        _ => {}
    }
}

/// G_OBJ_RECTANGLE (mode 0), G_OBJ_RECTANGLE_R (1, sous-matrice 2D) et G_OBJ_SPRITE (2, matrice 2D complète).
fn obj_sprite(g: &mut Gfx, h: &mut Host, a: u32, mode: u32) {
    let s16 = |o: u32| rd16(h, a + o) as i16 as f32;
    let u16f = |o: u32| rd16(h, a + o) as f32;
    let (x, sw, iw) = (s16(0) / 4.0, u16f(2) / 1024.0, u16f(4) / 32.0);
    let (y, shh, ih) = (s16(8) / 4.0, u16f(10) / 1024.0, u16f(12) / 32.0);
    let flags = rd8(h, a + 23);
    g.tiles[0] = Tile {
        fmt: rd8(h, a + 20) as u32,
        siz: rd8(h, a + 21) as u32,
        line: rd16(h, a + 16) as u32,
        tmem: rd16(h, a + 18) as u32,
        pal: rd8(h, a + 22) as u32,
        cms: 2,
        cmt: 2,
        lrs: ((iw.ceil() as u32).max(1) - 1) << 2,
        lrt: ((ih.ceil() as u32).max(1) - 1) << 2,
        ..Tile::default()
    };
    let (w, hh) = (iw / sw.max(1e-3), ih / shh.max(1e-3));
    let (mut s0, mut s1, mut t0, mut t1) = (0.0, iw, 0.0, ih);
    if flags & 1 != 0 {
        std::mem::swap(&mut s0, &mut s1);
    }
    if flags & 0x10 != 0 {
        std::mem::swap(&mut t0, &mut t1);
    }
    let m = g.obj_mtx;
    let bs = |v: f32| if v == 0.0 { 1.0 } else { v };
    match mode {
        0 => rect(g, h, [x, y, x + w, y + hh], [s0, t0], [s1, t1], false, 0, None),
        1 => {
            let (bx, by) = (bs(m[6]), bs(m[7]));
            rect(g, h, [x / bx + m[4], y / by + m[5], (x + w) / bx + m[4], (y + hh) / by + m[5]], [s0, t0], [s1, t1], false, 0, None)
        }
        _ => {
            let p = |px: f32, py: f32| [m[0] * px + m[1] * py + m[4], m[2] * px + m[3] * py + m[5]];
            quad(g, h, [p(x, y), p(x + w, y), p(x, y + hh), p(x + w, y + hh)], [[s0, t0], [s1, t0], [s0, t1], [s1, t1]], 0);
        }
    }
}

/// G_BG_COPY / G_BG_1CYC : grande image de fond lue en RDRAM, découpée en bandes qui tiennent dans la TMEM
/// (comme le microcode), avec bouclage de l'image.
fn obj_bg(g: &mut Gfx, h: &mut Host, a: u32, scaled: bool) {
    let u = |o: u32| rd16(h, a + o) as u32;
    let (ix, iw, fx, fw) = (u(0) as f32 / 32.0, u(2) / 4, (u(4) as i16) as f32 / 4.0, u(6) as f32 / 4.0);
    let (iy, ih, fy, fh) = (u(8) as f32 / 32.0, u(10) / 4, (u(12) as i16) as f32 / 4.0, u(14) as f32 / 4.0);
    let img = g.seg(rd32(h, a + 16));
    let (fmt, siz, pal) = (rd8(h, a + 22) as u32, rd8(h, a + 23) as u32, u(24));
    let (sx, sy) = if scaled { (u(28) as f32 / 1024.0, u(30) as f32 / 1024.0) } else { (1.0, 1.0) };
    if iw == 0 || ih == 0 || sx <= 0.0 || sy <= 0.0 {
        return;
    }
    // Copie de mémoire déguisée : Resident Evil 2 recopie son image de 320 x 240 comme si elle en faisait 512 x 150, plus vite.
    // Refaite à la largeur affichée, dans la vraie image.
    let ecran = h.io.vi[2] & 0xFFF;
    let (cimg, scissor) = (g.cimg, g.scissor);
    let deguisee = !scaled && siz == 2 && iw == 512 && cimg.2 == 512 && matches!(ecran, 256..512) && (ix, iy, fx, fy) == (0.0, 0.0, 0.0, 0.0);
    let (iw, ih, fw, fh) = if deguisee {
        let hh = 512 * ih / ecran;
        g.cimg.2 = ecran;
        g.scissor = [0.0, 0.0, ecran as f32, hh as f32];
        (ecran, hh, ecran as f32, hh as f32)
    } else {
        (iw, ih, fw, fh)
    };
    if !scaled && siz == 2 && iw == g.cimg.2 && g.zimg != 0 && g.cimg.3 == g.zimg && (ix, iy, fx, fy) == (0.0, 0.0, 0.0, 0.0) {
        pass(g).copie_z = (0..iw * fh as u32).map(|k| crate::render::profondeur_lue(h.mem.r16(img + 2 * k))).collect();
        (g.cimg, g.scissor) = (cimg, scissor);
        return;
    }
    // Un cadre plus grand que l'image agrandie est réduit à elle, jamais rempli de copies (insignes de Command & Conquer).
    // G_BG_1CYC ne dessine pas la dernière ligne de l'image : StarCraft 64 en annonce une de trop, prise dans la mémoire voisine.
    // Au bas de l'écran, où le téléviseur cachait ce manque, elle est gardée.
    let bas = fy + fh.min(ih as f32 / sy) >= pass(g).height as f32 - 1.0;
    let (fw, fh) = if scaled { (fw.min(iw as f32 / sx), fh.min(if bas { ih as f32 / sy } else { (ih as f32 / sy - 0.25).floor() })) } else { (fw, fh) };
    // shortcut: imageFlip et le filtrage entre deux bandes ne sont pas rendus, à faire si un fond le montre.
    let row = (((iw << siz) >> 1) as usize).div_ceil(8) as u32;
    let cap = if fmt == 2 { 2048 } else { 4096 } / 8;
    let per = (cap / row.max(1)).max(1);
    let (wrap_w, wrap_h) = (iw as f32, ih as f32);
    let rows_src = fh * sy;
    let mut done = 0.0f32;
    while done < rows_src {
        let srow = (iy + done).rem_euclid(wrap_h);
        let r0 = srow.floor();
        let n = (per as f32).min(wrap_h - r0).max(1.0);
        g.timg = (fmt, siz, iw, img);
        g.tiles[7] = Tile { fmt, siz, line: row, ..Tile::default() };
        load_tile(g, h, (r0 as u32) << 2, (7 << 24) | (((iw - 1) << 2) << 12) | (((r0 as u32 + n as u32 - 1) << 2) & 0xFFF));
        g.tiles[0] = Tile { fmt, siz, line: row, pal, lrs: (iw - 1) << 2, lrt: (n as u32 - 1) << 2, ..Tile::default() };
        let take = (r0 + n - srow).min(rows_src - done);
        let (y0, y1) = (fy + done / sy, fy + (done + take) / sy);
        let (t0, t1) = (srow - r0, srow - r0 + take);
        let cols = fw * sx;
        let mut cx = 0.0f32;
        while cx < cols {
            let s = (ix + cx).rem_euclid(wrap_w);
            let take_x = (wrap_w - s).min(cols - cx);
            let (x0, x1) = (fx + cx / sx, fx + (cx + take_x) / sx);
            rect(g, h, [x0, y0, x1, y1], [s, t0], [s + take_x, t1], false, 0, None);
            // Écran large : image fixe à la largeur du 4:3 (maisons et ruelles d'Ocarina), continuée par son reflet.
            if crate::retouches::large() && g.marge == 0.0 && (ix, fx, take_x) == (0.0, 0.0, wrap_w) && x1 == g.cimg.2 as f32 {
                let k = wrap_w / 4.0;
                g.deborde = true;
                rect(g, h, [-k / sx, y0, 0.0, y1], [k, t0], [0.0, t1], false, 0, None);
                rect(g, h, [x1, y0, x1 + k / sx, y1], [wrap_w, t0], [wrap_w - k, t1], false, 0, None);
                g.deborde = false;
            }
            cx += take_x;
        }
        done += take;
    }
    if deguisee {
        (g.cimg, g.scissor) = (cimg, scissor);
    }
}

/// gSPSprite2DDraw : morceau d'une image en RDRAM (uSprite, 24 octets) posé à l'écran, en bandes qui tiennent dans la
/// TMEM (échelle et miroirs d'après GLideN64, gSPSprite2DBase).
fn sprite2d(g: &mut Gfx, h: &mut Host, w1: u32) {
    let Some((a, [ex, ey], [fx, fy])) = g.sprite else { return };
    let u = |o: u32| rd16(h, a + o) as u32;
    let (img, tlut) = (g.seg(rd32(h, a)), rd32(h, a + 4));
    let (pas, w, hh, fmt, siz, os, ot) = (u(8), u(10), u(12), rd8(h, a + 14) as u32 & 7, rd8(h, a + 15) as u32 & 3, u(16), u(18));
    if pas == 0 || w == 0 || hh == 0 || ex <= 0.0 || ey <= 0.0 {
        return;
    }
    if tlut != 0 && fmt != 0 {
        g.omh = g.omh & !0xC000 | 0x8000;
        g.timg = (0, 2, 1, g.seg(tlut));
        g.tiles[7] = Tile { tmem: 256, ..Tile::default() };
        load_tlut(g, h, 0, 7 << 24 | (if siz == 0 { 15 } else { 255 }) << 14);
    } else {
        g.omh &= !0xC000;
    }
    let (px, py) = ((w1 >> 16) as i16 as f32 / 4.0, w1 as i16 as f32 / 4.0);
    // Hauteur réduite d'un nombre entier : la console ne lit qu'une ligne sur `saut`. WCW Nitro y mêle deux images, une ligne chacune.
    let saut = if ey >= 2.0 && ey.fract() == 0.0 { ey as u32 } else { 1 };
    let (hh, ey) = (hh.div_ceil(saut), ey / saut as f32);
    // Texels de 4 bits : la RDRAM se lit par octets entiers.
    let s = if siz == 0 { os & 1 } else { 0 };
    let ligne = ((((s + w) << siz) + 1) >> 1).div_ceil(8);
    // RGBA32 : la moitié de chaque texel va dans chaque moitié de la TMEM.
    let (line, place) = if siz == 3 { (ligne.div_ceil(2), 256) } else { (ligne, if fmt == 2 { 256 } else { 512 }) };
    let par = (place / line).max(1);
    for t in (0..hh).step_by(par as usize) {
        let n = par.min(hh - t);
        g.timg = (fmt, siz, pas * saut, img);
        g.tiles[7] = Tile { fmt, siz, line, ..Tile::default() };
        // L'image est amenée à la bonne ligne par son adresse : les coordonnées d'un tile s'arrêtent à 1023.
        g.timg.3 += (((ot + t * saut) * pas + os - s) << siz) >> 1;
        load_tile(g, h, 0, 7 << 24 | (s + w - 1) << 14 | (n - 1) << 2);
        g.tiles[0] = Tile { fmt, siz, line, cms: 2, cmt: 2, lrs: (s + w - 1) << 2, lrt: (n - 1) << 2, ..Tile::default() };
        let bord = |t: u32| py + if fy { hh - t } else { t } as f32 / ey;
        let (s0, s1) = if fx { (s + w, s) } else { (s, s + w) };
        let (haut, bas, t0, t1) = if fy { (bord(t + n), bord(t), n, 0) } else { (bord(t), bord(t + n), 0, n) };
        rect(g, h, [px, haut, px + w as f32 / ex, bas], [s0 as f32, t0 as f32], [s1 as f32, t1 as f32], false, 0, None);
    }
}

fn moveword(g: &mut Gfx, idx: u32, off: u32, w1: u32, ex2: bool) {
    match idx {
        // G_MW_MATRIX (F3D, gSPInsertMatrix) : deux éléments de la matrice combinée, en virgule fixe s15.16
        // (partie entière dans 0x00..0x1F, fraction dans 0x20..0x3F). GoldenEye en dépend pour ses niveaux.
        0x00 if !ex2 && off & 3 == 0 && off < 0x40 => {
            if g.mvp_dirty {
                g.mvp = mul(g.mv.last().unwrap(), &g.proj);
                g.mvp_dirty = false;
            }
            let k = ((off & 0x1F) >> 1) as usize;
            for (j, v) in [(w1 >> 16) as u16, w1 as u16].into_iter().enumerate() {
                let e = &mut g.mvp[(k + j) / 4][(k + j) % 4];
                let ent = e.floor();
                *e = if off < 0x20 { v as i16 as f32 + (*e - ent) } else { ent + v as f32 / 65536.0 };
            }
        }
        0x02 => g.num_lights = if ex2 { (w1 / 24) as usize } else { (w1.wrapping_sub(0x8000_0000) / 32).saturating_sub(1) as usize },
        // G_MW_CLIP : quatre réglages, toujours donnés ensemble.
        0x04 => g.au_cadre = w1 & 0xFFFF == 1 || off != 4 && g.au_cadre,
        0x06 => g.seg[((off >> 2) & 15) as usize] = w1 & 0xFF_FFFF,
        // G_MW_POINTS (F3D) : gSPModifyVertex, 40 octets par sommet.
        0x0C if !ex2 => modifier_sommet(g, off % 40, off as usize / 40, w1),
        // G_MW_LIGHTCOL (gSPLightColor) : couleur d'une lumière (24 octets par lumière en F3DEX2, 32 en F3D).
        0x0A => {
            let i = (off / if ex2 { 24 } else { 32 }) as usize;
            if i < 8 {
                for (k, sh) in [24u32, 16, 8].into_iter().enumerate() {
                    g.lights[i][k] = ((w1 >> sh) & 0xFF) as f32 / 255.0;
                }
            }
        }
        0x08 => {
            g.fog_mul = (w1 >> 16) as i16 as f32;
            g.fog_off = (w1 & 0xFFFF) as i16 as f32;
        }
        _ => {}
    }
}

fn read_light(h: &Host, a: u32) -> [f32; 12] {
    let c = rd32(h, a);
    let d = rd32(h, a + 8);
    [
        (c >> 24) as f32 / 255.0,
        ((c >> 16) & 0xFF) as f32 / 255.0,
        ((c >> 8) & 0xFF) as f32 / 255.0,
        (d >> 24) as i8 as f32,
        ((d >> 16) & 0xFF) as i8 as f32,
        ((d >> 8) & 0xFF) as i8 as f32,
        rd16(h, a + 8) as i16 as f32,
        rd16(h, a + 10) as i16 as f32,
        rd16(h, a + 12) as i16 as f32,
        rd8(h, a + 3) as f32,
        rd8(h, a + 7) as f32,
        rd8(h, a + 14) as f32,
    ]
}

/// Lumière ponctuelle de F3DEX2 (torches de Majora's Mask) : éclairement d'un sommet, `n` et `m` dans l'objet,
/// `p` le sommet dans le monde. Comme le microcode, z² compte double dans la distance.
fn ponctuelle(li: &[f32; 12], n: [f32; 3], p: [f32; 3], m: &[[f32; 4]; 4]) -> f32 {
    let l = [li[6] - p[0], li[7] - p[1], li[8] - p[2]];
    let d = (l[0] * l[0] + l[1] * l[1] + 2.0 * l[2] * l[2]).sqrt().max(1.0);
    let v: f32 = (0..3).map(|i| ((l[0] * m[i][0] + l[1] * m[i][1] + l[2] * m[i][2]) * 4.0 / d).clamp(-1.0, 1.0) * n[i] / 127.0).sum();
    v.clamp(0.0, 1.0) / (li[9] / 8.0 + li[10] * d / 32768.0 + li[11] * d * d / 524288.0).max(1.0)
}

fn read_lookat(h: &Host, a: u32) -> [f32; 3] {
    let d = rd32(h, a + 8);
    [(d >> 24) as i8 as f32 / 127.0, ((d >> 16) & 0xFF) as i8 as f32 / 127.0, ((d >> 8) & 0xFF) as i8 as f32 / 127.0]
}

fn viewport(g: &mut Gfx, h: &Host, a: u32) {
    let s = |o: u32| rd16(h, a + o) as i16 as f32 / 4.0;
    // x et y en quarts de point, z de 0 à 1023.
    g.vp_scale = [s(0), s(2), s(4) * 4.0];
    g.vp_trans = [s(8), s(10), s(12) * 4.0];
    g.meme_etat = false;
}

fn read_mtx(h: &Host, a: u32) -> [[f32; 4]; 4] {
    let mut m = [[0.0f32; 4]; 4];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, x) in row.iter_mut().enumerate() {
            let k = (i * 4 + j) as u32;
            let hi = rd16(h, a + k * 2) as u32;
            let lo = rd16(h, a + 32 + k * 2) as u32;
            *x = ((hi << 16) | lo) as i32 as f32 / 65536.0;
        }
    }
    m
}

fn matrix(g: &mut Gfx, h: &Host, w1: u32, proj: bool, load: bool, push: bool) {
    let m = read_mtx(h, g.seg(w1));
    if proj {
        g.proj = if load { m } else { mul(&m, &g.proj) };
    } else {
        let top = *g.mv.last().unwrap();
        if push && g.mv.len() < 32 {
            g.mv.push(top);
        }
        *g.mv.last_mut().unwrap() = if load { m } else { mul(&m, &top) };
    }
    g.mvp_dirty = true;
}

struct GeomBits {
    zbuf: u32,
    shade: u32,
    cull_front: u32,
    cull_back: u32,
    fog: u32,
    lighting: u32,
    texgen: u32,
    texgen_lin: u32,
    smooth: u32,
}
fn geom_bits(u: Ucode) -> GeomBits {
    if matches!(u, Ucode::F3dex2 | Ucode::F3dam | Ucode::F3dex2Cbfd) {
        GeomBits { zbuf: 1, shade: 4, cull_front: 0x200, cull_back: 0x400, fog: 0x10000, lighting: 0x20000, texgen: 0x40000, texgen_lin: 0x80000, smooth: 0x20_0000 }
    } else if matches!(u, Ucode::F5rogue | Ucode::F5naboo) {
        // Le bit 0x1000 y coupe la correction de perspective ; pas d'éclairage ni de reflets.
        GeomBits { zbuf: 1, shade: 4, cull_front: 0, cull_back: 0x2000, fog: 0x10000, lighting: 0, texgen: 0, texgen_lin: 0, smooth: if u == Ucode::F5naboo { 4 } else { 0x200 } }
    } else {
        GeomBits { zbuf: 1, shade: 4, cull_front: 0x1000, cull_back: 0x2000, fog: 0x10000, lighting: 0x20000, texgen: 0x40000, texgen_lin: 0x80000, smooth: 0x200 }
    }
}

/// Brouillard d'un sommet. Derrière le plan proche (z < -w), le microcode prend z/w = -1 (comme GLideN64) :
/// sinon un sommet derrière la caméra donne un brouillard plein, que le découpage étale sur le sol proche.
fn fog_alpha(g: &Gfx, clip: [f32; 4]) -> f32 {
    let zw = if clip[2] < -clip[3] { -1.0 } else { clip[2] / if clip[3].abs() < 1e-6 { 1e-6 } else { clip[3] } };
    (zw * g.fog_mul + g.fog_off).clamp(0.0, 255.0) / 255.0
}

fn load_vtx(g: &mut Gfx, h: &Host, a: u32, v0: usize, n: usize) {
    if g.mvp_dirty {
        g.mvp = mul(g.mv.last().unwrap(), &g.proj);
        g.mvp_dirty = false;
    }
    let b = geom_bits(g.ucode.unwrap_or(Ucode::F3d));
    let mv = *g.mv.last().unwrap();
    for k in 0..n {
        let i = v0 + k;
        if i >= g.verts.len() {
            break;
        }
        let pd = g.ucode == Some(Ucode::F3dpd);
        let p = a + k as u32 * if pd { 12 } else { 16 };
        let x = rd16(h, p) as i16 as f32;
        let y = rd16(h, p + 2) as i16 as f32;
        let z = rd16(h, p + 4) as i16 as f32;
        let s = rd16(h, p + 8) as i16 as f32;
        let t = rd16(h, p + 10) as i16 as f32;
        // Perfect Dark : l'octet bas de +6 désigne la couleur (ou la normale) dans la table posée par la commande 0x07.
        let c = if pd { rd32(h, g.color_base + (rd16(h, p + 6) as u32 & 0xFF)) } else { rd32(h, p + 12) };
        let m = &g.mvp;
        let clip = [
            x * m[0][0] + y * m[1][0] + z * m[2][0] + m[3][0],
            x * m[0][1] + y * m[1][1] + z * m[2][1] + m[3][1],
            x * m[0][2] + y * m[1][2] + z * m[2][2] + m[3][2],
            x * m[0][3] + y * m[1][3] + z * m[2][3] + m[3][3],
        ];
        let mut color = rgba32(c);
        let mut st = [s * g.tex_scale[0] / 32.0, t * g.tex_scale[1] / 32.0];
        if g.ucode == Some(Ucode::F3dam) {
            // s et t = matrice 2 x 2 (virgule fixe, doublée) fois (s, t) du sommet, plus une translation.
            let p = |m: u32, k: u32| (m >> k) as i16 as i32;
            let axe = |m: u32, d: i32| ((p(m, 16) * s as i32 + p(m, 0) * t as i32) * 2 + 0x8000 >> 16) + d;
            let [a, tr, b] = g.am;
            st = [axe(a, p(tr, 16)) as f32 / 32.0, axe(b, p(tr, 0)) as f32 / 32.0];
        }
        let cb = g.ucode == Some(Ucode::F3dex2Cbfd);
        if g.geom & b.lighting != 0 {
            let (nx, ny, nz) = if cb {
                let nb = g.normal_base + i as u32 * 2;
                (rd8(h, nb) as i8 as f32, rd8(h, nb + 1) as i8 as f32, rd8(h, p + 7) as i8 as f32)
            } else {
                ((c >> 24) as i8 as f32, ((c >> 16) & 0xFF) as i8 as f32, ((c >> 8) & 0xFF) as i8 as f32)
            };
            // Le microcode ramène les directions des lumières dans l'espace de l'objet ; ici, la normale va dans le monde.
            let mut n = [
                nx * mv[0][0] + ny * mv[1][0] + nz * mv[2][0],
                nx * mv[0][1] + ny * mv[1][1] + nz * mv[2][1],
                nx * mv[0][2] + ny * mv[1][2] + nz * mv[2][2],
            ];
            let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-6);
            n = [n[0] / l, n[1] / l, n[2] / l];
            let nl = g.num_lights.min(7);
            let amb = g.lights[nl];
            let mut r = [amb[0], amb[1], amb[2]];
            // Conker : seule la dernière lumière est directionnelle ; les autres sont ponctuelles.
            // shortcut: lumières ponctuelles de Conker (position, atténuation, COORD_MOD) non rendues, à faire après la géométrie.
            let dir = if cb { &g.lights[nl.saturating_sub(1)..nl] } else { &g.lights[..nl] };
            // G_LIGHTING_POSITIONAL (F3DEX2) : les lumières dont kc n'est pas nul ont une position, pas une direction.
            let posl = matches!(g.ucode, Some(Ucode::F3dex2 | Ucode::F3dam)) && g.geom & 0x40_0000 != 0;
            for li in dir {
                let i = if posl && li[9] != 0.0 {
                    let w = [0, 1, 2].map(|j| x * mv[0][j] + y * mv[1][j] + z * mv[2][j] + mv[3][j]);
                    ponctuelle(li, [nx, ny, nz], w, &mv)
                } else {
                    let d = [li[3], li[4], li[5]];
                    let dl = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-6);
                    ((n[0] * d[0] + n[1] * d[1] + n[2] * d[2]) / dl).max(0.0)
                };
                r[0] += li[0] * i;
                r[1] += li[1] * i;
                r[2] += li[2] * i;
            }
            color = if cb {
                [color[0] * r[0].min(1.0), color[1] * r[1].min(1.0), color[2] * r[2].min(1.0), color[3]]
            } else {
                [r[0].min(1.0), r[1].min(1.0), r[2].min(1.0), color[3]]
            };
            if g.geom & b.texgen != 0 {
                let la = g.lookat;
                let dx = n[0] * la[0][0] + n[1] * la[0][1] + n[2] * la[0][2];
                let dy = n[0] * la[1][0] + n[1] * la[1][1] + n[2] * la[1][2];
                let (u, v) = if g.geom & b.texgen_lin != 0 { ((-dx).clamp(-1.0, 1.0).acos() / std::f32::consts::PI, (-dy).clamp(-1.0, 1.0).acos() / std::f32::consts::PI) } else { ((dx + 1.0) / 2.0, (dy + 1.0) / 2.0) };
                // Le reflet couvre 0..0x7FFF en s10.5 avant l'échelle : 1024 texels (échelle 0x07C0 = 31 texels).
                st = [u * g.tex_scale[0] * 1024.0, v * g.tex_scale[1] * 1024.0];
            }
        }
        if g.geom & b.fog != 0 {
            color[3] = fog_alpha(g, clip);
        }
        g.verts[i] = V { clip, color, st };
    }
}

/// Commandes propres aux microcodes Rare (DKR/JFG) ; `false` si la commande est une commande F3D ordinaire.
#[allow(clippy::too_many_arguments)]
fn dkr(g: &mut Gfx, h: &mut Host, u: Ucode, op: u32, w0: u32, w1: u32, pc: &mut u32, stack: &mut Vec<u32>) -> bool {
    match op {
        0x01 => {
            let a = (g.dkr_off.0 + g.seg(w1)) & 0x7F_FFFF;
            let m = read_mtx(h, a);
            let (i, mul_) = if (w0 >> 16) & 15 == 0 { (((w0 >> 22) & 3) as usize, false) } else { (((w0 >> 16) & 3) as usize, (w0 >> 23) & 1 != 0) };
            g.dkr_mtx[i] = if mul_ { mul(&m, &g.dkr_mtx[0]) } else { m };
            g.dkr_cur = i;
            *g.mv.last_mut().unwrap() = g.dkr_mtx[i];
            g.proj = IDENT;
            g.mvp_dirty = true;
        }
        0x02 => g.dkr_tex = (g.seg(w1), 0, 0),
        0x04 => {
            if w0 & 0x1_0000 != 0 {
                if g.dkr_bill {
                    g.dkr_vi = 1;
                }
            } else {
                g.dkr_vi = 0;
            }
            let n = ((w0 >> 19) & 31) as usize + if u == Ucode::F3ddkr { 1 } else { 0 };
            let v0 = g.dkr_vi + ((w0 >> 9) & 31) as usize;
            let a = (g.dkr_off.1 + g.seg(w1)) & 0x7F_FFFF;
            dkr_vtx(g, h, a, v0, n);
            g.dkr_vi += n;
        }
        0x05 => {
            g.tex_on = (w0 >> 16) & 15 != 0;
            let a = g.seg(w1);
            let bits = geom_bits(Ucode::F3d);
            let geom = g.geom;
            for k in 0..((w0 >> 20) & 15) + 1 {
                let p = a + k * 16;
                let flag = rd8(h, p);
                let (v0, v1, v2) = (rd8(h, p + 1) as usize, rd8(h, p + 2) as usize, rd8(h, p + 3) as usize);
                let st = |o: u32| [rd16(h, p + o) as i16 as f32 / 32.0, rd16(h, p + o + 2) as i16 as f32 / 32.0];
                let (s0, s1, s2) = (st(4), st(8), st(12));
                if v0 >= g.verts.len() || v1 >= g.verts.len() || v2 >= g.verts.len() {
                    continue;
                }
                g.geom = geom & !(bits.cull_front | bits.cull_back);
                if flag & 0x40 == 0 {
                    g.geom |= if g.vp_scale[0] > 0.0 { bits.cull_back } else { bits.cull_front };
                }
                g.verts[v0].st = s0;
                g.verts[v1].st = s1;
                g.verts[v2].st = s2;
                tri(g, h, v0, v1, v2);
            }
            g.geom = geom;
            g.dkr_vi = 0;
        }
        0x07 => {
            // Liste exécutée pour un nombre donné de commandes puis retour.
            if stack.len() < 64 {
                stack.push(*pc);
                g.dkr_count.push((stack.len(), ((w0 >> 16) & 0xFF).max(1)));
            }
            *pc = g.seg(w1);
        }
        0xBF => g.dkr_off = (w0 & 0xFF_FFFF, w1 & 0xFF_FFFF),
        0xBC if w0 & 0xFF == 0x02 => g.dkr_bill = w1 & 1 != 0,
        0xBC if w0 & 0xFF == 0x0A => {
            g.dkr_cur = ((w1 >> 6) & 3) as usize;
            *g.mv.last_mut().unwrap() = g.dkr_mtx[g.dkr_cur];
            g.mvp_dirty = true;
        }
        _ => return false,
    }
    true
}

/// Sommets DKR : x, y, z (s16) puis r, g, b, a ; pas de coordonnées de texture (elles sont dans les triangles).
fn dkr_vtx(g: &mut Gfx, h: &Host, a: u32, v0: usize, n: usize) {
    if g.mvp_dirty {
        g.mvp = mul(g.mv.last().unwrap(), &g.proj);
        g.mvp_dirty = false;
    }
    let base = g.verts[0].clip;
    for k in 0..n {
        let i = v0 + k;
        if i >= g.verts.len() {
            break;
        }
        let p = a + k as u32 * 10;
        let (x, y, z) = (rd16(h, p) as i16 as f32, rd16(h, p + 2) as i16 as f32, rd16(h, p + 4) as i16 as f32);
        let m = &g.mvp;
        let mut clip = [
            x * m[0][0] + y * m[1][0] + z * m[2][0] + m[3][0],
            x * m[0][1] + y * m[1][1] + z * m[2][1] + m[3][1],
            x * m[0][2] + y * m[1][2] + z * m[2][2] + m[3][2],
            x * m[0][3] + y * m[1][3] + z * m[2][3] + m[3][3],
        ];
        // Panneaux (billboard) : les sommets suivent le sommet 0 déjà transformé.
        if g.dkr_bill && i > 0 {
            for (c, b) in clip.iter_mut().zip(base) {
                *c += b;
            }
        }
        let mut color = [rd8(h, p + 6) as f32 / 255.0, rd8(h, p + 7) as f32 / 255.0, rd8(h, p + 8) as f32 / 255.0, rd8(h, p + 9) as f32 / 255.0];
        if g.geom & geom_bits(Ucode::F3d).fog != 0 {
            color[3] = fog_alpha(g, clip);
        }
        if trace_dl() == Some(h.frame as u64) {
            eprintln!("[v] {i} ({x},{y},{z}) clip {clip:?} rgba {color:?}");
        }
        g.verts[i] = V { clip, color, st: [0.0; 2] };
    }
}

// ---------------------------------------------------------------- triangles et rectangles

fn pass(g: &mut Gfx) -> &mut Pass {
    let (fmt, siz, width, addr) = g.cimg;
    let need = match g.passes.last() {
        Some(p) => p.cimg != addr || p.width != width,
        None => true,
    };
    if need {
        let verts = g.verts_libres.pop().unwrap_or_default();
        g.passes.push(Pass { cimg: addr, width: width.max(1), height: 1, fmt, siz, zimg: g.zimg, verts, draws: Vec::new(), clear: None, clear_depth: Vec::new(), copie_z: Vec::new(), efface: [0.0; 4], marge: g.marge, cadre: [0.0, width as f32] });
    }
    // Marge recouverte : l'image va jusqu'à sa dernière ligne, même si la découpe du jeu s'arrête avant.
    let sc = g.scissor[3].max(if g.marge > 0.0 { width as f32 * 0.75 } else { 1.0 }) as u32;
    let zimg = g.zimg;
    let p = g.passes.last_mut().unwrap();
    if sc > p.height {
        // Les sommets déjà rangés sont rapportés à la nouvelle hauteur.
        let r = p.height as f32 / sc as f32;
        for v in &mut p.verts {
            v.pos[1] = v.pos[3] - (v.pos[3] - v.pos[1]) * r;
        }
        p.height = sc;
    }
    p.zimg = zimg;
    p
}

/// Le combineur lit-il le tile et le tile suivant ? (Le second cycle échange TEXEL0 et TEXEL1.) Un tile que rien ne
/// lit n'est souvent pas réglé : le décoder coûterait une texture entière pour rien.
fn texels_utiles(combine: u64, cycle: u32) -> [bool; 2] {
    if cycle >= 2 {
        return [true, false];
    }
    let (w0, w1) = ((combine >> 32) as u32, combine as u32);
    let c = |a: u32, b: u32, c: u32, d: u32, aa: u32, ab: u32, ac: u32, ad: u32| {
        [1, 2].map(|t| [a, b, c, d, aa, ab, ac, ad].contains(&t) || c == t + 7)
    };
    let c0 = c(w0 >> 20 & 15, w1 >> 28 & 15, w0 >> 15 & 31, w1 >> 15 & 7, w0 >> 12 & 7, w1 >> 12 & 7, w0 >> 9 & 7, w1 >> 9 & 7);
    let c1 = c(w0 >> 5 & 15, w1 >> 24 & 15, w0 & 31, w1 >> 6 & 7, w1 >> 21 & 7, w1 >> 3 & 7, w1 >> 18 & 7, w1 & 7);
    if cycle == 0 { [c1[0] || c1[1], false] } else { [c0[0] || c1[1], c0[1] || c1[0]] }
}

fn state(g: &mut Gfx, _h: &Host, rect: bool, tile: usize) -> DrawState {
    let cycle = (g.omh >> 20) & 3;
    let textured = g.tex_on || rect;
    let sert = if textured { texels_utiles(g.combine, cycle) } else { [false; 2] };
    // Niveaux de détail : les deux textures du combineur viennent alors de la même pyramide.
    let mip = if sert != [false; 2] && !rect { mipmap(g, tile) } else { None };
    // Niveaux de détail activés mais un seul niveau : le RDP lit deux fois ce niveau, le tile suivant n'est pas réglé (Boss).
    let seul = !rect && (g.omh >> 16) & 7 == 1 && g.tex_niveau == 0;
    let tex1 = if sert[1] && mip.is_none() { tex(g, if seul { tile } else { (tile + 1) & 7 }) } else { None };
    let tex0 = mip.or_else(|| if sert[0] { tex(g, tile) } else { None });
    DrawState {
        combine: g.combine,
        omh: g.omh,
        oml: g.oml,
        prim: g.prim,
        env: g.env,
        fog: g.fog,
        blend: g.blend,
        prim_lod: g.prim_lod,
        prim_depth: g.prim_depth,
        conv: g.conv,
        zbuf: g.geom & geom_bits(g.ucode.unwrap_or(Ucode::F3d)).zbuf != 0,
        tex: [tex0, tex1],
        scissor: g.scissor,
        rect,
        plat_coupe: g.ucode == Some(Ucode::F3ddkr),
        plein: false,
        solid: false,
        borde: !rect && !g.centre,
    }
}

/// Écran large : bords de l'image (gauche, haut, droit, bas) que la découpe touche, à la marge du jeu près. Sur la largeur,
/// seulement si elle va d'un bord à l'autre ou jusqu'au milieu (vue d'écran partagé) : un petit cadre ne déborde pas.
pub fn bords(sc: [f32; 4], l: f32, h: f32, m: f32) -> [bool; 4] {
    let (g, d) = (sc[0] <= m, sc[2] >= l - 1.0 - m);
    let milieu = |x: f32| (x - l / 2.0).abs() <= 2.0;
    [g && (d || milieu(sc[2])), sc[1] <= m, d && (g || milieu(sc[0])), sc[3] >= h - m]
}

fn push_draw(g: &mut Gfx, st: DrawState, vs: &[GpuVtx]) {
    g.meme_etat = false;
    let p = pass(g);
    let first = p.verts.len() as u32;
    p.verts.extend_from_slice(vs);
    if let Some(d) = p.draws.last_mut() {
        if d.first + d.count == first && same(&d.state, &st) {
            d.count += vs.len() as u32;
            return;
        }
    }
    p.draws.push(Draw { state: st, first, count: vs.len() as u32 });
}

fn same(a: &DrawState, b: &DrawState) -> bool {
    a.combine == b.combine
        && a.omh == b.omh
        && a.oml == b.oml
        && a.prim == b.prim
        && a.env == b.env
        && a.fog == b.fog
        && a.blend == b.blend
        && a.zbuf == b.zbuf
        && a.rect == b.rect
        && a.solid == b.solid
        && a.plein == b.plein
        && a.borde == b.borde
        && a.scissor == b.scissor
        && a.prim_depth == b.prim_depth
        && a.prim_lod == b.prim_lod
        && a.conv == b.conv
        && a.tex.iter().zip(b.tex.iter()).all(|(x, y)| match (x, y) {
            (None, None) => true,
            (Some((t, a)), Some((u, b))) => t.key == u.key && a == b,
            _ => false,
        })
}

/// Écran large : un triangle 2D texturé qui va d'un bord à l'autre de l'image (fond, cache) va jusqu'aux nouveaux bords ;
/// couleurs et textures sont prolongées. Vrai si le triangle a été étendu. En 4:3, tout bord 2D qui tombe dans le dernier
/// pixel de la console le couvre en entier, comme avec le RDP (sinon une demi-colonne n'est jamais redessinée).
fn etendre(g: &Gfx, t: &mut [GpuVtx]) -> bool {
    let w = g.cimg.2 as f32;
    let large = crate::retouches::large();
    // Sans texture, le rendu s'en charge (`voile`) ; Diddy Kong Racing garde ses menus dans le 4:3, et les jeux à marge ont leur règle.
    if large && (!g.tex_on || g.marge > 0.0 || g.ucode == Some(Ucode::F3ddkr)) || g.scissor[0] > 1.0 || g.scissor[2] < w - 2.0 {
        return false;
    }
    let q = t[0].pos[3];
    if t.iter().any(|v| v.pos[3] != q) {
        return false;
    }
    // À un pixel et demi près : les matrices en virgule fixe tombent un peu à côté.
    let ecart = if large { 3.0 } else { 1.3 } / w;
    let (gauche, droite) = (-1.0 + ecart, 1.0 - ecart);
    let x = [t[0].pos[0] / q, t[1].pos[0] / q, t[2].pos[0] / q];
    let (ng, nd) = (x.iter().filter(|&&x| x <= gauche).count(), x.iter().filter(|&&x| x >= droite).count());
    // En large, les trois sommets sont sur les bords : étendre un triangle dont un sommet est à l'intérieur changerait ses pentes.
    if ng + nd == 0 || large && (ng == 0 || nd == 0 || ng + nd < 3) {
        return false;
    }
    let y = [t[0].pos[1] / q, t[1].pos[1] / q, t[2].pos[1] / q];
    let det = (x[1] - x[0]) * (y[2] - y[0]) - (x[2] - x[0]) * (y[1] - y[0]);
    if det == 0.0 {
        return false;
    }
    let bord = if large { crate::render::LARGE + 0.01 } else { 1.0 };
    let pente = |a: [f32; 3]| ((a[1] - a[0]) * (y[2] - y[0]) - (a[2] - a[0]) * (y[1] - y[0])) / det;
    let (dc, dt): ([f32; 4], [f32; 2]) = (std::array::from_fn(|i| pente([t[0].color[i], t[1].color[i], t[2].color[i]])), std::array::from_fn(|i| pente([t[0].st[i], t[1].st[i], t[2].st[i]])));
    for (v, x) in t.iter_mut().zip(x) {
        let n = if x <= gauche { x.min(-bord) } else if x >= droite { x.max(bord) } else { continue };
        v.pos[0] = n * q;
        (0..4).for_each(|i| v.color[i] = (v.color[i] + dc[i] * (n - x)).clamp(0.0, 1.0));
        (0..2).for_each(|i| v.st[i] += dt[i] * (n - x));
    }
    large
}

/// Prolongé de `o` à `d`, le triangle montre-t-il une texture qui s'y répétait déjà ? Sinon la suite n'est pas du décor : une
/// seconde copie (cache rond du canon de Super Mario 64, en miroir) ou des texels qui ne servent pas (titre de Chef's Luv Shack).
fn repetee(t: &Tile, o: &[GpuVtx; 3], d: &[GpuVtx; 3]) -> bool {
    [(t.cms, t.masks, t.shifts), (t.cmt, t.maskt, t.shiftt)].into_iter().enumerate().all(|(i, (cm, m, sh))| {
        let s = o.map(|v| v.st[i]);
        let tour = (1u32 << m) as f32 * if sh > 10 { 0.5f32.powi(16 - sh as i32) } else { (1u32 << sh) as f32 };
        (0..3).all(|k| (d[k].st[i] - s[k]).abs() < 0.01) || cm == 0 && m != 0 && s[0].max(s[1]).max(s[2]) - s[0].min(s[1]).min(s[2]) >= 0.9 * tour
    })
}

/// Le triangle `o` reste tel quel et son bord, pris à l'image, est tiré jusqu'à la place de `d`.
fn rallonger(o: [GpuVtx; 3], d: [GpuVtx; 3]) -> Vec<GpuVtx> {
    let mut v = o.to_vec();
    for (i, j) in [(0, 1), (1, 2), (2, 0)] {
        let [a, b] = [i, j].map(|k| GpuVtx { pos: d[k].pos, ..o[k] });
        if (a.pos[0] - o[i].pos[0]) * (b.pos[0] - o[j].pos[0]) > 0.0 {
            v.extend([o[i], o[j], a, o[j], b, a]);
        }
    }
    v
}

/// Cadre de découpe des microcodes : deux fois l'écran (FRUSTRATIO_2, leur réglage de départ).
const COUPE: f32 = 2.0;

/// Découpe un triangle au cadre du microcode, comme le RSP : l'ombrage, linéaire à l'écran, dépend des sommets
/// que cette découpe crée (ciel de Turok, dont les coins passent derrière la caméra).
fn decouper(t: &[V; 3]) -> Vec<V> {
    let mut p = t.to_vec();
    for (axe, signe) in [(0, 1.0), (0, -1.0), (1, 1.0), (1, -1.0)] {
        let d = |v: &V| COUPE * v.clip[3] - signe * v.clip[axe];
        let mut q = Vec::with_capacity(p.len() + 1);
        for (k, b) in p.iter().enumerate() {
            let a = &p[(k + p.len() - 1) % p.len()];
            let (da, db) = (d(a), d(b));
            if (da < 0.0) != (db < 0.0) {
                let f = da / (da - db);
                let m = |x: f32, y: f32| x + (y - x) * f;
                q.push(V {
                    clip: std::array::from_fn(|i| m(a.clip[i], b.clip[i])),
                    color: std::array::from_fn(|i| m(a.color[i], b.color[i])),
                    st: std::array::from_fn(|i| m(a.st[i], b.st[i])),
                    ..*a
                });
            }
            if db >= 0.0 {
                q.push(*b);
            }
        }
        p = q;
    }
    p
}

fn tri(g: &mut Gfx, h: &Host, a: usize, b: usize, c: usize) {
    let n = g.verts.len();
    if a >= n || b >= n || c >= n {
        return;
    }
    let bits = geom_bits(g.ucode.unwrap_or(Ucode::F3d));
    let (va, vb, vc) = (g.verts[a], g.verts[b], g.verts[c]);
    if g.geom & (bits.cull_front | bits.cull_back) != 0 {
        // Sens du triangle à l'écran, en coordonnées homogènes : juste aussi quand un sommet est derrière la caméra
        // (le microcode découpe puis élimine ; porte de la maison à musique de Majora's Mask).
        let ([ax, ay, _, aw], [bx, by, _, bw], [cx, cy, _, cw]) = (va.clip, vb.clip, vc.clip);
        let det = ax * (by * cw - cy * bw) - bx * (ay * cw - cy * aw) + cx * (ay * bw - by * aw);
        let area = -det * g.vp_scale[0] * g.vp_scale[1];
        if (area > 0.0 && g.geom & bits.cull_back != 0) || (area < 0.0 && g.geom & bits.cull_front != 0) {
            return;
        }
    }
    g.tris += 1;
    let shade = g.geom & bits.shade != 0;
    let flat = !shade || g.geom & bits.smooth == 0;
    let w = g.cimg.2.max(1) as f32;
    let hh = pass(g).height.max(1) as f32;
    let (vs, vt) = (g.vp_scale, g.vp_trans);
    // Sans correction de perspective (G_TP_NONE), le RDP lit les coordonnées du triangle à moitié : la division
    // par W les double (soleil de Majora's Mask, trois bandes de 64 x 32). Sauf si W < 1 : relevé sur les jeux, Harvest
    // Moon 64 (W = 0,9999) donne des coordonnées entières, Dr. Mario 64 et V-Rally (W = 1) des coordonnées doubles.
    let sous_un = [&va, &vb, &vc].iter().all(|v| v.clip[3] > 0.0 && v.clip[3] < 1.0);
    let ks = if g.omh & 0x8_0000 == 0 && !sous_un { 0.5 } else { 1.0 };
    let to_gpu = |v: &V| {
        let [x, y, z, w_] = v.clip;
        GpuVtx {
            pos: [(2.0 * vs[0] / w) * x + (2.0 * vt[0] / w - 1.0) * w_, (2.0 * vs[1] / hh) * y + (1.0 - 2.0 * vt[1] / hh) * w_, (vs[2] / 1023.0) * z + (vt[2] / 1023.0) * w_, w_],
            color: v.color,
            st: [v.st[0] * ks, v.st[1] * ks],
            lim: [0.0; 2],
        }
    };
    let col = |v: &V| if shade { v.color } else { [1.0, 1.0, 1.0, v.color[3]] };
    let fc = col(if matches!(g.ucode, Some(Ucode::F3dex2 | Ucode::F3dam | Ucode::F5rogue)) { &va } else { &vc });
    let t = [va, vb, vc].map(|v| V { color: if flat && shade { fc } else { col(&v) }, ..v });
    let dehors = t.iter().any(|v| v.clip[0].abs() > COUPE * v.clip[3] || v.clip[1].abs() > COUPE * v.clip[3]);
    // Tout entier du même côté du cadre : la découpe n'en laisserait rien.
    if dehors && [(0, 1.0), (0, -1.0), (1, 1.0), (1, -1.0)].iter().any(|&(axe, signe)| t.iter().all(|v| COUPE * v.clip[3] - signe * v.clip[axe] < 0.0)) {
        return;
    }
    let decoupe;
    let direct;
    let out: &[GpuVtx] = if dehors {
        let p = decouper(&t);
        decoupe = (2..p.len()).flat_map(|k| [to_gpu(&p[0]), to_gpu(&p[k - 1]), to_gpu(&p[k])]).collect::<Vec<_>>();
        if decoupe.is_empty() {
            return;
        }
        &decoupe
    } else {
        let o = t.map(|v| to_gpu(&v));
        let mut d = o;
        // Écran large, vue en train de s'ouvrir : le fond uni qui la remplit la suit au-delà de ses bords (voir `retrait` dans render.rs).
        let (x0, x1) = (vt[0] - vs[0].abs(), vt[0] + vs[0].abs());
        if g.au_cadre && x0 > 0.0 && x1 < w && crate::retouches::large() && crate::retouches::retrecit() && (!g.tex_on || texels_utiles(g.combine, (g.omh >> 20) & 3) == [false; 2]) && t.iter().all(|v| v.clip[3] == va.clip[3] && v.clip[0].abs() >= 0.97 * v.clip[3]) {
            for (d, v) in d.iter_mut().zip(&t) {
                d.pos[0] += v.clip[0] * vs[0] / w * 2.0;
            }
        }
        if etendre(g, &mut d) && g.tex_on && !repetee(&g.tiles[g.tex_tile], &o, &d) {
            decoupe = rallonger(o, d);
            &decoupe
        } else {
            direct = d;
            &direct
        }
    };
    if g.meme_etat {
        if let Some(p) = g.passes.last_mut() {
            if let Some(d) = p.draws.last_mut() {
                p.verts.extend_from_slice(out);
                d.count += out.len() as u32;
                return;
            }
        }
    }
    let mut st = state(g, h, false, g.tex_tile);
    // Vue plus petite que la découpe (fenêtre d'ouverture des courses de Mario Kart 64, vues à 2, 3 et 4 joueurs). En écran large,
    // une vue qui s'arrête à quelques points du bord déborde comme les autres.
    if g.au_cadre && g.marge == 0.0 {
        let (sc, dx, dy) = (st.scissor, vs[0].abs(), vs[1].abs());
        // (celle d'un jeu qui l'ouvre peu à peu déborde à proportion : `retrait` dans render.rs).
        let m = if crate::retouches::large() && !crate::retouches::retrecit() { 16.0 } else { 0.0 };
        let (x0, x1) = (vt[0] - dx, vt[0] + dx);
        st.scissor = [if x0 > m { sc[0].max(x0) } else { sc[0] }, sc[1].max(vt[1] - dy), if x1 < w - m { sc[2].min(x1) } else { sc[2] }, sc[3].min(vt[1] + dy)];
        if st.scissor[0] >= st.scissor[2] || st.scissor[1] >= st.scissor[3] {
            return;
        }
    }
    push_draw(g, st, out);
    g.meme_etat = true;
}

/// gSPModifyVertex : une composante d'un sommet déjà transformé (couleur, texture, position ou profondeur à l'écran).
fn modifier_sommet(g: &mut Gfx, quoi: u32, i: usize, val: u32) {
    let (vs, vt) = (g.vp_scale, g.vp_trans);
    let Some(v) = g.verts.get_mut(i) else { return };
    let (haut, bas) = ((val >> 16) as i16 as f32, val as i16 as f32);
    match quoi {
        0x10 => v.color = rgba32(val),
        0x14 => v.st = [haut / 32.0, bas / 32.0],
        0x18 => {
            v.clip[0] = (haut / 4.0 - vt[0]) / vs[0] * v.clip[3];
            v.clip[1] = (vt[1] - bas / 4.0) / vs[1] * v.clip[3];
        }
        0x1C => v.clip[2] = (haut / 32768.0 * 1023.0 - vt[2]) / vs[2] * v.clip[3],
        _ => {}
    }
}

/// Longueur en mots d'un triangle du RDP : arêtes, puis ombrage (bit 2), texture (bit 1) et profondeur (bit 0).
fn mots_tri(w0: u32) -> usize {
    let op = w0 >> 24;
    8 + if op & 4 != 0 { 16 } else { 0 } + if op & 2 != 0 { 16 } else { 0 } + if op & 1 != 0 { 4 } else { 0 }
}

/// Triangle au format du RDP (coefficients d'arêtes et pentes) rendu en quatre triangles GPU.
fn tri_rdp(g: &mut Gfx, h: &Host, m: &[u32]) {
    let op = m[0] >> 24;
    let y = |v: u32| ((v << 18) as i32 >> 18) as f32 / 4.0;
    let f = |v: u32| v as i32 as f32 / 65536.0;
    let (yl, ym, yh) = (y(m[0]), y(m[1] >> 16), y(m[1]));
    let (xl, dl, xh, dh, xm, dm) = (f(m[2]), f(m[3]), f(m[4]), f(m[5]), f(m[6]), f(m[7]));
    // Valeurs données au bord principal (XH), sur la ligne entière de YH.
    let y0 = yh.floor();
    let bord = |y: f32| xh + dh * (y - y0);
    // Les deux bords du bas se croisent souvent un peu avant YL : le RDP ne dessine rien au-delà.
    let croise = ym + (bord(ym) - xl) / (dl - dh);
    let yl = if croise > ym && croise < yl { croise } else { yl };
    // Paires de coefficients 16 bits : parties entières, puis fractions 4 mots plus loin ; d/dx en +2, d/de en +8.
    let coef = |o: usize, k: usize| {
        let sh = 16 - 16 * (k as u32 & 1);
        let mot = |o: usize| f(((m[o + k / 2] >> sh) & 0xFFFF) << 16 | (m[o + k / 2 + 4] >> sh) & 0xFFFF);
        (mot(o), mot(o + 2), mot(o + 8))
    };
    let en = |(a, dx, de): (f32, f32, f32), x: f32, y: f32| a + de * (y - y0) + dx * (x - bord(y));
    let (os, ot) = (8, if op & 4 != 0 { 24 } else { 8 });
    let oz = if op & 2 != 0 { ot + 16 } else { ot };
    let persp = g.omh & 0x8_0000 != 0;
    let (w, hh) = (g.cimg.2.max(1) as f32, pass(g).height.max(1) as f32);
    let sommet = |x: f32, y: f32| {
        let mut v = GpuVtx { color: [1.0; 4], ..Default::default() };
        if op & 4 != 0 {
            v.color = [0, 1, 2, 3].map(|k| en(coef(os, k), x, y) / 255.0);
        }
        let mut q = 1.0;
        if op & 2 != 0 {
            let [s, t, w] = [0, 1, 2].map(|k| en(coef(ot, k), x, y));
            v.st = [s / 32.0, t / 32.0];
            if persp {
                let w = w.max(1.0 / 64.0);
                q = 1.0 / w;
                v.st = [s / w * 1024.0, t / w * 1024.0];
            }
        }
        let z = if op & 1 != 0 { en((f(m[oz]), f(m[oz + 1]), f(m[oz + 2])), x, y) / 32767.0 } else { 0.0 };
        v.pos = [(x / w * 2.0 - 1.0) * q, (1.0 - y / hh * 2.0) * q, z * q, q];
        v
    };
    // Le bord du haut (XM) va jusqu'à YM : XL ne vaut rien quand YM = YL (ciel de Killer Instinct Gold).
    let bm = |y: f32| xm + dm * (y - y0);
    let p = [sommet(bord(yh), yh), sommet(bm(yh), yh), sommet(bm(ym), ym), sommet(xl, ym), sommet(xl + dl * (yl - ym), yl), sommet(bord(yl), yl)];
    let avant = (g.tex_on, g.geom, g.tex_niveau);
    g.tex_niveau = (m[0] >> 19 & 7) as usize;
    g.tex_on = op & 2 != 0;
    g.geom = if op & 1 != 0 { g.geom | 1 } else { g.geom & !1 };
    let st = state(g, h, false, (m[0] >> 16 & 7) as usize);
    (g.tex_on, g.geom, g.tex_niveau) = avant;
    g.tris += 1;
    push_draw(g, st, &[1, 2, 3, 4].map(|k| [p[0], p[k], p[k + 1]]).concat());
}

/// Rectangle 2D en pixels, coordonnées de texture aux coins (s0,t0) et (s1,t1).
fn rect(g: &mut Gfx, h: &Host, mut r: [f32; 4], mut st0: [f32; 2], mut st1: [f32; 2], flip: bool, tile: usize, solid: Option<[f32; 4]>) {
    // Bord gauche après le droit (x négatif replié sur 12 bits : lettres sorties à gauche dans Diddy Kong Racing) : le RDP ne dessine rien.
    if r[2] <= r[0] || r[3] <= r[1] {
        return;
    }
    // Rectangle fini un quart de point trop tôt (largeur x 4 - 1) : la console couvre ce dernier point en entier. Agrandie, l'image
    // montrait le fond entre deux carreaux (quadrillage noir sur le ciel de Mega Man 64).
    for k in 0..2 {
        if r[k].fract() == 0.0 && r[k + 2].fract() == 0.75 {
            let c = if flip { 1 - k } else { k };
            st1[c] += (st1[c] - st0[c]) / (r[k + 2] - r[k]) * 0.25;
            r[k + 2] += 0.25;
        }
    }
    g.lu = Some([0, 1].map(|k| [st0[k].min(st1[k]), st0[k].max(st1[k])]));
    let mut st = state(g, h, solid.is_none(), tile);
    g.lu = None;
    if solid.is_none() {
        g.rects += 1;
    }
    st.plein = r[0] <= st.scissor[0] + 1.0 && r[2] >= st.scissor[2] - 2.0;
    if let Some(c) = solid {
        st.tex = [None, None];
        st.solid = true;
        st.prim = c;
    }
    let w = g.cimg.2.max(1) as f32;
    let hh = pass(g).height.max(1) as f32;
    let aplat = st.tex.iter().all(|t| t.is_none());
    // Effacement avec la marge cachée par le téléviseur (Space Station Silicon Valley, WinBack) : il efface aussi les côtés de l'écran large.
    if solid.is_some() && crate::retouches::large() && g.marge == 0.0 && w >= 256.0 && r[0] <= 0.08 * w && r[2] >= 0.92 * w && r[3] - r[1] >= 0.8 * hh {
        (r[0], r[2], st.plein) = (r[0].min(0.0), r[2].max(w), true);
    }
    // Aplat d'une moitié d'écran, du milieu au bord (case noire à 3 joueurs dans Diddy Kong Racing, éclairs et fondus de chaque vue à
    // 3 et 4 joueurs dans Mario Kart 64) : il ne se prolonge que de ce côté.
    if aplat && !st.plein && r[3] - r[1] >= hh / 4.0 {
        let (sc, demi) = (st.scissor, |x: f32| (x - w / 2.0).abs() <= 2.0);
        if demi(r[0]) && r[2] >= sc[2] - 2.0 && sc[2] >= w - 1.0 {
            (st.scissor[0], st.plein) = (sc[0].max(r[0]), true);
        } else if demi(r[2]) && r[0] <= sc[0] + 1.0 && sc[0] <= 1.0 {
            (st.scissor[2], st.plein) = (sc[2].min(r[2]), true);
        }
    }
    // Le dernier point d'une ligne n'est pas couvert par les voiles tracés de 0 à 319 : le téléviseur le cachait.
    if aplat && r[0] <= 0.0 && r[2] >= w - 1.0 {
        r[2] = r[2].max(w);
        if r[3] >= hh - 1.0 {
            r[3] = r[3].max(hh);
        }
    }
    // Copie de l'écran, d'un bord à l'autre : elle emporte les côtés de l'écran large.
    let copie = crate::retouches::large() && g.marge == 0.0 && !flip && r[0] <= 0.0 && r[2] >= w - 1.0 && matches!(&st.tex[0], Some((Tex { cible: Some(_), .. }, _)));
    // Texture qui se répète sur tout l'écran, ou voile translucide taillé dans une texture qui boucle (tempête de sable d'Ocarina
    // of Time) : elle continue de chaque côté.
    let voile = g.oml & 0x4040 == 0x4040;
    let repete = |t: &Tile| t.cms & 2 == 0 && t.masks != 0 && (st1[0] - st0[0]).abs() >= if voile { 0.0 } else { 1.5 } * (1u32 << t.masks) as f32 * if t.shifts > 10 { 0.5f32.powi(16 - t.shifts as i32) } else { (1u32 << t.shifts) as f32 };
    let motif = crate::retouches::large() && g.marge == 0.0 && !flip && r[0] <= 0.0 && r[2] >= w - 1.0 && st.tex[0].is_some() && repete(&g.tiles[tile]) && (st.tex[1].is_none() || repete(&g.tiles[(tile + 1) & 7]));
    if copie || motif {
        let k = (st1[0] - st0[0]) / (r[2] - r[0]);
        (st0[0], st1[0], r[0], r[2]) = (st0[0] - k * w, st1[0] + k * w, r[0] - w, r[2] + w);
    }
    st.borde = aplat || copie || motif || g.deborde || (r[0] < 0.0 || r[2] > w + 1.0) && crate::large::entrent_du_bord(h);
    // Marge recouverte : un aplat qui couvre toute sa découpe (fond, fondu, flash) la suit jusqu'aux bords de l'image ; celui
    // d'une vue d'écran partagé (une demi-largeur, depuis le bord même) la suit de son côté.
    if aplat && g.marge > 0.0 {
        let (sc, m, c) = (g.scissor, g.marge, r);
        let [ga, ha, dr, ba] = bords(sc, w, hh, m);
        // Les jeux arrêtent souvent leurs voiles un point avant la fin de la découpe.
        let (haut, bas) = (c[1] <= sc[1].max(m), c[3] >= sc[3].min(hh - m) - 1.0);
        let tout = c[0] <= sc[0].max(m) && c[2] >= sc[2].min(w - m) - 1.0;
        let demi = c[2] - c[0] >= w * 0.45 && c[3] - c[1] >= hh * 0.4;
        let grand = tout || demi || haut && bas;
        if ga && (tout || demi && c[0] <= 0.0) {
            r[0] = -w;
        }
        if dr && (tout || demi && c[2] >= w - 1.0) {
            r[2] = 2.0 * w;
        }
        if ha && haut && grand {
            r[1] = c[1].min(0.0);
        }
        if ba && bas && grand {
            r[3] = c[3].max(hh);
        }
    }
    let z = if (g.oml >> 2) & 1 != 0 { g.prim_depth } else { 0.0 };
    let (s0, t0, s1, t1) = (st0[0], st0[1], st1[0], st1[1]);
    let lim = [s0.max(s1), t0.max(t1)];
    // Les rectangles du RDP n'ont pas de dégradé : SHADE y vaut 0 (le trait des bandes noires d'Ocarina/Majora est invisible).
    let mk = |x: f32, y: f32, s: f32, t: f32| GpuVtx { pos: [x / w * 2.0 - 1.0, 1.0 - y / hh * 2.0, z, 1.0], color: [0.0; 4], st: [s, t], lim };
    let (tr, bl) = if flip { ([s0, t1], [s1, t0]) } else { ([s1, t0], [s0, t1]) };
    let v = [mk(r[0], r[1], s0, t0), mk(r[2], r[1], tr[0], tr[1]), mk(r[0], r[3], bl[0], bl[1]), mk(r[2], r[1], tr[0], tr[1]), mk(r[2], r[3], s1, t1), mk(r[0], r[3], bl[0], bl[1])];
    push_draw(g, st, &v);
}

/// Quadrilatère 2D quelconque (sprite tourné) : coins haut-gauche, haut-droit, bas-gauche, bas-droit.
fn quad(g: &mut Gfx, h: &Host, p: [[f32; 2]; 4], st: [[f32; 2]; 4], tile: usize) {
    let s = state(g, h, true, tile);
    g.rects += 1;
    let w = g.cimg.2.max(1) as f32;
    let hh = pass(g).height.max(1) as f32;
    let z = if (g.oml >> 2) & 1 != 0 { g.prim_depth } else { 0.0 };
    let mk = |i: usize| GpuVtx { pos: [p[i][0] / w * 2.0 - 1.0, 1.0 - p[i][1] / hh * 2.0, z, 1.0], color: [1.0; 4], st: st[i], lim: [0.0; 2] };
    let v = [mk(0), mk(1), mk(2), mk(1), mk(3), mk(2)];
    push_draw(g, s, &v);
}

// ---------------------------------------------------------------- RDP

fn rdp_cmd(g: &mut Gfx, h: &mut Host, op: u32, w0: u32, w1: u32) {
    let cycle = (g.omh >> 20) & 3;
    if g.etoiles.is_some() && !matches!(op, 0xE7 | 0xF6 | 0xF7) {
        let [y0, y1] = g.etoiles.take().unwrap();
        for (x, y, c) in crate::large::etoiles(h, y0, y1) {
            rect(g, h, [x, y, x + 1.0, y + 1.0], [0.0; 2], [0.0; 2], false, 0, Some(rgba16(c >> 16)));
        }
    }
    // Abscisse d'un rectangle. Sorti à gauche, il se replie sur 12 bits et le RDP ne le dessine pas ; en écran large, il s'y voit.
    let abscisse = |m: u32| {
        let x = ((m >> 12) & 0xFFF) as f32 / 4.0;
        if x >= 512.0 && crate::large::entrent_du_bord(h) { x - 1024.0 } else { x }
    };
    match op {
        0xE9 => g.sync = true,
        0xE4 | 0xE5 => {
            let (mut lrx, mut lry) = (abscisse(w0), (w0 & 0xFFF) as f32 / 4.0);
            let tile = ((w1 >> 24) & 7) as usize;
            let (ulx, uly) = (abscisse(w1), (w1 & 0xFFF) as f32 / 4.0);
            let s = (g.half1 >> 16) as i16 as f32 / 32.0;
            let t = (g.half1 & 0xFFFF) as i16 as f32 / 32.0;
            let mut dsdx = (g.half2 >> 16) as i16 as f32 / 1024.0;
            let dtdy = (g.half2 & 0xFFFF) as i16 as f32 / 1024.0;
            if cycle >= 2 {
                lrx += 1.0;
                lry += 1.0;
                if cycle == 2 {
                    dsdx /= 4.0;
                }
            }
            let flip = op == 0xE5;
            let (wx, wy) = (lrx - ulx, lry - uly);
            let (s1, t1) = if flip { (s + dsdx * wy, t + dtdy * wx) } else { (s + dsdx * wx, t + dtdy * wy) };
            let w = g.cimg.2 as f32;
            if !flip && ulx <= 0.0 && lrx >= w * 0.95 && crate::large::images_peintes(h) {
                // Image de fond peinte depuis le bord et à la largeur du 4:3 : son reflet la continue de chaque côté.
                g.deborde = true;
                let (x1, s1) = (lrx.min(w), s + dsdx * (lrx.min(w) - ulx));
                rect(g, h, [2.0 * ulx - x1, uly, ulx, lry], [s1, t], [s, t1], false, tile, None);
                rect(g, h, [x1, uly, 2.0 * x1 - ulx, lry], [s1, t], [s, t1], false, tile, None);
                g.deborde = false;
            }
            rect(g, h, [ulx, uly, lrx, lry], [s, t], [s1, t1], flip, tile, None);
        }
        0xEC => {
            let v = ((w0 as u64) << 32) | w1 as u64;
            g.conv = [45, 36, 27, 18, 9, 0].map(|b| ((v >> b << 23) as u32 as i32) >> 23);
            // Les textures YUV déjà lues sont à convertir de nouveau.
            g.tmem_gen = g.tmem_gen.wrapping_add(1);
        }
        0xED => {
            g.scissor = [((w0 >> 12) & 0xFFF) as f32 / 4.0, (w0 & 0xFFF) as f32 / 4.0, ((w1 >> 12) & 0xFFF) as f32 / 4.0, (w1 & 0xFFF) as f32 / 4.0];
            // Bords repliés sur 12 bits : une découpe élargie par les retouches sort du 4:3 à gauche, parfois tout entière (salles
            // de GoldenEye).
            if g.scissor[0] >= 960.0 && g.cimg.2 <= 640 && crate::retouches::large() {
                g.scissor[0] -= 1024.0;
                // Le bord élargi vaut 54 points quelle que soit l'image ; celle du générique de GoldenEye en a 440 de large.
                if g.scissor[0] <= -54.0 {
                    g.scissor[0] = g.scissor[0].min(g.cimg.2 as f32 / -6.0);
                }
                if g.scissor[2] >= 960.0 {
                    g.scissor[2] -= 1024.0;
                }
            }
        }
        0xEE => g.prim_depth = ((w1 >> 16) & 0x7FFF) as f32 / 32767.0,
        0xEF => {
            g.omh = w0 & 0xFF_FFFF;
            g.oml = w1;
        }
        0xF0 => load_tlut(g, h, w0, w1),
        0xF2 => {
            let t = &mut g.tiles[((w1 >> 24) & 7) as usize];
            t.uls = (w0 >> 12) & 0xFFF;
            t.ult = w0 & 0xFFF;
            t.lrs = (w1 >> 12) & 0xFFF;
            t.lrt = w1 & 0xFFF;
        }
        0xF3 => {
            // DKR : un décalage qui ne tombe pas sur une ligne de la texture annule la table.
            if g.dkr_tex.0 != 0 {
                let lrs = (w1 >> 12) & 0xFFF;
                if g.dkr_tex.1 % (((lrs >> 2) + 1) << 3) != 0 {
                    g.timg.3 = g.timg.3.wrapping_sub(g.dkr_tex.1);
                    g.dkr_tex = (0, 0, 0);
                } else {
                    g.dkr_tex.2 += 1;
                }
            }
            load_block(g, h, w0, w1)
        }
        0xF4 => load_tile(g, h, w0, w1),
        0xF5 => {
            let t = &mut g.tiles[((w1 >> 24) & 7) as usize];
            t.fmt = (w0 >> 21) & 7;
            t.siz = (w0 >> 19) & 3;
            t.line = (w0 >> 9) & 0x1FF;
            t.tmem = w0 & 0x1FF;
            t.pal = (w1 >> 20) & 0xF;
            t.cmt = (w1 >> 18) & 3;
            t.maskt = (w1 >> 14) & 0xF;
            t.shiftt = (w1 >> 10) & 0xF;
            t.cms = (w1 >> 8) & 3;
            t.masks = (w1 >> 4) & 0xF;
            if g.raccord && t.masks != 0 {
                t.cms = 0;
            }
            t.shifts = w1 & 0xF;
        }
        0xF6 => {
            let mut r = [abscisse(w1), (w1 & 0xFFF) as f32 / 4.0, abscisse(w0), (w0 & 0xFFF) as f32 / 4.0];
            if cycle >= 2 {
                r[2] += 1.0;
                r[3] += 1.0;
            }
            if cycle == 3 {
                fill(g, h, r);
            } else {
                rect(g, h, r, [0.0; 2], [0.0; 2], false, 0, None);
            }
        }
        0xF7 => g.fill = w1,
        0xF8 => g.fog = rgba32(w1),
        0xF9 => g.blend = rgba32(w1),
        0xFA => {
            g.prim = rgba32(w1);
            g.prim_lod = (w0 & 0xFF) as f32 / 255.0;
        }
        0xFB => g.env = rgba32(w1),
        0xFC => g.combine = ((w0 as u64 & 0xFF_FFFF) << 32) | w1 as u64,
        0xFD => {
            g.timg = ((w0 >> 21) & 7, (w0 >> 19) & 3, (w0 & 0xFFF) + 1, g.seg(w1));
            if g.dkr_tex.0 != 0 {
                if g.timg.0 == 0 {
                    g.dkr_tex.1 = rd16(h, g.dkr_tex.0 + g.dkr_tex.2 * 2) as u32;
                    g.timg.3 += g.dkr_tex.1;
                } else {
                    g.dkr_tex = (0, 0, 0);
                }
            }
        }
        0xFE => g.zimg = g.seg(w1),
        0xFF => g.cimg = ((w0 >> 21) & 7, (w0 >> 19) & 3, (w0 & 0xFFF) + 1, g.seg(w1)),
        _ => {}
    }
}

/// Rectangle en mode remplissage : effacement de l'image (ou du tampon de profondeur).
fn fill(g: &mut Gfx, h: &Host, r: [f32; 4]) {
    let c = if g.cimg.1 == 2 {
        rgba16(g.fill >> 16)
    } else {
        rgba32(g.fill)
    };
    // Effacement complet : toute la largeur, et toutes les lignes de la découpe (elle-même pleine largeur).
    let sc = g.scissor;
    let full = r[0] <= 0.0 && r[1] <= 0.0 && r[2] >= g.cimg.2 as f32 - 1.0 && r[3] >= sc[3] - 1.0 && sc[0] <= 0.0 && sc[1] <= 0.0 && sc[2] >= g.cimg.2 as f32 - 1.0;
    // Z commencé avant l'image effacée : écran partagé de GoldenEye, dont le bas partage la mémoire Z du haut.
    let decale = g.cimg.3.wrapping_sub(g.zimg) < g.cimg.2 * 2 * 240 && g.fill == 0xFFFC_FFFC;
    let is_depth = g.zimg != 0 && (g.cimg.3 == g.zimg || decale);
    let coupe = [r[0].max(sc[0]), r[1].max(sc[1]), r[2].min(sc[2]), r[3].min(sc[3])];
    let ligne = (g.cimg.3.saturating_sub(g.zimg) / (g.cimg.2 * 2).max(1)) as f32;
    let p = pass(g);
    if is_depth {
        p.clear_depth.push([coupe[0], coupe[1] + ligne, coupe[2], coupe[3] + ligne]);
        return;
    }
    if full && p.draws.is_empty() {
        (p.clear, p.efface) = (Some(c), coupe);
        return;
    }
    rect(g, h, r, [0.0; 2], [0.0; 2], false, 0, Some(c));
    if r[2] - r[0] == 1.0 && r[3] - r[1] == 1.0 && crate::large::lylat_large(h) {
        let e = g.etoiles.get_or_insert([r[1]; 2]);
        *e = [e[0].min(r[1]), e[1].max(r[1])];
    }
}

// ---------------------------------------------------------------- TMEM et textures

/// Avant un chargement en TMEM : ce qui en vient d'une image dessinée est recopié en RDRAM (dessins en attente compris).
/// Seulement pour des texels de la taille de ses points : une palette 8 bits qui tombe dans l'écran est un pointeur pas encore
/// posé (ciel de Majora's Mask pendant un chargement).
fn prendre(g: &mut Gfx, h: &mut Host, src: u32, len: u32, tmem: u32, line: u32, taille: [u32; 2]) {
    let siz = g.timg.1;
    let mots = (line * taille[1]).max(1);
    if g.prise.as_ref().is_some_and(|p| tmem < p.tmem + p.mots && p.tmem < tmem + mots) {
        g.prise = None;
    }
    let fin = (src + len.max(1) - 1).min(0x7F_FFFF);
    if h.no_gpu || src > fin {
        return;
    }
    if siz == 2 && g.timg.0 == 2 && mettre_en_gris(g, h, src, len, tmem) {
        return;
    }
    if g.passes.iter().any(|p| p.siz == siz && (!p.draws.is_empty() || p.clear.is_some()) && fin >= p.cimg && src < p.cimg + ((p.width * p.height) << siz >> 1)) {
        h.gfx.passes = std::mem::take(&mut g.passes);
        crate::render::submit(h);
    }
    let Some(r) = h.renderer.as_mut() else { return };
    let pages = (src >> n64rt::PAGE_SHIFT) as usize..=(fin >> n64rt::PAGE_SHIFT) as usize;
    for p in pages.clone() {
        h.mem.verifier(p);
        if crate::mem::a_relire(h.mem.veille[p]) && r.taille(p) == Some(siz) {
            r.relire(&mut h.mem, p);
        }
    }
    if siz == 2 && pages.into_iter().all(|p| h.mem.veille[p] != 0) {
        if let Some(cible) = r.origine(src).filter(|(c, _)| c.1 == g.timg.2) {
            g.prise = Some(Prise { tmem, line, mots, taille: taille.map(|v| v as f32), cible });
        }
    }
}

/// Des lignes entières de l'image en cours de dessin, lues comme des indices de palette : le jeu la met en gris par bandes de
/// trois lignes, chaque point de 16 bits donnant deux indices (VisMono d'Ocarina of Time). Agrandie, l'image mélangerait les deux :
/// la carte graphique la relit entière, dans une copie faite avant la première bande.
fn mettre_en_gris(g: &mut Gfx, h: &mut Host, src: u32, len: u32, tmem: u32) -> bool {
    let (w, a) = (g.cimg.2, g.cimg.3);
    let ligne = 2 * w.max(1);
    if g.cimg.1 != 2 || src < a || (src - a) % ligne != 0 || len == 0 || len % ligne != 0 || (src - a) / ligne >= pass(g).height {
        return false;
    }
    let (y, n) = ((src - a) / ligne, len / ligne);
    if g.gris != Some(y) || y == 0 {
        h.gfx.passes = std::mem::take(&mut g.passes);
        crate::render::submit(h);
        if !h.renderer.as_mut().is_some_and(|r| r.copier((a, w))) {
            return false;
        }
    }
    g.gris = Some(y + n);
    g.prise = Some(Prise { tmem, line: ligne / 8, mots: ligne / 8 * n, taille: [w as f32, n as f32], cible: ((a, w), [0.0, y as f32]) });
    true
}

/// `n` mots de 64 bits de la RDRAM vers la TMEM (`echange` : ligne impaire, moitiés de 32 bits échangées).
#[inline]
fn mots_tmem(g: &mut Gfx, h: &Host, d: usize, src: u32, n: usize, echange: impl Fn(usize) -> bool) {
    let d = d & 0xFF8;
    let tourne = |k: usize, v: u64| if echange(k) { v.rotate_left(32) } else { v };
    // Cas courant : ni repli de la TMEM, ni texture mal alignée, d'où une copie d'un seul tenant.
    let a = (src & 0x7F_FFFF) as usize / 4;
    if let (0, Some(de), Some(vers)) = (src & 3, h.mem.rdram.get(a..a + n * 2), g.tmem.get_mut(d..d + n * 8)) {
        for (k, (v, s)) in vers.chunks_exact_mut(8).zip(de.chunks_exact(2)).enumerate() {
            v.copy_from_slice(&tourne(k, (s[0] as u64) << 32 | s[1] as u64).to_be_bytes());
        }
        return;
    }
    for k in 0..n {
        let v = (0..8).fold(0, |a, b| a << 8 | rd8(h, src + k as u32 * 8 + b) as u64);
        let d = (d + k * 8) & 0xFF8;
        g.tmem[d..d + 8].copy_from_slice(&tourne(k, v).to_be_bytes());
    }
}

/// Octets de la RDRAM qui vont dans la moitié basse, puis dans la moitié haute : R V B A, ou U Y V Y.
fn ordre(t: &Tile) -> [u32; 4] {
    if t.fmt == 1 { [0, 2, 1, 3] } else { [0, 1, 2, 3] }
}

/// Texels rangés moitié par moitié en TMEM : RGBA32 et YUV (seize bits par texel, U et V pour deux).
fn deux_moities(siz: u32, t: &Tile) -> bool {
    siz == t.siz && matches!((t.fmt, siz), (0, 3) | (1, 2))
}

fn load_block(g: &mut Gfx, h: &mut Host, w0: u32, w1: u32) {
    g.tmem_gen = g.tmem_gen.wrapping_add(1);
    let t = g.tiles[((w1 >> 24) & 7) as usize];
    let (_, siz, width, addr) = g.timg;
    let uls = (w0 >> 12) & 0xFFF;
    let lrs = (w1 >> 12) & 0xFFF;
    let dxt = w1 & 0xFFF;
    let texels = lrs.saturating_sub(uls) + 1;
    let bytes = (((texels << siz) >> 1) as usize).min(4096);
    // La ligne de départ compte aussi : F-Zero X charge ses images bande par bande avec elle.
    let src = addr + ((((w0 & 0xFFF) * width + uls) << siz) >> 1);
    let base = (t.tmem * 8) as usize;
    if let Some(p) = &mut g.suivi {
        p.bloc(g.timg, ((w1 >> 24) & 7) as usize, &t, bytes as u32, dxt);
    }
    prendre(g, h, src, bytes as u32, t.tmem, width / 4, [width, texels / width.max(1)]);
    // dxt : une nouvelle ligne de texels tous les 2048/dxt mots de 64 bits ; les lignes impaires sont entrelacées.
    if deux_moities(siz, &t) {
        // RGBA32 : rouge-vert dans la moitié basse de la TMEM, bleu-alpha à +0x800 ; dxt compte les mots de 64 bits
        // lus en RDRAM, soit 2 texels (icônes 32 x 32 de Majora's Mask). YUV : U et V en bas, les deux Y en haut.
        let mut acc = 0u32;
        for k in 0..bytes.div_ceil(8) {
            let odd = (acc >> 11) & 1 == 1;
            for i in 0..2 {
                let s4 = src + ((k * 2 + i) * 4) as u32;
                let d = (base + k * 4 + i * 2) ^ if odd { 4 } else { 0 };
                let o = ordre(&t).map(|k| rd8(h, s4 + k));
                g.tmem[d & 0x7FF] = o[0];
                g.tmem[(d & 0x7FF) + 1] = o[1];
                g.tmem[(d & 0x7FF) | 0x800] = o[2];
                g.tmem[((d & 0x7FF) | 0x800) + 1] = o[3];
            }
            acc += dxt;
        }
        return;
    }
    mots_tmem(g, h, base, src, bytes.div_ceil(8), |k| (k as u32 * dxt) >> 11 & 1 == 1);
}

fn load_tile(g: &mut Gfx, h: &mut Host, w0: u32, w1: u32) {
    g.tmem_gen = g.tmem_gen.wrapping_add(1);
    let ti = ((w1 >> 24) & 7) as usize;
    let (_, siz, width, addr) = g.timg;
    let t = &mut g.tiles[ti];
    t.uls = (w0 >> 12) & 0xFFF;
    t.ult = w0 & 0xFFF;
    t.lrs = (w1 >> 12) & 0xFFF;
    t.lrt = w1 & 0xFFF;
    let t = *t;
    if let Some(p) = &mut g.suivi {
        p.tuile(g.timg, ti, &t, (g.omh >> 20) & 3 == 1);
    }
    let (uls, ult, lrs, lrt) = (t.uls >> 2, t.ult >> 2, t.lrs >> 2, t.lrt >> 2);
    let line_bytes = (t.line * 8) as usize;
    let row = (((lrs.saturating_sub(uls) + 1) << siz) >> 1) as usize;
    let taille = [lrs.saturating_sub(uls) + 1, lrt.saturating_sub(ult) + 1];
    prendre(g, h, addr + (((ult * width + uls) << siz) >> 1), ((taille[1] * width) << siz) >> 1, t.tmem, t.line, taille);
    for y in 0..=lrt.saturating_sub(ult) {
        let src = addr + ((((ult + y) * width + uls) << siz) >> 1);
        let dst = (t.tmem * 8) as usize + y as usize * line_bytes;
        if deux_moities(siz, &t) {
            // RGBA32 et YUV (selon le tile de chargement) : voir load_block.
            for x in 0..row.div_ceil(8) * 2 {
                let d = ((dst + x * 2) ^ if y & 1 == 1 { 4 } else { 0 }) & 0x7FF;
                let s4 = src + x as u32 * 4;
                let o = ordre(&t).map(|k| rd8(h, s4 + k));
                g.tmem[d] = o[0];
                g.tmem[d + 1] = o[1];
                g.tmem[d | 0x800] = o[2];
                g.tmem[(d | 0x800) + 1] = o[3];
            }
            continue;
        }
        // La TMEM s'écrit par mots de 64 bits entiers : la fin du dernier mot vient aussi de la RDRAM (portraits de
        // Killer Instinct Gold, 15 texels chargés et 16 lus).
        mots_tmem(g, h, dst, src, row.div_ceil(8), |_| y & 1 == 1);
    }
}

fn load_tlut(g: &mut Gfx, h: &Host, w0: u32, w1: u32) {
    g.prise = None;
    g.tmem_gen = g.tmem_gen.wrapping_add(1);
    let t = g.tiles[((w1 >> 24) & 7) as usize];
    let (_, _, width, addr) = g.timg;
    let uls = ((w0 >> 12) & 0xFFF) >> 2;
    let ult = (w0 & 0xFFF) >> 2;
    let lrs = ((w1 >> 12) & 0xFFF) >> 2;
    let count = (lrs.saturating_sub(uls) + 1) as usize;
    let src = addr + (ult * width + uls) * 2;
    let base = (t.tmem * 8) as usize;
    if let Some(p) = &mut g.suivi {
        p.tlut(h, addr, &t, count.min(256));
    }
    for k in 0..count.min(256) {
        let v = rd16(h, src + k as u32 * 2);
        let o = (base + k * 8) & 0xFFF;
        g.tmem[o] = (v >> 8) as u8;
        g.tmem[o + 1] = v as u8;
    }
}

fn rgba5551(v: u16) -> [u8; 4] {
    let c = |x: u16| ((x << 3) | (x >> 2)) as u8;
    [c((v >> 11) & 31), c((v >> 6) & 31), c((v >> 1) & 31), if v & 1 != 0 { 255 } else { 0 }]
}
fn ia16(v: u16) -> [u8; 4] {
    let i = (v >> 8) as u8;
    [i, i, i, v as u8]
}

/// Décode le tile depuis la TMEM (avec cache par contenu).
fn tex(g: &mut Gfx, ti: usize) -> Option<(Tex, Tile)> {
    let t = g.tiles[ti];
    let mode = (g.omh >> 14) & 3;
    // Rectangle qui reste dans ce qui vient d'être pris à une image dessinée : elle est lue sur la carte graphique, sans perte.
    if let (Some(p), Some(lu)) = (&g.prise, g.lu) {
        if (t.fmt, t.siz, t.tmem, t.line) == (2, 1, p.tmem, p.line) && p.cible.0 == (g.cimg.3, g.cimg.2) {
            // Palette IA16 : le poids de l'octet fort est dans l'intensité, celui de l'octet faible dans l'alpha.
            let pal = |i: usize, k: usize| g.tmem[0x800 + i * 8 + k] as f32 / 255.0;
            let gris = Some([pal(0xF8, 0), pal(7, 0) + pal(0xC0, 1), pal(0x3E, 1)]);
            return Some((Tex { key: 0x6715 + p.cible.1[1] as u64, w: p.taille[0] as u32, h: p.taille[1] as u32, niv: 1, rgba: Default::default(), hd: 0, cible: Some(p.cible), gris }, t));
        }
        let dans = |k: usize, d: u32| lu[k][0] - d as f32 / 4.0 >= -1.0 && lu[k][1] - d as f32 / 4.0 <= p.taille[k] + 1.0;
        if (t.fmt, t.siz, t.tmem, t.line, t.shifts, t.shiftt) == (0, 2, p.tmem, p.line, 0, 0) && mode < 2 && p.cible.0 != (g.cimg.3, g.cimg.2) && dans(0, t.uls) && dans(1, t.ult) {
            let ((a, w), [x, y]) = p.cible;
            let key = [a as u64, w as u64, x.to_bits() as u64, y.to_bits() as u64].iter().fold(n64rt::HASH0, |h, v| (h ^ v).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29));
            return Some((Tex { key, w: p.taille[0] as u32, h: p.taille[1] as u32, niv: 1, rgba: Default::default(), hd: 0, cible: Some(p.cible), gris: None }, t));
        }
    }
    let c = cotes(g, &t);
    if let Some((tile, gen, m, tx)) = &g.tex_memo[ti] {
        if *gen == g.tmem_gen && *m == mode && *tile == t && ((tx.w, tx.h) == c || tx.hd != 0) {
            return Some((tx.clone(), t));
        }
    }
    let r = tex_tmem(g, ti, c)?;
    g.tex_memo[ti] = Some((t, g.tmem_gen, mode, r.0.clone()));
    Some(r)
}

/// Niveaux de détail (TEXTURE LOD) réunis en une texture à mipmaps, le niveau étant choisi par pixel dans le shader.
/// Seulement pour une vraie pyramide : chaque tile moitié du précédent, décalage plus un, mêmes origine et bords.
/// shortcut: modes « sharpen » et « detail » rendus sur deux tiles fixes, à faire si un jeu les utilise.
fn mipmap(g: &mut Gfx, ti: usize) -> Option<(Tex, Tile)> {
    let n = g.tex_niveau;
    if (g.omh >> 16) & 7 != 1 || n == 0 || ti + n > 7 || (g.omh >> 20) & 3 > 1 {
        return None;
    }
    let (base, t0) = tex(g, ti)?;
    let etendue = |lo: u32, hi: u32| (hi.wrapping_sub(lo) & 0xFFF) + 4;
    let mut niveaux = vec![base];
    let mut cle = niveaux[0].key;
    for k in 1..=n as u32 {
        let (tx, t) = tex(g, ti + k as usize)?;
        let bord = |cm: u32, m: u32| cm & 2 != 0 || m == 0;
        let axe = |w: u32, w0: u32, sh: (u32, u32), lo: (u32, u32), hi: (u32, u32), cm: (u32, u32), m: (u32, u32)| {
            w == (w0 >> k).max(1) && sh.0 == sh.1 + k && lo.0 == lo.1 && (w == 1 || (bord(cm.0, m.0) == bord(cm.1, m.1) && cm.0 & 1 == cm.1 & 1 && (!bord(cm.0, m.0) || etendue(lo.0, hi.0) == etendue(lo.1, hi.1) >> k)))
        };
        if !axe(tx.w, niveaux[0].w, (t.shifts, t0.shifts), (t.uls, t0.uls), (t.lrs, t0.lrs), (t.cms, t0.cms), (t.masks, t0.masks))
            || !axe(tx.h, niveaux[0].h, (t.shiftt, t0.shiftt), (t.ult, t0.ult), (t.lrt, t0.lrt), (t.cmt, t0.cmt), (t.maskt, t0.maskt))
        {
            return None;
        }
        cle = (cle ^ tx.key).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29);
        niveaux.push(tx);
    }
    if let Some(tx) = g.tex_cache.get(&cle) {
        return Some((tx.clone(), t0));
    }
    // Au-delà de 1x1, le GPU n'a plus de niveau : les derniers sont identiques au 1x1.
    niveaux.truncate(niveaux[0].w.max(niveaux[0].h).ilog2() as usize + 1);
    let rgba = niveaux.iter().flat_map(|t| t.rgba.iter().copied()).collect();
    let tx = Tex { key: cle, niv: niveaux.len() as u32, rgba: std::sync::Arc::new(rgba), ..niveaux[0] };
    g.tex_cache.insert(cle, tx.clone());
    Some((tx, t0))
}

/// Taille à décoder pour un tile : au plus sa période, au moins ce qui peut en être lu.
fn cotes(g: &Gfx, t: &Tile) -> (u32, u32) {
    let tw = ((t.lrs.wrapping_sub(t.uls) & 0xFFF) >> 2) + 1;
    let th = ((t.lrt.wrapping_sub(t.ult) & 0xFFF) >> 2) + 1;
    // Coordonnées bloquées (clamp) : rien n'est lu au-delà du tile, inutile de décoder toute la période du masque.
    // Rectangle : la dernière coordonnée lue est connue (des jeux mettent un masque de 32768 pour « sans limite »).
    let cote = |masque: u32, mode: u32, tile: u32, decal: u32, debut: u32, lu: [f32; 2]| {
        let periode = if masque != 0 { 1u32 << masque.min(10) } else { 1024 };
        if masque == 0 || mode & 2 != 0 {
            return tile.min(periode);
        }
        let echelle = if decal <= 10 { 1.0 / (1u32 << decal) as f32 } else { (1u32 << (16 - decal)) as f32 };
        let [premier, dernier] = lu.map(|x| x * echelle - debut as f32 / 4.0);
        let fin = dernier + 2.0;
        if premier >= 0.0 && fin < periode as f32 { (fin.ceil() as u32).next_power_of_two().min(periode) } else { periode }
    };
    let lu = g.lu.unwrap_or([[-1.0, 0.0]; 2]);
    let (w, mut h) = (cote(t.masks, t.cms, tw, t.shifts, t.uls, lu[0]), cote(t.maskt, t.cmt, th, t.shiftt, t.ult, lu[1]));
    // La TMEM (4 Ko) se répète toutes les 512 / pgcd(512, ligne) lignes : inutile d'en décoder davantage (hors miroir).
    if t.maskt != 0 && t.cmt & 1 == 0 {
        h = h.min((512 >> t.line.trailing_zeros().min(9)).max(2));
    }
    (w, h)
}

fn tex_tmem(g: &mut Gfx, ti: usize, (mut w, mut hh): (u32, u32)) -> Option<(Tex, Tile)> {
    let t = g.tiles[ti];
    let line = (t.line * 8) as usize;
    let base = (t.tmem * 8) as usize;
    let tlut_mode = (g.omh >> 14) & 3;
    let bytes_needed = (line * hh as usize).clamp(8, 4096);
    let mut hs = n64rt::HASH0 ^ ((t.fmt as u64) << 8 | (t.siz as u64) << 12 | (w as u64) << 16 | (hh as u64) << 28 | (t.pal as u64) << 40 | (tlut_mode as u64) << 48 | (t.line as u64) << 52);
    // Empreinte par mots de 64 bits (la moitié haute contient le bleu et l'alpha du RGBA32).
    let mut mele = |v: u64| {
        hs = (hs ^ v).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        hs ^= hs >> 32;
    };
    for k in (0..bytes_needed).step_by(8) {
        let o = (base + k) & 0xFF8;
        mele(u64::from_ne_bytes(g.tmem[o..o + 8].try_into().unwrap()));
        if deux_moities(t.siz, &t) {
            let o = o ^ 0x800;
            mele(u64::from_ne_bytes(g.tmem[o..o + 8].try_into().unwrap()));
        }
    }
    if t.fmt == 1 {
        mele(g.conv.iter().fold((g.omh >> 9 & 7) as u64, |a, &k| a << 9 | (k & 0x1FF) as u64));
    }
    if t.fmt == 2 || tlut_mode >= 2 {
        let (pb, n) = if t.siz == 0 { (0x800 + (t.pal as usize) * 16 * 8, 16) } else { (0x800, 256) };
        for k in 0..n {
            let o = (pb + k * 8) & 0xFFF;
            hs ^= (g.tmem[o] as u64) << 8 | g.tmem[o + 1] as u64;
            hs = hs.wrapping_mul(0x100_0000_01b3);
        }
    }
    if let Some(p) = &mut g.suivi {
        hs = (hs ^ p.lecture(&g.tiles, &t, tlut_mode)).wrapping_mul(0x100_0000_01b3);
    }
    if let Some(tx) = g.tex_cache.get(&hs) {
        return Some((tx.clone(), t));
    }
    let mut hd = 0;
    if let Some(n) = g.suivi.as_ref().and_then(|p| p.chercher(crate::h(), &t, tlut_mode)) {
        (hd, w, hh) = n;
    }
    let mut out = vec![0u8; (w * hh * 4) as usize];
    let tm = &g.tmem;
    let rb = |o: usize| tm[o & 0xFFF];
    let pal = |idx: usize| {
        let o = (0x800 + idx * 8) & 0xFFF;
        let v = (tm[o] as u16) << 8 | tm[o + 1] as u16;
        if tlut_mode == 3 { ia16(v) } else { rgba5551(v) }
    };
    for y in 0..hh as usize {
        let row = base + y * line;
        let sw = if y & 1 == 1 { 4 } else { 0 };
        for x in 0..w as usize {
            let px: [u8; 4] = match (t.fmt, t.siz) {
                // TLUT active : la palette s'applique quel que soit le format, seule la taille compte (eau de la
                // Frégate de GoldenEye lue en RGBA16 : l'octet haut du texel est l'indice).
                _ if tlut_mode >= 2 => match t.siz {
                    0 => {
                        let b = rb((row + x / 2) ^ sw);
                        pal((t.pal as usize) * 16 + if x & 1 == 0 { b >> 4 } else { b & 15 } as usize)
                    }
                    1 => pal(rb((row + x) ^ sw) as usize),
                    _ => pal(rb((row + x * 2) ^ sw) as usize),
                },
                // RGBA32 : adresse prise dans la moitié basse, même pour un tile placé au-delà (eau de Diddy Kong Racing).
                (0, 3) => {
                    let o = ((row + x * 2) ^ sw) & 0x7FF;
                    [rb(o), rb(o + 1), rb(o + 0x800), rb(o + 0x801)]
                }
                (1, 2) => {
                    let o = (row + (x & !1)) ^ sw;
                    let (u, v, y) = (rb(o) as i32 - 128, rb(o + 1) as i32 - 128, rb(((row + x) ^ sw) | 0x800) as i32);
                    // Conversion du filtre de texture (formule d'Angrylion), sauf en mode « filtre seul » (TEXTCONV 6).
                    if g.omh >> 9 & 7 == 6 {
                        [u as u8 ^ 0x80, v as u8 ^ 0x80, y as u8, y as u8]
                    } else {
                        let k = |n: usize| 2 * g.conv[n] + 1;
                        let c = |d: i32| (y + ((d + 128) >> 8)).clamp(0, 255) as u8;
                        [c(k(0) * v), c(k(1) * u + k(2) * v), c(k(3) * u), y as u8]
                    }
                }
                (0, _) | (1, _) => {
                    let o = (row + x * 2) ^ sw;
                    rgba5551((rb(o) as u16) << 8 | rb(o + 1) as u16)
                }
                // Texture à palette avec TLUT désactivée : indices bruts.
                (2, 0) => {
                    let b = rb((row + x / 2) ^ sw);
                    [(t.pal as u8) << 4 | if x & 1 == 0 { b >> 4 } else { b & 15 }; 4]
                }
                (3, 0) => {
                    let b = rb((row + x / 2) ^ sw);
                    let v = if x & 1 == 0 { b >> 4 } else { b & 15 };
                    let i = (v >> 1) * 36 + (v >> 2);
                    [i, i, i, if v & 1 != 0 { 255 } else { 0 }]
                }
                (3, 1) => {
                    let b = rb((row + x) ^ sw);
                    let i = (b >> 4) * 17;
                    [i, i, i, (b & 15) * 17]
                }
                (3, _) => {
                    let o = (row + x * 2) ^ sw;
                    ia16((rb(o) as u16) << 8 | rb(o + 1) as u16)
                }
                (_, 0) => {
                    let b = rb((row + x / 2) ^ sw);
                    let i = (if x & 1 == 0 { b >> 4 } else { b & 15 }) * 17;
                    [i, i, i, i]
                }
                _ => {
                    let i = rb((row + x) ^ sw);
                    [i, i, i, i]
                }
            };
            let o = (y * w as usize + x) * 4;
            out[o..o + 4].copy_from_slice(&px);
        }
    }
    let tx = Tex { key: hs, w, h: hh, niv: 1, rgba: std::sync::Arc::new(out), hd, cible: None, gris: None };
    // Décodages gardés : 64 Mo au plus.
    g.tex_octets += tx.rgba.len();
    if g.tex_octets > 64 << 20 {
        g.tex_cache.clear();
        g.tex_octets = tx.rgba.len();
    }
    g.tex_cache.insert(hs, tx.clone());
    if let Some((nom, c)) = g.suivi.as_mut().and_then(|p| p.a_extraire(crate::h(), &t, tlut_mode)) {
        let x = if c == (w, hh) { tx.clone() } else { tex_tmem(g, ti, c)?.0 };
        g.suivi.as_ref()?.extraire(nom, x);
    }
    Some((tx, t))
}

#[cfg(test)]
mod tests {
    /// Lumière ponctuelle : pleine au contact, nulle par-dessous, affaiblie avec la distance.
    #[test]
    fn ponctuelle() {
        let li = |y: f32| [1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, y, 0.0, 8.0, 255.0, 50.0];
        let f = |y: f32| super::ponctuelle(&li(y), [0.0, 127.0, 0.0], [0.0; 3], &super::IDENT);
        assert!(f(1.0) > 0.98 && f(-10.0) == 0.0 && f(300.0) < f(100.0) && f(100.0) < f(1.0));
    }
}
