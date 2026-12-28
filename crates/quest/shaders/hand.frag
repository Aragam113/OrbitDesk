#version 300 es
precision highp float;
flat in vec2 a;
flat in vec2 b;
flat in float radius;
flat in float level;
flat in float fingertip;
out vec4 color;
void main(){
    vec2 p=gl_FragCoord.xy-a;
    vec2 ab=b-a;
    float t=clamp(dot(p,ab)/max(dot(ab,ab),0.00001),0.0,1.0);
    float d=length(p-t*ab);
    float tip=fingertip*(1.0-smoothstep(radius*1.35,radius*1.75,length(p-ab)));
    float edge=1.0-smoothstep(0.65*radius,radius+0.8,d);
    float core=1.0-smoothstep(0.17*radius,0.65*radius,d);
    float contact=smoothstep(0.55,0.90,level);
    vec3 fill=mix(vec3(0.68,0.90,1.0),vec3(0.14,1.0,0.61),contact);
    color=vec4(mix(vec3(0.015,0.04,0.065),fill,max(core,tip)),
        max((0.55+0.22*core)*edge,tip*(0.78+0.2*contact)));
}
