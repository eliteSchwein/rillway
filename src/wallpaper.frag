#version 300 es
// Tears the old wallpaper apart along a slanted front, and leaves the new one behind it.
precision highp float;
precision highp int;

uniform sampler2D old_image;
uniform sampler2D new_image;
// How much of each image is visible, so that it covers the screen without being distorted.
uniform vec2 old_crop;
uniform vec2 new_crop;
uniform vec2 size;
// From 0 to 1. The new wallpaper is untouched at 1.
uniform float progress;

in vec2 position;
out vec4 color;

const vec3 CYAN = vec3(0.369, 0.965, 1.0);
const vec3 RED = vec3(1.0, 0.294, 0.271);
// The steps of the noise during one transition.
const float STEPS = 34.0;

float noise(vec2 cell) {
    vec3 p = fract(vec3(cell.xyx) * 0.1031);
    p += dot(p, p.yzx + 33.33);
    return fract((p.x + p.y) * p.z);
}

vec3 old_color(vec2 at) {
    return texture(old_image, (at - 0.5) * old_crop + 0.5).rgb;
}

vec3 new_color(vec2 at) {
    return texture(new_image, (at - 0.5) * new_crop + 0.5).rgb;
}

vec3 split(vec2 at, float amount, bool is_new) {
    vec2 offset = vec2(amount, 0.0);
    return is_new
        ? vec3(new_color(at + offset).r, new_color(at).g, new_color(at - offset).b)
        : vec3(old_color(at + offset).r, old_color(at).g, old_color(at - offset).b);
}

void main() {
    if (progress >= 1.0) {
        color = vec4(new_color(position), 1.0);
        return;
    }
    float aspect = size.x / size.y;
    float tick = floor(progress * STEPS);
    // Fades all effects in and out.
    float strength = smoothstep(0.0, 0.08, progress) * (1.0 - smoothstep(0.86, 1.0, progress));

    // The front leans like the lines of the bar and is torn into strips.
    float strip = floor(position.y * 46.0);
    float wide_strip = floor(position.y * 11.0 + noise(vec2(tick, 3.0)));
    float torn = (noise(vec2(strip, tick)) - 0.5) * 0.10
        + (noise(vec2(wide_strip, floor(tick / 3.0))) - 0.5) * 0.16;
    float across = position.x + (position.y - 0.5) * 0.32 / aspect + torn * strength;
    float behind = mix(-0.3, 1.3, progress) - across;
    float near = exp(-abs(behind) * 8.0) * strength;

    // Single blocks switch ahead of the front, and a few stay behind it.
    vec2 block = floor(position * vec2(16.0 * aspect, 30.0));
    float chance = noise(block + floor(tick / 2.0) * 17.0);
    bool is_new = behind > 0.0;
    if (chance > 1.0 - near * 0.55) {
        is_new = !is_new;
    }

    // The strips slide sideways, the more the closer they are to the front.
    float slide = (noise(vec2(wide_strip, tick + 7.0)) - 0.5) * near * 0.16
        + (noise(vec2(strip, tick + 19.0)) - 0.5) * near * 0.05;
    vec2 at = position + vec2(slide, 0.0);
    vec3 result = split(at, near * 0.014 + strength * 0.0012, is_new);

    // Scan lines and colored interference.
    float pixel = position.y * size.y;
    result *= 1.0 - near * 0.38 * step(0.5, fract(pixel / 4.0));
    float interference = step(0.93, noise(vec2(strip * 3.0, tick + 41.0))) * near;
    result = mix(result, chance > 0.5 ? CYAN : RED, interference * 0.55);

    // The front itself: a cyan edge with a red one behind it.
    float line = 2.2 / size.x;
    result = mix(result, CYAN, strength * (1.0 - smoothstep(line, line * 2.0, abs(behind))));
    result += CYAN * strength * 0.30 * exp(-abs(behind) * 70.0);
    result = mix(result, RED, strength * 0.9
        * (1.0 - smoothstep(line, line * 2.0, abs(behind - 0.012))));
    color = vec4(result, 1.0);
}
