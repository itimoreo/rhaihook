// =====================================================================
//  RhaiHook trainer
// =====================================================================
//
// Open / close: F3 on the keyboard, RB + D-pad left on a controller.
// In the menu: UP / DOWN (D-pad) to choose, ENTER (A) to select,
// LEFT / RIGHT to change a value, BACKSPACE or ESC (B) to go back.
// While the menu is open, the game does not see your keys.
//
// The options you switch on are kept between sessions
// (RhaiHook\script-data\trainer.json) and undone when the script stops.
// The game functions' arguments are the ones checked on build 1.0.2.1
// by larp's trainer.

fn start() {
    // The keys (change them here).
    this.key = "F3";
    this.pad_hold = "PAD_RB";
    this.pad_press = "PAD_LEFT";

    this.open = false;
    this.stack = ["main"];
    this.selected = #{};
    this.first = #{};
    this.rep = #{};
    this.opt = #{
        god_mode: false, stamina: false, ammo: false, invisible: false,
        ignored: false, no_police: false, car_god: false, top_speed: false,
        freeze_clock: false, slow_motion: false
    };
    this.done = this.opt;
    this.last_apply = -10.0;
    this.max_wanted = ();
    this.car = ();
    this.fast_car = ();
    this.tp = ();
    this.saved = ();
    this.weather_list = [];
    this.weather_i = -1;
    this.weather_names = #{};
    for p in [
        ["EXTRASUNNY", "Extra sunny"], ["CLEAR", "Clear"], ["CLOUDS", "Clouds"], ["SMOG", "Smog"],
        ["FOGGY", "Foggy"], ["OVERCAST", "Overcast"], ["RAIN", "Rain"], ["THUNDER", "Thunder"],
        ["CLEARING", "Clearing"], ["NEUTRAL", "Neutral"], ["SNOW", "Snow"], ["BLIZZARD", "Blizzard"],
        ["SNOWLIGHT", "Light snow"], ["XMAS", "Christmas"], ["HALLOWEEN", "Halloween"], ["SUNNY", "Sunny"],
        ["STORM", "Storm"], ["HURRICANE", "Hurricane"], ["HAZE", "Haze"], ["HUMID", "Humid"],
        ["DRIZZLE", "Drizzle"], ["WINDY", "Windy"], ["HEATWAVE", "Heatwave"],
        ["TROPICAL_STORM", "Tropical storm"], ["SHOWERS", "Showers"]
    ] {
        this.weather_names[`${joaat(p[0])}`] = p[1];
    }

    let d = load_data();
    if "options" in d {
        for k in d.options.keys() {
            if k in this.opt { this.opt[k] = d.options[k] == true; }
        }
    }
    if "position" in d && type_of(d.position) == "array" && d.position.len() == 3 {
        this.saved = vec3(d.position[0], d.position[1], d.position[2]);
    }
    let on = this.opt.values().filter(|v| v).len();
    if on > 0 {
        notify(`Trainer: ${on} option(s) on, ${this.key} for the menu`);
    }
}

fn stop() {
    // Undo everything without saving it: the options come back on start.
    if this.tp != () {
        native("FREEZE_ENTITY_POSITION", [this.tp.e, false]);
        this.tp = ();
    }
    let kept = this.opt;
    for k in this.opt.keys() { this.opt[k] = false; }
    this.apply(true);
    this.opt = kept;
}

fn tick() {
    if key_pressed(this.key) || (key_down(this.pad_hold) && key_pressed(this.pad_press)) {
        this.open = !this.open;
        if this.open { this.rep = #{}; }
    } else if this.open {
        block_input();
        this.navigate();
    }
    if this.open { this.draw_menu(); }
    this.apply(false);
    this.teleport_step();
}

// ---------------------------------------------------------------------
//  Menus
// ---------------------------------------------------------------------

fn toggle(id, name, desc) { #{ kind: "toggle", id: id, name: name, desc: desc } }
fn action(id, name, desc) { #{ kind: "action", id: id, name: name, desc: desc } }
fn submenu(id, name, desc) { #{ kind: "menu", id: id, name: name, desc: desc } }
fn setting(id, name, desc) { #{ kind: "setting", id: id, name: name, desc: desc } }
fn info(id, name, desc) { #{ kind: "info", id: id, name: name, desc: desc } }

fn title(id) {
    switch id {
        "main" => "Main menu",
        "player" => "Player",
        "vehicle" => "Vehicle",
        "world" => "World",
        "teleport" => "Teleport",
        "money" => "Money",
        _ => id
    }
}

fn entries(id) {
    switch id {
        "main" => [
            submenu("player", "Player", "Health, armour, ammo, police..."),
            submenu("vehicle", "Vehicle", "Repair, flip, boost, indestructible."),
            submenu("world", "World", "Time, weather, slow motion."),
            submenu("teleport", "Teleport", "To the map waypoint, or to a saved position."),
            submenu("money", "Money", "Add cash."),
            action("all_off", "Switch everything off", "Turns every active option off.")
        ],
        "player" => [
            toggle("god_mode", "Invincible", "The character takes no damage."),
            action("heal", "Heal", "Puts health back to its maximum."),
            action("armour", "Full armour", "Puts armour to its maximum."),
            toggle("stamina", "Infinite stamina", "Stamina is refilled every second."),
            toggle("ammo", "Infinite ammo", "Every weapon's clip stays full."),
            toggle("invisible", "Invisible", "The character can no longer be seen."),
            toggle("ignored", "Ignored by everyone", "The police and passers-by ignore the player."),
            toggle("no_police", "No police", "No wanted level can be gained."),
            action("clear_wanted", "Clear wanted level", "Removes the current wanted level.")
        ],
        "vehicle" => [
            toggle("car_god", "Indestructible", "The vehicle you are in takes no damage, tyres included."),
            action("repair", "Repair", "Repairs the current vehicle (or the last one)."),
            action("flip", "Flip back on its wheels", "Turns the current vehicle (or the last one) upright."),
            action("boost", "Boost", "Pushes the vehicle forward (+54 km/h)."),
            toggle("top_speed", "Top speed +100 %", "Doubles the current vehicle's top speed.")
        ],
        "world" => [
            setting("hour", "Time", "LEFT / RIGHT: one hour back or forward."),
            toggle("freeze_clock", "Freeze time", "The game's clock stops."),
            setting("weather", "Weather", "LEFT / RIGHT: the game's previous or next weather."),
            toggle("slow_motion", "Slow motion", "Time runs at 40 %.")
        ],
        "teleport" => [
            action("waypoint", "To the map waypoint", "Goes to the waypoint set on the map (with your vehicle)."),
            action("save_position", "Save this position", "Remembers where you are, even after quitting."),
            action("go_back", "Go to the saved position", "Goes back to the saved place (with your vehicle).")
        ],
        "money" => [
            info("cash", "Cash", "What the game shows (found in memory the first time)."),
            action("money_1000", "+$1,000", ""),
            action("money_10000", "+$10,000", ""),
            action("money_100000", "+$100,000", ""),
            action("money_minus", "-$1,000", "")
        ],
        _ => []
    }
}

/// The value shown on the right of a setting or an info line.
fn value(id) {
    switch id {
        "hour" => {
            let h = native_int("GET_CLOCK_HOURS");
            `${h}:00`
        }
        "weather" => {
            this.load_weathers();
            if this.weather_list.is_empty() { "?" } else {
                let i = if this.weather_i >= 0 { this.weather_i } else { weather_now() };
                if i < 0 || i >= this.weather_list.len() { "?" } else { this.weather_name(this.weather_list[i], i) }
            }
        }
        "cash" => {
            let m = money();
            if m < 0 { "searching..." } else { `$${m}` }
        }
        _ => ""
    }
}

// ---------------------------------------------------------------------
//  Keyboard and controller
// ---------------------------------------------------------------------

/// One of the keys was just pressed, or is held (key repeat).
fn repeat_key(name, keys) {
    let t = seconds();
    for k in keys {
        if key_pressed(k) {
            this.rep[name] = t + 0.35;
            return true;
        }
    }
    let held = false;
    for k in keys { if key_down(k) { held = true; } }
    if held && name in this.rep && t >= this.rep[name] {
        this.rep[name] = t + 0.07;
        return true;
    }
    false
}

fn pressed_any(keys) {
    for k in keys { if key_pressed(k) { return true; } }
    false
}

fn navigate() {
    let menu = this.stack[this.stack.len() - 1];
    let list = entries(menu);
    let n = list.len();
    if n == 0 { return; }
    let i = if menu in this.selected { this.selected[menu] } else { 0 };
    if this.repeat_key("up", ["UP", "PAD_UP"]) { i = (i + n - 1) % n; }
    if this.repeat_key("down", ["DOWN", "PAD_DOWN"]) { i = (i + 1) % n; }
    this.selected[menu] = i;
    let e = list[i];
    if e.kind == "setting" {
        if this.repeat_key("left", ["LEFT", "PAD_LEFT"]) { this.adjust(e.id, -1); }
        if this.repeat_key("right", ["RIGHT", "PAD_RIGHT"]) { this.adjust(e.id, 1); }
    }
    if this.pressed_any(["ENTER", "PAD_A"]) {
        switch e.kind {
            "menu" => { this.stack.push(e.id); }
            "toggle" => {
                this.opt[e.id] = !this.opt[e.id];
                this.save();
                notify(`${e.name}: ${if this.opt[e.id] { "on" } else { "off" }}`);
            }
            "action" => { this.do_action(e.id); }
            "setting" => { this.adjust(e.id, 1); }
            _ => {}
        }
    }
    if this.pressed_any(["BACKSPACE", "ESC", "PAD_B"]) {
        if this.stack.len() > 1 { this.stack.pop(); } else { this.open = false; }
    }
}

// ---------------------------------------------------------------------
//  Drawing
// ---------------------------------------------------------------------

fn draw_menu() {
    let pink = "#e84a8f";
    let x = 0.025;
    let w = 0.215;
    let y = 0.07;
    let row = 0.034;
    let visible = 10;

    let menu = this.stack[this.stack.len() - 1];
    let list = entries(menu);
    let n = list.len();
    let i = if menu in this.selected { this.selected[menu] } else { 0 };

    // The header.
    draw_rect(x, y, w, 0.075, pink);
    draw_rect(x, y + 0.069, w, 0.006, "#b3306a");
    draw_text("TRAINER", x + w / 2.0, y + 0.012, #{ size: 44, align: "center" });
    y += 0.075;

    // The menu bar: its name, the position.
    draw_rect(x, y, w, 0.032, "#000000eb");
    draw_text(title(menu).to_upper(), x + 0.008, y + 0.006, #{ size: 17, color: pink, shadow: false });
    draw_text(`${i + 1} / ${n}`, x + w - 0.008, y + 0.006, #{ size: 17, color: "#9aa0a6", align: "right", shadow: false });
    y += 0.032;

    // The rows, scrolling.
    let first = if menu in this.first { this.first[menu] } else { 0 };
    if i < first { first = i; }
    if i >= first + visible { first = i - visible + 1; }
    this.first[menu] = first;
    let last = if n < first + visible { n } else { first + visible };
    for j in first..last {
        let e = list[j];
        let current = j == i;
        let ty = y + 0.0055;
        draw_rect(x, y, w, row, if current { "#f2f2f2f2" } else { "#0d1117d9" });
        if current { draw_rect(x, y, 0.003, row, pink); }
        let ink = if current { "#0d1117" } else { "#f2f2f2" };
        draw_text(e.name, x + 0.010, ty, #{ size: 19, color: ink, shadow: false });
        let right = x + w - 0.008;
        switch e.kind {
            "menu" => { draw_text("›", right, ty - 0.003, #{ size: 24, color: ink, align: "right", shadow: false }); }
            "toggle" => { this.switch_widget(right, y + row / 2.0, this.opt[e.id]); }
            "setting" => {
                let v = this.value(e.id);
                let t = if current { `‹  ${v}  ›` } else { v };
                draw_text(t, right, ty, #{ size: 18, color: if current { "#0d1117" } else { "#c9ccd1" }, align: "right", shadow: false });
            }
            "info" => {
                draw_text(this.value(e.id), right, ty, #{ size: 18, color: if current { "#0d1117" } else { "#c9ccd1" }, align: "right", shadow: false });
            }
            _ => {}
        }
        y += row;
    }

    // What is off screen.
    if n > visible {
        draw_rect(x, y, w, 0.02, "#000000d9");
        let up = if first > 0 { "▲" } else { " " };
        let down = if last < n { "▼" } else { " " };
        draw_text(`${up}  ${down}`, x + w / 2.0, y + 0.002, #{ size: 13, color: "#9aa0a6", align: "center", shadow: false });
        y += 0.02;
    }

    // The description and the keys.
    let desc = list[i].desc;
    y += 0.004;
    draw_rect(x, y, w, 0.002, pink);
    draw_rect(x, y + 0.002, w, 0.048, "#000000d9");
    if desc != "" {
        draw_text(desc, x + 0.008, y + 0.008, #{ size: 15, color: "#c9ccd1", shadow: false });
    }
    draw_text("Enter / A: select   Backspace / B: back", x + 0.008, y + 0.029, #{ size: 13, color: "#6e757c", shadow: false });
}

/// A switch whose right edge is `right`, centred on `cy`.
fn switch_widget(right, cy, on) {
    let w = 0.024;
    let h = 0.018;
    let x = right - w;
    let y = cy - h / 2.0;
    draw_rect(x, y, w, h, if on { "#3ecf8e" } else { "#5a5f66" });
    let kw = 0.009;
    let kx = if on { x + w - kw - 0.002 } else { x + 0.002 };
    draw_rect(kx, y + 0.003, kw, h - 0.006, "#ffffff");
}

// ---------------------------------------------------------------------
//  What the entries do
// ---------------------------------------------------------------------

fn save() {
    let d = #{ options: this.opt };
    if this.saved != () { d.position = [this.saved.x, this.saved.y, this.saved.z]; }
    save_data(d);
}

fn do_action(id) {
    let ped = player();
    switch id {
        "all_off" => {
            for k in this.opt.keys() { this.opt[k] = false; }
            this.save();
            notify("Every option is off");
        }
        "heal" => { notify(if heal() { "Health at maximum" } else { "Health not found (unknown build?)" }); }
        "armour" => { native("SET_PED_ARMOUR", [ped, 100]); notify("Full armour"); }
        "clear_wanted" => { native("CLEAR_PLAYER_WANTED_LEVEL", [ped]); notify("Wanted level cleared"); }
        "repair" => {
            let v = last_vehicle();
            if v == () { notify("No vehicle"); } else { native("SET_VEHICLE_FIXED", [v]); notify("Vehicle repaired"); }
        }
        "flip" => {
            let v = last_vehicle();
            if v == () { notify("No vehicle"); } else { native("SET_VEHICLE_ON_GROUND_PROPERLY", [v, 0, 0, 0]); }
        }
        "boost" => {
            let v = vehicle();
            if v == () { notify("Not in a vehicle"); } else {
                let s = native_float("GET_ENTITY_SPEED", [v]);
                let to = if s < 0.0 { 15.0 } else { s + 15.0 };
                if to > 90.0 { to = 90.0; }
                if to < s { to = s; }
                native("SET_VEHICLE_FORWARD_SPEED", [v, to, 0]);
            }
        }
        "waypoint" => { this.teleport_waypoint(ped); }
        "save_position" => {
            this.saved = native_vec3("GET_ENTITY_COORDS", [ped, false]);
            this.save();
            notify(`Position saved ${this.saved}`);
        }
        "go_back" => {
            if this.saved == () { notify("No saved position"); } else {
                let v = vehicle();
                this.place_at(if v == () { ped } else { v }, this.saved);
            }
        }
        "money_1000" => { this.add_money(1000); }
        "money_10000" => { this.add_money(10000); }
        "money_100000" => { this.add_money(100000); }
        "money_minus" => { this.add_money(-1000); }
        _ => {}
    }
}

fn add_money(n) {
    if give_money(n) { notify(if n > 0 { `+$${n}` } else { `-$${-n}` }); }
    else { money(); notify("Money not found yet: try again in a few seconds"); }
}

fn adjust(id, step) {
    switch id {
        "hour" => { native("ADD_TO_CLOCK_TIME", [(step + 24) % 24, 0, 0]); }
        "weather" => {
            this.load_weathers();
            let n = this.weather_list.len();
            if n == 0 { notify("Weather list not found"); return; }
            let i = if this.weather_i >= 0 { this.weather_i } else { weather_now() };
            if i < 0 || i >= n { i = 0; } else { i = (i + n + step) % n; }
            this.weather_i = i;
            native("SET_WEATHER_TYPE", [this.weather_list[i], 1, 1, 0, 0.0, 0, 0]);
        }
        _ => {}
    }
}

fn load_weathers() {
    if this.weather_list.is_empty() { this.weather_list = weathers(); }
}

fn weather_name(hash, i) {
    let k = `${hash}`;
    if k in this.weather_names { this.weather_names[k] } else { `Weather ${i + 1}` }
}

// ---------------------------------------------------------------------
//  The options, applied every second (and at once when they change);
//  an option switched off is undone once.
// ---------------------------------------------------------------------

fn apply(force) {
    let changed = false;
    for k in this.opt.keys() { if this.opt[k] != this.done[k] { changed = true; } }
    if !force && !changed && seconds() - this.last_apply < 1.0 { return; }
    this.last_apply = seconds();
    let ped = player();
    if !ped.valid { return; }
    let o = this.opt;
    let f = this.done;

    if o.god_mode || f.god_mode { native("SET_ENTITY_INVINCIBLE", [ped, o.god_mode]); }
    if o.stamina { native("_RESTORE_PED_STAMINA", [ped, 100.0]); }
    if o.ammo || f.ammo { native("SET_PED_INFINITE_AMMO_CLIP", [ped, o.ammo]); }
    if o.invisible || f.invisible { native("SET_ENTITY_VISIBLE", [ped, !o.invisible]); }
    if o.ignored || f.ignored {
        native("SET_POLICE_IGNORE_PLAYER", [ped, o.ignored]);
        native("SET_EVERYONE_IGNORE_PLAYER", [ped, o.ignored]);
    }
    if o.no_police {
        let max = native_int("GET_MAX_WANTED_LEVEL");
        if this.max_wanted == () { this.max_wanted = max; }
        if max != 0 { native("SET_MAX_WANTED_LEVEL", [0]); }
        if native_int("GET_PLAYER_WANTED_LEVEL", [ped]) > 0 { native("CLEAR_PLAYER_WANTED_LEVEL", [ped]); }
    } else if this.max_wanted != () {
        let m = this.max_wanted;
        native("SET_MAX_WANTED_LEVEL", [if m >= 1 && m <= 10 { m } else { 5 }]);
        this.max_wanted = ();
    }

    // The vehicle you are in, indestructible; the previous one given back.
    let v = vehicle();
    if o.car_god {
        if v != () {
            if this.car != () && this.car != v { this.protect(this.car, false); }
            this.protect(v, true);
            this.car = v;
        }
    } else if this.car != () {
        this.protect(this.car, false);
        this.car = ();
    }
    if o.top_speed {
        if v != () {
            if this.fast_car != () && this.fast_car != v { native("MODIFY_VEHICLE_TOP_SPEED", [this.fast_car, 0.0]); }
            native("MODIFY_VEHICLE_TOP_SPEED", [v, 100.0]);
            this.fast_car = v;
        }
    } else if this.fast_car != () {
        native("MODIFY_VEHICLE_TOP_SPEED", [this.fast_car, 0.0]);
        this.fast_car = ();
    }

    if o.freeze_clock || f.freeze_clock { native("PAUSE_CLOCK", [o.freeze_clock]); }
    if o.slow_motion || f.slow_motion { native("SET_TIME_SCALE", [if o.slow_motion { 0.4 } else { 1.0 }]); }

    this.done = o;
}

fn protect(v, on) {
    native("SET_ENTITY_INVINCIBLE", [v, on]);
    native("SET_VEHICLE_CAN_BE_VISIBLY_DAMAGED", [v, !on]);
    native("SET_VEHICLE_TYRES_CAN_BURST", [v, !on]);
}

// ---------------------------------------------------------------------
//  Teleport: if the ground under the waypoint is not loaded yet, the
//  player waits frozen up in the air (8 s at most), then is put on it.
// ---------------------------------------------------------------------

fn ground(x, y) {
    let z = out();
    let normal = out();
    if native_bool("GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD", [vec3(x, y, 1000.0), z, normal]) { z.float() } else { () }
}

fn place_at(e, p) {
    native("SET_ENTITY_COORDS_NO_OFFSET", [e, p, false, false, false, 0.0]);
}

fn teleport_waypoint(ped) {
    if !native_bool("IS_WAYPOINT_ACTIVE") { notify("No waypoint on the map"); return; }
    let w = native_vec3("_GET_ACTIVE_WAYPOINT_COORDS");
    let v = vehicle();
    let e = if v == () { ped } else { v };
    if this.tp != () { native("FREEZE_ENTITY_POSITION", [this.tp.e, false]); }
    let z = this.ground(w.x, w.y);
    if z != () {
        this.place_at(e, vec3(w.x, w.y, z + 1.0));
        this.tp = ();
    } else {
        let from = native_vec3("GET_ENTITY_COORDS", [e, false]);
        this.place_at(e, vec3(w.x, w.y, 500.0));
        native("FREEZE_ENTITY_POSITION", [e, true]);
        this.tp = #{ e: e, x: w.x, y: w.y, from: from, since: seconds() };
    }
}

fn teleport_step() {
    if this.tp == () { return; }
    let t = this.tp;
    let z = this.ground(t.x, t.y);
    if z != () {
        native("FREEZE_ENTITY_POSITION", [t.e, false]);
        this.place_at(t.e, vec3(t.x, t.y, z + 1.0));
        this.tp = ();
    } else if seconds() - t.since > 8.0 {
        native("FREEZE_ENTITY_POSITION", [t.e, false]);
        this.place_at(t.e, t.from);
        this.tp = ();
        notify("No ground found under the waypoint: back to the start");
    }
}
