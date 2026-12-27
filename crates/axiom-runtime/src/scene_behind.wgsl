// The finished picture of this camera behind its blended surfaces (scene_behind.rs). A single pixel
// stands for none: in a reflection probe, and where the picture cannot be copied.
@group(BEHIND) @binding(0) var axiom_behind_color: texture_2d<f32>;
@group(BEHIND) @binding(1) var axiom_behind_sampler: sampler;
@group(BEHIND) @binding(2) var axiom_behind_depth: texture_depth_2d;

fn axiom_scene_behind(uv: vec2<f32>) -> AxiomBehind {
    let at = clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let size = vec2<f32>(textureDimensions(axiom_behind_color));
    if size.x * size.y < 1.5 { return axiom_nothing_behind(at); }
    // Not the pixels of another camera beside this one: those whose centre is in its viewport.
    let from = g.sky_viewport.xy;
    let low = ceil(from - 0.5) + 0.5;
    let high = max(ceil(from + g.sky_viewport.zw - 0.5) - 0.5, low);
    let pixel = clamp(from + at * g.sky_viewport.zw, low, high);
    let depth = textureLoad(axiom_behind_depth, vec2<i32>(pixel), 0);
    let place = axiom_place_on_screen((pixel - from) / g.sky_viewport.zw, depth);
    let color = textureSampleLevel(axiom_behind_color, axiom_behind_sampler, pixel / size, 0.0).rgb;
    return AxiomBehind(color, place, distance(place, g.eye_time.xyz));
}
