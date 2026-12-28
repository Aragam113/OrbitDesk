#version 300 es
#ifdef VIDEO
#extension GL_OES_EGL_image_external_essl3 : require
#endif
precision highp float;
in highp vec2 uv;
out vec4 color;
#ifdef VIDEO
uniform samplerExternalOES image;
#else
uniform sampler2D image;
#endif
uniform mat4 transform;
uniform vec2 size;
uniform vec2 pointer;
uniform vec2 secondary;
uniform float gain;
uniform float gamma_power;
uniform bool loaded;
uniform bool aperture;
uniform bool fit_card;
uniform float time;
float box(vec2 p,vec2 b,float radius){
    vec2 d=abs(p)-b+radius;
    return min(max(d.x,d.y),0.0)+length(max(d,0.0))-radius;
}
void main(){
    float d=box((uv-0.5)*size,size*0.5,0.024);
    if(d>0.0)discard;
    if(aperture){color=vec4(0.0);return;}
    vec3 rgb;
    if(loaded){
        vec2 st=(transform*vec4(uv,0.0,1.0)).xy;
        if(fit_card){
            float ratio=(size.x/size.y)/(16.0/9.0);
            st=(st-0.5)*max(vec2(1.0),vec2(ratio,1.0/ratio))+0.5;
        }
        rgb=texture(image,st).rgb*gain;
    }else{
        float f=length((uv-0.5)*size);
        float halo=1.0-smoothstep(0.0,0.005,abs(f-0.045-0.005*sin(time*4.0)));
        rgb=mix(vec3(0.05,0.08,0.13),vec3(0.39,0.88,0.80),halo);
    }
    float stroke=1.0-smoothstep(0.0,0.003,-d);
    rgb=mix(rgb,vec3(0.43,0.78,0.84),0.62*stroke);
    float passive=length((secondary-uv)*size);
    float ring=1.0-smoothstep(0.0014,0.0032,abs(passive-0.0105));
    rgb=mix(rgb,vec3(0.61,0.76,1.0),0.84*ring);
    float radius=length((pointer-uv)*size);
    rgb=mix(rgb,vec3(0.015,0.035,0.070),1.0-smoothstep(0.012,0.014,radius));
    rgb=mix(rgb,vec3(0.47,1.0,0.86),1.0-smoothstep(0.008,0.0105,radius));
    color=vec4(pow(max(rgb,vec3(0.0)),vec3(gamma_power)),1.0);
}
