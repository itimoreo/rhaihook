# RhaiHook

Un scripthook pour GTA VI (Xbox Series, build 1.0.2.1) qui tourne sous
[larp](https://github.com/gamingwithhomie/larp) ou une autre couche de la
famille VIctory. Les scripts s'écrivent en [Rhai](https://rhai.rs/book/), un
langage simple proche du Rust et du JavaScript, et se rechargent tout seuls
quand on les enregistre, même en jeu.

Pas de compilation à faire : un fichier `.asi` et un dossier à poser.

## Installation

1. Copier `RhaiHook.asi` et le dossier `RhaiHook\` dans `Larp\mods\`.
2. (Conseillé) Mettre un `natives.tsv` dans `Larp\mods\RhaiHook\` pour
   appeler les fonctions du jeu par leur nom.
3. Lancer le jeu. `Larp\mods\RhaiHook\RhaiHook.log` dit ce qui se passe ;
   une notification « RhaiHook prêt » apparaît en bas à gauche.

```
Larp\mods\
  RhaiHook.asi
  RhaiHook\
    scripts\            vos scripts .rhai
    scripts-donnees\    ce que les scripts gardent (save_data)
    scripts-coupes.txt  les scripts à ne pas lancer, un nom par ligne
    natives.tsv         les noms des fonctions du jeu
    RhaiHook.log        le journal
```

Avec un fork de larp qui a son propre scripthook, couper celui de larp
(`LARP_SCRIPTS`) pour ne pas avoir deux scripthooks à la fois.

L'affichage (texte, menus, notifications) se voit en mode fenêtré ou
fenêtré sans bordure, pas en plein écran exclusif.

## Le trainer

`scripts	rainer.rhai` est un trainer complet, écrit en Rhai : **F3** au
clavier, **RB + croix gauche** à la manette.

- Joueur : invincible, soigner, armure, endurance et munitions infinies,
  invisible, ignoré par tous, pas de police, effacer la recherche.
- Véhicule : indestructible, réparer, remettre sur ses roues, accélération,
  vitesse max +100 %.
- Monde : heure, figer l'heure, météo (la liste du jeu), ralenti.
- Téléportation : au point de la carte (attend que le sol se charge),
  garder une position, y revenir.
- Argent : ajouter ou retirer de l'argent liquide.

Les options cochées sont gardées d'une partie à l'autre et défaites quand
le script s'arrête. Le fichier se lit et se modifie comme n'importe quel
script : c'est aussi le meilleur exemple de l'API.

## Un script

```rust
// compteur-vitesse.rhai : la vitesse en km/h, en bas à droite.
fn tick() {
    let v = vehicle();
    if v == () { hide(); return; }
    let kmh = (native_float("GET_ENTITY_SPEED", [v]) * 3.6).round().to_int();
    show(`${kmh} km/h`);
}

fn stop() { hide(); }
```

Trois fonctions, toutes facultatives :

| fonction  | quand                                                        |
|-----------|--------------------------------------------------------------|
| `start()` | une fois, au démarrage du script                             |
| `tick()`  | à chaque image du jeu                                        |
| `stop()`  | quand le script est coupé, relu ou en erreur : défaire ici ce qu'il a changé |

Ce qui doit durer d'un appel à l'autre se range dans `this` :
`fn start() { this.n = 0; }`, `fn tick() { this.n += 1; }`.

Un script en erreur s'arrête (notification, détail dans le journal) jusqu'à
ce que son fichier change. Une boucle sans fin est arrêtée elle aussi.

## Ce que les scripts peuvent appeler

### Les fonctions du jeu (natives)

| appel | résultat |
|---|---|
| `native(nom, [args])` | rien |
| `native_int`, `native_float`, `native_bool`, `native_hash` | un nombre, vrai/faux, un hash |
| `native_entity` | une entité (personnage, véhicule, objet) |
| `native_vec3` | une position `vec3(x, y, z)` |
| `native_text` | un texte |
| `native_raw` | les 4 mots du résultat, bruts (pour découvrir une native) |
| `native_exists(nom)` | si la native existe dans ce jeu |

`nom` : le nom de `natives.tsv` (avec ou sans `_` devant) ou le hash
`"0x..."`. Un nom porté par plusieurs fonctions est refusé : donner son hash.
Les arguments : entiers, décimaux, `true`/`false`, entités, `vec3`, textes,
`pointer(x)` pour une native qui attend l'adresse d'un handle, `()` pour 0.

Une native qui écrit son résultat à une adresse reçoit un tampon `out()`,
relu après l'appel : `o.float()`, `o.int()`, `o.bool()`, `o.vec3()`,
`o.entity()`, `o.float(i)` / `o.int(i)` (la i-ème case de 4 octets),
`o.word(i)` (8 octets).

```rust
let z = out();
let normale = out();
if native_bool("GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD", [vec3(x, y, 1000.0), z, normale]) {
    log(`sol à ${z.float()}`);
}
```
Une entité et une position prennent chacune deux cases dans GTA VI :
RhaiHook s'en charge.

Une native qui fait une faute dans le jeu est annulée : le script s'arrête
en erreur au lieu de faire planter le jeu (pas toujours possible : un
mauvais argument peut aussi corrompre le jeu sans faute immédiate).

### Le joueur et le reste

| appel | |
|---|---|
| `player()` | le personnage du joueur |
| `vehicle()`, `last_vehicle()` | son véhicule (ou le dernier), `()` sinon |
| `in_vehicle()` | s'il est dans un véhicule |
| `money()`, `give_money(n)` | l'argent liquide (-1 tant qu'il n'est pas trouvé), en ajouter ou retirer |
| `joaat(texte)` | le hash d'un nom, comme le jeu |
| `blip_styles()` | les hashes de tous les styles de blip |
| `weathers()`, `weather_now()` | les hashes des météos du jeu, l'index de l'actuelle (-1 : inconnu) |
| `heal()`, `health()` | la santé du joueur au maximum ; `[santé, maximum]` ou `()` |
| `random()`, `random(a, b)` | un nombre au hasard (0 à 1, ou entier de a à b) |
| `seconds()`, `frame()` | le temps depuis le début, le numéro de l'image |
| `save_data(table)`, `load_data()` | garder des données d'une partie à l'autre |
| `log(texte)`, `print(texte)` | une ligne dans le journal |

### Les touches

`key_down(touche)` (enfoncée), `key_pressed(touche)` (vient d'être
enfoncée). Une touche : `"A"`, `"7"`, `"F7"`, `"NUM5"`, `"ESPACE"`,
`"ENTREE"`, `"ECHAP"`, `"HAUT"`, `"BAS"`, `"GAUCHE"`, `"DROITE"`, `"FIN"`,
`"MAJ"`, `"CTRL"`, `"ALT"`... ou un code virtuel. Manette Xbox : `"PAD_A"`,
`"PAD_B"`, `"PAD_X"`, `"PAD_Y"`, `"PAD_LB"`, `"PAD_RB"`, `"PAD_LT"`,
`"PAD_RT"`, `"PAD_UP"`, `"PAD_DOWN"`, `"PAD_LEFT"`, `"PAD_RIGHT"`,
`"PAD_MENU"`, `"PAD_VIEW"`, `"PAD_LS"`, `"PAD_RS"`.

`block_input()` (ou `block_input("clavier")`, `"manette"`, `"tout"`) : le
jeu ne voit plus les touches pendant cette image ; à appeler à chaque
`tick()` tant qu'un menu est ouvert. Le blocage tombe tout seul une
demi-seconde après le dernier tick.

### L'affichage

Positions en fractions de l'écran (0 à 1), tailles de texte en pixels pour
un écran de 1080 de haut (mises à l'échelle).

| appel | |
|---|---|
| `draw_text(texte, x, y)` | un texte pour cette image |
| `draw_text(texte, x, y, #{ taille: 24, couleur: "#ffcc00", alignement: "centre", ombre: true })` | avec options |
| `draw_rect(x, y, l, h, couleur)` | un rectangle pour cette image |
| `show(texte)`, `show(texte, secondes)`, `hide()` | le panneau du script en bas à droite |
| `notify(texte)` | une notification en bas à gauche |

Couleurs : `"#RRGGBB"`, `"#RRGGBBAA"`, `[r, g, b]`, `[r, g, b, a]` (0 à 255).

## Compiler

Rust 1.98 ou plus récent, Windows, la chaîne MSVC.

```
cargo build --release
cargo test
```

Le paquet prêt à distribuer : `outils\paquet.ps1` (dans `dist\`).

Le test sur la vraie image du jeu (les natives trouvées) :
`$env:RHAIHOOK_IMAGE = "...\larp-image-<hash>.dll"; cargo test --release -- --ignored`.

## Comment ça marche

- **Le jeu** : la plus grande image chargée qui s'appelle
  `larp-image-*`, `victory-image-*`, `darner-image-*` ou dont le PDB est
  `game_scarlett_master.pdb`.
- **Les natives** : chaque fonction de native écrit son identifiant 64 bits
  dans un bloc froid ; RhaiHook le relit dans les fonctions listées par la
  table des exceptions et lie ainsi ~6 800 natives sans adresse en dur.
- **Le tick** : un crochet sur `PLAYER_PED_ID`, que les scripts du jeu
  appellent à chaque image. Les scripts tournent une fois par image, dans un
  seul script du jeu (élu : celui qui l'appelle le plus), parce que
  beaucoup de réglages du jeu sont liés au script qui les pose. Rhai tourne
  dans sa propre fibre (pile de 8 Mo).
- **Les appels** : protégés par SEH (une faute est rattrapée).
- **Les crochets** : réécrits en Rust avec iced-x86 (les instructions
  déplacées sont recopiées et corrigées), les autres threads gelés pendant
  l'écriture.
- **L'affichage** : une fenêtre transparente au-dessus du jeu, que la
  souris traverse, peinte avec Direct2D, de la taille de ce qui est dessiné.

## Licence

GPL v3 ou ultérieure (`LICENSE`). Mentions de tiers : `NOTICE.md`.
