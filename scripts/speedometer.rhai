// Speedometer: the speed of the vehicle you are in, in km/h, at the bottom
// right of the screen. Nothing on foot.

fn tick() {
    let v = vehicle();
    if v == () {
        hide();
        return;
    }
    // GET_ENTITY_SPEED gives metres per second.
    let ms = native_float("GET_ENTITY_SPEED", [v]);
    let kmh = (ms * 3.6).round().to_int();
    show(`${kmh} km/h`);
}

fn stop() {
    hide();
}
