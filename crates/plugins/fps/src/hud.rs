//! The FPS HUD: the pause menu, the status of the round and its result are a document; the
//! crosshair, the sentinels' health and the flashes are painted.
use super::{ui::enemy_bars, FpsSystem};
use axiom_runtime::{
    marks::{Painter, TextStyle},
    plugin_hud::{Hud, HudCommand, HudValues, HudView},
    ui::Action,
    world::RuntimeState,
};
use std::borrow::Cow;

const MINT: [u8; 4] = [102, 245, 205, 255];
const AMBER: [u8; 4] = [255, 178, 91, 255];

const DOCUMENT: &str = concat!(
    r##"use Studio

Window #root "" pointer_events=none:
  Stack fill:
    Stack #menu fill bg=linear(0, #060e13eb 0%, #060e1300 100%) visible=@menu:
      Column anchor=top-left offset=44,44 gap=4:
        Text "A X I O M" font=26 color=#e7f1f0
        Text "AI-NATIVE GAME ENGINE  /  "##,
    env!("CARGO_PKG_VERSION"),
    r##"" font=10 color=#879ea3
      Column anchor=left offset=48,0 gap=8:
        Text "EXPERIMENT 001    /    FPS SANDBOX" font=11 color=#ffb25b
        Text "PROVING" font=54 color=#e7f1f0
        Text "GROUND" font=54 color=#66f5cd
        Text "One world. Endless iterations." font=17 color=#e7f1f0
        Text "Clear the sentinels. Rewrite the rules live." font=12 color=#879ea3
        Button #start @start w=280 h=42 bg=#66f5cd color=#0a1c18 weight=700 pointer_events=auto -> start
        Row gap=12:
          Button #menu_restart "RESTART" w=90 h=24 pointer_events=auto -> restart
          Button #exit "EXIT" w=60 h=24 pointer_events=auto -> exit
        Text "W A S D   MOVE     /     MOUSE   AIM" font=11 color=#879ea3
        Text "LMB   FIRE     R   RELOAD     SPACE   JUMP" font=11 color=#879ea3
        Text @more_keys font=11 color=#879ea3
      Column anchor=bottom-right offset=-44,-78 w=246 h=112 pad=16 gap=10 radius=3 bg=#0000007d:
        Text "WORLD ONLINE" font=11 color=#66f5cd
        Text @world font=15 color=#e7f1f0
        Text "TRANSACTIONAL. DECLARATIVE. LIVE." font=9 color=#879ea3
      Text "WORLD IR  /  RUST RUNTIME  /  OBSERVATION" anchor=bottom-left offset=44,-30 font=10 color=#879ea3
      Text "FIXED 120 HZ" anchor=bottom-right offset=-44,-30 font=10 color=#66f5cd
    Stack #round fill visible=@round:
      Column anchor=top-left offset=30,44 gap=4:
        Text "A X I O M" font=20 color=#e7f1f0
        Text #title @title font=10 color=#879ea3
      Column anchor=top offset=0,26 gap=6 align=center:
        Text #cleared @cleared font=14 color=#e7f1f0
        Progress w=180 h=3 min=0 max=1 value=@progress color=#66f5cd
      Column anchor=top-right offset=-30,26 gap=6 align=end:
        Text #live @live font=11 color=#66f5cd visible=@developer
        Text "TAB  WORLD CONSOLE    ESC  PAUSE" font=10 color=#879ea3 visible=@developer
        Text "ESC  PAUSE" font=10 color=#879ea3 visible=@player
      Column anchor=bottom-left offset=24,-24 w=250 h=76 pad=12 gap=2 radius=3 bg=#0000009b:
        Text "VITALS" font=10 color=#879ea3
        Row gap=16 align=center:
          Text #health @health font=30 color=@health_color
          Progress w=100 h=4 min=0 max=1 value=@vitals color=#66f5cd
      Column anchor=bottom-right offset=-24,-24 w=196 h=76 pad=12 gap=2 radius=3 bg=#0000009b:
        Text "AR-01  /  PULSE RIFLE" font=10 color=#879ea3
        Row gap=14 align=center:
          Text #ammo @ammo font=32 color=@ammo_color
          Text @magazine font=17 color=#879ea3
    Stack #result fill bg=#000000aa visible=@over:
      Column anchor=center gap=14 align=center:
        Text #verdict @verdict font=34 weight=700 color=@verdict_color
        Text @score font=13 color=#e7f1f0
        Button #again "RESTART SIMULATION  >" w=200 h=28 pointer_events=auto -> restart
"##
);

impl Hud for FpsSystem {
    fn document(&self) -> Cow<'_, str> {
        Cow::Borrowed(DOCUMENT)
    }

    fn menu(&self) -> bool {
        true
    }

    fn update(&self, _state: &RuntimeState, view: &HudView, values: &mut HudValues) -> bool {
        // The console has the screen to itself.
        if view.console {
            return false;
        }
        let sim = &self.sim;
        let total = sim.world.enemies.count;
        values.flag("menu", !view.playing);
        values.flag("round", view.playing);
        let over = sim.victory() || sim.health <= 0.0;
        values.flag("over", view.playing && over);
        values.flag("player", view.player);
        values.flag("developer", !view.player);
        if !view.playing {
            let start = if sim.tick > 0 { "RESUME" } else { "ENTER" };
            values.text("start", format_args!("{start} SIMULATION  >"));
            values.text(
                "more_keys",
                if view.player {
                    "SHIFT   SPRINT"
                } else {
                    "SHIFT   SPRINT     TAB   WORLD CONSOLE"
                },
            );
            values.text(
                "world",
                format_args!("{total:02} SENTINELS    /    REV {:03}", sim.rev),
            );
            return true;
        }
        let color = |low| if low { "#ffb25b" } else { "#e7f1f0" };
        let cleared = total.saturating_sub(sim.alive());
        values.text(
            "title",
            format_args!("{}  /  ELIMINATE ALL SENTINELS", sim.world.title),
        );
        values.text(
            "cleared",
            format_args!("{cleared:02}  /  {total:02}  CLEARED"),
        );
        values.number("progress", cleared as f64 / total.max(1) as f64);
        values.text("live", format_args!("LIVE   REV {:03}", sim.rev));
        values.text("health", format_args!("+  {:03}", sim.health.ceil() as u32));
        values.text("health_color", color(sim.health < 30.0));
        let vitals = sim.health / sim.world.player.health;
        values.number("vitals", f64::from(vitals.clamp(0.0, 1.0)));
        values.text("ammo", format_args!("{:02}", sim.ammo));
        values.text("ammo_color", color(sim.ammo < 6));
        values.text(
            "magazine",
            format_args!("/ {:02}   INF", sim.world.weapon.magazine),
        );
        if over {
            let (verdict, color) = if sim.victory() {
                ("SIMULATION COMPLETE", "#66f5cd")
            } else {
                ("SIGNAL LOST", "#ffb25b")
            };
            values.text("verdict", verdict);
            values.text("verdict_color", color);
            values.text(
                "score",
                format_args!(
                    "{} eliminations  /  {} shots  /  {:.0}% accuracy",
                    sim.kills,
                    sim.shots,
                    sim.hits as f32 / sim.shots.max(1) as f32 * 100.0
                ),
            );
        }
        true
    }

    fn paint(&self, _state: &RuntimeState, view: &HudView, painter: &mut Painter) {
        if !view.playing {
            return;
        }
        let sim = &self.sim;
        let [w, h] = painter.size();
        enemy_bars(sim, [w, h], |[x, y], health| {
            painter.rect([x - 20.0, y, 40.0, 2.0], 0.0, [0, 0, 0, 180]);
            painter.rect([x - 20.0, y, 40.0 * health, 2.0], 0.0, AMBER);
        });
        let (x, y) = (w * 0.5, h * 0.5);
        let hit = sim.hit_flash > 0.0;
        let color = if hit { AMBER } else { [255, 255, 255, 210] };
        for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
            let at = |d: f32| [x + dx * d, y + dy * d];
            painter.line(at(5.0), at(12.0), 1.4, color);
        }
        painter.circle([x, y], 1.2, color);
        if hit {
            for (dx, dy) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)] {
                let at = |d: f32| [x + dx * d, y + dy * d];
                painter.line(at(15.0), at(21.0), 2.0, AMBER);
            }
        }
        if sim.reload_left > 0.0 {
            let style = TextStyle {
                size: 12.0,
                color: MINT,
                ..Default::default()
            };
            painter.text([x, h * 0.62], [0.5, 0.0], "RELOADING", &style);
            let done = 1.0 - sim.reload_left / sim.world.weapon.reload_seconds;
            painter.rect([x - 50.0, h * 0.62 + 21.0, 100.0 * done, 2.0], 0.0, MINT);
        }
        if sim.damage_flash > 0.0 {
            let alpha = (sim.damage_flash * 400.0).min(160.0) as u8;
            let edge = [4.0, 4.0, w - 8.0, h - 8.0];
            painter.outline(edge, 10.0, [255, 65, 50, alpha]);
        }
    }

    fn action(&self, _state: &RuntimeState, command: &HudCommand) -> Option<Action> {
        let command = command.name.as_str();
        match command {
            "start" => Some(Action::Start),
            "restart" => Some(Action::Restart),
            "exit" => Some(Action::Quit),
            _ => None,
        }
    }
}
