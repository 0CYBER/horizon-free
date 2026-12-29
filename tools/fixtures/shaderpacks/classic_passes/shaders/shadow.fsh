#version 120
uniform sampler2D texture;
varying vec2 uv;
void main() {
    gl_FragData[0] = texture2D(texture, uv);
}
