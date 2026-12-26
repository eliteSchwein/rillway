#version 300 es
// What is behind the layers of the lock screen: a slanted grid in the dark.
precision highp float;

uniform vec2 screen;
uniform float unit;
uniform vec3 ink;
uniform vec3 warm;
uniform vec3 cold;
// Where the layers are.
uniform vec2 middle;

in vec2 position;
out vec4 color;

float line(float at, float period) {
    float distance = abs(fract(at / period + 0.5) - 0.5) * period;
    return 1.0 - smoothstep(0.4, 1.4, distance / max(unit, 1.0));
}

float noise(vec2 cell) {
    vec3 p = fract(vec3(cell.xyx) * 0.1031);
    p += dot(p, p.yzx + 33.33);
    return fract((p.x + p.y) * p.z);
}

void main() {
    vec2 at = position * screen;
    vec2 away = (at - middle) / screen.y;
    float near = exp(-dot(away, away) * 5.0);
    vec3 result = ink * 0.8;
    result += cold * 0.05 * near;
    result += warm * 0.10 * exp(-3.2 * distance(position, vec2(0.0, 1.0)));
    // The same directions as the edges of the tilted desktop.
    float grid = max(line(at.y + at.x * 0.447, 84.0 * unit), line(at.y - at.x * 0.627, 84.0 * unit));
    result += warm * grid * (0.03 + 0.10 * near);
    // Keeps the gradients from showing steps.
    result += (noise(at) - 0.5) / 255.0;
    color = vec4(result, 1.0);
}
