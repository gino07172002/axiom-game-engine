//! The Action HUD: hero and target status, and the buttons of the three actions when the content
//! has no `ui.document` of its own.
use super::{call, ActionSystem};
use axiom_runtime::{
    plugin_hud::{Hud, HudCommand, HudValues, HudView},
    ui::Action,
    world::RuntimeState,
};
use std::borrow::Cow;

const DOCUMENT: &str = r##"use Studio

Window #root "" pointer_events=none:
  Stack fill:
    Column #status anchor=top-left offset=22,48 w=420 gap=12:
      Text "AXIOM / ACTION LAB" font=13 font_family=Consolas color=#f7b870
      Text #title @title font=27 color=#e7f1f0
      Stack w=195 h=18:
        Progress w=195 h=18 radius=9 min=0 max=1 value=@health color=#205f52
        Text #health @health_text font=13 color=#e7f1f0
      Stack w=195 h=18:
        Progress w=195 h=18 radius=9 min=0 max=1 value=@stamina color=#45a987
        Text @stamina_text font=13 color=#e7f1f0
      Text #ability @ability font=13 color=#e7f1f0 visible=@acting
      Text #lock @lock font=13 color=#e7f1f0
      Text #victory "COURT CLEARED" font=23 color=#f7b870 visible=@victory
      Stack #target w=195 h=18 visible=@targeting:
        Progress w=195 h=18 radius=9 min=0 max=1 value=@target color=#b75e3e
        Text @target_text font=13 color=#e7f1f0
      Text #defeat "FALLEN · Restart to retry" font=22 color=#f7b870 visible=@defeated
    Column #controls anchor=bottom offset=0,-20 pad=12 gap=12 bg=#000000cd pointer_events=auto visible=@controls:
      Text @help font=13 color=#e7f1f0
      Row gap=12:
        Button #attack @attack h=22 weight=400 -> attack
        Button #dodge @dodge h=22 weight=400 -> dodge
        Button #lock_button @lock_label h=22 weight=400 -> lock
"##;

impl Hud for ActionSystem {
    fn document(&self) -> Cow<'_, str> {
        Cow::Borrowed(DOCUMENT)
    }

    fn update(&self, state: &RuntimeState, _view: &HudView, values: &mut HudValues) -> bool {
        // Without it the content's own ui.document is the whole HUD.
        if !self.sim.session.hud {
            return false;
        }
        let source = &state.compiled.source;
        values.text("title", source.title.split('/').next().unwrap_or("").trim());
        let hero = &self.sim.actors[self.sim.hero];
        values.number("health", f64::from(hero.health / hero.max_health));
        values.text(
            "health_text",
            format_args!("HP {:.0}/{:.0}", hero.health, hero.max_health),
        );
        values.number("stamina", f64::from(hero.stamina / hero.def.stamina));
        values.text("stamina_text", format_args!("STAMINA {:.0}", hero.stamina));
        values.flag("acting", hero.active.is_some());
        if let Some(active) = &hero.active {
            let ability = &self.sim.library.abilities[&active.ability];
            let elapsed = (self.sim.tick - active.started) as u32;
            let phase = if ability.invulnerable.is_some_and(|w| w.contains(elapsed)) {
                "INVULNERABLE"
            } else if ability.active.is_some_and(|w| w.contains(elapsed)) {
                "ACTIVE"
            } else {
                "WINDUP / RECOVERY"
            };
            values.text("ability", format_args!("{} · {phase}", active.ability));
        } else {
            values.text("ability", "");
        }
        let own = self.sim.target.map(|i| &self.sim.actors[i]);
        let external = self.sim.external_target.as_deref();
        let name = external.or(own.map(|a| a.id.as_str())).unwrap_or("free");
        values.text("lock", format_args!("LOCK · {name}"));
        values.flag("victory", self.sim.victory());
        // One target at a time is locked: an actor of this simulation or a shared combat body.
        let body = external.and_then(|id| self.sim.combat.as_ref()?.bodies.get(id));
        let target = body
            .map(|b| (b.health, b.max_health))
            .or(own.map(|a| (a.health, a.max_health)));
        values.flag("targeting", target.is_some());
        let (health, max) = target.unwrap_or((0.0, 1.0));
        values.number("target", f64::from(health / max));
        values.text("target_text", format_args!("TARGET {health:.0}/{max:.0}"));
        values.flag("defeated", self.sim.defeated());
        values.flag("controls", !source.resources.contains_key("ui.document"));
        values.text(
            "help",
            if axiom_runtime::world::RuntimeSystem::pointer_drag(self) {
                "WASD move  ·  Middle drag / Q E orbit  ·  Esc pause"
            } else {
                "WASD move  ·  Mouse / Q E orbit  ·  Esc pause"
            },
        );
        for (path, name) in [
            ("attack", "attack"),
            ("dodge", "dodge"),
            ("lock_label", "lock"),
        ] {
            let key = &self.buttons[name];
            let key = key.strip_prefix("Key").unwrap_or(key);
            values.text(path, format_args!("{name} [{key}]"));
        }
        true
    }

    fn action(&self, _state: &RuntimeState, command: &HudCommand) -> Option<Action> {
        let command = command.name.as_str();
        ["attack", "dodge", "lock"]
            .contains(&command)
            .then(|| call(command))
    }
}
