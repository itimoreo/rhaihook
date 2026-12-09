// =====================================================================
//  Trainer RhaiHook
// =====================================================================
//
// Ouvrir / fermer : F3 au clavier, RB + croix gauche à la manette.
// Dans le menu : HAUT / BAS (croix) pour choisir, ENTREE (A) pour valider,
// GAUCHE / DROITE pour régler une valeur, RETOUR ou ECHAP (B) pour revenir.
// Pendant que le menu est ouvert, le jeu ne voit pas les touches.
//
// Les options cochées sont gardées d'une partie à l'autre
// (RhaiHook\scripts-donnees\trainer.json) et défaites quand le script
// s'arrête. Les arguments des fonctions du jeu sont ceux vérifiés sur la
// build 1.0.2.1 par le trainer de larp.

fn start() {
    // Les touches (modifiables ici).
    this.touche = "F3";
    this.pad_tenu = "PAD_RB";
    this.pad_appui = "PAD_LEFT";

    this.ouvert = false;
    this.pile = ["racine"];
    this.choix = #{};
    this.debut = #{};
    this.rep = #{};
    this.opt = #{
        invincible: false, endurance: false, munitions: false, invisible: false,
        ignore: false, police: false, auto_invincible: false, vitesse: false,
        heure_figee: false, ralenti: false
    };
    this.fait = this.opt;
    this.dernier = -10.0;
    this.max_recherche = ();
    this.auto = ();
    this.auto_rapide = ();
    this.tp = ();
    this.place = ();
    this.meteos = [];
    this.meteo_i = -1;
    this.noms_meteo = #{};
    for p in [
        ["EXTRASUNNY", "Grand soleil"], ["CLEAR", "Dégagé"], ["CLOUDS", "Nuageux"], ["SMOG", "Smog"],
        ["FOGGY", "Brouillard"], ["OVERCAST", "Couvert"], ["RAIN", "Pluie"], ["THUNDER", "Orage"],
        ["CLEARING", "Éclaircies"], ["NEUTRAL", "Neutre"], ["SNOW", "Neige"], ["BLIZZARD", "Blizzard"],
        ["SNOWLIGHT", "Neige légère"], ["XMAS", "Noël"], ["HALLOWEEN", "Halloween"], ["SUNNY", "Ensoleillé"],
        ["STORM", "Tempête"], ["HURRICANE", "Ouragan"], ["HAZE", "Brume"], ["HUMID", "Humide"],
        ["DRIZZLE", "Bruine"], ["WINDY", "Venteux"], ["HEATWAVE", "Canicule"],
        ["TROPICAL_STORM", "Tempête tropicale"], ["SHOWERS", "Averses"]
    ] {
        this.noms_meteo[`${joaat(p[0])}`] = p[1];
    }

    let d = load_data();
    if "options" in d {
        for k in d.options.keys() {
            if k in this.opt { this.opt[k] = d.options[k] == true; }
        }
    }
    if "place" in d && type_of(d.place) == "array" && d.place.len() == 3 {
        this.place = vec3(d.place[0], d.place[1], d.place[2]);
    }
    let actives = this.opt.values().filter(|v| v).len();
    if actives > 0 {
        notify(`Trainer : ${actives} option(s) active(s), ${this.touche} pour le menu`);
    }
}

fn stop() {
    // Tout défaire, sans l'enregistrer : les options reviennent au démarrage.
    if this.tp != () {
        native("FREEZE_ENTITY_POSITION", [this.tp.e, false]);
        this.tp = ();
    }
    let garde = this.opt;
    for k in this.opt.keys() { this.opt[k] = false; }
    this.appliquer(true);
    this.opt = garde;
}

fn tick() {
    if key_pressed(this.touche) || (key_down(this.pad_tenu) && key_pressed(this.pad_appui)) {
        this.ouvert = !this.ouvert;
        if this.ouvert { this.rep = #{}; }
    } else if this.ouvert {
        block_input();
        this.naviguer();
    }
    if this.ouvert { this.dessiner(); }
    this.appliquer(false);
    this.teleport_suite();
}

// ---------------------------------------------------------------------
//  Les menus
// ---------------------------------------------------------------------

fn bascule(id, nom, desc) { #{ k: "bascule", id: id, nom: nom, desc: desc } }
fn action(id, nom, desc) { #{ k: "action", id: id, nom: nom, desc: desc } }
fn sous_menu(id, nom, desc) { #{ k: "menu", id: id, nom: nom, desc: desc } }
fn reglage(id, nom, desc) { #{ k: "reglage", id: id, nom: nom, desc: desc } }
fn info(id, nom, desc) { #{ k: "info", id: id, nom: nom, desc: desc } }

fn titre(id) {
    switch id {
        "racine" => "Menu principal",
        "joueur" => "Joueur",
        "vehicule" => "Véhicule",
        "monde" => "Monde",
        "teleport" => "Téléportation",
        "argent" => "Argent",
        _ => id
    }
}

fn entrees(id) {
    switch id {
        "racine" => [
            sous_menu("joueur", "Joueur", "Santé, armure, munitions, police..."),
            sous_menu("vehicule", "Véhicule", "Réparer, redresser, accélérer, indestructible."),
            sous_menu("monde", "Monde", "Heure, météo, ralenti."),
            sous_menu("teleport", "Téléportation", "Au point de la carte, ou à une position gardée."),
            sous_menu("argent", "Argent", "Ajouter de l'argent liquide."),
            action("tout_couper", "Tout désactiver", "Coupe toutes les options actives.")
        ],
        "joueur" => [
            bascule("invincible", "Invincible", "Le personnage ne prend plus de dégâts."),
            action("soigner", "Soigner", "Remet la santé au maximum."),
            action("armure", "Armure pleine", "Met l'armure au maximum."),
            bascule("endurance", "Endurance infinie", "L'endurance est remise au maximum chaque seconde."),
            bascule("munitions", "Munitions infinies", "Les chargeurs de toutes les armes restent pleins."),
            bascule("invisible", "Invisible", "Le personnage n'est plus visible."),
            bascule("ignore", "Ignoré par tous", "La police et les passants ignorent le joueur."),
            bascule("police", "Pas de police", "Aucun niveau de recherche possible."),
            action("recherche", "Effacer la recherche", "Retire le niveau de recherche actuel.")
        ],
        "vehicule" => [
            bascule("auto_invincible", "Indestructible", "Le véhicule où vous êtes ne s'abîme plus, pneus compris."),
            action("reparer", "Réparer", "Répare le véhicule actuel (ou le dernier)."),
            action("redresser", "Remettre sur ses roues", "Retourne le véhicule actuel (ou le dernier)."),
            action("boost", "Accélération", "Pousse le véhicule vers l'avant (+54 km/h)."),
            bascule("vitesse", "Vitesse max +100 %", "Double la vitesse maximale du véhicule actuel.")
        ],
        "monde" => [
            reglage("heure", "Heure", "GAUCHE / DROITE : une heure de moins ou de plus."),
            bascule("heure_figee", "Figer l'heure", "L'horloge du jeu s'arrête."),
            reglage("meteo", "Météo", "GAUCHE / DROITE : la météo précédente ou suivante du jeu."),
            bascule("ralenti", "Ralenti", "Le temps passe à 40 %.")
        ],
        "teleport" => [
            action("point", "Au point de la carte", "Va au point placé sur la carte (avec le véhicule)."),
            action("garder", "Garder cette position", "Retient l'endroit où vous êtes, même après avoir quitté."),
            action("revenir", "Revenir à la position gardée", "Retourne à l'endroit retenu (avec le véhicule).")
        ],
        "argent" => [
            info("liquide", "Argent liquide", "Ce que le jeu affiche (trouvé en mémoire au premier passage)."),
            action("argent_1000", "+1 000 $", ""),
            action("argent_10000", "+10 000 $", ""),
            action("argent_100000", "+100 000 $", ""),
            action("argent_moins", "-1 000 $", "")
        ],
        _ => []
    }
}

/// La valeur affichée à droite d'un réglage ou d'une info.
fn valeur(id) {
    switch id {
        "heure" => {
            let h = native_int("GET_CLOCK_HOURS");
            `${h} h`
        }
        "meteo" => {
            this.charger_meteos();
            if this.meteos.is_empty() { "?" } else {
                let i = if this.meteo_i >= 0 { this.meteo_i } else { weather_now() };
                if i < 0 || i >= this.meteos.len() { "?" } else { this.nom_meteo(this.meteos[i], i) }
            }
        }
        "liquide" => {
            let m = money();
            if m < 0 { "recherche..." } else { `${m} $` }
        }
        _ => ""
    }
}

// ---------------------------------------------------------------------
//  Le clavier et la manette
// ---------------------------------------------------------------------

/// Une des touches vient d'être appuyée, ou est tenue (répétition).
fn repete(nom, touches) {
    let t = seconds();
    for k in touches {
        if key_pressed(k) {
            this.rep[nom] = t + 0.35;
            return true;
        }
    }
    let tenue = false;
    for k in touches { if key_down(k) { tenue = true; } }
    if tenue && nom in this.rep && t >= this.rep[nom] {
        this.rep[nom] = t + 0.07;
        return true;
    }
    false
}

fn appui(touches) {
    for k in touches { if key_pressed(k) { return true; } }
    false
}

fn naviguer() {
    let menu = this.pile[this.pile.len() - 1];
    let liste = entrees(menu);
    let n = liste.len();
    if n == 0 { return; }
    let i = if menu in this.choix { this.choix[menu] } else { 0 };
    if this.repete("haut", ["HAUT", "PAD_UP"]) { i = (i + n - 1) % n; }
    if this.repete("bas", ["BAS", "PAD_DOWN"]) { i = (i + 1) % n; }
    this.choix[menu] = i;
    let e = liste[i];
    if e.k == "reglage" {
        if this.repete("gauche", ["GAUCHE", "PAD_LEFT"]) { this.regler(e.id, -1); }
        if this.repete("droite", ["DROITE", "PAD_RIGHT"]) { this.regler(e.id, 1); }
    }
    if this.appui(["ENTREE", "PAD_A"]) {
        switch e.k {
            "menu" => { this.pile.push(e.id); }
            "bascule" => {
                this.opt[e.id] = !this.opt[e.id];
                this.garder();
                notify(`${e.nom} : ${if this.opt[e.id] { "activé" } else { "désactivé" }}`);
            }
            "action" => { this.agir(e.id); }
            "reglage" => { this.regler(e.id, 1); }
            _ => {}
        }
    }
    if this.appui(["BACKSPACE", "ECHAP", "PAD_B"]) {
        if this.pile.len() > 1 { this.pile.pop(); } else { this.ouvert = false; }
    }
}

// ---------------------------------------------------------------------
//  Le dessin
// ---------------------------------------------------------------------

fn dessiner() {
    let rose = "#e84a8f";
    let x = 0.025;
    let l = 0.215;
    let y = 0.07;
    let rang = 0.034;
    let visibles = 10;

    let menu = this.pile[this.pile.len() - 1];
    let liste = entrees(menu);
    let n = liste.len();
    let i = if menu in this.choix { this.choix[menu] } else { 0 };

    // L'en-tête.
    draw_rect(x, y, l, 0.075, rose);
    draw_rect(x, y + 0.069, l, 0.006, "#b3306a");
    draw_text("TRAINER", x + l / 2.0, y + 0.012, #{ taille: 44, alignement: "centre" });
    y += 0.075;

    // La barre du menu : son nom, la position.
    draw_rect(x, y, l, 0.032, "#000000eb");
    draw_text(titre(menu).to_upper(), x + 0.008, y + 0.006, #{ taille: 17, couleur: rose, ombre: false });
    draw_text(`${i + 1} / ${n}`, x + l - 0.008, y + 0.006, #{ taille: 17, couleur: "#9aa0a6", alignement: "droite", ombre: false });
    y += 0.032;

    // Les lignes, avec défilement.
    let debut = if menu in this.debut { this.debut[menu] } else { 0 };
    if i < debut { debut = i; }
    if i >= debut + visibles { debut = i - visibles + 1; }
    this.debut[menu] = debut;
    let fin = if n < debut + visibles { n } else { debut + visibles };
    for j in debut..fin {
        let e = liste[j];
        let actif = j == i;
        let ty = y + 0.0055;
        draw_rect(x, y, l, rang, if actif { "#f2f2f2f2" } else { "#0d1117d9" });
        if actif { draw_rect(x, y, 0.003, rang, rose); }
        let texte = if actif { "#0d1117" } else { "#f2f2f2" };
        draw_text(e.nom, x + 0.010, ty, #{ taille: 19, couleur: texte, ombre: false });
        let droite = x + l - 0.008;
        switch e.k {
            "menu" => { draw_text("›", droite, ty - 0.003, #{ taille: 24, couleur: texte, alignement: "droite", ombre: false }); }
            "bascule" => { this.interrupteur(droite, y + rang / 2.0, this.opt[e.id]); }
            "reglage" => {
                let v = this.valeur(e.id);
                let t = if actif { `‹  ${v}  ›` } else { v };
                draw_text(t, droite, ty, #{ taille: 18, couleur: if actif { "#0d1117" } else { "#c9ccd1" }, alignement: "droite", ombre: false });
            }
            "info" => {
                draw_text(this.valeur(e.id), droite, ty, #{ taille: 18, couleur: if actif { "#0d1117" } else { "#c9ccd1" }, alignement: "droite", ombre: false });
            }
            _ => {}
        }
        y += rang;
    }

    // Ce qui dépasse.
    if n > visibles {
        draw_rect(x, y, l, 0.02, "#000000d9");
        let haut = if debut > 0 { "▲" } else { " " };
        let bas = if fin < n { "▼" } else { " " };
        draw_text(`${haut}  ${bas}`, x + l / 2.0, y + 0.002, #{ taille: 13, couleur: "#9aa0a6", alignement: "centre", ombre: false });
        y += 0.02;
    }

    // La description et les touches.
    let desc = liste[i].desc;
    y += 0.004;
    draw_rect(x, y, l, 0.002, rose);
    draw_rect(x, y + 0.002, l, 0.048, "#000000d9");
    if desc != "" {
        draw_text(desc, x + 0.008, y + 0.008, #{ taille: 15, couleur: "#c9ccd1", ombre: false });
    }
    draw_text("Entrée / A : valider   Retour / B : revenir", x + 0.008, y + 0.029, #{ taille: 13, couleur: "#6e757c", ombre: false });
}

/// Un interrupteur dont le bord droit est `droite`, centré sur `cy`.
fn interrupteur(droite, cy, on) {
    let w = 0.024;
    let h = 0.018;
    let x = droite - w;
    let y = cy - h / 2.0;
    draw_rect(x, y, w, h, if on { "#3ecf8e" } else { "#5a5f66" });
    let kw = 0.009;
    let kx = if on { x + w - kw - 0.002 } else { x + 0.002 };
    draw_rect(kx, y + 0.003, kw, h - 0.006, "#ffffff");
}

// ---------------------------------------------------------------------
//  Ce que font les entrées
// ---------------------------------------------------------------------

fn garder() {
    let d = #{ options: this.opt };
    if this.place != () { d.place = [this.place.x, this.place.y, this.place.z]; }
    save_data(d);
}

fn agir(id) {
    let ped = player();
    switch id {
        "tout_couper" => {
            for k in this.opt.keys() { this.opt[k] = false; }
            this.garder();
            notify("Toutes les options sont coupées");
        }
        "soigner" => { notify(if heal() { "Santé au maximum" } else { "Santé introuvable (build inconnue ?)" }); }
        "armure" => { native("SET_PED_ARMOUR", [ped, 100]); notify("Armure pleine"); }
        "recherche" => { native("CLEAR_PLAYER_WANTED_LEVEL", [ped]); notify("Recherche effacée"); }
        "reparer" => {
            let v = last_vehicle();
            if v == () { notify("Pas de véhicule"); } else { native("SET_VEHICLE_FIXED", [v]); notify("Véhicule réparé"); }
        }
        "redresser" => {
            let v = last_vehicle();
            if v == () { notify("Pas de véhicule"); } else { native("SET_VEHICLE_ON_GROUND_PROPERLY", [v, 0, 0, 0]); }
        }
        "boost" => {
            let v = vehicle();
            if v == () { notify("Pas dans un véhicule"); } else {
                let s = native_float("GET_ENTITY_SPEED", [v]);
                let to = if s < 0.0 { 15.0 } else { s + 15.0 };
                if to > 90.0 { to = 90.0; }
                if to < s { to = s; }
                native("SET_VEHICLE_FORWARD_SPEED", [v, to, 0]);
            }
        }
        "point" => { this.teleport_point(ped); }
        "garder" => {
            this.place = native_vec3("GET_ENTITY_COORDS", [ped, false]);
            this.garder();
            notify(`Position gardée ${this.place}`);
        }
        "revenir" => {
            if this.place == () { notify("Aucune position gardée"); } else {
                let v = vehicle();
                this.placer(if v == () { ped } else { v }, this.place);
            }
        }
        "argent_1000" => { this.argent(1000); }
        "argent_10000" => { this.argent(10000); }
        "argent_100000" => { this.argent(100000); }
        "argent_moins" => { this.argent(-1000); }
        _ => {}
    }
}

fn argent(n) {
    if give_money(n) { notify(if n > 0 { `+${n} $` } else { `${n} $` }); }
    else { money(); notify("Argent pas encore trouvé : réessayez dans quelques secondes"); }
}

fn regler(id, sens) {
    switch id {
        "heure" => { native("ADD_TO_CLOCK_TIME", [(sens + 24) % 24, 0, 0]); }
        "meteo" => {
            this.charger_meteos();
            let n = this.meteos.len();
            if n == 0 { notify("Liste des météos introuvable"); return; }
            let i = if this.meteo_i >= 0 { this.meteo_i } else { weather_now() };
            if i < 0 || i >= n { i = 0; } else { i = (i + n + sens) % n; }
            this.meteo_i = i;
            native("SET_WEATHER_TYPE", [this.meteos[i], 1, 1, 0, 0.0, 0, 0]);
        }
        _ => {}
    }
}

fn charger_meteos() {
    if this.meteos.is_empty() { this.meteos = weathers(); }
}

fn nom_meteo(hash, i) {
    let k = `${hash}`;
    if k in this.noms_meteo { this.noms_meteo[k] } else { `Météo ${i + 1}` }
}

// ---------------------------------------------------------------------
//  Les options, appliquées chaque seconde (et tout de suite si elles
//  changent) ; une option coupée est défaite une fois.
// ---------------------------------------------------------------------

fn appliquer(force) {
    let change = false;
    for k in this.opt.keys() { if this.opt[k] != this.fait[k] { change = true; } }
    if !force && !change && seconds() - this.dernier < 1.0 { return; }
    this.dernier = seconds();
    let ped = player();
    if !ped.valid { return; }
    let o = this.opt;
    let f = this.fait;

    if o.invincible || f.invincible { native("SET_ENTITY_INVINCIBLE", [ped, o.invincible]); }
    if o.endurance { native("_RESTORE_PED_STAMINA", [ped, 100.0]); }
    if o.munitions || f.munitions { native("SET_PED_INFINITE_AMMO_CLIP", [ped, o.munitions]); }
    if o.invisible || f.invisible { native("SET_ENTITY_VISIBLE", [ped, !o.invisible]); }
    if o.ignore || f.ignore {
        native("SET_POLICE_IGNORE_PLAYER", [ped, o.ignore]);
        native("SET_EVERYONE_IGNORE_PLAYER", [ped, o.ignore]);
    }
    if o.police {
        let max = native_int("GET_MAX_WANTED_LEVEL");
        if this.max_recherche == () { this.max_recherche = max; }
        if max != 0 { native("SET_MAX_WANTED_LEVEL", [0]); }
        if native_int("GET_PLAYER_WANTED_LEVEL", [ped]) > 0 { native("CLEAR_PLAYER_WANTED_LEVEL", [ped]); }
    } else if this.max_recherche != () {
        let m = this.max_recherche;
        native("SET_MAX_WANTED_LEVEL", [if m >= 1 && m <= 10 { m } else { 5 }]);
        this.max_recherche = ();
    }

    // Le véhicule où l'on est, indestructible ; le précédent rendu.
    let v = vehicle();
    if o.auto_invincible {
        if v != () {
            if this.auto != () && this.auto != v { this.proteger(this.auto, false); }
            this.proteger(v, true);
            this.auto = v;
        }
    } else if this.auto != () {
        this.proteger(this.auto, false);
        this.auto = ();
    }
    if o.vitesse {
        if v != () {
            if this.auto_rapide != () && this.auto_rapide != v { native("MODIFY_VEHICLE_TOP_SPEED", [this.auto_rapide, 0.0]); }
            native("MODIFY_VEHICLE_TOP_SPEED", [v, 100.0]);
            this.auto_rapide = v;
        }
    } else if this.auto_rapide != () {
        native("MODIFY_VEHICLE_TOP_SPEED", [this.auto_rapide, 0.0]);
        this.auto_rapide = ();
    }

    if o.heure_figee || f.heure_figee { native("PAUSE_CLOCK", [o.heure_figee]); }
    if o.ralenti || f.ralenti { native("SET_TIME_SCALE", [if o.ralenti { 0.4 } else { 1.0 }]); }

    this.fait = o;
}

fn proteger(v, on) {
    native("SET_ENTITY_INVINCIBLE", [v, on]);
    native("SET_VEHICLE_CAN_BE_VISIBLY_DAMAGED", [v, !on]);
    native("SET_VEHICLE_TYRES_CAN_BURST", [v, !on]);
}

// ---------------------------------------------------------------------
//  La téléportation : si le sol n'est pas encore chargé sous le point,
//  le joueur attend figé en hauteur (8 s au plus), puis est posé dessus.
// ---------------------------------------------------------------------

fn sol(x, y) {
    let z = out();
    let normale = out();
    if native_bool("GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD", [vec3(x, y, 1000.0), z, normale]) { z.float() } else { () }
}

fn placer(e, p) {
    native("SET_ENTITY_COORDS_NO_OFFSET", [e, p, false, false, false, 0.0]);
}

fn teleport_point(ped) {
    if !native_bool("IS_WAYPOINT_ACTIVE") { notify("Aucun point sur la carte"); return; }
    let w = native_vec3("_GET_ACTIVE_WAYPOINT_COORDS");
    let v = vehicle();
    let e = if v == () { ped } else { v };
    if this.tp != () { native("FREEZE_ENTITY_POSITION", [this.tp.e, false]); }
    let z = this.sol(w.x, w.y);
    if z != () {
        this.placer(e, vec3(w.x, w.y, z + 1.0));
        this.tp = ();
    } else {
        let depart = native_vec3("GET_ENTITY_COORDS", [e, false]);
        this.placer(e, vec3(w.x, w.y, 500.0));
        native("FREEZE_ENTITY_POSITION", [e, true]);
        this.tp = #{ e: e, x: w.x, y: w.y, depart: depart, depuis: seconds() };
    }
}

fn teleport_suite() {
    if this.tp == () { return; }
    let t = this.tp;
    let z = this.sol(t.x, t.y);
    if z != () {
        native("FREEZE_ENTITY_POSITION", [t.e, false]);
        this.placer(t.e, vec3(t.x, t.y, z + 1.0));
        this.tp = ();
    } else if seconds() - t.depuis > 8.0 {
        native("FREEZE_ENTITY_POSITION", [t.e, false]);
        this.placer(t.e, t.depart);
        this.tp = ();
        notify("Pas de sol trouvé sous le point : retour au départ");
    }
}
