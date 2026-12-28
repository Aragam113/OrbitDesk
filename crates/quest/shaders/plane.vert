#version 300 es
precision highp float;
uniform mat4 mvp;
uniform vec2 size;
uniform float arc;
out highp vec2 uv;
void main(){
    // One vertical strip per column. The model scales XY by the panel
    // dimensions and leaves Z in metres. The CPU intersects this cylinder.
    float columns = arc > 0.0 ? 96.0 : 1.0;
    uv=vec2(float(gl_VertexID >> 1)/columns,float(gl_VertexID & 1));
    vec3 local=vec3(uv-vec2(0.5),0.0);
    if(arc>0.0){
        float theta=local.x*arc;
        local.x=sin(theta)/arc;
        local.z=size.x*(1.0-cos(theta))/arc;
    }
    gl_Position=mvp*vec4(local,1.0);
}
