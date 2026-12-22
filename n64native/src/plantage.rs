//! Rapport de plantage : ce que le programme faisait quand Windows l'arrête (accès mémoire interdit, pile pleine…).

#[cfg(windows)]
pub fn surveiller() {
    extern "system" {
        fn AddVectoredExceptionHandler(premier: u32, f: extern "system" fn(*const [usize; 2]) -> i32) -> usize;
    }
    /// `p` : EXCEPTION_POINTERS (enregistrement, contexte x64).
    extern "system" fn note(p: *const [usize; 2]) -> i32 {
        let (rec, ctx) = unsafe { ((*p)[0], (*p)[1]) };
        let code = unsafe { *(rec as *const u32) };
        // Accès interdit, instruction illégale, division, pile pleine : les autres exceptions suivent leur cours.
        if !matches!(code, 0xC000_0005 | 0xC000_001D | 0xC000_0094 | 0xC000_00FD) {
            return 0;
        }
        let lire = |a: usize| unsafe { *(a as *const usize) };
        let (genre, adresse) = (lire(rec + 0x20), lire(rec + 0x28));
        let (rip, rsp) = (lire(ctx + 0xF8), lire(ctx + 0x98));
        let base = surveiller as *const () as usize;
        eprintln!("[plantage] {code:08x} rip {rip:x} (moteur {:+x}) rsp {rsp:x} accès {genre} à {adresse:x}", rip as isize - base as isize);
        if let Some(h) = crate::hote() {
            let c = &h.cpu;
            eprintln!("[plantage] image {} ra {:08x} sp {:08x} appels {}/{} : {}", h.frame, c.r[31] as u32, c.r[29] as u32, c.ssn, c.sscap, n64rt::derniers_appels(c));
        }
        0
    }
    unsafe { AddVectoredExceptionHandler(1, note) };
}

#[cfg(not(windows))]
pub fn surveiller() {}
