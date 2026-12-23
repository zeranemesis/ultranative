//! Retouches du code des jeux en écran large : ce que le jeu ne dessine que pour le 4:3 (objets éliminés au bord, ciel
//! découpé en carreaux) est étendu à la largeur affichée. Rien n'est changé en 4:3.

use crate::Host;

/// Adresse, mot d'origine, mot en écran large. Un groupe est posé en entier ou pas du tout : le code n'est pas
/// toujours chargé.
type Groupe = &'static [(u32, u32, u32)];

/// Jeux retouchés, par code de l'en-tête (0x3B).
/// Puis la table des segments du jeu : une adresse 0x07xxxxxx est cherchée dans le segment 7, là où il est chargé. Pour
/// GoldenEye, le pointeur de sa table des pages (voir `paginees`).
/// Puis la part de la largeur où l'image du jeu s'arrête quand elle rétrécit (générique de fin), ou 1 (voir `RETRAIT`).
/// Puis vrai si ses lectures du tampon Z portent sur toute la largeur affichée (abscisses resserrées par les retouches).
const JEUX: &[(&[u8; 4], u32, f32, bool, &[Groupe])] = &[(b"NSMP", 0x8030_96C8, 0.6, false, SM64_EU), (b"NZLP", 0x8000_0000, 1.0, true, OCARINA), (b"NKTE", 0x8015_0258, 0.0, false, MK64_US), (b"NGEE", 0x8005_E4A4, 1.0, false, GOLDENEYE_US), (b"NGEP", 0x8005_2E5C, 1.0, false, GOLDENEYE_E)];

/// Le tampon Z est recopié en RDRAM resserré à la largeur du 4:3.
pub static Z_LARGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Largeur (bits d'un f32, part de l'image) à laquelle une vue 3D qui rétrécit n'a plus de débord ; 1 : sans objet.
static RETRAIT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1f32.to_bits());

pub fn retrait() -> f32 {
    f32::from_bits(RETRAIT.load(std::sync::atomic::Ordering::Relaxed))
}

pub fn retrecit() -> bool {
    retrait() < 1.0
}

/// Format des listes que le jeu prépare. Il suit le réglage après chaque tâche graphique, quand aucune liste n'est en cours :
/// préparée pour le 4:3, elle ne serait ni assez longue ni assez large une fois dessinée en 16:9.
static LARGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn large() -> bool {
    LARGE.load(std::sync::atomic::Ordering::Relaxed)
}

/// État instantané repris : les listes et les mots qu'il contient sont au format de son écran, remis au réglage après la
/// prochaine tâche graphique.
pub fn reprendre(large: bool) {
    LARGE.store(large, std::sync::atomic::Ordering::Relaxed);
    posees(large);
}

/// Faux tant que le 16:9 n'a jamais servi : il n'y a rien à remettre, et un mod qui a déjà les mots du 16:9 les garde.
pub fn posees(large: bool) -> bool {
    static POSEES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if large {
        POSEES.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    POSEES.load(std::sync::atomic::Ordering::Relaxed)
}

/// À chaque image, et après chaque tâche graphique (`tache`) : les retouches suivent le réglage et le code que le jeu charge.
pub fn suivre(h: &mut Host, tache: bool) {
    if tache || h.gfx.tasks == 0 {
        LARGE.store(crate::window::OPTS.large.load(std::sync::atomic::Ordering::Relaxed), std::sync::atomic::Ordering::Relaxed);
    }
    let Some((_, segments, retrait, z, groupes)) = JEUX.iter().find(|(code, ..)| (0..4).all(|k| h.mem.rom8(0x3B + k) == code[k as usize])) else { return };
    let large = large();
    Z_LARGE.store(*z && large, std::sync::atomic::Ordering::Relaxed);
    RETRAIT.store(retrait.to_bits(), std::sync::atomic::Ordering::Relaxed);
    if !posees(large) {
        return;
    }
    for g in *groupes {
        if g[0].0 >> 24 == 0x7F {
            paginees(h, *segments, g, large);
            continue;
        }
        let base = g[0].0 >> 24;
        let base = if base < 0x80 { h.mem.r32((segments & 0x1FFF_FFFF) + 4 * base) } else { 0 };
        let phys = |a: u32| base.wrapping_add(a & 0xFF_FFFF) & 0x1FFF_FFFF;
        if !g.iter().all(|&(a, x, y)| [x, y].contains(&h.mem.r32(phys(a)))) {
            continue;
        }
        for &(a, x, y) in *g {
            let v = if large { y } else { x };
            if h.mem.r32(phys(a)) != v {
                h.mem.w32(phys(a), v);
                crate::cop0::touche(h, phys(a), 4);
            }
        }
    }
}

/// Code que GoldenEye charge de la cartouche à la demande, par pages de 8 Ko : retouché dans la cartouche (en mémoire) et dans
/// les pages déjà chargées, que `table` désigne (entrées du TLB, une tous les 16 octets).
fn paginees(h: &mut Host, table: u32, g: Groupe, large: bool) {
    let code = if table == 0x8005_E4A4 { 0x3_4B30 } else { 0x3_29F0 }; // place de 0x7F000000 dans la cartouche (USA, Europe)
    let rom = |a: u32| ((a - 0x7F00_0000 + code) / 4) as usize;
    if !g.iter().all(|&(a, x, y)| h.mem.rom.get(rom(a)).is_some_and(|m| [x, y].contains(m))) {
        return;
    }
    let table = h.mem.r32(table & 0x1FFF_FFFF);
    for &(a, x, y) in g {
        let v = if large { y } else { x };
        h.mem.rom[rom(a)] = v;
        let page = if table != 0 { h.mem.r32(table.wrapping_add((a >> 13) << 4 & 0x7F_FFF0) & 0x7F_FFFC) } else { 0 };
        let p = ((page >> 6) << 12) + (a & 0x1FFF);
        if page & 2 != 0 && [x, y].contains(&h.mem.r32(p)) && h.mem.r32(p) != v {
            h.mem.w32(p, v);
            crate::cop0::touche(h, p, 4);
        }
    }
}

/// Ocarina of Time (Europe), puis Master Quest : le même code ailleurs.
const OCARINA: &[Groupe] = &[
    // Acteurs gardés à l'écran : |x| - rayon comparé à 4/3 de la demi-largeur du 4:3 au lieu de 1.
    &[
        (0x80025080, 0x4610903C, 0x3C013FAB), // lui at, 0x3fab : 1,336
        (0x80025084, 0x00000000, 0x44818000), // mtc1 at, f16
        (0x80025088, 0x45000013, 0x4610903C), // c.lt.s f18, f16
        (0x8002508C, 0x00000000, 0x45000012), // bc1f
    ],
    // Lueurs des torches et des lampes : le jeu cherche leur profondeur dans le tampon Z, sur toute la largeur affichée.
    &[
        (0x80066F34, 0x00000000, 0x460E3082), // mul.s f2, f6, f14 : abscisse, de -1 à 1 dans le 4:3
        (0x80066F40, 0x460E3082, 0x461C1082), // mul.s f2, f2, f28 : x 120
        (0x80066F48, 0x46001005, 0x46161083), // div.s f2, f2, f22 : / 160
        (0x80066F4C, 0x4614003C, 0x46001005), // abs.s f0, f2
        (0x80066F50, 0x00000000, 0x4614003C), // c.lt.s f0, f20
    ],
    // Volet rond des changements de zone : vu de 300 et non de 400, il couvre aussi les coins de l'écran large.
    &[(0x80099508, 0x3C0743C8, 0x3C074396)], // lui a3, 0x4396 : 300
    &[
        (0x800248AC, 0x4610903C, 0x3C013FAB), // lui at, 0x3fab : 1,336
        (0x800248B0, 0x00000000, 0x44818000), // mtc1 at, f16
        (0x800248B4, 0x45000013, 0x4610903C), // c.lt.s f18, f16
        (0x800248B8, 0x00000000, 0x45000012), // bc1f
    ],
    &[
        (0x80066554, 0x00000000, 0x460E3082), // mul.s f2, f6, f14 : abscisse, de -1 à 1 dans le 4:3
        (0x80066560, 0x460E3082, 0x461C1082), // mul.s f2, f2, f28 : x 120
        (0x80066568, 0x46001005, 0x46161083), // div.s f2, f2, f22 : / 160
        (0x8006656C, 0x4614003C, 0x46001005), // abs.s f0, f2
        (0x80066570, 0x00000000, 0x4614003C), // c.lt.s f0, f20
    ],
    &[(0x80099338, 0x3C0743C8, 0x3C074396)], // lui a3, 0x4396 : 300
];

/// Mario Kart 64 (USA) : le jeu ne garde que ce que son champ de 4:3 peut montrer (demi-angle de 26 degrés, 33 en 16:9 ; à deux
/// joueurs, vues l'une sur l'autre, 44 et 52).
const MK64_US: &[Groupe] = &[
    // Objets du circuit (distance_if_visible) : à 40 degrés du regard au plus (fov x 182), portés à 84 (x 384), pour les vues larges
    // de deux joueurs et les objets tout proches.
    &[
        (0x802B8244, 0x0018C0C0, 0x0018C1C0), // sll t8, t8, 7 (3 x fov x 128)
        (0x802B8248, 0x030FC023, 0),
        (0x802B824C, 0x0018C080, 0),
        (0x802B8250, 0x030FC023, 0),
        (0x802B8254, 0x0018C040, 0),
        (0x802B8328, 0x000C60C0, 0x000C61C0), // sll t4, t4, 7
        (0x802B832C, 0x018B6023, 0),
        (0x802B8330, 0x000C6080, 0),
        (0x802B8334, 0x018B6023, 0),
        (0x802B8338, 0x000C6040, 0),
    ],
    // Portraits du classement, garés hors du 4:3 (-24) puis hors de l'écran large (-68) : ils entrent aussi vite, dans le même temps.
    // À la fin, ils sortent jusqu'à -72 (-32), où le jeu cesse de les dessiner ; ceux des résultats partent de 392 (360).
    &[
        (0x80071580, 0x3C01C1C0, 0x3C01C288),
        (0x8005B830, 0x3C01C040, 0x3C01C052),
        (0x8005BA48, 0x3C014180, 0x3C0141D8),
        (0x8005BA7C, 0x3C014180, 0x3C0141D8),
        (0x8005BAB0, 0x3C014180, 0x3C0141D8),
        (0x8005BAE4, 0x3C014180, 0x3C0141D8),
        (0x8005BB54, 0x3C01C200, 0x3C01C290),
        (0x8005BB5C, 0x3C01C100, 0x3C01C148),
        (0x8005BB98, 0x3C01C200, 0x3C01C290),
        (0x8005BBA0, 0x3C01C100, 0x3C01C148),
        (0x8005BBDC, 0x3C01C200, 0x3C01C290),
        (0x8005BBE4, 0x3C01C100, 0x3C01C148),
        (0x8005BC20, 0x3C01C200, 0x3C01C290),
        (0x8005BC28, 0x3C01C100, 0x3C01C148),
        (0x8005BC94, 0x3C0143B4, 0x3C0143C4),
        (0x8005BD04, 0x3C0143B4, 0x3C0143C4),
        (0x8005BD68, 0x3C0143B4, 0x3C0143C4),
        (0x8005BDCC, 0x3C0143B4, 0x3C0143C4),
        (0x8005BE30, 0x3C0143B4, 0x3C0143C4),
        (0x8005BE94, 0x3C0143B4, 0x3C0143C4),
        (0x8005BEF8, 0x3C0143B4, 0x3C0143C4),
        (0x8005BF5C, 0x3C0143B4, 0x3C0143C4),
        (0x8005C060, 0x3C01C200, 0x3C01C290),
        (0x8005C068, 0x3C01C180, 0x3C01C1C0),
        (0x8005C0A4, 0x3C01C200, 0x3C01C290),
        (0x8005C0AC, 0x3C01C180, 0x3C01C1C0),
        (0x8005C0E8, 0x3C01C200, 0x3C01C290),
        (0x8005C0F0, 0x3C01C180, 0x3C01C1C0),
        (0x8005C12C, 0x3C01C200, 0x3C01C290),
        (0x8005C134, 0x3C01C180, 0x3C01C1C0),
        (0x8005C170, 0x3C01C200, 0x3C01C290),
        (0x8005C178, 0x3C01C180, 0x3C01C1C0),
        (0x8005C1B4, 0x3C01C200, 0x3C01C290),
        (0x8005C1BC, 0x3C01C180, 0x3C01C1C0),
        (0x8005C1F8, 0x3C01C200, 0x3C01C290),
        (0x8005C200, 0x3C01C180, 0x3C01C1C0),
        (0x8005C23C, 0x3C01C200, 0x3C01C290),
        (0x8005C244, 0x3C01C180, 0x3C01C1C0),
    ],
    // Textes : les lettres hors du 4:3 (x > 320, x + largeur < 0) ne sont pas dessinées ; 384 et -384.
    &[
        (0x8009BF4C, 0x3C0143A0, 0x3C0143C0), // lui at, 0x43c0
        (0x8009BF64, 0x4480E000, 0x4600F707), // neg.s f28, f30
    ],
    // Images et cadres des menus : coupés à 0 (plus maintenant) et à 320 (portés à 374).
    &[(0x80095F78, 0x04A10005, 0x10000005), (0x80095F98, 0x2B210141, 0x2B210177), (0x80095FA4, 0x24630140, 0x24630176)],
    &[(0x80097468, 0x04810005, 0x10000005), (0x80097488, 0x2B210141, 0x2B210177), (0x80097494, 0x24630140, 0x24630176)],
    &[(0x80098CA4, 0x29E10140, 0x29E10176), (0x80098CC0, 0x07230003, 0x10000003), (0x80098CE0, 0x05200003, 0), (0x80098CF8, 0x29410140, 0x29410176), (0x80098D04, 0x240B013F, 0x240B0175)],
    &[(0x80098E84, 0x29E10140, 0x29E10176), (0x80098EA0, 0x07230003, 0x10000003), (0x80098EC0, 0x05200003, 0), (0x80098ED8, 0x29410141, 0x29410177), (0x80098EE4, 0x240B0140, 0x240B0176)],
    // Cadres des meilleurs temps, garés en x = -150 et 370 : -154 et 374.
    &[(0x800E7248, 0xFF6A003B, 0xFF66003B), (0x800E7250, 0x0172003B, 0x0176003B)],
    // Personnages et obstacles (is_object_visible_on_camera) : angle demandé (60, 90 ou 120 degrés) x 2, pour les grands
    // décors de la route Arc-en-ciel et de la vallée de Yoshi, encore à l'image quand leur centre en est loin.
    &[
        (0x8008A190, 0x04810003, 0x00800825), // move at, a0
        (0x8008A194, 0x0004C043, 0x00812021), // addu a0, a0, at
        (0x8008A198, 0x24810001, 0x00000000), // nop
        (0x8008A19C, 0x0001C043, 0x0004C043), // sra t8, a0, 1
    ],
    // Nuages et étoiles : gardés 10 degrés au-delà de leur champ, soit 32 points hors du 4:3 ; 28 degrés pour en sortir aussi en 16:9.
    &[
        (0x80078E14, 0x2719071C, 0x27191400), // addiu t9, t8, 0x1400
        (0x80078E28, 0x252AF8E4, 0x252AEC00), // addiu t2, t1, -0x1400
    ],
];

const SM64_EU: &[Groupe] = &[
    // Objets gardés à l'écran (obj_is_in_view) : demi-angle de 0,5 x fov + 1 porté à 0,8 x fov + 2 (tangente x 16/9).
    &[
        (0x8026D440, 0x3C013F00, 0x3C013F4D), // lui at, 0x3f4d : 0,8
        (0x8026D44C, 0x3C013F80, 0x3C014000), // lui at, 0x4000 : 2
    ],
    // Ciel : quatre colonnes de carreaux au lieu de trois, à partir de 54 pixels plus à gauche ; les 8 colonnes font le tour.
    &[
        (0x802A781C, 0x240100A0, 0x246304CA), // addiu v1, v1, 0x4ca : une colonne plus à gauche : (x + 1280 - 54) / 160
        (0x802A7820, 0x8CA90008, 0x240100A0), // addiu at, zero, 0xa0
        (0x802A782C, 0x240A03C0, 0x8CA90008), // lw t1, 8(a1)
        (0x802A7830, 0x24010078, 0x240A03C0), // addiu t2, zero, 0x3c0
        (0x802A7834, 0x01493023, 0x24010078), // addiu at, zero, 0x78
        (0x802A7838, 0x00C1001A, 0x01493023), // subu a2, t2, t1
        (0x802A783C, 0x00005812, 0x00C1001A), // div zero, a2, at
        (0x802A7840, 0x000B6080, 0x00005812), // mflo t3
        (0x802A7844, 0x018B6021, 0x000B6080), // sll t4, t3, 2
        (0x802A7848, 0x000C6040, 0x018B6021), // addu t4, t4, t3
        (0x802A784C, 0xAFA40000, 0x000C6180), // sll t4, t4, 6 : rangée x 10 x 32 + colonne
        (0x802A7AE8, 0x01B47021, 0x000D9942), // srl s3, t5, 5 : rangée x 10
        (0x802A7AF0, 0x01D19021, 0x01B19021), // addu s2, t5, s1 : colonne
        (0x802A7AF4, 0x00127880, 0x02749821), // addu s3, s3, s4
        (0x802A7AF8, 0x001E2E00, 0x32580007), // andi t8, s2, 7 : 8 colonnes font le tour
        (0x802A7AFC, 0x004FC021, 0x02789821), // addu s3, s3, t8
        (0x802A7B00, 0x0005CE03, 0x00139880), // sll s3, s3, 2
        (0x802A7B04, 0x8F130000, 0x02629821), // addu s3, s3, v0
        (0x802A7B08, 0x03202825, 0x8E730000), // lw s3, (s3)
        (0x802A7B10, 0x02402025, 0x03C02825), // move a1, fp
        (0x802A7878, 0x8FA30060, 0x0012C942), // srl t9, s2, 5
        (0x802A7888, 0x0062001A, 0x3246001F), // andi a2, s2, 0x1f
        (0x802A788C, 0x00003010, 0x24C6FFF8), // addiu a2, a2, -8 : x = (colonne - 8) x 160
        (0x802A78A4, 0x0000C812, 0x0334C821), // addu t9, t9, s4
        (0x802A78A8, 0x00194100, 0x00194040), // sll t0, t9, 1
        (0x802A78B8, 0x01194023, 0x01194021), // addu t0, t0, t9
        (0x802A78C4, 0x000840C0, 0x00084080), // sll t0, t0, 2 : y = 960 - rangée x 120
        (0x802A7BC4, 0x24010003, 0x24010004), // addiu at, zero, 4 : quatre colonnes
        (0x802A7D04, 0x24040220, 0x240402C8), // addiu a0, zero, 0x2c8 : liste de 12 carreaux
    ],
    // Fond carrelé du titre et de la fin de partie : six colonnes au lieu de quatre (petite fonction au-delà des 4 Mo du jeu).
    &[
        (0x80400000, 0x00000000, 0x2881000C), // slti at, a0, 0xc : fond(a0 = carreau, a1 = table) : 0 à 11, l'original
        (0x80400004, 0x00000000, 0x10200003), // beqz at, 0x80400014
        (0x8040000C, 0x00000000, 0x0805BE15), // j 0x8016f854
        (0x80400014, 0x00000000, 0x27BDFFE8), // addiu sp, sp, -0x18 : 12 à 17 : colonne de gauche (pair) ou de droite, copie du carreau d'en face
        (0x80400018, 0x00000000, 0xAFBF0014), // sw ra, 0x14(sp)
        (0x8040001C, 0x00000000, 0x30880001), // andi t0, a0, 1
        (0x80400020, 0x00000000, 0xAFA80018), // sw t0, 0x18(sp)
        (0x80400024, 0x00000000, 0x2484FFF4), // addiu a0, a0, -0xc
        (0x80400028, 0x00000000, 0x00042042), // srl a0, a0, 1
        (0x8040002C, 0x00000000, 0x00042080), // sll a0, a0, 2
        (0x80400030, 0x00000000, 0x15000002), // bnez t0, 0x8040003c
        (0x80400038, 0x00000000, 0x24840003), // addiu a0, a0, 3
        (0x8040003C, 0x00000000, 0x0C05BE15), // jal 0x8016f854
        (0x80400044, 0x00000000, 0x8FA80018), // lw t0, 0x18(sp)
        (0x80400048, 0x00000000, 0x8C490004), // lw t1, 4(v0)
        (0x8040004C, 0x00000000, 0x240AFFB0), // addiu t2, zero, -0x50 : puis sa position en x
        (0x80400050, 0x00000000, 0x11000002), // beqz t0, 0x8040005c
        (0x80400058, 0x00000000, 0x240A0140), // addiu t2, zero, 0x140
        (0x8040005C, 0x00000000, 0xA52A0018), // sh t2, 0x18(t1)
        (0x80400060, 0x00000000, 0x8FBF0014), // lw ra, 0x14(sp)
        (0x80400064, 0x00000000, 0x03E00008), // jr ra
        (0x80400068, 0x00000000, 0x27BD0018), // addiu sp, sp, 0x18
        (0x8016FB40, 0x24040080, 0x240400B0), // addiu a0, zero, 0xb0 : titre : liste de 18 carreaux
        (0x8016FB84, 0x2415000C, 0x24150012), // addiu s5, zero, 0x12
        (0x8016FB98, 0x0C05BE15, 0x0C100000), // jal 0x80400000
        (0x8016FC7C, 0x24040080, 0x240400B0), // addiu a0, zero, 0xb0 : fin de partie : de même
        (0x8016FD70, 0x2414000C, 0x24140012), // addiu s4, zero, 0x12
        (0x8016FD84, 0x0C05BE15, 0x0C100000), // jal 0x80400000
    ],
    // Choix de fichier : cadre des panneaux et dos des boutons élargis (un bouton choisi se retourne et couvre l'écran), texture continuée.
    &[
        (0x07005E38, 0x00A3007A, 0x00F0007A), // x : 163 -> 240
        (0x07005E40, 0x000003DE, 0xFF1603DE),
        (0x07005E58, 0xFF5D007A, 0xFF10007A),
        (0x07005E60, 0x03DE03DE, 0x04C803DE),
        (0x07005E68, 0x00A3007A, 0x00F0007A),
        (0x07005E70, 0x000003DE, 0xFF1603DE),
        (0x07005EA8, 0x00A3FF86, 0x00F0FF86),
        (0x07005EB0, 0x00000000, 0xFF160000),
        (0x07005EB8, 0xFF5D007A, 0xFF10007A),
        (0x07005EC0, 0x03DE03DE, 0x04C803DE),
        (0x07005ED8, 0xFF5DFF86, 0xFF10FF86),
        (0x07005EE0, 0x03DE0000, 0x04C80000),
        (0x07003258, 0x00A3FF86, 0x00F0FF86),
        (0x07003260, 0x000003DE, 0xFF1603DE),
        (0x07003268, 0xFF5DFF86, 0xFF10FF86),
        (0x07003270, 0x03DE03DE, 0x04C803DE),
        (0x07003278, 0x00A3007A, 0x00F0007A),
        (0x07003280, 0x00000000, 0xFF160000),
        (0x07003288, 0xFF5D007A, 0xFF10007A),
        (0x07003290, 0x03DE0000, 0x04C80000),
    ],
];

/// GoldenEye 007 (USA) : le jeu n'affiche que ce qui touche son cadre de 4:3. Il est élargi de 54 points par côté.
#[rustfmt::skip]
const GOLDENEYE_US: &[Groupe] = &[
    // Volume de vision des objets : demi-largeur + 54 points.
    &[
        (0x7F078784, 0x3C013F80, 0x3C01C258), // lui at, 0xc258
        (0x7F078788, 0x46002207, 0x44814000), // mtc1 at, f8
        (0x7F07878C, 0x44812000, 0x46044201), // sub.s f8, f8, f4
        (0x7F078794, 0x00000000, 0x3C013F80), // lui at, 0x3f80
        (0x7F07879C, 0xE7AE0028, 0x44812000), // mtc1 at, f4
        (0x7F0787BC, 0xC7AE0028, 0x00000000), // nop
    ],
    // Cadre du joueur, d'où partent les salles vues à travers les portails : 54 points de plus du côté où il touche le bord.
    &[
        (0x7F0B911C, 0xC7A2002C, 0x14400002), // bnez v0, 0x7f0b9128
        (0x7F0B9120, 0xE50A1118, 0x3C01C258), // lui at, 0xc258
        (0x7F0B9124, 0x8C830000, 0x44815000), // mtc1 at, f10
        (0x7F0B9128, 0xC4601118, 0xE50A1118), // swc1 f10, 0x1118(t0)
        (0x7F0B912C, 0x4602003C, 0x1000000C), // b 0x7f0b9160
        (0x7F0B9130, 0x00000000, 0x00000000), // nop
        (0x7F0B91EC, 0xE5861120, 0x24010140), // addiu at, zero, 0x140
        (0x7F0B91F0, 0x8C830000, 0x15610002), // bne t3, at, 0x7f0b91fc
        (0x7F0B91F4, 0xC7A8002C, 0x3C0143BB), // lui at, 0x43bb
        (0x7F0B91F8, 0xC4601120, 0x44813000), // mtc1 at, f6
        (0x7F0B91FC, 0x4608003C, 0xE5861120), // swc1 f6, 0x1120(t4)
        (0x7F0B9200, 0x00000000, 0x1000000B), // b 0x7f0b9230
        (0x7F0B9204, 0x45020005, 0x00000000), // nop
        (0x7F0B506C, 0x00A3082A, 0x00000825), // move at, zero
        (0x7F0B50A4, 0x00EF082A, 0x00000825), // move at, zero
    ],
    // Ciel et eau, que le jeu découpe lui-même en triangles du RDP : bord gauche et largeur de l'écran large, dans la place
    // d'une fonction qui ne sert pas.
    &[
        (0x7F0B9040, 0x3C0F8004, 0x3C0E8008), // lui t6, 0x8008
        (0x7F0B9044, 0x25EF1404, 0x8DCEA0B0), // lw t6, -0x5f50(t6)
        (0x7F0B9048, 0x00047080, 0xC5C01098), // lwc1 f0, 0x1098(t6)
        (0x7F0B904C, 0x01CF1021, 0x85CF07F4), // lh t7, 0x7f4(t6)
        (0x7F0B9050, 0x8C580000, 0x3C01C258), // lui at, 0xc258
        (0x7F0B9054, 0x44856000, 0x51E00001), // beql t7, zero, 0x7f0b905c
        (0x7F0B9058, 0x44867000, 0x44810000), // mtc1 at, f0
        (0x7F0B905C, 0x44982000, 0x03E00008), // jr ra
        (0x7F0B9060, 0x00000000, 0x3C0E8008), // lui t6, 0x8008
        (0x7F0B9064, 0x468021A0, 0x8DCEA0B0), // lw t6, -0x5f50(t6)
        (0x7F0B9068, 0x460C3202, 0x85CF07F0), // lh t7, 0x7f0(t6)
        (0x7F0B906C, 0x460E4280, 0xC5C01090), // lwc1 f0, 0x1090(t6)
        (0x7F0B9070, 0x4600540D, 0x29EF00C8), // slti t7, t7, 0xc8
        (0x7F0B9074, 0x44098000, 0x3C014258), // lui at, 0x4258
        (0x7F0B9078, 0x00000000, 0x15E00002), // bnez t7, 0x7f0b9084
        (0x7F0B907C, 0x44899000, 0x44812000), // mtc1 at, f4
        (0x7F0B9080, 0xAC490000, 0x46040000), // add.s f0, f0, f4
        (0x7F0B9084, 0x03E00008, 0x03E00008), // jr ra
        (0x7F0B9088, 0x46809020, 0x46040000), // add.s f0, f0, f4
        (0x7F093898, GAUCHE.0, GAUCHE.1), (0x7F095850, GAUCHE.0, GAUCHE.1), (0x7F095858, GAUCHE.0, GAUCHE.1), (0x7F096F80, GAUCHE.0, GAUCHE.1), (0x7F096F88, GAUCHE.0, GAUCHE.1),
        (0x7F097080, GAUCHE.0, GAUCHE.1), (0x7F097098, GAUCHE.0, GAUCHE.1), (0x7F0970C8, GAUCHE.0, GAUCHE.1), (0x7F0970D4, GAUCHE.0, GAUCHE.1), (0x7F09716C, GAUCHE.0, GAUCHE.1),
        (0x7F097184, GAUCHE.0, GAUCHE.1), (0x7F0971B4, GAUCHE.0, GAUCHE.1), (0x7F0971C0, GAUCHE.0, GAUCHE.1), (0x7F098EFC, GAUCHE.0, GAUCHE.1), (0x7F098F60, GAUCHE.0, GAUCHE.1),
        (0x7F098FAC, GAUCHE.0, GAUCHE.1), (0x7F0990F4, GAUCHE.0, GAUCHE.1), (0x7F099140, GAUCHE.0, GAUCHE.1), (0x7F0991A4, GAUCHE.0, GAUCHE.1),
        (0x7F0946EC, LARGEUR.0, LARGEUR.1), (0x7F094724, LARGEUR.0, LARGEUR.1), (0x7F09489C, LARGEUR.0, LARGEUR.1), (0x7F094914, LARGEUR.0, LARGEUR.1), (0x7F09498C, LARGEUR.0, LARGEUR.1),
        (0x7F095860, LARGEUR.0, LARGEUR.1), (0x7F096F90, LARGEUR.0, LARGEUR.1), (0x7F0970A0, LARGEUR.0, LARGEUR.1), (0x7F0970DC, LARGEUR.0, LARGEUR.1), (0x7F09718C, LARGEUR.0, LARGEUR.1),
        (0x7F0971C8, LARGEUR.0, LARGEUR.1), (0x7F098E40, LARGEUR.0, LARGEUR.1), (0x7F098F04, LARGEUR.0, LARGEUR.1), (0x7F098FB4, LARGEUR.0, LARGEUR.1), (0x7F099038, LARGEUR.0, LARGEUR.1),
        (0x7F099148, LARGEUR.0, LARGEUR.1),
        (0x7F09490C, 0x0FC1E131, 0x44800000), // mtc1 zero, f0
        (0x7F094984, 0x0FC1E131, 0x44800000), // mtc1 zero, f0
        // Rectangle sous l'horizon : il part du bord gauche de la vue, le sien n'a pas de signe.
        (0x7F095B20, 0x8FAE06B0, 0x3C198008), // lui t9, 0x8008
        (0x7F095B2C, 0x25CA0008, 0x256A0008), // addiu t2, t3, 8
        (0x7F095B38, 0xADCF0000, 0xAD6F0000), // sw t7, (t3)
        (0x7F095B3C, 0xADC00004, 0xAD600004), // sw zero, 4(t3)
        (0x7F095B44, 0x8FB906B0, 0x8F39A0B0), // lw t9, -0x5f50(t9)
        (0x7F095B48, 0x46001102, 0xC7241098), // lwc1 f4, 0x1098(t9)
        (0x7F095B50, 0x272D0008, 0x254D0008), // addiu t5, t2, 8
        (0x7F095B64, 0xAF270000, 0xAD470000), // sw a3, (t2)
        (0x7F095B68, 0xAF200004, 0xAD400004), // sw zero, 4(t2)
    ],
];

/// La même chose pour la version européenne : autres adresses, champs du joueur huit octets plus bas.
#[rustfmt::skip]
const GOLDENEYE_E: &[Groupe] = &[
    &[
        (0x7F078804, 0x3C013F80, 0x3C01C258), (0x7F078808, 0x46002207, 0x44814000), (0x7F07880C, 0x44812000, 0x46044201),
        (0x7F078814, 0x00000000, 0x3C013F80), (0x7F07881C, 0xE7AE0028, 0x44812000), (0x7F07883C, 0xC7AE0028, 0x00000000),
    ],
    &[
        (0x7F0B83B8, 0xC7A2002C, 0x14400002), (0x7F0B83BC, 0xE50A1110, 0x3C01C258), (0x7F0B83C0, 0x8C830000, 0x44815000),
        (0x7F0B83C4, 0xC4601110, 0xE50A1110), (0x7F0B83C8, 0x4602003C, 0x1000000C), (0x7F0B83CC, 0x00000000, 0x00000000),
        (0x7F0B8488, 0xE5861118, 0x24010140), (0x7F0B848C, 0x8C830000, 0x15610002), (0x7F0B8490, 0xC7A8002C, 0x3C0143BB),
        (0x7F0B8494, 0xC4601118, 0x44813000), (0x7F0B8498, 0x4608003C, 0xE5861118), (0x7F0B849C, 0x00000000, 0x1000000B),
        (0x7F0B84A0, 0x45020005, 0x00000000), (0x7F0B43A8, 0x00A3082A, 0x00000825), (0x7F0B43E0, 0x00EF082A, 0x00000825),
    ],
    &[
        (0x7F0B82DC, 0x3C0F8004, 0x3C0E8007), (0x7F0B82E0, 0x25EFAC54, 0x8DCE8BC0), (0x7F0B82E4, 0x00047080, 0xC5C01090),
        (0x7F0B82E8, 0x01CF1021, 0x85CF07F4), (0x7F0B82EC, 0x8C580000, 0x3C01C258), (0x7F0B82F0, 0x44856000, 0x51E00001),
        (0x7F0B82F4, 0x44867000, 0x44810000), (0x7F0B82F8, 0x44982000, 0x03E00008), (0x7F0B82FC, 0x00000000, 0x3C0E8007),
        (0x7F0B8300, 0x468021A0, 0x8DCE8BC0), (0x7F0B8304, 0x460C3202, 0x85CF07F0), (0x7F0B8308, 0x460E4280, 0xC5C01088),
        (0x7F0B830C, 0x4600540D, 0x29EF00C8), (0x7F0B8310, 0x44098000, 0x3C014258), (0x7F0B8314, 0x00000000, 0x15E00002),
        (0x7F0B8318, 0x44899000, 0x44812000), (0x7F0B831C, 0xAC490000, 0x46040000), (0x7F0B8320, 0x03E00008, 0x03E00008),
        (0x7F0B8324, 0x46809020, 0x46040000),
        (0x7F092DD8, GAUCHE_E.0, GAUCHE_E.1), (0x7F094D88, GAUCHE_E.0, GAUCHE_E.1), (0x7F094D90, GAUCHE_E.0, GAUCHE_E.1), (0x7F0964B8, GAUCHE_E.0, GAUCHE_E.1), (0x7F0964C0, GAUCHE_E.0, GAUCHE_E.1),
        (0x7F0965B8, GAUCHE_E.0, GAUCHE_E.1), (0x7F0965D0, GAUCHE_E.0, GAUCHE_E.1), (0x7F096600, GAUCHE_E.0, GAUCHE_E.1), (0x7F09660C, GAUCHE_E.0, GAUCHE_E.1), (0x7F0966A4, GAUCHE_E.0, GAUCHE_E.1),
        (0x7F0966BC, GAUCHE_E.0, GAUCHE_E.1), (0x7F0966EC, GAUCHE_E.0, GAUCHE_E.1), (0x7F0966F8, GAUCHE_E.0, GAUCHE_E.1), (0x7F098434, GAUCHE_E.0, GAUCHE_E.1), (0x7F098498, GAUCHE_E.0, GAUCHE_E.1),
        (0x7F0984E4, GAUCHE_E.0, GAUCHE_E.1), (0x7F09862C, GAUCHE_E.0, GAUCHE_E.1), (0x7F098678, GAUCHE_E.0, GAUCHE_E.1), (0x7F0986DC, GAUCHE_E.0, GAUCHE_E.1),
        (0x7F093C24, LARGEUR_E.0, LARGEUR_E.1), (0x7F093C5C, LARGEUR_E.0, LARGEUR_E.1), (0x7F093DD4, LARGEUR_E.0, LARGEUR_E.1), (0x7F093E4C, LARGEUR_E.0, LARGEUR_E.1), (0x7F093EC4, LARGEUR_E.0, LARGEUR_E.1),
        (0x7F094D98, LARGEUR_E.0, LARGEUR_E.1), (0x7F0964C8, LARGEUR_E.0, LARGEUR_E.1), (0x7F0965D8, LARGEUR_E.0, LARGEUR_E.1), (0x7F096614, LARGEUR_E.0, LARGEUR_E.1), (0x7F0966C4, LARGEUR_E.0, LARGEUR_E.1),
        (0x7F096700, LARGEUR_E.0, LARGEUR_E.1), (0x7F098378, LARGEUR_E.0, LARGEUR_E.1), (0x7F09843C, LARGEUR_E.0, LARGEUR_E.1), (0x7F0984EC, LARGEUR_E.0, LARGEUR_E.1), (0x7F098570, LARGEUR_E.0, LARGEUR_E.1),
        (0x7F098680, LARGEUR_E.0, LARGEUR_E.1), (0x7F093E44, 0x0FC1E151, 0x44800000), (0x7F093EBC, 0x0FC1E151, 0x44800000),
        (0x7F095058, 0x8FAE06B0, 0x3C198007), (0x7F095064, 0x25CA0008, 0x256A0008), (0x7F095070, 0xADCF0000, 0xAD6F0000),
        (0x7F095074, 0xADC00004, 0xAD600004), (0x7F09507C, 0x8FB906B0, 0x8F398BC0), (0x7F095080, 0x46001102, 0xC7241090),
        (0x7F095088, 0x272D0008, 0x254D0008), (0x7F09509C, 0xAF270000, 0xAD470000), (0x7F0950A0, 0xAF200004, 0xAD400004),
    ],
];

const GAUCHE: (u32, u32) = (0x0FC1_E131, 0x0FC2_E410); // jal : bord gauche du cadre, - 54 s'il touche celui de l'écran
const LARGEUR: (u32, u32) = (0x0FC1_E129, 0x0FC2_E418); // jal : largeur du cadre, plus 54 de chaque côté qui touche le bord
const GAUCHE_E: (u32, u32) = (0x0FC1_E151, 0x0FC2_E0B7);
const LARGEUR_E: (u32, u32) = (0x0FC1_E149, 0x0FC2_E0BF);
