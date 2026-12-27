fn axiom_scene_behind(uv: vec2<f32>) -> AxiomBehind {
    return axiom_nothing_behind(clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)));
}
