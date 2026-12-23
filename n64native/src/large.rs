//! Écran large, jeu par jeu : ce que le jeu lui-même limite au cadre 4:3 (objets éliminés dès qu'ils sortent de
//! l'image, champ d'étoiles, panoramas). Rien n'est touché en 4:3.

use crate::Host;

/// (adresse, mot du jeu, mot en 16:9), posé seulement là où le mot du jeu est bien présent.
type Mots = [(u32, u32, u32)];

const LUI: u32 = 0x3C01_0000;
/// Demi-largeurs du champ de vision par unité de profondeur : 0,5 en 4:3 (0x3F00), 0,667 en 16:9 (0x3F2B).
const DEMI: (u32, u32) = (LUI | 0x3F00, LUI | 0x3F2B);

/// Lylat Wars (Europe) : pentes du cône de vision de chaque famille d'objets (fox_edisplay, fox_enmy, fox_beam, Fortuna).
#[rustfmt::skip]
const LYLAT: &Mots = &[
    (0x0003_8FBC, DEMI.0, DEMI.1), (0x0003_9AD8, DEMI.0, DEMI.1),   // tirs
    (0x0005_DD3C, DEMI.0, DEMI.1), (0x0005_DF30, DEMI.0, DEMI.1),   // décor en vol libre
    (0x000D_76B8, 0x3F33_3333, 0x3F6E_EEEF),
    (0x0005_E320, DEMI.0, DEMI.1),                                  // boss
    (0x000D_76D0, 0x3F66_6666, 0x3F99_999A), (0x000D_76DC, 0x3F33_3333, 0x3F6E_EEEF),
    (0x0005_E6A0, DEMI.0, DEMI.1), (0x0005_E8B4, DEMI.0, DEMI.1),   // effets, bonus
    (0x0005_F388, DEMI.0, DEMI.1),                                  // ennemis en vol libre
    (0x000D_773C, 0x3ECC_CCCD, 0x3F08_8889), (0x000D_7748, 0x3F66_6666, 0x3F99_999A),
    (0x000D_7768, 0x3ECC_CCCD, 0x3F08_8889),
    (0x0006_1138, DEMI.0, DEMI.1), (0x0006_12A8, DEMI.0, DEMI.1),   // apparition des objets
    (0x001A_35F0, 0x3F33_3333, 0x3F6E_EEEF),                        // Fortuna
];

fn lylat(h: &Host) -> bool {
    h.mem.rom.get(15).is_some_and(|&w| w >> 8 == u32::from_be_bytes(*b"\0FXP"))
}

/// À chaque image : pose les mots du 16:9, ou remet ceux du jeu.
pub fn mots(h: &mut Host) {
    let large = crate::retouches::large();
    if !lylat(h) || !crate::retouches::posees(large) {
        return;
    }
    for &(a, jeu, seize) in LYLAT {
        let (de, vers) = if large { (jeu, seize) } else { (seize, jeu) };
        if h.mem.r32(a) == de {
            h.mem.w32(a, vers);
            h.mem.touch(a, 4);
        }
    }
}

/// Champ d'étoiles de Lylat Wars : le jeu ne dessine que les étoiles tombées dans le 4:3 (mosaïque de 480x360, tournée
/// avec le roulis). Rend celles des deux côtés, sur les lignes `y0..=y1` que le jeu vient de remplir : (x, y, couleur).
pub fn etoiles(h: &Host, y0: f32, y1: f32) -> Vec<(f32, f32, u32)> {
    let r = |a: u32| h.mem.r32(a & 0x7F_FFFC);
    let f = |a: u32| f32::from_bits(r(a));
    let n = if r(0x17_999C) == 7 { 1000 } else { r(0x17_A578).min(1000) };
    let (dx, dy, (sin, cos)) = (f(0x17_A588), f(0x17_A58C), f(0x17_A590).sin_cos());
    let (px, py, pc) = (r(0x17_A3F0), r(0x17_A3F8), r(0x17_A400));
    // Les huit mosaïques voisines, décalées d'une largeur ou d'une hauteur dans le repère tourné, et celle du jeu.
    let mosaique: [(f32, f32); 9] = std::array::from_fn(|k| {
        let (a, b) = (480.0 * (k / 3) as f32 - 480.0, 360.0 * (k % 3) as f32 - 360.0);
        (cos * a + sin * b, cos * b - sin * a)
    });
    let mut v = Vec::new();
    for k in 0..n {
        let (x, y) = ((f(px + 4 * k) + dx + 80.0).rem_euclid(480.0) - 240.0, (f(py + 4 * k) + dy + 60.0).rem_euclid(360.0) - 180.0);
        let (x, y) = (cos * x + sin * y + 160.0, cos * y - sin * x + 120.0);
        for (a, b) in mosaique {
            let (x, y) = (x + a, y + b);
            if (-54.0..374.0).contains(&x) && !(0.0..320.0).contains(&x) && (y0..y1 + 1.0).contains(&y) {
                v.push((x.floor(), y.floor(), r(pc + 4 * k)));
            }
        }
    }
    v
}

/// Largeur d'une dalle de panorama (7280 unités, posées tous les 7248 ou 7280).
pub fn dalle(t: f32) -> bool {
    (7200.0..7300.0).contains(&t.abs())
}

/// Marge noire laissée tout autour de l'image, que le cadre du téléviseur cachait : la 3D et les aplats la recouvrent.
/// À n'accorder qu'à un jeu dont tous les écrans ont été vus : sur un écran en 2D, les côtés garderaient l'image d'avant.
pub fn marge(h: &Host) -> f32 {
    if lylat_large(h) { 8.0 } else { 0.0 }
}

/// Fonds d'un seul morceau à la taille du 4:3 : (liste, commande qui choisit la texture, texture, agrandissement du
/// reflet). Un grand agrandissement étire le bord au lieu de le refléter (mur qui porte une inscription).
#[rustfmt::skip]
const FONDS: [(u32, u32, u32, f32); 6] = [
    (0x0C03_A208, 3, 0x0C03_A290, 1.0),     // nuage vert derrière Andross
    (0x0601_0BC0, 0, 0x0601_0C50, 1.0),     // flammes, à la sortie de la base de Venom
    (0x0700_C8B0, 0, 0x0700_C940, 1.0),     // fin du jeu : ciel de Corneria,
    (0x0701_43C0, 0, 0x0701_4540, 40.0),    // mur du général Pepper,
    (0x0701_11D0, 0, 0x0701_23B8, 1.0),     // salle vue de près,
    (0x0701_6540, 0, 0x0701_6658, 1.0),     // coucher de soleil
];

pub fn fond(h: &Host, liste: u32, adresse: u32) -> Option<f32> {
    FONDS.iter().find(|&&(l, k, t, _)| l == liste && lylat(h) && h.mem.r32(adresse + 8 * k + 4) == t).map(|f| f.3)
}

/// Images peintes à la largeur du 4:3, que leur reflet continue : salle de Corneria et coucher de soleil de la fin de Lylat Wars,
/// titre et menus de Mario Kart 64.
pub fn images_peintes(h: &Host) -> bool {
    crate::retouches::large() && (lylat(h) || kart(h))
}

fn kart(h: &Host) -> bool {
    h.mem.rom.get(15).is_some_and(|&w| w >> 8 == u32::from_be_bytes(*b"\0KTE"))
}

/// Images qui entrent par les côtés dans les menus de Mario Kart 64 : elles viennent du bord de l'écran large (voir retouches.rs).
pub fn entrent_du_bord(h: &Host) -> bool {
    crate::retouches::large() && kart(h)
}

/// Étoiles à compléter.
pub fn lylat_large(h: &Host) -> bool {
    lylat(h) && crate::retouches::large()
}
