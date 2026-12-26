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
// How far the front moves sideways per pixel of height.
const float LEAN = 0.32;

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
    float tick = floor(progress * STEPS);
    // Fades all effects in and out.
    float strength = smoothstep(0.0, 0.08, progress) * (1.0 - smoothstep(0.86, 1.0, progress));

    // All distances are in pixels of a small screen. They grow only a little on larger ones, which
    // show finer and more pieces instead of huge ones that jump across half of the screen.
    float unit = pow(min(size.x, size.y) / 600.0, 0.3);
    vec2 area = size / unit;
    vec2 place = position * area;

    // The front leans like the lines of the bar and is torn into strips.
    float strip = floor(place.y / 13.0);
    float wide_strip = floor(place.y / 55.0 + noise(vec2(tick, 3.0)));
    float torn = (noise(vec2(strip, tick)) - 0.5) * 100.0
        + (noise(vec2(wide_strip, floor(tick / 3.0))) - 0.5) * 160.0;
    float across = place.x + (place.y - 0.5 * area.y) * LEAN + torn * strength;
    // Begins and ends outside of the screen, wherever it is torn to.
    float margin = 0.5 * LEAN * area.y + 190.0;
    float behind = mix(-margin, area.x + margin, progress) - across;
    float near = exp(-abs(behind) / (66.0 + 0.06 * area.x)) * strength;

    // Single blocks switch ahead of the front, and a few stay behind it.
    vec2 block = floor(place / vec2(37.0, 20.0));
    float chance = noise(block + floor(tick / 2.0) * 17.0);
    bool is_new = behind > 0.0;
    if (chance > 1.0 - near * 0.55) {
        is_new = !is_new;
    }

    // The strips slide sideways, the more the closer they are to the front.
    float slide = (noise(vec2(wide_strip, tick + 7.0)) - 0.5) * near * 160.0
        + (noise(vec2(strip, tick + 19.0)) - 0.5) * near * 50.0;
    vec2 at = position + vec2(slide / area.x, 0.0);
    vec3 result = split(at, (near * 14.0 + strength * 1.2) / area.x, is_new);

    // Scan lines and colored interference.
    result *= 1.0 - near * 0.38 * step(0.5, fract(place.y / 4.0));
    float interference = step(0.93, noise(vec2(strip * 3.0, tick + 41.0))) * near;
    result = mix(result, chance > 0.5 ? CYAN : RED, interference * 0.55);

    // The front itself: a cyan edge with a red one behind it.
    result = mix(result, CYAN, strength * (1.0 - smoothstep(2.2, 4.4, abs(behind))));
    result += CYAN * strength * 0.30 * exp(-abs(behind) / 14.6);
    result = mix(result, RED, strength * 0.9 * (1.0 - smoothstep(2.2, 4.4, abs(behind - 12.0))));
    color = vec4(result, 1.0);
}
