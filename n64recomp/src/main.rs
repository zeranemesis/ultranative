//! n64recomp info <rom>
//! n64recomp build <rom> <dossier-du-jeu> : analyse et compilation (mesure de durée et de taille).
//! Le moteur fait la même chose au lancement d'un jeu ; cet outil sert aux essais.

use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = match a.get(1).map(|s| s.as_str()) {
        Some("info") if a.len() == 3 => info(&a[2]),
        Some("build") if a.len() == 4 => build(&a[2], Path::new(&a[3])),
        _ => Err("usage : n64recomp info <rom> | build <rom> <dossier>".into()),
    };
    if let Err(e) = r {
        eprintln!("erreur : {e}");
        std::process::exit(1);
    }
}

fn info(path: &str) -> Result<(), String> {
    let r = n64recomp::rom::Rom::load(path)?;
    println!("{} [{}] entrée {:#010x} ({} Mo)", r.name, r.code, r.entry, r.data.len() >> 20);
    let b = n64recomp::rom::blocs(&r.data);
    println!("{} blocs de code dans la cartouche ({} Ko)", b.len(), b.iter().map(|x| x.1 as usize).sum::<usize>() >> 10);
    if std::env::var_os("N64_BLOCS").is_some() {
        for (a, l, v) in b {
            println!("  rom {a:07x} +{l:#x} -> {v:08x}");
        }
    }
    Ok(())
}

fn build(path: &str, dir: &Path) -> Result<(), String> {
    let t0 = std::time::Instant::now();
    let rom = n64recomp::rom::Rom::load(path)?;
    let mut p = n64recomp::analyse(&rom, dir)?;
    while !p.file.is_empty() {
        p.travailler(std::time::Duration::from_secs(60));
    }
    let t1 = t0.elapsed();
    // N64_OU=adresse : où se trouve cette adresse dans les régions découvertes (diagnostic).
    if let Some(a) = std::env::var("N64_OU").ok().and_then(|s| u32::from_str_radix(&s, 16).ok()) {
        for (i, im) in p.images.iter().enumerate() {
            eprintln!("image {i} {} : mot {:?}", im.name, im.word(a).map(|w| format!("{w:08x}")));
        }
        for (i, r) in p.regions.iter().enumerate().filter(|(_, r)| r.insns.contains(&a) || r.labels.contains(&a) || r.bad.contains(&a)) {
            eprintln!("région {i} image {} début {:08x} : instr {} étiquette {} mauvaise {} ({} instructions, {} étiquettes)", r.image, r.first(), r.insns.contains(&a), r.labels.contains(&a), r.bad.contains(&a), r.insns.len(), r.labels.len());
        }
    }
    let m = n64recomp::compile(&p)?;
    let t2 = t0.elapsed();
    eprintln!(
        "{} : {} régions, {} instructions, analyse {:.2} s, compilation {:.2} s, code {:.2} Mo ({:.1} octets par instruction)",
        rom.name,
        m.regions.len(),
        m.instructions,
        t1.as_secs_f32(),
        (t2 - t1).as_secs_f32(),
        m.code.len() as f32 / 1048576.0,
        m.code.len() as f32 / m.instructions.max(1) as f32
    );
    Ok(())
}
