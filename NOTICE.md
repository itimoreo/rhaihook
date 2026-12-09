# Mentions de tiers

RhaiHook est sous licence GPL v3 ou ultérieure (voir `LICENSE`). Il reprend
des idées et du code des projets suivants.

## larp (GPL v3)

Le moteur de scripts (`src/api.rs`, `src/scripts.rs`), l'argent
(`src/money.rs`) et la liste des natives nommées (`src/natives.rs`) sont
adaptés du scripthook écrit dans un fork de
[larp](https://github.com/gamingwithhomie/larp), sous GPL v3.

## ViceHook (MIT)

La façon de trouver le jeu, de lier les natives à leurs fonctions, le tick
dans `PLAYER_PED_ID` avec l'élection d'un script du jeu, le blocage des
entrées et l'affichage en fenêtre transparente reprennent la conception de
[ViceHook](https://github.com/0x000NULL/vicehook). Aucun fichier de ViceHook
n'est inclus ; le code est réécrit en Rust. Sa licence :

```
MIT License

Copyright (c) 2026 Ethan Aldrich

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## La liste des noms des natives

RhaiHook n'inclut pas de base de noms : il lit `RhaiHook\natives.tsv` si on
l'y met (colonnes : hash, espace de noms, noms séparés par `|`). Qui
distribue un tel fichier doit créditer ses sources selon leurs licences (par
exemple la NativeDB de GTA VI, sous CC BY 4.0).

## Bibliothèques

[Rhai](https://rhai.rs) (MIT ou Apache 2.0), [iced-x86](https://github.com/icedland/iced)
(MIT), [windows-rs](https://github.com/microsoft/windows-rs) (MIT ou
Apache 2.0), [cc](https://github.com/rust-lang/cc-rs) (MIT ou Apache 2.0).

## Le jeu

RhaiHook ne contient ni code, ni données, ni ressources du jeu. GTA VI est
une marque de Take-Two Interactive. Ce projet n'est affilié ni à Rockstar
Games, ni à Take-Two, ni aux auteurs de larp, de VIctory ou de ViceHook.
