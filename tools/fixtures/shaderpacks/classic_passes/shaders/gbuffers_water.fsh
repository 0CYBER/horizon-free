#version 120
uniform sampler2D texture;
uniform sampler2D lightmap;
varying vec2 uv;
varying vec2 light;
varying vec4 tint;
/* DRAWBUFFERS:0 */
void main() {
    gl_FragData[0] = texture2D(texture, uv) * tint * texture2D(lightmap, light);
}
