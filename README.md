# RhaiHook

A script hook for a Xbox game (Xbox Series build **1.0.2.1**) running under
[larp](https://github.com/gamingwithhomie/larp). Scripts are written in
[Rhai](https://rhai.rs/book/), a small language close to Rust and
JavaScript, and reload by themselves when you save them, even in game.

Nothing to compile: one `.asi` file and one folder to drop in. A full
trainer comes with it, written as a script.

*Version française : [README.fr.md](README.fr.md).*

---

## Contents

1. [Requirements](#requirements)
2. [Installing RhaiHook](#installing-rhaihook)
3. [Using the trainer](#using-the-trainer)
4. [Installing scripts](#installing-scripts)
5. [Writing your own scripts](#writing-your-own-scripts)
6. [Script API reference](#script-api-reference)
7. [Troubleshooting](#troubleshooting)
8. [Building from source](#building-from-source)
9. [How it works](#how-it-works)
10. [License and credits](#license-and-credits)

---

## Requirements

- Windows 10 or 11, 64-bit.
- [larp](https://github.com/gamingwithhomie/larp) installed and running
  your own dump of GTA VI. larp loads every `.asi` placed in its `mods`
  folder; RhaiHook needs nothing else from it.
- The game at build **1.0.2.1** (the current one). On another build
  RhaiHook still starts and binds the game's natives, but money, health,
  weather and blip styles are switched off, and the trainer's arguments are
  untested.
- The game in **windowed** or **borderless windowed** mode. The menus and
  notifications are drawn in a window on top of the game and do not show in
  exclusive fullscreen.

No Visual C++ redistributable or other runtime is needed.

---

## Installing RhaiHook

1. **Download** `RhaiHook-<version>.zip` from the
   [Releases page](https://github.com/itimoreo/rhaihook/releases).

2. **Extract** it anywhere. You get:

   ```
   RhaiHook.asi
   RhaiHook\
     scripts\
       trainer.rhai
       compteur-vitesse.rhai
     scripts-coupes.txt
   LICENSE
   NOTICE.md
   README.md
   README.fr.md
   ```

3. **Copy** `RhaiHook.asi` and the `RhaiHook` folder into larp's `mods`
   folder, next to its `bin` folder (create `mods` if it does not exist):

   ```
   Larp\
     bin\larp.exe
     mods\
       RhaiHook.asi          <- here
       RhaiHook\             <- and here
         scripts\
         scripts-coupes.txt
   ```

4. *(Optional)* Put a `natives.tsv` in `Larp\mods\RhaiHook\` to call any
   of the game's natives by name (see [Natives](#natives)). The trainer and
   the bundled scripts do not need it.

5. *(Only if you use a larp build with its own Rhai scripts)* turn off its
   "Scripts" option (`LARP_SCRIPTS`) so two script hooks do not run at
   once.

6. **Start the game** in windowed or borderless mode. Once you are in
   play, a notification **"RhaiHook 0.1.0 prêt"** shows in the bottom left
   corner.

7. **Check the log** if anything is off: `Larp\mods\RhaiHook\RhaiHook.log`.
   A working start looks like this:

   ```
   RhaiHook 0.1.0 (...\Larp\mods\RhaiHook.asi)
   jeu : larp-image-....dll à 0x..., 176 Mo, build 1794606036
   6820 natives liées (0 ids en double écartés)
   tick branché sur PLAYER_PED_ID (jeu+0x4504480)
   prêt
   les scripts tournent dans le script du jeu 7 (...)
   [trainer.rhai] démarré
   ```

   (The log is in French. "natives liées": natives bound; "prêt": ready;
   "les scripts tournent": scripts are running; "démarré": started.)

**To uninstall**, delete `RhaiHook.asi` and the `RhaiHook` folder from
`Larp\mods`.

---

## Using the trainer

`trainer.rhai` is a complete trainer. Open and close it with **F3** on the
keyboard, or **RB + D-pad left** on an Xbox controller.

| in the menu | keyboard | controller |
|---|---|---|
| move | Up / Down (hold to scroll) | D-pad up / down |
| select, toggle | Enter | A |
| change a value | Left / Right | D-pad left / right |
| back, close | Backspace or Esc | B |

While the menu is open the game does not see your keys.

What it does (the menu itself is in French):

- **Joueur** (player): invincible, heal, full armour, infinite stamina,
  infinite ammo, invisible, ignored by everyone, no police, clear wanted
  level.
- **Véhicule** (vehicle): indestructible, repair, flip back on its wheels,
  boost, top speed +100 %.
- **Monde** (world): hour, freeze the clock, weather (the game's own list),
  slow motion.
- **Téléportation**: to the map waypoint (waits for the ground to load),
  save a position, go back to it.
- **Argent** (money): see the cash, add or take some.

The options you switch on are kept between sessions
(`Larp\mods\RhaiHook\scripts-donnees\trainer.json`) and undone when the
script stops. To use other keys, change `this.touche`, `this.pad_tenu`
and `this.pad_appui` at the top of `trainer.rhai`. Avoid F4 to F12: larp
uses them.

---

## Installing scripts

1. Put the `.rhai` file in **`Larp\mods\RhaiHook\scripts\`**.
2. That's it: RhaiHook looks at the folder every second, so a new script
   starts within a second, even in game. No restart needed.

- **Editing** a script: save it, and the old version is stopped
  (`stop()`) and the new one started.
- **Removing** a script: delete the file (it is stopped first).
- **Switching a script off** without deleting it: write its file name, one
  per line, in `Larp\mods\RhaiHook\scripts-coupes.txt` (read at start).
- **A script with an error** stops on its own: a notification tells you,
  and `RhaiHook.log` gives the details (file, line, message). Fix the file
  and save it to start it again. An endless loop is stopped too.
- A script can share helper files: `import "my-helpers" as h;` loads
  `scripts\my-helpers.rhai`.

---

## Writing your own scripts

A script is a text file ending in `.rhai`. It may define three functions,
all optional:

| function | called |
|---|---|
| `start()` | once, when the script starts |
| `tick()` | every frame of the game |
| `stop()` | when the script is switched off, reloaded or fails: undo here what it changed in the game |

Code outside these functions does not run, and functions do not see
variables written outside them. What must last from one call to the next
goes in `this`, a map of the script's own:

```rust
fn start() { this.count = 0; }
fn tick()  { this.count += 1; }
```

### Example: a speedometer

```rust
// speedometer.rhai: the speed of your vehicle, bottom right.
fn tick() {
    let v = vehicle();
    if v == () { hide(); return; }
    let kmh = (native_float("GET_ENTITY_SPEED", [v]) * 3.6).round().to_int();
    show(`${kmh} km/h`);
}

fn stop() { hide(); }
```

### Example: a key that heals the player

```rust
fn tick() {
    if key_pressed("H") {
        if heal() { notify("Healed"); }
    }
}
```

### Example: something drawn every frame

```rust
fn tick() {
    let p = native_vec3("GET_ENTITY_COORDS", [player(), false]);
    draw_text(`x ${p.x.round()}  y ${p.y.round()}  z ${p.z.round()}`, 0.5, 0.02,
              #{ size: 20, align: "center", color: "#ffcc00" });
}
```

The best full example is `trainer.rhai`: menus, key repeat, saved
options, natives with every kind of argument.

A wrong native call can still crash or corrupt the game (see below): try
one new native at a time and keep an eye on `RhaiHook.log`. The
[Rhai book](https://rhai.rs/book/) covers the language itself.

---

## Script API reference

### Natives

| call | returns |
|---|---|
| `native(name, [args])` | nothing |
| `native_int(...)`, `native_float(...)`, `native_bool(...)`, `native_hash(...)` | a whole number, a decimal, true/false, a hash |
| `native_entity(...)` | an entity (ped, vehicle, object) |
| `native_vec3(...)` | a position `vec3(x, y, z)` |
| `native_text(...)` | a string |
| `native_raw(...)` | the 4 raw words of the result (to explore a native) |
| `native_exists(name)` | whether the native exists in this game |

The `[args]` list may be left out when there are none.

`name` is a native's name from `natives.tsv` (with or without a leading
`_`), or its hash as a string, `"0x6471F11FF69D8A77"`. A name that two
different natives share is refused: use the hash. Without `natives.tsv`,
only the natives RhaiHook names itself are known by name (the trainer's
and a few more); every native can still be called by hash.

`natives.tsv` is a tab-separated file: a header line, then one line per
native with its hash (`0x...`), its namespace and its names separated by
`|`.

Arguments: whole numbers, decimals, `true`/`false`, entities, `vec3`,
strings, `()` for 0, `pointer(x)` for a native that takes the address of a
handle (`REMOVE_BLIP`, `DELETE_PED`...). In GTA VI an entity and a position
each take two argument slots: RhaiHook does that for you.

A native that writes its result to an address gets an `out()` buffer,
read after the call:

```rust
let z = out();
let normal = out();
if native_bool("GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD", [vec3(x, y, 1000.0), z, normal]) {
    log(`ground at ${z.float()}`);
}
```

`o.float()`, `o.int()`, `o.bool()`, `o.vec3()`, `o.entity()`,
`o.float(i)` / `o.int(i)` (the i-th 4-byte cell), `o.word(i)` (8 bytes).

Natives can only be called from `start()`, `tick()` and `stop()`. If the
game faults inside a native, the call is cancelled and the script stops
with an error instead of crashing the game. That is not always possible:
a wrong argument can also corrupt the game without an immediate fault.

### Types

| | |
|---|---|
| `vec3(x, y, z)` | a position; `.x` `.y` `.z`, `+`, `-`, `* n`, `.length()`, `distance(a, b)` |
| entities | `.valid`, `==`, `!=`; `entity(a, b)` builds one from its two words |
| `pointer(x)` | the address of an entity or number, for natives that take one |

### Player and game

| call | |
|---|---|
| `player()` | the player's ped |
| `vehicle()`, `last_vehicle()` | the vehicle the player is in (or was last in), `()` if none |
| `in_vehicle()` | whether the player is in a vehicle |
| `heal()`, `health()` | health back to its maximum; `[health, max]` or `()` |
| `money()`, `give_money(n)` | the cash (-1 while not found yet; the first call starts a search of a few seconds), add or take money |
| `weathers()`, `weather_now()` | the hashes of the game's weathers, the index of the current one (-1: unknown) |
| `blip_styles()` | the hashes of every blip style |
| `joaat(text)` | the game's hash of a name |

### Keys and controller

| call | |
|---|---|
| `key_down(key)` | the key is held |
| `key_pressed(key)` | the key was just pressed (once per press) |
| `block_input()` | the game does not see keyboard nor controller this frame; call it every `tick()` while a menu is open |
| `block_input("keyboard")`, `block_input("pad")`, `block_input("all")` | only one of them |

A block lapses by itself half a second after the last frame, so the
player is never stuck.

Keys: letters and digits (`"A"`, `"7"`), `"F1"`-`"F24"`, `"NUM0"`-`"NUM9"`,
`"SPACE"`, `"ENTER"`, `"ESC"`, `"TAB"`, `"BACKSPACE"`, `"SHIFT"`, `"CTRL"`,
`"ALT"`, `"LSHIFT"`, `"RCTRL"`..., `"UP"`, `"DOWN"`, `"LEFT"`, `"RIGHT"`,
`"PAGEUP"`, `"PAGEDOWN"`, `"HOME"`, `"END"`, `"INSERT"`, `"DELETE"`,
`"MOUSELEFT"`, `"MOUSERIGHT"`, `"MOUSEMIDDLE"`, `"MOUSE4"`, `"MOUSE5"`, or
a virtual-key code. French names work too (`"ENTREE"`, `"ECHAP"`,
`"HAUT"`, `"BAS"`, `"GAUCHE"`, `"DROITE"`, `"FIN"`, `"MAJ"`...).

Xbox controller: `"PAD_A"`, `"PAD_B"`, `"PAD_X"`, `"PAD_Y"`, `"PAD_LB"`,
`"PAD_RB"`, `"PAD_LT"`, `"PAD_RT"`, `"PAD_UP"`, `"PAD_DOWN"`,
`"PAD_LEFT"`, `"PAD_RIGHT"`, `"PAD_MENU"`, `"PAD_VIEW"`, `"PAD_LS"`,
`"PAD_RS"`.

Keys are only read while the game's window is in front.

### Drawing

Positions are fractions of the game's area (0 to 1, from the top left);
text sizes are pixels for a 1080-pixel-high screen, scaled to yours.

| call | |
|---|---|
| `draw_text(text, x, y)` | a text, for this frame |
| `draw_text(text, x, y, #{ size: 24, color: "#ffcc00", align: "center", shadow: true })` | with options; `align`: `"left"`, `"center"`, `"right"` |
| `draw_rect(x, y, w, h, color)` | a rectangle, for this frame |
| `show(text)`, `show(text, seconds)`, `hide()` | the script's panel, bottom right, until hidden (or for some seconds) |
| `notify(text)` | a notification, bottom left, a few seconds |

Colors: `"#RRGGBB"`, `"#RRGGBBAA"`, `[r, g, b]`, `[r, g, b, a]` (0-255).
`draw_text` and `draw_rect` must be called again every frame.

### Other

| call | |
|---|---|
| `save_data(map)`, `load_data()` | keep data between sessions (`scripts-donnees\<script>.json`) |
| `random()`, `random(a, b)` | a random number from 0 to 1, or a whole number from a to b |
| `seconds()`, `frame()` | seconds since the scripts started, the frame number |
| `log(text)`, `print(text)` | a line in `RhaiHook.log` |

---

## Troubleshooting

| problem | what to do |
|---|---|
| No `RhaiHook.log` at all | larp did not load the `.asi`: check that `RhaiHook.asi` is directly in `Larp\mods` (not in a sub-folder) and that your larp version has the `mods` loader. |
| The log stops at "pas d'image du jeu" | the game was not found: RhaiHook only runs inside larp with the game loaded. |
| The log says "tick impossible" | a native it needs is missing: another build of the game? Open an issue with your log. |
| No notification or menu on screen, but the log says "prêt" | switch the game to windowed or borderless mode; exclusive fullscreen hides the overlay. |
| "les scripts tournent" never appears | scripts start once you are in play (not on the loading screen). |
| A script does nothing | look for its name in the log: a syntax error ("erreur de syntaxe") or a runtime error ("erreur dans tick()") with the line. |
| `money()` gives -1 | the cash is searched in memory on the first call (a few seconds); call it again. |
| A key does nothing | larp may already use it (F4-F12); pick another one. |
| Two menus or scripts running twice | turn off your larp build's own "Scripts" option. |

When opening an issue, attach `RhaiHook.log` and the script involved.

---

## Building from source

Requirements: Rust 1.98 or newer, Windows with the MSVC toolchain (Visual
Studio Build Tools).

```
cargo build --release      # target\release\rhaihook.dll (rename to RhaiHook.asi)
cargo test                 # unit tests
```

`outils\paquet.ps1` builds and assembles the release zip in `dist\`.

The test against the real game image (natives found, hook prologue,
weather code):

```powershell
$env:RHAIHOOK_IMAGE = "...\Larp\cache\images\larp-image-<hash>.dll"
cargo test --release -- --ignored
```

---

## How it works

- **Finding the game**: the largest loaded image named `larp-image-*`,
  `victory-image-*` or `darner-image-*`, or whose PDB is
  `game_scarlett_master.pdb`.
- **Binding natives**: each native handler writes its 64-bit id in a cold
  block; RhaiHook reads it back in every function of the exception table
  and binds about 6,800 natives with no hard-coded address.
- **The tick**: a hook on `PLAYER_PED_ID`, which the game's scripts call
  every frame. Scripts run once per frame, always inside the same game
  script (elected: the one calling it most), because many game settings
  belong to the script that sets them. Rhai runs on its own fiber with an
  8 MB stack.
- **Calls**: guarded with SEH, so a fault in the game is caught.
- **Hooks**: written in Rust with iced-x86 (displaced instructions
  relocated), other threads frozen while patching.
- **Display**: a transparent, click-through window over the game, painted
  with Direct2D, only as large as what is drawn.

---

## License and credits

GPL v3 or later ([LICENSE](LICENSE)). Third-party notices:
[NOTICE.md](NOTICE.md).

- Script engine and money search adapted from the script hook of a
  [larp](https://github.com/gamingwithhomie/larp) fork (GPL v3).
- Design of game detection, native binding, the tick, input blocking and
  the overlay from [ViceHook](https://github.com/0x000NULL/vicehook) (MIT),
  rewritten in Rust.

RhaiHook contains no game code, data or assets. The Game is a trademark of
a Big International Enterprise. This project is not affiliated with the development studio of THE game,
the Big International Enterprise, or the authors of larp, VIctory or ViceHook.
