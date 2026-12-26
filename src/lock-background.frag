#version 300 es
// What is behind the layers of the lock screen: a slanted grid in the dark,
// with lights that run along its lines and waves that start at the layers.
precision highp float;

uniform vec2 screen;
uniform float unit;
uniform vec3 ink;
uniform vec3 warm;
uniform vec3 cold;
// Where the layers are.
uniform vec2 middle;
// In seconds. Starts again after PERIOD, so everything has to repeat within that.
uniform float time;
// How much of the movement is visible.
uniform float motion;
// The middle of the text, and half of its size. Little moves behind it.
uniform vec4 text;

in vec2 position;
out vec4 color;

const float PERIOD = 60.0;
// The distance of the lines in pixels of the design.
const float CELL = 84.0;

float line(float at, float period) {
    float distance = abs(fract(at / period + 0.5) - 0.5) * period;
    return 1.0 - smoothstep(0.4, 1.4, distance / max(unit, 1.0));
}

float noise(vec2 cell) {
    vec3 p = fract(vec3(cell.xyx) * 0.1031);
    p += dot(p, p.yzx + 33.33);
    return fract((p.x + p.y) * p.z);
}

// The lights on the lines of one direction. `across` counts the lines, `along` is in pixels of the
// design. Contains how bright they are, and which of the two colors they have.
vec2 lights(float across, float along, float seed) {
    float index = floor(across + 0.5);
    float chance = noise(vec2(index + 200.0, seed));
    float kind = noise(vec2(seed, index + 300.0));
    // Only whole turns repeat without a jump.
    float turns = 7.0 + floor(kind * 7.0);
    float way = fract(kind * 13.0) < 0.5 ? -1.0 : 1.0;
    const float LENGTH = 1500.0;
    float behind = fract(time / PERIOD * turns + chance * 7.0 - way * along / LENGTH) * LENGTH;
    float tail = exp(-behind / 75.0) + 1.2 * exp(-behind / 7.0);
    return vec2(tail * step(0.4, chance), step(0.72, kind));
}

void main() {
    vec2 at = position * screen;
    vec2 away = (at - middle) / screen.y;
    float near = exp(-dot(away, away) * 5.0);
    vec3 result = ink * 0.8;
    result += cold * 0.05 * near;
    result += warm * 0.10 * exp(-3.2 * distance(position, vec2(0.0, 1.0)));
    // The same directions as the edges of the tilted desktop.
    vec2 across = vec2(at.y + at.x * 0.447, at.y - at.x * 0.627);
    vec2 lines = vec2(line(across.x, CELL * unit), line(across.y, CELL * unit));
    float grid = max(lines.x, lines.y);
    result += warm * grid * (0.03 + 0.10 * near);

    vec2 outside = max(abs(at - text.xy) - text.zw, 0.0) / (CELL * unit);
    float visible = motion * mix(0.12, 1.0, smoothstep(0.0, 1.0, length(outside)));

    // The wave has the shape of the cells.
    vec2 from = abs(across - vec2(middle.y + middle.x * 0.447, middle.y - middle.x * 0.627));
    float reached = fract(time / PERIOD * 10.0);
    float ahead = (reached * 1.9 * screen.y - max(from.x, from.y)) / (CELL * unit);
    // Rises quickly at the front, and fades slowly behind it.
    float wave = smoothstep(0.0, 0.5, ahead) * exp(-max(ahead, 0.0) * 0.8) * (1.0 - reached) * visible;
    result += mix(warm, cold, 0.35) * grid * wave * 0.30;
    vec2 cell = floor(across / (CELL * unit));
    float chosen = step(0.86, noise(cell + 100.0 + floor(time / PERIOD * 10.0) * 7.0));
    result += warm * chosen * wave * 0.16;

    for (int side = 0; side < 2; side += 1) {
        float slope = side == 0 ? 1.095 : 1.180;
        vec2 light = lights(across[side] / (CELL * unit), at.x * slope / unit, float(side) * 37.0 + 5.0);
        vec3 tint = mix(cold, warm, light.y);
        result += tint * lines[side] * light.x * (0.35 + 0.35 * near) * visible;
    }
    // Keeps the gradients from showing steps.
    result += (noise(at) - 0.5) / 255.0;
    color = vec4(result, 1.0);
}
