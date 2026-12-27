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
    params1: vec4<f32>,
    params2: vec4<f32>,
    params3: vec4<f32>,
}

struct AxiomLight {
    direction: vec3<f32>,
    color: vec3<f32>,
    attenuation: f32,
    shadow: f32,
}

struct AxiomToonLights {
    ramp: vec3<f32>,
    wrap: vec3<f32>,
    terminator: vec3<f32>,
    specular: vec3<f32>,
}

struct AxiomToonStyle {
    toon: vec4<f32>,
    shadow_color: vec3<f32>,
    rim_color: vec4<f32>,
    rim_power: f32,
    skin_tint: vec3<f32>,
    face: vec4<f32>,
}

struct AxiomBehind {
    color: vec3<f32>,
    position: vec3<f32>,
    distance: f32,
}

fn axiom_sample_tex0(uv:vec2<f32>)->vec4<f32> {return vec4<f32>(1.0,1.0,1.0,0.0);}
fn axiom_sample_tex1(uv:vec2<f32>)->vec4<f32> {return vec4<f32>(1.0,1.0,1.0,1.0);}
fn axiom_sample_tex2(uv:vec2<f32>)->vec4<f32> {return vec4<f32>(1.0,1.0,1.0,2.0);}
fn axiom_sample_tex3(uv:vec2<f32>)->vec4<f32> {return vec4<f32>(1.0,1.0,1.0,3.0);}

// Validation-only lighting and toon stubs. The GPU uses the shared implementations.
fn axiom_local_light(p:vec3<f32>,n:vec3<f32>)->vec3<f32> {return vec3<f32>(0.0);}
fn axiom_main_light(p:vec3<f32>)->AxiomLight {return AxiomLight();}
fn axiom_sun_count()->u32 {return 0u;}
fn axiom_sun(i:u32,p:vec3<f32>)->AxiomLight {return AxiomLight();}
fn axiom_light_count()->u32 {return 0u;}
fn axiom_additional_light(i:u32,p:vec3<f32>,n:vec3<f32>)->AxiomLight {return AxiomLight();}
fn axiom_local_lights_banded(p:vec3<f32>,n:vec3<f32>,bands:f32,softness:f32)->vec3<f32> {return vec3<f32>(0.0);}
fn axiom_toon_ramp(ndl:f32,bands:f32,softness:f32,threshold:f32,wrap:f32)->f32 {return 0.0;}
fn axiom_toon_terminator(ndl:f32,threshold:f32,wrap:f32)->f32 {return 0.0;}
fn axiom_rim(n:vec3<f32>,view:vec3<f32>,power:f32)->f32 {return 0.0;}
fn axiom_face_normal(n:vec3<f32>,face_direction:vec3<f32>,blend:f32)->vec3<f32> {return n;}
fn axiom_ambient_light(n:vec3<f32>)->vec3<f32> {return vec3<f32>(0.0);}
fn axiom_finish(lit:vec3<f32>,p:vec3<f32>)->vec3<f32> {return lit;}
fn axiom_environment(direction:vec3<f32>,roughness:f32,p:vec3<f32>)->vec3<f32> {return vec3<f32>(0.0);}
fn axiom_lightmap_light(s:SurfaceInput)->vec4<f32> {return vec4<f32>(0.0,0.0,0.0,1.0);}
fn axiom_screen_uv(p:vec3<f32>)->vec2<f32> {return vec2<f32>(0.0);}
fn axiom_scene_behind(uv:vec2<f32>)->AxiomBehind {return AxiomBehind();}
fn axiom_toon_style()->AxiomToonStyle {return AxiomToonStyle();}
fn axiom_local_lights_toon(p:vec3<f32>,n:vec3<f32>,view:vec3<f32>,toon:vec4<f32>,specular:vec4<f32>)->AxiomToonLights {return AxiomToonLights();}
