#version 300 es
precision highp float;
uniform mat4 inverseView;
uniform vec3 eye;
out highp vec3 direction;
void main(){
    vec2 p=vec2(float((gl_VertexID<<1)&2),float(gl_VertexID&2))*2.0-1.0;
    gl_Position=vec4(p,1.0,1.0);
    vec4 world=inverseView*vec4(p,0.0,1.0);
    direction=world.xyz/world.w-eye;
}
