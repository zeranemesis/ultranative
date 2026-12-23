//! Catalogue GameBanana des mods d'un jeu : liste, fiche, téléchargement, par le `curl.exe` de Windows. Tout ce qui arrive est une
//! donnée : tailles bornées, balises retirées, images et fichiers acceptés seulement de GameBanana. Rien n'est installé sans
//! un geste du joueur.

use n64native::mods::{self, Avance, Fiche};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const SITE: &str = "https://gamebanana.com/";
const IMAGES: &str = "https://images.gamebanana.com/";

/// N64_GAMEBANANA : serveur des essais (http://127.0.0.1:port/) à la place de GameBanana.
fn essai() -> Option<String> {
    std::env::var("N64_GAMEBANANA").ok().filter(|u| u.starts_with("http://127.0.0.1:"))
}

fn api(fin: &str) -> String {
    essai().unwrap_or(SITE.into()) + "apiv11/" + fin
}

/// Adresse acceptée pour un fichier annoncé par le catalogue.
fn permise(u: &str, site: &str) -> bool {
    u.starts_with(site) || essai().is_some_and(|e| u.starts_with(&e))
}

// ---------------------------------------------------------------- réseau

fn curl(url: &str) -> Command {
    let mut c = Command::new(std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join("System32").join("curl.exe")).filter(|c| c.is_file()).unwrap_or("curl".into()));
    // -q : sans les réglages de l'utilisateur ; nom de client neutre, rien sur le joueur ni sur son PC.
    let p = if essai().is_some() { "=http" } else { "=https" };
    c.args(["-q", "-sSL", "--fail", "--proto", p, "--proto-redir", p, "--connect-timeout", "15", "-A", "ultranative"]).arg(url);
    mods::muet(&mut c);
    c
}

/// Petite réponse (liste, fiche, image), de `max` octets au plus.
fn lire(url: &str, max: u64) -> Result<Vec<u8>, String> {
    let mut p = curl(url).args(["--max-time", "30"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("curl : {e}"))?;
    let mut v = Vec::new();
    let lu = p.stdout.take().unwrap().take(max + 1).read_to_end(&mut v);
    if v.len() as u64 > max {
        let _ = p.kill();
    }
    let ok = p.wait().is_ok_and(|s| s.success());
    if !ok || lu.is_err() || v.len() as u64 > max { Err("GameBanana ne répond pas (hors ligne ?)".into()) } else { Ok(v) }
}

fn demander(fin: &str) -> Result<J, String> {
    let v = lire(&api(fin), 4 << 20)?;
    J::lire(&String::from_utf8_lossy(&v)).ok_or("réponse de GameBanana illisible".into())
}

/// Télécharge un fichier de taille connue ; `recu` suit l'avance, `arret` l'interrompt.
fn telecharger(url: &str, vers: &Path, octets: u64, recu: &AtomicU64, arret: &AtomicBool) -> Result<(), String> {
    let mut p = curl(url).args(["--speed-limit", "100", "--speed-time", "30", "-o"]).arg(vers).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| format!("curl : {e}"))?;
    let fini = loop {
        let n = mods::taille(vers);
        recu.store(n, Ordering::Relaxed);
        if arret.load(Ordering::Relaxed) || n > octets {
            let _ = p.kill();
            let _ = p.wait();
            return Err(if n > octets { "le fichier reçu est plus gros qu'annoncé" } else { mods::INTERROMPUE }.into());
        }
        if let Some(s) = p.try_wait().map_err(|e| e.to_string())? {
            break s.success();
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    if fini && mods::taille(vers) == octets { Ok(()) } else { Err("téléchargement incomplet".into()) }
}

// ---------------------------------------------------------------- JSON

#[derive(Debug, PartialEq)]
enum J {
    Nul,
    Nombre(f64),
    Texte(String),
    Liste(Vec<J>),
    Objet(Vec<(String, J)>),
}

impl J {
    fn lire(s: &str) -> Option<J> {
        let mut c = s.chars().peekable();
        let v = J::valeur(&mut c, 0)?;
        J::blancs(&mut c);
        c.next().is_none().then_some(v)
    }
    fn blancs(c: &mut std::iter::Peekable<std::str::Chars>) {
        while c.next_if(|c| c.is_ascii_whitespace()).is_some() {}
    }
    fn valeur(c: &mut std::iter::Peekable<std::str::Chars>, niveau: u32) -> Option<J> {
        J::blancs(c);
        // Une suite « a, b, c » jusqu'à la fermeture.
        fn suite(c: &mut std::iter::Peekable<std::str::Chars>, fin: char, mut un: impl FnMut(&mut std::iter::Peekable<std::str::Chars>) -> Option<()>) -> Option<()> {
            c.next();
            J::blancs(c);
            if c.next_if_eq(&fin).is_some() {
                return Some(());
            }
            loop {
                un(c)?;
                J::blancs(c);
                match c.next()? {
                    ',' => {}
                    x if x == fin => return Some(()),
                    _ => return None,
                }
            }
        }
        match *c.peek()? {
            _ if niveau > 64 => None,
            '{' => {
                let mut v = Vec::new();
                suite(c, '}', |c| {
                    J::blancs(c);
                    let k = J::texte(c)?;
                    J::blancs(c);
                    c.next_if_eq(&':')?;
                    v.push((k, J::valeur(c, niveau + 1)?));
                    Some(())
                })?;
                Some(J::Objet(v))
            }
            '[' => {
                let mut v = Vec::new();
                suite(c, ']', |c| Some(v.push(J::valeur(c, niveau + 1)?)))?;
                Some(J::Liste(v))
            }
            '"' => J::texte(c).map(J::Texte),
            _ => {
                let mut m = String::new();
                while let Some(x) = c.next_if(|x| x.is_ascii_alphanumeric() || "+-.".contains(*x)) {
                    m.push(x);
                }
                match &m[..] {
                    "null" | "false" => Some(J::Nul),
                    "true" => Some(J::Nombre(1.0)),
                    m => m.parse().ok().map(J::Nombre),
                }
            }
        }
    }
    fn texte(c: &mut std::iter::Peekable<std::str::Chars>) -> Option<String> {
        c.next_if_eq(&'"')?;
        let mut s: Vec<u16> = Vec::new();
        loop {
            let x = match c.next()? {
                '"' => return Some(String::from_utf16_lossy(&s)),
                '\\' => match c.next()? {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'b' | 'f' => ' ',
                    'u' => {
                        let h: String = (0..4).map_while(|_| c.next()).collect();
                        s.push(u16::from_str_radix(&h, 16).ok()?);
                        continue;
                    }
                    x => x,
                },
                x => x,
            };
            s.extend(x.encode_utf16(&mut [0; 2]).iter());
        }
    }
    /// Champ d'un objet ; `Nul` s'il n'y est pas.
    fn champ(&self, k: &str) -> &J {
        let J::Objet(v) = self else { return &J::Nul };
        v.iter().find(|x| x.0 == k).map_or(&J::Nul, |x| &x.1)
    }
    fn liste(&self) -> &[J] {
        if let J::Liste(v) = self { v } else { &[] }
    }
    fn t(&self) -> &str {
        if let J::Texte(s) = self { s } else { "" }
    }
    fn n(&self) -> u64 {
        if let J::Nombre(n) = self { *n as u64 } else { 0 }
    }
    fn nom(&self, k: &str) -> String {
        mods::propre(self.champ(k).t(), 200)
    }
}

/// Texte d'une description en HTML : retours à la ligne gardés, balises et entités retirées.
fn sans_balises(h: &str) -> String {
    let (mut s, mut reste) = (String::new(), h);
    while let Some(i) = reste.find('<') {
        s += &reste[..i];
        let Some(j) = reste[i..].find('>') else { break };
        let b = reste[i + 1..i + j].to_lowercase();
        let nom: String = b.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        match &nom[..] {
            "li" if !b.starts_with('/') => s += "\n• ",
            "br" | "p" | "div" | "h1" | "h2" | "h3" | "h4" | "ul" | "li" | "tr" => s.push('\n'),
            _ => {}
        }
        reste = &reste[i + j + 1..];
        if matches!(&nom[..], "script" | "style") && !b.starts_with('/') {
            reste = reste.find("</").map_or("", |k| &reste[k..]);
        }
    }
    s += if reste.contains('<') { "" } else { reste };
    for (a, b) in [("&nbsp;", " "), ("\u{A0}", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#039;", "'"), ("&#39;", "'"), ("&amp;", "&")] {
        s = s.replace(a, b);
    }
    let l: Vec<&str> = s.lines().map(str::trim).filter(|l| !l.is_empty() && *l != "•").collect();
    mods::propre(&l.join("\n"), 6000)
}

// ---------------------------------------------------------------- jeu, liste, fiche

/// Mots d'un titre, sans accents ni ponctuation, à comparer sans leur ordre (« GoldenEye 007 », « 007 - GoldenEye »).
fn mots(t: &str) -> std::collections::BTreeSet<String> {
    let t: String = t.to_lowercase().chars().map(|c| match c {
        'à' | 'â' | 'ä' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'î' | 'ï' => 'i',
        'ô' | 'ö' => 'o',
        'ù' | 'û' | 'ü' => 'u',
        c => c,
    }).collect();
    t.split(|c: char| !c.is_ascii_alphanumeric()).filter(|m| !m.is_empty()).map(String::from).collect()
}

/// « Legend of Zelda, The - Ocarina of Time » : « The Legend of Zelda Ocarina of Time » ; nom américain d'un titre européen.
fn usuel(t: &str) -> String {
    let t = t.replace(" - ", " ");
    let t = if t.contains(", The") { format!("The {}", t.replacen(", The", "", 1)) } else { t };
    if t == "Lylat Wars" { "Star Fox 64".into() } else { t }
}

fn encoder(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Page du jeu : mêmes mots, à l'article et au numéro de la console près.
fn page_du_jeu(titre: &str, jeux: &[(u64, String)]) -> Option<(u64, String)> {
    let m = mots(titre);
    let ecart = |n: &str| {
        let e: Vec<String> = m.symmetric_difference(&mots(n)).cloned().collect();
        e.iter().all(|x| matches!(&x[..], "the" | "64" | "n64" | "nintendo" | "007")).then_some(e.len())
    };
    jeux.iter().filter_map(|j| Some((ecart(&j.1)?, j))).min_by_key(|x| x.0).map(|x| x.1.clone())
}

#[derive(Clone, Debug)]
pub struct EnLigne {
    pub id: u64,
    pub nom: String,
    pub detail: String,
}

/// Une page de la liste des mods d'un jeu, les plus téléchargés d'abord : nom du jeu sur GameBanana, mods, et leur nombre.
pub fn liste(titre: &str, page: u32) -> Result<(String, Vec<EnLigne>, u64), String> {
    let t = usuel(titre);
    let r = demander(&format!("Util/Search/Results?_sModelName=Game&_sSearchString={}&_nPage=1", encoder(&t)))?;
    let jeux: Vec<(u64, String)> = r.champ("_aRecords").liste().iter().map(|j| (j.champ("_idRow").n(), j.nom("_sName"))).collect();
    let (id, nom) = page_du_jeu(&t, &jeux).ok_or(format!("« {t} » n'a pas de page de mods sur GameBanana"))?;
    let r = demander(&format!("Mod/Index?_nPage={page}&_nPerpage=30&_aFilters%5BGeneric_Game%5D={id}&_sSort=Generic_MostDownloaded"))?;
    let v = r.champ("_aRecords").liste().iter().filter(|m| m.champ("_bHasFiles") != &J::Nul && m.champ("_bIsObsolete") == &J::Nul);
    let v = v.map(|m| EnLigne { id: m.champ("_idRow").n(), nom: m.nom("_sName"), detail: [m.champ("_aRootCategory").nom("_sName"), m.champ("_aSubmitter").nom("_sName")].join(" · ") });
    Ok((nom, v.collect(), r.champ("_aMetadata").champ("_nRecordCount").n()))
}

/// Ce qu'il faut savoir avant d'installer. `image` : octets PNG ou JPEG, à décoder hors du fil d'affichage.
#[derive(Clone, Default)]
pub struct Details {
    pub fiche: Fiche,
    pub image: Vec<u8>,
    /// Nom, taille et adresse du fichier, ou pourquoi aucun ne convient.
    pub fichier: Option<(String, u64, String)>,
}

pub fn details(id: u64) -> Result<Details, String> {
    let r = demander(&format!("Mod/{id}?_csvProperties=_sName,_sVersion,_sDescription,_sText,_aSubmitter,_aPreviewMedia,_aFiles"))?;
    let description = [sans_balises(r.champ("_sDescription").t()), sans_balises(r.champ("_sText").t())].join("\n\n").trim().to_string();
    let fiche = Fiche { nom: r.nom("_sName"), auteur: r.champ("_aSubmitter").nom("_sName"), version: r.nom("_sVersion"), description, image: None };
    let image = r.champ("_aPreviewMedia").champ("_aImages").liste().first().map(|i| {
        let f = ["_sFile800", "_sFile530", "_sFile"].iter().map(|k| i.champ(k).t()).find(|f| !f.is_empty()).unwrap_or_default();
        format!("{}/{f}", i.champ("_sBaseUrl").t())
    });
    let image = image.filter(|u| permise(u, IMAGES)).and_then(|u| lire(&u, mods::IMAGE_MAX).ok()).unwrap_or_default();
    // shortcut: le premier fichier convenable (le plus récent), à remplacer par un choix si des mods utiles en proposent plusieurs.
    let fichier = r.champ("_aFiles").liste().iter().find_map(|f| {
        let (nom, url) = (f.nom("_sFile"), f.champ("_sDownloadUrl").t());
        let ext = nom.rsplit_once('.')?.1.to_lowercase();
        let sain = f.champ("_sAnalysisResult").t() == "ok" && f.champ("_bContainsExe") == &J::Nul;
        (sain && permise(url, SITE) && (matches!(&ext[..], "zip" | "7z") || mods::CORRECTIFS.contains(&&ext[..]))).then(|| (nom, f.champ("_nFilesize").n(), url.to_string()))
    });
    Ok(Details { fiche, image, fichier })
}

/// Télécharge et installe un mod choisi par le joueur. L'archive est effacée ensuite ; un échec ne laisse rien.
pub fn installer(dir: &Path, d: &Details, recu: &AtomicU64, avance: &Avance) -> Result<Vec<String>, String> {
    let (nom, octets, url) = d.fichier.as_ref().ok_or("ce mod n'a pas de fichier installable")?;
    // L'archive, puis au moins autant une fois ouverte (la taille exacte est vérifiée à l'ouverture).
    mods::place(dir, octets.saturating_mul(2))?;
    let t = mods::Travail::new(dir)?;
    let nom: String = nom.chars().map(|c| if c.is_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    let archive = t.0.join(nom.trim_start_matches('.'));
    telecharger(url, &archive, *octets, recu, &avance.arret)?;
    let mut f = d.fiche.clone();
    if !d.image.is_empty() {
        let i = t.0.join(".image");
        std::fs::write(&i, &d.image).map_err(|e| e.to_string())?;
        f.image = Some(i);
    }
    mods::installer(dir, &archive, &f, avance)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json() {
        let j = J::lire(r#" {"a":[1,-2.5e1,true,false,null,{}],"b":"\u00e9\ud83d\ude00\n\"","c":{"d":[]}} "#).unwrap();
        assert_eq!(j.champ("a").liste(), [J::Nombre(1.0), J::Nombre(-25.0), J::Nombre(1.0), J::Nul, J::Nul, J::Objet(vec![])]);
        assert_eq!(j.champ("b").t(), "é😀\n\"");
        for f in ["", "{", "[1,", "{\"a\"}", "\"abc", "[1]x", "\"\\u12", &"[".repeat(5000)] {
            assert_eq!(J::lire(f), None, "{f:.20}");
        }
    }

    #[test]
    #[ignore = "lit des listes publiques sur GameBanana"]
    fn en_ligne() {
        for t in std::env::var("N64_TITRES").unwrap_or("Super Mario 64".into()).split(';') {
            println!("{t} -> {:?}", liste(t, 1).map(|(n, v, c)| (n, c, v.iter().take(2).map(|l| l.nom.clone()).collect::<Vec<_>>())));
        }
    }

    #[test]
    fn textes() {
        assert_eq!(sans_balises("<p>Un &amp; deux<br>trois</p><ul><li>x</li></ul><script>alert(1)</script>fin <b"), "Un & deux\ntrois\n• x\nfin");
        let jeux = [(1, "Super Mario 64 DS"), (2, "Super Mario 64"), (3, "GoldenEye 007"), (4, "The Legend of Zelda: Ocarina of Time 3D"), (5, "The Legend of Zelda: Ocarina of Time"), (6, "Mario Golf: Super Rush")].map(|(i, n)| (i, n.to_string()));
        let id = |t: &str| page_du_jeu(&usuel(t), &jeux).map(|j| j.0);
        assert_eq!([id("Super Mario 64"), id("007 - GoldenEye"), id("Legend of Zelda, The - Ocarina of Time"), id("Mario Golf")], [Some(2), Some(3), Some(5), None]);
        assert_eq!(encoder("É a&b"), "%C3%89%20a%26b");
    }
}
