#version 300 es
// What is behind the layers of the lock screen: a city at night and its reflection on a wet street.
precision highp float;

uniform vec2 screen;
uniform float unit;
uniform vec3 ink;
uniform vec3 warm;
uniform vec3 cold;
// In seconds.
uniform float time;

in vec2 position;
out vec4 color;

// Where the street ends, as a share of the height.
const float HORIZON = 0.6;

float noise(vec2 cell) {
    vec3 p = fract(vec3(cell.xyx) * 0.1031);
    p += dot(p, p.yzx + 33.33);
    return fract((p.x + p.y) * p.z);
}

// Distances are shares of the height, starting at the horizon.
vec3 city(vec2 at) {
    vec3 result = ink * 0.7;
    result += warm * 0.30 * exp(-at.y * 6.5);
    result += cold * 0.10 * exp(-at.y * 2.4);

    float pixel = 1.0 / screen.y;
    for (float row = 0.0; row < 3.0; row += 1.0) {
        float width = 0.052 + row * 0.03;
        float across = (at.x + 7.0 + row * 0.37) / width;
        float house = floor(across);
        float chance = noise(vec2(house, row * 17.0 + 3.0));
        float height = (0.44 - row * 0.12) * (0.25 + 0.75 * chance * chance) + 0.03;
        // Some have a narrower tower on top.
        float inner = abs(fract(across) - 0.5);
        height += inner < 0.22 && chance > 0.45 ? 0.045 : 0.0;
        float is_house = clamp((height - at.y) / pixel, 0.0, 1.0);
        if (is_house <= 0.0) {
            continue;
        }
        // Far away ones disappear in the haze.
        vec3 wall = mix(ink * 0.55, warm * 0.16 + cold * 0.05, exp(-at.y * 9.0) * (0.75 - row * 0.2));
        vec3 light = noise(vec2(house, row + 40.0)) > 0.55 ? cold : warm;

        vec2 size = vec2(0.0062, 0.0105) * (0.8 + row * 0.35);
        vec2 cell = vec2(fract(across) * width, at.y) / size;
        vec2 inside = abs(fract(cell) - 0.5);
        float lit = noise(floor(cell) + vec2(house * 13.0, row * 71.0));
        // A few of them change from time to time.
        lit = fract(lit + 0.4 * noise(vec2(floor(time * 0.3 + lit * 9.0), lit * 91.0)) * step(0.9, lit));
        float window = step(0.70, lit) * step(inside.x, 0.30) * step(inside.y, 0.26);
        wall += light * window * (0.16 + 0.55 * fract(lit * 37.0)) * (0.45 + row * 0.2);

        // Advertisement: a glowing bar along the edge of the house.
        if (chance > 0.62) {
            float flicker = 1.0 - 0.6 * step(0.93, noise(vec2(floor(time * 11.0), house)));
            float away = abs(fract(across) - 0.16) * width;
            float tall = step(height * 0.35, at.y) * step(at.y, height * 0.88);
            wall += light * flicker * tall * (0.9 * step(away, 0.0016) + 0.4 * exp(-away * 190.0));
        }
        result = mix(result, wall, is_house);
    }

    // Traffic between the towers.
    for (float lane = 0.0; lane < 5.0; lane += 1.0) {
        float height = 0.13 + lane * 0.052;
        float way = mod(lane, 2.0) == 0.0 ? 1.0 : -1.0;
        float along = fract(at.x * way / 1.3 - time * (0.018 + lane * 0.004) + lane * 0.37);
        float front = (1.0 - along) * 1.3;
        float tail = exp(-front * 26.0) * exp(-abs(at.y - height) * 900.0);
        float lamp = exp(-length(vec2(front, at.y - height)) * 420.0);
        result += (way > 0.0 ? cold : warm) * (0.55 * tail + 1.2 * lamp);
    }
    return result;
}

void main() {
    vec2 at = vec2((position.x - 0.5) * screen.x / screen.y, HORIZON - position.y);
    vec3 result;
    if (at.y >= 0.0) {
        result = city(at);
    } else {
        float below = -at.y;
        // Ripples break up the reflection, more so close by.
        vec2 mirrored = vec2(at.x, below * 1.15);
        float ripple = noise(vec2(floor(below * 260.0), floor(time * 7.0)));
        mirrored.x += (ripple - 0.5) * 0.10 * below;
        mirrored.x += sin(below * 130.0 - time * 1.7) * 0.012 * below;
        result = city(mirrored) * 0.5 * exp(-below * 3.4) + ink * 0.35;

        // The lines on the street meet at the horizon.
        float far = 0.16 / max(below, 0.0005);
        vec2 street = vec2(at.x * far * 6.0, far * 5.0 + time * 0.10);
        vec2 soft = max(fwidth(street), 0.0001);
        vec2 lines = 1.0 - smoothstep(vec2(0.0), soft * 1.5 * max(unit, 1.0), abs(fract(street + 0.5) - 0.5));
        lines *= 1.0 - smoothstep(0.15, 0.6, soft);
        result += warm * max(lines.x, lines.y) * (0.10 + 0.5 * below);
        // Light runs along some of them, towards the city.
        float line = floor(street.x + 0.5);
        float run = fract(far * 0.55 - time * 0.22 + noise(vec2(line, 5.0)));
        result += cold * lines.x * step(0.45, noise(vec2(line, 9.0))) * exp(-run * 7.0) * 1.2;
    }
    result += warm * 0.35 * exp(-abs(at.y) * 95.0);

    // Rain.
    for (float layer = 0.0; layer < 2.0; layer += 1.0) {
        vec2 drop = vec2(at.x + at.y * 0.07, at.y) * vec2(130.0 - layer * 50.0, 3.2 - layer);
        float column = floor(drop.x);
        float fall = fract(drop.y + time * (1.5 + noise(vec2(column, layer)) * 0.8) + noise(vec2(layer, column)));
        float there = step(0.72, noise(vec2(column, layer + 21.0))) * smoothstep(0.86, 1.0, 1.0 - fall);
        result += (cold * 0.6 + 0.4) * there * exp(-abs(fract(drop.x) - 0.5) * 9.0) * 0.10;
    }

    // Keeps the text on the left readable.
    result *= mix(0.22, 1.0, smoothstep(0.22, 0.52, position.x));
    vec2 edge = position - 0.5;
    result *= 1.0 - 0.75 * dot(edge, edge);
    // Keeps the gradients from showing steps.
    result += (noise(position * screen) - 0.5) / 255.0;
    color = vec4(result, 1.0);
}
