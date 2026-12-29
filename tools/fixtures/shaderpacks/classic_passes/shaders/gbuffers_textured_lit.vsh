#version 120
varying vec2 uv;
varying vec2 light;
varying vec4 tint;
void main() {
    gl_Position = ftransform();
    uv = (gl_TextureMatrix[0] * gl_MultiTexCoord0).st;
    light = (gl_TextureMatrix[1] * gl_MultiTexCoord1).st;
    tint = gl_Color;
}
