use super::simulation::Simulation;
use glam::{Mat4, Vec3};

/// Calls `draw` with where the health bar of each sentinel in sight goes (the middle of its top
/// edge, in a window of this size) and its health (0..1).
pub fn enemy_bars(sim: &Simulation, [w, h]: [f32; 2], mut draw: impl FnMut([f32; 2], f32)) {
    let vp = sim.camera_projection(w / h)
        * Mat4::look_at_rh(sim.eye(), sim.eye() + sim.forward(), Vec3::Y);
    for (i, &p) in sim.actors.positions.iter().enumerate() {
        let health = sim.actors.health[i];
        if health <= 0.0 || p.distance(sim.position) > 32.0 || !sim.actor_visible(i) {
            continue;
        }
        let clip = vp * (p + Vec3::Y * 1.15).extend(1.0);
        if clip.w <= 0.0 {
            continue;
        }
        let ndc = clip.truncate() / clip.w;
        if ndc.x.abs() > 0.95 || ndc.y.abs() > 0.9 {
            continue;
        }
        let at = [(ndc.x + 1.0) * 0.5 * w, (1.0 - ndc.y) * 0.5 * h];
        draw(at, (health / sim.max_health(i)).clamp(0.0, 1.0));
    }
}
