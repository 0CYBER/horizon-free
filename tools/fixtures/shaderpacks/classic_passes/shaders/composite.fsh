#version 120
uniform sampler2D colortex0;
uniform sampler2D depthtex0;
uniform sampler2D shadowtex0;
uniform mat4 gbufferProjectionInverse;
uniform mat4 gbufferModelViewInverse;
uniform mat4 shadowModelView;
uniform mat4 shadowProjection;
varying vec2 uv;
/* DRAWBUFFERS:0 */
void main() {
    vec4 colour = texture2D(colortex0, uv);
    float depth = texture2D(depthtex0, uv).r;
    if (depth < 1.0) {
        vec4 view = gbufferProjectionInverse * vec4(vec3(uv, depth) * 2.0 - 1.0, 1.0);
        vec4 player = gbufferModelViewInverse * vec4(view.xyz / view.w, 1.0);
        vec4 sun = shadowProjection * (shadowModelView * player);
        vec3 at = sun.xyz * 0.5 + 0.5;
        if (at.z - 0.002 > texture2D(shadowtex0, at.xy).r) {
            colour.rgb *= 0.6;
        }
    }
    gl_FragData[0] = colour;
}
