// Compteur de vitesse : la vitesse du véhicule où vous êtes, en km/h, en
// bas à droite de l'écran. Rien à pied.

fn tick() {
    let v = vehicle();
    if v == () {
        hide();
        return;
    }
    // GET_ENTITY_SPEED donne des mètres par seconde.
    let ms = native_float("GET_ENTITY_SPEED", [v]);
    let kmh = (ms * 3.6).round().to_int();
    show(`${kmh} km/h`);
}

fn stop() {
    hide();
}
