//! Compiles `src/guard.c`: the one call of the game's code that has to catch
//! a fault (Rust has no `__try`).

fn main() {
    println!("cargo:rerun-if-changed=src/guard.c");
    cc::Build::new().file("src/guard.c").warnings(true).compile("rhaihook_guard");
}
