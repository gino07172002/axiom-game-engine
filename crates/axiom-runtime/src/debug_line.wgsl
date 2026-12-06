struct DebugGlobals {
    view_proj: mat4x4<f32>,
}
@group(0) @binding(0) var<uniform> g: DebugGlobals;

struct DebugIn {
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
}
struct DebugOut {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
}
@vertex fn vs_debug_line(v: DebugIn) -> DebugOut {
    var out: DebugOut;
    out.position = g.view_proj * vec4<f32>(v.position, 1.0);
    // Slight clip-space depth bias toward camera so gizmos sitting on walls remain legible.
    out.position.z = max(out.position.z - 0.0005 * out.position.w, 0.0);
    out.color = v.color;
    return out;
}
@fragment fn fs_debug_line(v: DebugOut) -> @location(0) vec4<f32> {
    return v.color;
}
