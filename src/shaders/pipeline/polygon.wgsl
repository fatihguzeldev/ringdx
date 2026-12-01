// All three original vertices pass through the same guest vertex program and registers.
// Preserve projected winding even when a vertex is behind the eye.
@vertex fn vertex_main(@builtin(vertex_index) vertex:u32, @builtin(instance_index) face:u32)->Interpolants {
    let faces = records[0].x;
    let indices = records[face_table + face%faces];
    let instance = face/faces;
    let a = shade(indices.x,instance);
    let b = shade(indices.y,instance);
    let c = shade(indices.z,instance);
    let winding = sign(dot(cross(a.position.xyw,b.position.xyw),c.position.xyw));
    let verts = array<Interpolants,3>(a,b,c);
    let i = vertex/6u;
    let j = (i+1u)%3u;
    let corner = array<vec2u,6>(vec2u(0,0),vec2u(1,0),vec2u(0,1),
                                vec2u(0,1),vec2u(1,0),vec2u(1,1))[vertex%6u];
    var out = verts[i];
    var offset = vec2f(0.);
    if wireframe {
        let start = verts[i].position;
        let end = verts[j].position;
        let tangent = (end.xy*start.w-start.xy*end.w)*vp.rect.zw;
        // A major-axis span covers one pixel per column (or per row for steep edges).
        let normal = select(vec2f(-sign(tangent.y),0.),vec2f(0.,sign(tangent.x)),abs(tangent.x)>=abs(tangent.y));
        if corner.x!=0u { out=verts[j]; }
        offset = normal*select(-winding,winding,corner.y!=0u);
    } else {
        offset = (vec2f(corner)*2.-1.)*vec2f(1.,winding);
    }
    if winding==0. {
        out.position = vec4f(0.,0.,-1.,1.);
    } else {
        out.position += vec4f(offset*out.position.w/vp.rect.zw,0.,0.);
    }
