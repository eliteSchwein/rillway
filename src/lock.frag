#version 300 es
// One layer of the lock screen: a picture or a plain color, with cut corners and a frame.
precision highp float;

uniform sampler2D image;
uniform float has_image;
// How much of the image is visible, so that it covers the layer without being distorted.
uniform vec2 crop;
// The size of the layer in pixels before it is tilted.
uniform vec2 extent;
// The size of one pixel of the design.
uniform float unit;
// Replaces the image where it is transparent, or completely without one.
uniform vec4 fill;
uniform vec4 frame;
uniform float cut;
uniform float brightness;
uniform float opacity;
// Leaves gaps along the layer.
uniform float dash;
// The part that is visible already, from the left. Its edge is slanted.
uniform float reveal;
uniform vec3 glow;
uniform float tick;
// The time in seconds for the warning on a window that must not be shown, or negative.
uniform float alarm;

in vec2 position;
out vec4 color;

float noise(vec2 cell) {
    vec3 p = fract(vec3(cell.xyx) * 0.1031);
    p += dot(p, p.yzx + 33.33);
    return fract((p.x + p.y) * p.z);
}

const vec3 ALARM_RED = vec3(1.0, 0.294, 0.271);
const vec3 ALARM_STRIPES = vec3(0.639, 0.188, 0.184);
const vec3 ALARM_CYAN = vec3(0.369, 0.965, 1.0);
const vec3 ALARM_INK = vec3(0.043, 0.016, 0.02);

// 1 between the edges, and softened by the size of a pixel.
float between(float at, float from, float to, float soft) {
    return clamp((at - from) / soft + 0.5, 0.0, 1.0) * clamp((to - at) / soft + 0.5, 0.0, 1.0);
}

// The same warning as in ui/locked-window.slint. Its distances are in pixels of that design.
vec3 warning(vec2 at, vec2 size, float soft) {
    float middle = abs(at.y / size.y - 0.5) * 2.0;
    vec3 result = mix(vec3(0.07, 0.024, 0.04), vec3(0.16, 0.043, 0.055), middle);

    // A scan line runs down, followed by its glow.
    float line = mod(alarm, 2.6) / 2.6 * (size.y + 64.0);
    float behind = line - at.y;
    result = mix(result, ALARM_RED, 0.26 * (1.0 - behind / 64.0) * step(0.0, behind) * step(behind, 64.0));
    result = mix(result, ALARM_RED, between(behind, 0.0, 1.5, soft));

    // Broken data that jumps around.
    float jump = floor(alarm / 0.11);
    for (float row = 0.0; row < 7.0; row += 1.0) {
        float chance = mod(jump * (row + 3.0) * 7.0 + row * 41.0, 97.0) / 97.0;
        vec2 start = vec2(chance * size.x * 0.8, 14.0 + (row + 0.5) * (size.y - 28.0) / 7.0);
        vec2 end = start + vec2(4.0 + mod(row * 13.0 + jump * 5.0, 29.0), mod(row, 3.0) == 0.0 ? 2.0 : 1.0);
        float there = between(at.x, start.x, end.x, soft) * between(at.y, start.y, end.y, soft);
        vec3 tint = mod(row, 4.0) == 1.0 ? ALARM_CYAN : ALARM_RED;
        result = mix(result, tint, 0.45 * there * step(0.35, chance));
    }

    // Bands with warning stripes at both ends, which move in opposite directions.
    float drift = mod(alarm, 0.9) / 0.9 * 18.0;
    bool is_top = at.y < size.y * 0.5;
    float down = is_top ? at.y : at.y - size.y + 9.0;
    float stripe = mod(at.x + down + (is_top ? -drift : drift), 18.0);
    vec3 band = mix(ALARM_INK, ALARM_STRIPES, between(stripe, 9.0, 18.0, soft));
    float is_band = 1.0 - smoothstep(9.0 - soft, 9.0, min(at.y, size.y - at.y));
    return mix(result, band, is_band * step(100.0, size.y));
}

// The distance from a straight edge, and the size of a pixel in the same direction. Only distances
// from a single edge may be measured: where two of them meet, drivers that measure four pixels at
// once would get another size.
vec2 measured(float inside) {
    return vec2(inside, max(fwidth(inside), 0.0001));
}

vec2 nearest(vec2 a, vec2 b) {
    return a.x <= b.x ? a : b;
}

void main() {
    vec2 at = position * extent;
    float shift = 0.0;
    float edge = 0.0;
    if (reveal < 1.0) {
        // Rows jump sideways until they are in place.
        float band = floor(at.y / (9.0 * unit));
        shift = (noise(vec2(band, tick)) - 0.5) * 46.0 * unit * (1.0 - reveal) * step(0.55, noise(vec2(tick, band)));
        float front = reveal * (extent.x + extent.y * 0.35 + 60.0 * unit) - at.y * 0.35;
        if (at.x > front) {
            discard;
        }
        edge = 1.0 - smoothstep(0.0, 26.0 * unit, front - at.x);
    }

    vec2 far = extent - at;
    vec2 border = nearest(measured(at.x), measured(far.x));
    border = nearest(border, nearest(measured(at.y), measured(far.y)));
    // Two opposite corners are cut off.
    border = nearest(border, measured((at.x + at.y - cut) * 0.7071));
    border = nearest(border, measured((far.x + far.y - cut) * 0.7071));
    float inside = border.x;
    float pixel = border.y;
    float coverage = clamp(inside / pixel + 0.5, 0.0, 1.0);
    if (dash > 0.0) {
        coverage *= step(0.5, fract(at.x / dash));
    }

    vec2 place = position + vec2(shift / extent.x, 0.0);
    vec4 picture = texture(image, (place - 0.5) * crop + 0.5);
    picture *= has_image * step(0.0, place.x) * step(place.x, 1.0);
    if (alarm >= 0.0) {
        float scale = 2.0 * unit;
        vec2 soft = fwidth(at) / scale;
        vec3 ground = warning(at / scale, extent / scale, max(max(soft.x, soft.y), 0.001));
        if (mod(floor(alarm / 0.11), 23.0) < 3.0) {
            // The label jumps aside and leaves a copy behind.
            vec2 aside = vec2(3.0 * scale / extent.x, 0.0);
            picture = texture(image, place - aside);
            ground = mix(ground, ALARM_CYAN, texture(image, place + aside).a * 0.6);
        }
        picture += vec4(ground, 1.0) * (1.0 - picture.a);
    }
    vec4 result = picture + vec4(fill.rgb * fill.a, fill.a) * (1.0 - picture.a);
    result.rgb *= brightness;
    float line = frame.a * (1.0 - smoothstep(1.4 * unit, 1.4 * unit + pixel, inside));
    result = mix(result, vec4(frame.rgb, 1.0), line);
    result.rgb += glow * edge * 0.5 * result.a;
    color = result * coverage * opacity;
}
