#version 300 es
precision highp float;
in float along;
out vec4 color;
uniform bool passive;
void main(){
    color=passive?vec4(0.58,0.72,1.0,0.06+0.25*along):vec4(0.37,0.95,0.78,0.1+0.48*along);
}
