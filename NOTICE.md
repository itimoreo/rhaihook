# Third-party notices

RhaiHook is licensed under the GPL v3 or later (see `LICENSE`). It borrows
ideas and code from the following projects.

## larp (GPL v3)

The script engine (`src/api.rs`, `src/scripts.rs`), money (`src/money.rs`)
and the list of named natives (`src/natives.rs`) are adapted from the script
hook written in a fork of [larp](https://github.com/gamingwithhomie/larp),
under the GPL v3.

## ViceHook (MIT)

How the game is found, how natives are bound to their functions, the tick in
`PLAYER_PED_ID` with the election of a game script, input blocking and the
transparent overlay window follow the design of
[ViceHook](https://github.com/0x000NULL/vicehook). No ViceHook file is
included; the code is rewritten in Rust. Its license:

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

## Native names

RhaiHook ships no name database: it reads `RhaiHook\natives.tsv` if you put
one there (columns: hash, namespace, names separated by `|`). Whoever
distributes such a file must credit its sources under their licenses (for
example a community NativeDB, under CC BY 4.0).

## Libraries

[Rhai](https://rhai.rs) (MIT or Apache 2.0), [iced-x86](https://github.com/icedland/iced)
(MIT), [windows-rs](https://github.com/microsoft/windows-rs) (MIT or
Apache 2.0), [cc](https://github.com/rust-lang/cc-rs) (MIT or Apache 2.0).

## The game

RhaiHook contains no game code, data or assets. The game is a trademark of
its publisher. This project is not affiliated with the game's development
studio, its publisher, or the authors of larp, VIctory or ViceHook.
