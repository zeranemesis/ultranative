# ultranative

Tes jeux Nintendo 64 **recompilés en natif** pour PC Windows, dans un seul lanceur. Écrit en Rust.

Le code de la cartouche (MIPS) est traduit en code machine x86-64 : il n'y a pas d'interpréteur du processeur.
L'image est dessinée par la carte graphique (Vulkan, Direct3D 12 ou OpenGL), dans une définition plus élevée que celle de la console.

**ultranative ne contient aucun jeu**, aucune donnée de cartouche et aucun code Nintendo : il te faut tes propres copies.

## Démarrer

1. Télécharge `ultranative-0.3.0-windows-x64.zip` dans les [Releases](https://github.com/zeranemesis/ultranative/releases) et décompresse-le.
2. Copie tes cartouches sauvegardées (`.z64`, `.n64`, `.v64`) dans le dossier `jeux`.
3. Lance `ultranative.exe`, attends que le jeu soit prêt, et joue. **Échap** ouvre le menu, **F11** passe en plein écran.

Le programme n'est pas signé : Windows peut demander une confirmation. Rien d'autre à installer : il faut Windows 64 bits et une carte graphique
compatible Vulkan, Direct3D 12 ou OpenGL 3.3. Les sauvegardes sont dans `%LOCALAPPDATA%\n64native`.

## Pendant le jeu

- **États instantanés** : six places par jeu, dans le menu pause ; **F5** sauve et **F7** charge dans la dernière place choisie.
  Charger un état ne touche pas à la sauvegarde du jeu lui-même.
- **Réglages** : définition interne, 4:3 ou 16:9, filtrage des textures (celui de la console, lissé ou net), Rumble Pak, plein écran.
- Clavier ou manette.

## Mods

La page Mods de chaque jeu installe et active des correctifs (`.bps`, `.ips`, `.ups`, `.xdelta`), des jeux modifiés complets, des packs de
textures (dossier ou zip de PNG aux noms « Rice ») et des codes GameShark, avec image, description et taille. Un jeu modifié a son propre dossier
et ses propres sauvegardes. La page « Espace disque » montre et libère la place occupée. Les mods faits seulement pour émulateur peuvent ne pas
marcher ; les packs `.hts` et `.htc` ne sont pas lus.

## État

C'est une version jeune. Sur 324 cartouches essayées, 321 passent un essai automatique d'une demi-minute sans défaut détecté : elles
démarrent, affichent, répondent et ne s'arrêtent pas. **Ce n'est pas une garantie sur tout le jeu.** Seuls Super Mario 64, Diddy Kong Racing,
Lylat Wars et Mario Kart 64 ont été visités zone par zone, et aucune comparaison avec une vraie console n'a été faite.

Connu et pas encore corrigé :

- Mia Hamm Soccer 64 reste noir, NHL Breakaway 98 se fige, Micro Machines 64 Turbo s'arrête au départ d'une course ;
- Banjo-Tooie s'arrête parfois une à deux secondes la première fois qu'une scène apparaît ;
- pas de voix dans Banjo-Tooie, Jet Force Gemini, Perfect Dark et Conker's Bad Fur Day ;
- en 16:9, bords vides ou décor qui apparaît tard dans certains jeux ;
- pas d'affichage à 144 images par seconde.

## Compiler

```
cargo build --profile livraison -p n64menu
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
