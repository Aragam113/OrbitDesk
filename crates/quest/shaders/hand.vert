#version 300 es
precision highp float;
precision highp int;
uniform mat4 vp;
uniform vec2 viewport;
uniform vec3 joints[26];
uniform vec4 pinch;
flat out vec2 a;
flat out vec2 b;
flat out float radius;
flat out float level;
flat out float fingertip;
// OpenXR joint indices. Include the palm and knuckle arch.
const ivec2 links[28]=ivec2[28](
    ivec2(1,0),ivec2(1,2),ivec2(2,3),ivec2(3,4),ivec2(4,5),
    ivec2(1,6),ivec2(6,7),ivec2(7,8),ivec2(8,9),ivec2(9,10),
    ivec2(1,11),ivec2(11,12),ivec2(12,13),ivec2(13,14),ivec2(14,15),
    ivec2(1,16),ivec2(16,17),ivec2(17,18),ivec2(18,19),ivec2(19,20),
    ivec2(1,21),ivec2(21,22),ivec2(22,23),ivec2(23,24),ivec2(24,25),
    ivec2(7,12),ivec2(12,17),ivec2(17,22));
void main(){
    int n=gl_VertexID/6;
    int k=gl_VertexID%6;
    ivec2 id=links[n];
    vec4 lo=vp*vec4(joints[id.x],1.0);
    vec4 hi=vp*vec4(joints[id.y],1.0);
    if(min(lo.w,hi.w)<0.05){
        gl_Position=vec4(2.0,2.0,2.0,1.0);
        return;
    }
    a=(lo.xy/lo.w*0.5+0.5)*viewport;
    b=(hi.xy/hi.w*0.5+0.5)*viewport;
    radius=clamp(0.00155*viewport.y/max(0.12,(lo.w+hi.w)*0.5),1.75,7.5);
    int finger=id.y/5-1;
    level=id.y<=5 ? max(max(pinch.x,pinch.y),max(pinch.z,pinch.w)) :
          pinch[clamp((id.y-6)/5,0,3)];
    if(n>=25 || id.y==0)level=0.0;
    fingertip=(n<25 && finger>=0 && id.y%5==0)?1.0:0.0;
    vec2 corner=vec2((k==1||k==4||k==5)?1.0:0.0,(k==2||k==3||k==5)?1.0:0.0);
    vec2 pixel=mix(min(a,b)-2.4*radius,max(a,b)+2.4*radius,corner);
    gl_Position=vec4(pixel/viewport*2.0-1.0,0.0,1.0);
}
