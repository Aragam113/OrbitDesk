#version 300 es
precision highp float;
in highp vec2 uv;
out vec4 color;
uniform vec2 size;
uniform float gamma_power;
uniform bool highlight;
uniform float side;
uniform bool top;
float capsule(vec2 p,vec2 a,vec2 b,float radius){
    vec2 d=b-a;
    vec2 v=p-a;
    return length(v-d*clamp(dot(v,d)/max(dot(d,d),0.000001),0.0,1.0))-radius;
}
void main(){
    vec2 p=(uv-0.5)*size;
    float rim;
    float ink;
    if(side==0.0){
        vec2 end=vec2(max(size.x*0.5-0.036,0.008),0.0);
        rim=capsule(p,-end,end,highlight?0.030:0.021);
        ink=capsule(p,-end,end,highlight?0.009:0.006);
    }else{
        // A rounded corner tab. Larger hit area than the visible shape.
        p*=vec2(side,top?-1.0:1.0);
        vec2 a=vec2(-0.034,0.000);
        vec2 b=vec2(0.002,0.000);
        vec2 c=vec2(0.024,0.022);
        vec2 d=vec2(0.024,0.024);
        vec2 arc=vec2(max(0.0,p.x-b.x),min(0.0,p.y-c.y));
        float path=abs(length(arc)-0.022);
        float stroke=min(capsule(p,a,b,0.0),capsule(p,c,d,0.0));
        if(p.x>b.x && p.y<c.y)stroke=min(stroke,path);
        rim=stroke-(highlight?0.019:0.014);
        ink=stroke-(highlight?0.008:0.005);
    }
    if(rim>0.0)discard;
    vec3 mint=vec3(0.43,0.93,0.81);
    vec3 dark=vec3(0.055,0.096,0.16);
    vec3 a=highlight?mint:dark;
    vec3 b=highlight?dark:vec3(0.76,0.88,0.95);
    float aa=max(0.0009,fwidth(ink)*0.55);
    vec3 rgb=mix(a,b,1.0-smoothstep(-aa,aa,ink));
    rgb=mix(rgb,mint,(1.0-smoothstep(0.0,0.003,-rim))*0.72);
    color=vec4(pow(rgb,vec3(gamma_power)),1.0);
}
