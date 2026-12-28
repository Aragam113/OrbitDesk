#version 300 es
precision highp float;
uniform highp mat3 eye_warp;
out highp vec3 ray;
void main(){
    vec2 uv=vec2(float((gl_VertexID<<1)&2),float(gl_VertexID&2));
    ray=eye_warp*vec3(uv,1.0);
    gl_Position=vec4(uv*2.0-1.0,0.0,1.0);
}
