# ultranative

Tes jeux Nintendo 64 **recompilés en natif** pour PC Windows, dans un seul lanceur. Écrit en Rust.

Le code de la cartouche (MIPS) est traduit en code machine x86-64 : il n'y a pas d'interpréteur du processeur.
L'image est dessinée par la carte graphique (Direct3D 12 ou Vulkan), dans une définition plus élevée que celle de la console.

**ultranative ne contient aucun jeu**, aucune donnée de cartouche et aucun code Nintendo : il te faut tes propres copies.

## Démarrer

1. Télécharge `ultranative-0.2.0-windows-x64.zip` dans les [Releases](https://github.com/zeranemesis/ultranative/releases) et décompresse-le.
2. Copie tes cartouches sauvegardées (`.z64`, `.n64`, `.v64`) dans le dossier `jeux`.
3. Lance `ultranative.exe`, attends que le jeu soit prêt, et joue. **Échap** ouvre le menu, **F11** passe en plein écran.

Le programme n'est pas signé : Windows peut demander une confirmation. Il faut Windows 64 bits et une carte graphique
compatible Direct3D 12 ou Vulkan. Les sauvegardes sont dans `%LOCALAPPDATA%\n64native`.

## Réglages

Définition interne, écran large, filtrage des textures (celui de la console, lissé ou net), Rumble Pak, plein écran.
Clavier ou manette.

## État

C'est une version jeune. Sur 324 cartouches essayées, 297 passent un essai automatique d'une demi-minute sans défaut
détecté : elles démarrent, affichent, répondent et ne s'arrêtent pas. **Ce n'est pas une garantie sur tout le jeu** : peu de
jeux ont été visités en entier, et aucune comparaison avec une vraie console n'a été faite.

Connu et pas encore corrigé :

- un arrêt imprévu, rare et aléatoire : sauvegarde souvent ;
- 27 jeux avec un défaut détecté (écran noir, arrêt, image figée ou trop de calcul), dont ceux dont le microcode graphique
  n'est pas encore reconnu : Star Wars Rogue Squadron, Battle for Naboo, Indiana Jones, World Driver Championship… ;
- Wave Race 64 : décor cassé ;
- pas d'affichage à 144 images par seconde.

## Compiler

```
cargo build --release -p n64menu
```

| Dossier | Contenu |
|---|---|
| `n64recomp` | Recompilateur : découverte du code MIPS et traduction avec Cranelift |
| `n64rt` | Ce dont le code traduit a besoin pour s'exécuter |
| `n64native` | Moteur : graphismes, son, vidéo, cartouche, sauvegardes, manettes |
| `n64menu` | Lanceur ; contient aussi le moteur (`--moteur`) |

## Licence

[GNU GPL version 3](LICENSE) ou ultérieure. Le son est porté de
[mupen64plus-rsp-hle](https://github.com/mupen64plus/mupen64plus-rsp-hle), et le code de
[GLideN64](https://github.com/gonetz/GLideN64) a servi de documentation pour des microcodes graphiques. Les licences des
bibliothèques sont dans [LICENCES.txt](LICENCES.txt).

Nintendo 64 est une marque de Nintendo. ultranative n'est ni affilié à Nintendo ni approuvé par Nintendo.
