#version 300 es
precision highp float;
uniform mat4 vp;
uniform vec3 eye;
uniform vec3 startPoint;
uniform vec3 endPoint;
out float along;
void main(){
    along=float((gl_VertexID>>1)&1);
    vec3 tangent=normalize(endPoint-startPoint);
    vec3 offset=cross(tangent,eye-startPoint);
    offset=offset/max(0.0001,length(offset));
    float side=float(gl_VertexID&1)-0.5;
    vec3 world=mix(startPoint,endPoint,along)+side*offset*mix(0.0014,0.003,along);
    gl_Position=vp*vec4(world,1.0);
}
