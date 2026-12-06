struct SurfaceInput {
    base_color: vec4<f32>,
    world_position: vec3<f32>,
    normal: vec3<f32>,
    uv: vec2<f32>,
    view_direction: vec3<f32>,
    time: f32,
    diffuse: f32,
    shadow: f32,
    params: vec4<f32>,
    tangent: vec4<f32>,
    uv1: vec2<f32>,
}

fn axiom_local_light(p:vec3<f32>,n:vec3<f32>)->vec3<f32> {return vec3<f32>(0.0);}
fn axiom_sample_tex0(uv:vec2<f32>)->vec4<f32> {return vec4<f32>(1.0,1.0,1.0,0.0);}
fn axiom_sample_tex1(uv:vec2<f32>)->vec4<f32> {return vec4<f32>(1.0,1.0,1.0,1.0);}
fn axiom_sample_tex2(uv:vec2<f32>)->vec4<f32> {return vec4<f32>(1.0,1.0,1.0,2.0);}
fn axiom_sample_tex3(uv:vec2<f32>)->vec4<f32> {return vec4<f32>(1.0,1.0,1.0,3.0);}
