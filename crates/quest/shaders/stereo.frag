#version 300 es
#ifdef VIDEO
#extension GL_OES_EGL_image_external_essl3 : require
#endif
precision highp float;
in highp vec3 ray;
out vec4 color;
#ifdef VIDEO
uniform highp samplerExternalOES image;
#else
uniform highp sampler2D image;
#endif
uniform mat4 transform;
uniform vec2 half_texel;
uniform float right_eye;
uniform float gamma_power;
void main(){
    // Do the perspective divide per fragment. A ray beyond the old
    // frustum has no valid data. Never copy a border or the other eye.
    vec2 uv=ray.xy/max(ray.z,0.00001);
    if(ray.z<=0.0 || any(lessThan(uv,vec2(0.0))) || any(greaterThan(uv,vec2(1.0)))){
        color=vec4(0.0,0.0,0.0,1.0);
        return;
    }
    // Clamp *before* selecting the eye to keep bilinear taps in its half.
    vec2 sample_uv=clamp(uv,half_texel,1.0-half_texel);
    sample_uv.x=(sample_uv.x+right_eye)*0.5;
    vec2 st=(transform*vec4(sample_uv,0.0,1.0)).xy;
    vec3 rgb=texture(image,st).rgb;
    color=vec4(pow(max(rgb,vec3(0.0)),vec3(gamma_power)),1.0);
}
