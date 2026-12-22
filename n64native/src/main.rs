//! n64native : lance un jeu ; son code est recompilé au lancement (voir `charge`).
//! n64native <rom> [--dir dossier] [--frames n] [--headless] [--log]
//! Outil de développement : la version livrée est `ultranative`, qui contient ce même moteur.

fn main() {
    n64native::principal(&std::env::args().collect::<Vec<_>>());
}
