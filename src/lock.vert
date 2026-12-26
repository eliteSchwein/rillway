#version 300 es
// Top left, top right, bottom left, bottom right, in pixels.
uniform vec2 corners[4];
// How far away each corner is, compared to the screen.
uniform float depths[4];
uniform vec2 screen;

out vec2 position;

void main() {
    vec2 corner = corners[gl_VertexID];
    float depth = depths[gl_VertexID];
    position = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    // The graphics card divides by the depth again, which also corrects the picture.
    gl_Position = vec4(corner.x / screen.x * 2.0 - 1.0, 1.0 - corner.y / screen.y * 2.0, 0.0, 1.0) * depth;
}
