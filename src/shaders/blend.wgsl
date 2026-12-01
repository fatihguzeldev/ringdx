@group(0) @binding(5) var<uniform> world_matrices:array<mat4x4f,256>;
struct FixedVertex {world:vec4f, eye:vec4f, normal:vec3f, clip:vec4f}
fn blend_vertex(p0:vec4f,n0:vec3f,p1:vec4f,n1:vec3f,weights:vec4f,indices:vec4u)->FixedVertex {
    let mode=ff.vertex_blend.x;
    if mode==0u || mode==255u {
        let t=select(0.,bitcast<f32>(ff.vertex_blend.z),mode==255u);
        let p=mix(p0,p1,t);
        let n=mix(n0,n1,t);
        return FixedVertex(ff.world*p,ff.world_view*p,(ff.normal_view*vec4f(n,0.)).xyz,ff.wvp*p);
    }
    let count=select(min(mode,3u),0u,mode==256u);
    var world=vec4f(0);
    var normal=vec3f(0);
    var remaining=1.;
    for(var j=0u;j<=count;j++){
        let i=select(j,indices[j],ff.vertex_blend.y!=0u);
        let m=world_matrices[i];
        let w=select(weights[j],remaining,j==count);
        remaining-=w;
        world+=w*(m*p0);
        let eye=ff.view*m;
        let a=cross(eye[1].xyz,eye[2].xyz);
        let b=cross(eye[2].xyz,eye[0].xyz);
        let c=cross(eye[0].xyz,eye[1].xyz);
        let det=dot(eye[0].xyz,a);
        if det!=0. {normal+=w*(mat3x3f(a,b,c)*n0)/det;}
    }
    let eye=ff.view*world;
    return FixedVertex(world,eye,normal,ff.projection*eye);
}
