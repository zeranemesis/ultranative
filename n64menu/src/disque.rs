//! Espace disque : ce que prend chaque jeu (code préparé, mods, sauvegardes, vignette), et le ménage. Une sauvegarde n'est
//! jamais touchée par un ménage : elle ne s'efface qu'à part.

use crate::bib::{lire_kv, nom};
use n64native::mods;
use std::path::{Path, PathBuf};

#[derive(Clone, Default, Debug)]
pub struct Ligne {
    pub titre: String,
    pub detail: String,
    /// Dossier du jeu (préparé), et dossier de ses mods.
    pub dir: PathBuf,
    pub mods: PathBuf,
    pub prepare: u64,
    pub vignette: u64,
    pub sauvegardes: u64,
    pub place_mods: u64,
    /// La ROM n'est plus dans les dossiers du joueur, ou ce correctif n'est plus actif.
    pub reste: bool,
}

impl Ligne {
    pub fn total(&self) -> u64 {
        self.prepare + self.vignette + self.sauvegardes + self.place_mods
    }
}

/// Ce que le jeu ne sait pas refaire tout seul : la sauvegarde (Controller Pak et états instantanés compris), les réglages, l'origine du dossier.
fn sauvegarde(f: &str) -> bool {
    f.starts_with("save.") || f.starts_with("pak") || f == "etats"
}
fn garde(f: &str) -> bool {
    sauvegarde(f) || matches!(f, "reglages.txt" | mods::ROM)
}

fn contenu(dir: &Path) -> Vec<(String, PathBuf)> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| Some((e.file_name().into_string().ok()?, e.path()))).collect()
}

/// Une ligne par dossier de jeu, les plus gros d'abord. `jeux` : dossier, dossier des mods, titre et détail des jeux présents.
pub fn mesurer(racine: &Path, mods: &Path, jeux: &[(PathBuf, PathBuf, String, String)]) -> Vec<Ligne> {
    let mut v: Vec<Ligne> = Vec::new();
    for (nom_dir, dir) in contenu(&racine.join("jeux")).into_iter().filter(|(_, d)| d.is_dir()) {
        let mut l = Ligne { mods: mods.join(&nom_dir), dir, reste: true, ..Default::default() };
        for (f, p) in contenu(&l.dir) {
            let t = mods::taille(&p);
            match &f[..] {
                "vignette.bin" => l.vignette += t,
                f if sauvegarde(f) => l.sauvegardes += t,
                f if garde(f) => {}
                _ => l.prepare += t,
            }
        }
        let rom = lire_kv(&l.dir.join(mods::ROM));
        if let Some(f) = rom.get("fichiers") {
            (l.titre, l.detail) = nom(Path::new(f.split('/').next().unwrap_or_default()));
        }
        if let Some(c) = rom.get("correctifs").filter(|c| !c.is_empty()) {
            l.detail = format!("avec {c}");
        }
        v.push(l);
    }
    for (nom_dir, dir) in contenu(mods).into_iter().filter(|(n, d)| d.is_dir() && !n.starts_with('.')) {
        let k = v.iter().position(|l| l.mods == dir).unwrap_or_else(|| {
            v.push(Ligne { mods: dir.clone(), dir: racine.join("jeux").join(&nom_dir), reste: true, ..Default::default() });
            v.len() - 1
        });
        v[k].place_mods = mods::taille(&dir);
    }
    for l in &mut v {
        // Le jeu lancé dans ce dossier, sinon celui d'origine d'un jeu qui a des correctifs actifs.
        let trouve = jeux.iter().find(|j| j.0 == l.dir).or_else(|| jeux.iter().find(|j| j.1 == l.mods));
        if let Some((_, _, titre, detail)) = trouve {
            (l.titre, l.reste) = (titre.clone(), false);
            if l.detail.is_empty() {
                l.detail = detail.clone();
            }
        }
        if l.titre.is_empty() {
            l.titre = l.dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        }
    }
    v.retain(|l| l.total() > 0);
    v.sort_by_key(|l| std::cmp::Reverse(l.total()));
    v
}

/// Efface ce qui se refait (code préparé ; vignette aussi pour un reste). Le jeu ne sera préparé à nouveau que pour jouer.
/// Un dossier où il n'y a pas de sauvegarde à garder part en entier s'il est un reste.
pub fn effacer_prepare(dir: &Path, reste: bool) -> Result<(), String> {
    let l = contenu(dir);
    if reste && !l.iter().any(|(f, _)| sauvegarde(f)) {
        return if dir.is_dir() { std::fs::remove_dir_all(dir).map_err(|e| e.to_string()) } else { Ok(()) };
    }
    for (_, p) in l.iter().filter(|(f, _)| !garde(f) && (reste || f != "vignette.bin")) {
        if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) }.map_err(|e| e.to_string())?;
    }
    std::fs::write(dir.join("etat.txt"), crate::prep::EFFACE).map_err(|e| e.to_string())
}

/// Sauvegardes d'un jeu, à la corbeille si possible : seulement sur demande du joueur.
pub fn effacer_sauvegardes(dir: &Path) -> Result<(), String> {
    contenu(dir).iter().filter(|(f, _)| sauvegarde(f)).try_for_each(|(_, p)| mods::jeter(p))
}

/// Jeux corrigés dont les correctifs ne sont plus actifs : leur code préparé ne s'accumule pas, leur sauvegarde reste.
pub fn alleger(jeux: &Path, actifs: &[&str]) {
    for (n, d) in contenu(jeux) {
        if !actifs.contains(&&n[..]) && lire_kv(&d.join(mods::ROM)).get("correctifs").is_some_and(|c| !c.is_empty()) {
            let _ = effacer_prepare(&d, true);
        }
    }
}

const DOSSIER: &str = "ultranative-mods";

/// Met les mods dans un autre dossier. Ils n'y sont qu'une fois tous copiés ; les anciens ne partent qu'après, un par un : ce qui
/// n'a pas été copié (raccourci) ou ne peut pas partir (fichier ouvert) reste dans l'ancien, rendu en second.
pub fn deplacer(de: &Path, vers: &Path) -> Result<(PathBuf, Option<PathBuf>), String> {
    let e = |e: std::io::Error| e.to_string();
    if !vers.is_absolute() || !vers.is_dir() {
        return Err("ce dossier n'existe pas".into());
    }
    let (cible, partiel) = (vers.join(DOSSIER), vers.join(format!("{DOSSIER}.copie")));
    if cible.exists() || vers.starts_with(de) {
        return Err(format!("« {} » existe déjà, ou est dans l'ancien dossier", cible.display()));
    }
    if !de.exists() {
        std::fs::create_dir_all(&cible).map_err(e)?;
        return Ok((cible, None));
    }
    if std::fs::rename(de, &cible).is_ok() {
        return Ok((cible, None));
    }
    let fichiers = mods::parcourir(de);
    mods::place(vers, mods::taille(de))?;
    let _ = std::fs::remove_dir_all(&partiel);
    let copie = || -> Result<(), String> {
        std::fs::create_dir_all(&partiel).map_err(e)?;
        for f in &fichiers {
            let c = partiel.join(f.strip_prefix(de).map_err(|e| e.to_string())?);
            std::fs::create_dir_all(c.parent().unwrap()).map_err(e)?;
            if std::fs::copy(f, &c).map_err(e)? != mods::taille(f) {
                return Err(format!("« {} » n'a pas été copié en entier", f.display()));
            }
        }
        std::fs::rename(&partiel, &cible).map_err(e)
    };
    if let Err(e) = copie() {
        let _ = std::fs::remove_dir_all(&partiel);
        return Err(e);
    }
    for f in &fichiers {
        let _ = std::fs::remove_file(f);
    }
    vider(de);
    Ok((cible, de.exists().then(|| de.to_path_buf())))
}

/// Efface les dossiers vides, du plus enfoui au premier.
fn vider(d: &Path) {
    for e in std::fs::read_dir(d).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
        vider(&e.path());
    }
    let _ = std::fs::remove_dir(d);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menage() {
        let r = std::env::current_exe().unwrap().with_file_name(format!("essai-disque-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        let ecrire = |f: &str, n: usize| {
            std::fs::create_dir_all(r.join(f).parent().unwrap()).unwrap();
            std::fs::write(r.join(f), vec![b'a'; n]).unwrap();
        };
        for (d, n) in [("aaaa00", 1000), ("aaaa00-1", 3000), ("bbbb00", 200), ("cccc00", 50)] {
            ecrire(&format!("jeux/{d}/images/x.img"), n);
            ecrire(&format!("jeux/{d}/etat.txt"), 6);
            if d != "cccc00" {
                ecrire(&format!("jeux/{d}/save.eep"), 7);
                ecrire(&format!("jeux/{d}/reglages.txt"), 1);
            }
        }
        mods::marquer(&r.join("jeux/aaaa00-1"), "1", "Le Jeu (Europe).z64/9", &[]);
        std::fs::write(r.join("jeux/aaaa00-1/rom.txt"), "empreinte=1\nfichiers=Le Jeu (Europe).z64/9/m.ips/3\ncorrectifs=m\n").unwrap();
        ecrire("mods/aaaa00/m.ips", 500);
        ecrire("jeux/bbbb00/etats/etat-1.bin", 40);
        let (jeu, m) = (r.join("jeux/aaaa00"), r.join("mods"));
        let liste = [(jeu.clone(), m.join("aaaa00"), "Le Jeu".to_string(), "Europe".to_string())];
        let v = mesurer(&r, &m, &liste);
        let vu: Vec<_> = v.iter().map(|l| (&l.titre[..], &l.detail[..], l.sauvegardes, l.place_mods, l.reste)).collect();
        assert_eq!(vu, [("Le Jeu", "avec m", 7, 0, true), ("Le Jeu", "Europe", 7, 500, false), ("bbbb00", "", 47, 0, true), ("cccc00", "", 0, 0, true)]);

        // Correctif coupé : son code préparé part, sa sauvegarde reste ; un jeu présent n'est pas touché.
        alleger(&r.join("jeux"), &["aaaa00"]);
        assert!(!r.join("jeux/aaaa00-1/images").exists() && r.join("jeux/aaaa00-1/save.eep").exists() && jeu.join("images").exists());
        effacer_prepare(&jeu, false).unwrap();
        assert!(!jeu.join("images").exists() && jeu.join("save.eep").exists() && jeu.join("reglages.txt").exists());
        assert!(crate::prep::etat_disque(&jeu) == crate::prep::Etat::Efface);
        effacer_prepare(&r.join("jeux/bbbb00"), true).unwrap();
        assert!(r.join("jeux/bbbb00/etats/etat-1.bin").exists() && !r.join("jeux/bbbb00/images").exists());
        effacer_prepare(&r.join("jeux/cccc00"), true).unwrap();
        assert!(!r.join("jeux/cccc00").exists());

        std::fs::create_dir_all(r.join("autre disque")).unwrap();
        let (c, reste) = deplacer(&m, &r.join("autre disque")).unwrap();
        assert!(reste.is_none() && c.join("aaaa00/m.ips").exists() && !m.exists() && deplacer(&c, &r.join("absent")).is_err() && deplacer(&c, &c).is_err());

        // Un fichier ouvert empêche de renommer le dossier, comme un autre disque : tout est copié, aussi enfoui soit-il.
        let profond = format!("aaaa00/Pack/{}t.png", "x/".repeat(20));
        std::fs::create_dir_all(c.join(&profond).parent().unwrap()).unwrap();
        std::fs::write(c.join(&profond), "x").unwrap();
        std::fs::create_dir_all(r.join("encore")).unwrap();
        let ouvert = std::fs::File::open(c.join("aaaa00/m.ips")).unwrap();
        let d = deplacer(&c, &r.join("encore")).unwrap().0;
        drop(ouvert);
        assert!(d.join(&profond).exists() && d.join("aaaa00/m.ips").exists() && !c.join(&profond).exists());
        std::fs::remove_dir_all(&r).unwrap();
    }
}
