#version 300 es
precision highp float;
in highp vec3 direction;
uniform vec3 eye;
uniform float light;
uniform float gamma_power;
out vec4 color;
void main(){
    vec3 d=normalize(direction);
    float dusk=max(0.0,1.0-abs(d.y-0.035)*1.25);
    vec3 sky=mix(vec3(0.03,0.045,0.10),vec3(0.13,0.25,0.35),dusk*dusk);
    float sun=max(0.0,dot(d,normalize(vec3(-0.88,0.12,-0.5))));
    sun=sun*sun;sun*=sun;sun*=sun;
    sky+=vec3(0.45,0.17,0.08)*sun*sun*dusk;
    float ridge=0.018+0.026*sin(d.x*7.0+d.z*4.0)+0.011*cos(d.z*18.0);
    sky=mix(vec3(0.08,0.15,0.22),sky,smoothstep(ridge-0.002,ridge,d.y));
    if(d.y<0.0){
        float t=(-1.5-eye.y)/min(-0.001,d.y);
        vec2 p=eye.xz+d.xz*t;
        vec2 grid=abs(fract(p*0.5-0.5)-0.5)/max(fwidth(p*0.5),vec2(0.0001));
        float lines=1.0-min(1.0,min(grid.x,grid.y));
        sky=mix(sky,vec3(0.035,0.065,0.11)+vec3(0.045,0.085,0.11)*lines,1.0-smoothstep(2.0,18.0,t));
    }
    color=vec4(pow(sky*light,vec3(gamma_power)),1.0);
}
