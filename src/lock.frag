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

in vec2 position;
out vec4 color;

float noise(vec2 cell) {
    vec3 p = fract(vec3(cell.xyx) * 0.1031);
    p += dot(p, p.yzx + 33.33);
    return fract((p.x + p.y) * p.z);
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
    float inside = min(min(at.x, far.x), min(at.y, far.y));
    // Two opposite corners are cut off.
    inside = min(inside, (at.x + at.y - cut) * 0.7071);
    inside = min(inside, (far.x + far.y - cut) * 0.7071);
    float pixel = max(fwidth(inside), 0.0001);
    float coverage = clamp(inside / pixel + 0.5, 0.0, 1.0);
    if (dash > 0.0) {
        coverage *= step(0.5, fract(at.x / dash));
    }

    vec2 place = position + vec2(shift / extent.x, 0.0);
    vec4 picture = texture(image, (place - 0.5) * crop + 0.5);
    picture *= has_image * step(0.0, place.x) * step(place.x, 1.0);
    vec4 result = picture + vec4(fill.rgb * fill.a, fill.a) * (1.0 - picture.a);
    result.rgb *= brightness;
    float line = frame.a * (1.0 - smoothstep(1.4 * unit, 1.4 * unit + pixel, inside));
    result = mix(result, vec4(frame.rgb, 1.0), line);
    result.rgb += glow * edge * 0.5 * result.a;
    color = result * coverage * opacity;
}
