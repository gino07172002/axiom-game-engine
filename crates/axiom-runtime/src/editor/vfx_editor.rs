//! VFX tab: the over-life parameters of `vfx.library` emitters. Size over life is either the
//! two-point `size` -> `end_size` or the optional `size_curve` (2..=8 keys); colour over life
//! the two-stop `color` -> `end_color` or the optional `color_gradient` (2..=8 stops).
//!
//! The curve and the gradient bar show every key. Drag a key (vertically for its size;
//! interior keys also along life), double-click an empty spot to add one (up to 8), select one
//! and press "Remove" to drop it; the same for gradient stops. Handles, sliders and the
//! picker edit a draft that commits once when the pointer is released with no popup or text
//! field open, so a drag is one revision. A two-point emitter whose keys stay at life 0 and 1
//! keeps writing `size` / `end_size` (`ACL: vfx ID size A B` / `vfx ID color RGBA RGBA`);
//! anything else writes the whole list (`vfx ID size_curve T:S ..` / `vfx ID gradient
//! T:RGBA ..`). "Two-point" removes the list again (`.. none`).
use super::canvas::CanvasCell;
use super::tuning::mark;
use super::{theme, Action, Dock, Editor};
use axiom_core::ops::{self, VfxEdit, MAX_VFX_CURVE_KEYS};
use egui::{Color32, RichText, Ui};
use serde_json::{json, Value};

#[path = "vfx_panel.rs"]
mod panel;

const CURVE_H: f32 = 120.0;
const BAR_H: f32 = 24.0;
const HANDLE: f32 = 6.0;
/// Closest two keys may come along life (keeps the times strictly increasing).
const MIN_GAP: f64 = 0.01;

/// The editable over-life values of one emitter.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OverLife {
    /// `[t, size]` keys sorted by `t` (two-point emitters: `[0, size]`, `[1, end_size]`).
    pub size: Vec<[f64; 2]>,
    /// `(t, rgba)` stops sorted by `t`.
    pub color: Vec<(f64, [f64; 4])>,
    /// The emitter authors `size_curve` / `color_gradient` (else the two-point fields).
    pub size_curve: bool,
    pub color_curve: bool,
}

#[derive(Default)]
pub(crate) struct VfxUi {
    pub selected: Option<String>,
    /// Unsaved values of the selected emitter (committed on release).
    pub draft: Option<(String, OverLife)>,
    /// Gradient stop being edited.
    pub stop: usize,
    /// Size key being edited.
    pub key: usize,
    /// Curve key being dragged and the y scale fixed for the drag.
    pub drag: Option<(usize, f64)>,
    /// Gradient stop being dragged along life.
    pub stop_drag: Option<usize>,
    /// The curve and the gradient.
    canvases: [CanvasCell; 2],
    cache: Option<Model>,
    /// Times the emitter list was rebuilt (tests: not per frame).
    pub builds: usize,
}

struct Emitter {
    id: String,
    values: OverLife,
    summary: String,
}

struct Model {
    key: (i64, u64),
    emitters: Vec<Emitter>,
}

fn num(v: &Value, default: f64) -> f64 {
    v.as_f64().unwrap_or(default)
}

fn rgba(v: &Value, default: [f64; 4]) -> [f64; 4] {
    let mut out = default;
    if let Some(a) = v.as_array() {
        for (o, x) in out.iter_mut().zip(a) {
            *o = x.as_f64().unwrap_or(*o);
        }
    }
    out
}

impl Model {
    fn build(key: (i64, u64), world: &axiom_core::World) -> Self {
        // Defaults of `vfx::Emitter` (fields are optional in authored JSON).
        let d = crate::vfx::Emitter::default();
        let f = |x: f32| f64::from(x);
        let emitters = world
            .resources
            .get(ops::VFX_LIBRARY)
            .and_then(|l| l.get("emitters"))
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .map(|(id, e)| {
                        let curve = e["size_curve"].as_array().map(|keys| {
                            keys.iter()
                                .map(|k| [num(&k["t"], 0.0), num(&k["size"], 0.0)])
                                .collect::<Vec<_>>()
                        });
                        let gradient = e["color_gradient"].as_array().map(|stops| {
                            stops
                                .iter()
                                .map(|s| (num(&s["t"], 0.0), rgba(&s["color"], [0.0; 4])))
                                .collect::<Vec<_>>()
                        });
                        Emitter {
                            id: id.clone(),
                            values: OverLife {
                                size_curve: curve.is_some(),
                                color_curve: gradient.is_some(),
                                size: curve.unwrap_or_else(|| {
                                    vec![
                                        [0.0, num(&e["size"], f(d.size))],
                                        [1.0, num(&e["end_size"], f(d.end_size))],
                                    ]
                                }),
                                color: gradient.unwrap_or_else(|| {
                                    vec![
                                        (0.0, rgba(&e["color"], d.color.map(f))),
                                        (1.0, rgba(&e["end_color"], d.end_color.map(f))),
                                    ]
                                }),
                            },
                            summary: format!(
                                "{} · {} × {} · {:.1} s",
                                e["backend"].as_str().unwrap_or(&d.backend),
                                e["renderer"].as_str().unwrap_or(&d.renderer),
                                e["count"].as_u64().unwrap_or(u64::from(d.count)),
                                num(&e["lifetime"], f(d.lifetime))
                            ),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self { key, emitters }
    }
}

impl VfxUi {
    pub fn observation(&self) -> Value {
        json!({"selected":self.selected,"draft":self.draft.is_some(),"emitters":self.cache.as_ref().map(|m| m.emitters.len())})
    }
}

impl VfxUi {
    fn choose(&mut self, emitter: &str) {
        self.selected = Some(emitter.to_owned());
        self.draft = None;
        self.drag = None;
        self.stop_drag = None;
        self.key = 0;
        self.stop = 0;
    }
}

fn color32(c: [f64; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(
        (c[0] * 255.0) as u8,
        (c[1] * 255.0) as u8,
        (c[2] * 255.0) as u8,
        (c[3] * 255.0) as u8,
    )
}

/// Piecewise-linear value at `t` (held outside the keys), as the runtime evaluates it.
fn sample<const N: usize>(keys: impl Iterator<Item = (f64, [f64; N])>, t: f64) -> [f64; N] {
    let mut prev: Option<(f64, [f64; N])> = None;
    for (kt, v) in keys {
        match prev {
            None if t <= kt => return v,
            Some((pt, pv)) if t <= kt => {
                let u = (t - pt) / (kt - pt);
                return std::array::from_fn(|i| pv[i] + (v[i] - pv[i]) * u);
            }
            _ => prev = Some((kt, v)),
        }
    }
    prev.map_or([0.0; N], |(_, v)| v)
}

fn size_at(v: &OverLife, t: f64) -> f64 {
    sample(v.size.iter().map(|k| (k[0], [k[1]])), t)[0]
}

fn color_at(v: &OverLife, t: f64) -> [f64; 4] {
    sample(v.color.iter().copied(), t)
}

/// Where a new key goes: the middle of the widest gap between keys (also before the first and
/// after the last key, which may sit inside 0..1). `None` when no gap leaves `MIN_GAP` on both
/// sides of the new key.
fn widest_gap(times: impl Iterator<Item = f64>) -> Option<f64> {
    let mut edges = vec![0.0];
    edges.extend(times);
    edges.push(1.0);
    edges
        .windows(2)
        .map(|w| (w[1] - w[0], (w[0] + w[1]) / 2.0))
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(gap, _)| *gap >= 2.0 * MIN_GAP)
        .map(|(_, mid)| mid)
}

/// Life range key `i` may move along (strictly between its neighbours; the end keys stay).
/// `None` when the neighbours leave no room (authored keys may be closer than `MIN_GAP`).
fn t_range(times: &[f64], i: usize) -> Option<(f64, f64)> {
    (i > 0 && i + 1 < times.len())
        .then(|| (times[i - 1] + MIN_GAP, times[i + 1] - MIN_GAP))
        .filter(|(a, b)| a <= b)
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

impl Editor {
    /// One emitter edit (`ACL: vfx ID size|color|size_curve|gradient ..`).
    pub(super) fn vfx_edit(&mut self, emitter: &str, edit: &VfxEdit) -> Option<Action> {
        let result = ops::edit_vfx(&self.world, emitter, edit);
        self.tuning_write(result)
    }

    /// `vfx.select EMITTER` (view only).
    pub(super) fn vfx_select_command(&mut self, arg: Option<&str>) -> anyhow::Result<()> {
        self.show_dock(Dock::Vfx);
        if let Some(id) = arg {
            anyhow::ensure!(
                self.world
                    .resources
                    .get(ops::VFX_LIBRARY)
                    .and_then(|l| l.pointer(&format!("/emitters/{}", axiom_core::local::escape(id))))
                    .is_some(),
                "vfx.select: vfx.library has no emitter {id}"
            );
            self.tuning.vfx.choose(id);
        }
        Ok(())
    }

    /// The VFX tab body.
    pub(super) fn vfx_tab(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let key = (self.rev, self.world_version);
        if self.tuning.vfx.cache.as_ref().is_none_or(|m| m.key != key) {
            self.tuning.vfx.cache = Some(Model::build(key, &self.world));
            self.tuning.vfx.builds += 1;
            self.tuning.vfx.draft = None;
            self.tuning.vfx.drag = None;
            self.tuning.vfx.stop_drag = None;
        }
        let model = self.tuning.vfx.cache.take().expect("built above");
        if model.emitters.is_empty() {
            ui.label(RichText::new("This world has no vfx.library emitters.").color(theme::MUTED));
            self.tuning.vfx.cache = Some(model);
            return;
        }
        if self
            .tuning
            .vfx
            .selected
            .as_ref()
            .is_none_or(|s| !model.emitters.iter().any(|e| &e.id == s))
        {
            self.tuning.vfx.selected = Some(model.emitters[0].id.clone());
            self.tuning.vfx.draft = None;
        }
        // Emitter list on the left, the selected emitter beside it.
        egui::SidePanel::left("vfx_emitter_list")
            .resizable(false)
            .exact_width(210.0)
            .frame(egui::Frame::new())
            .show_inside(ui, |ui| self.vfx_list(ui, &model));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().inner_margin(egui::Margin {
                left: 10,
                ..Default::default()
            }))
            .show_inside(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("vfx_details")
                    .auto_shrink([false, false])
                    .show(ui, |ui| self.vfx_details(ui, &model, actions));
            });
        self.tuning.vfx.cache = Some(model);
    }

    fn vfx_details(&mut self, ui: &mut Ui, model: &Model, actions: &mut Vec<Action>) {
        let id = self
            .tuning
            .vfx
            .selected
            .clone()
            .expect("chosen by the caller");
        let e = model
            .emitters
            .iter()
            .find(|e| e.id == id)
            .expect("chosen from the model");
        let authored = &e.values;
        let mut work = match &self.tuning.vfx.draft {
            Some((d, v)) if *d == id => v.clone(),
            _ => authored.clone(),
        };
        let editable = !self.previewing;
        // Side by side when the tab is wide enough, else stacked.
        let wide = ui.available_width() >= 2.0 * 300.0 + 24.0;
        let width = if wide {
            ((ui.available_width() - 26.0) / 2.0).floor().min(640.0)
        } else {
            ui.available_width().clamp(220.0, 640.0)
        };
        let layout = if wide {
            egui::Layout::left_to_right(egui::Align::Min)
        } else {
            egui::Layout::top_down(egui::Align::Min)
        };
        let vfx = &mut self.tuning.vfx;
        vfx.key = vfx.key.min(work.size.len() - 1);
        vfx.stop = vfx.stop.min(work.color.len() - 1);
        let mut shown = panel::Shown {
            name: &e.id,
            summary: &e.summary,
            authored,
            work: &mut work,
        };
        self.vfx_head(ui, &shown);
        // A whole-list removal ("Two-point") is written at once, outside the draft.
        let mut reset = None;
        ui.with_layout(layout, |ui| {
            ui.vertical(|ui| {
                ui.set_width(width);
                if self.vfx_board(ui, panel::Board::Size, &mut shown) {
                    reset = Some(VfxEdit::SizeCurve { keys: vec![] });
                }
                let (vfx, work, rects) = (&self.tuning.vfx, &mut *shown.work, &mut self.rects);
                ui.add_enabled_ui(editable, |ui| {
                    ui.horizontal(|ui| {
                        let k = vfx.key;
                        let times: Vec<f64> = work.size.iter().map(|k| k[0]).collect();
                        if let Some((a, b)) = t_range(&times, k) {
                            let r = ui.add(
                                egui::DragValue::new(&mut work.size[k][0])
                                    .range(a..=b)
                                    .speed(0.005)
                                    .max_decimals(3)
                                    .prefix("life "),
                            );
                            mark!(rects, "vfx:key_t".into(), r.rect);
                        }
                        let lo = work.least(k);
                        let r = ui.add(
                            egui::DragValue::new(&mut work.size[k][1])
                                .range(lo..=4.0)
                                .speed(0.005)
                                .max_decimals(3)
                                .suffix(" m"),
                        );
                        mark!(rects, format!("vfx:size:{k}"), r.rect);
                    });
                });
            });
            ui.add_space(if wide { 24.0 } else { 8.0 });
            ui.vertical(|ui| {
                ui.set_width(width);
                if self.vfx_board(ui, panel::Board::Color, &mut shown) {
                    reset = Some(VfxEdit::ColorGradient { stops: vec![] });
                }
                let (vfx, work, rects) = (&self.tuning.vfx, &mut *shown.work, &mut self.rects);
                ui.add_enabled_ui(editable, |ui| {
                    let s = vfx.stop;
                    ui.horizontal(|ui| {
                        let mut c = work.color[s].1.map(|x| x as f32);
                        if ui.color_edit_button_rgba_unmultiplied(&mut c).changed() {
                            work.color[s].1 = c.map(|x| round3(f64::from(x)));
                        }
                        let times: Vec<f64> = work.color.iter().map(|s| s.0).collect();
                        if let Some((a, b)) = t_range(&times, s) {
                            let r = ui.add(
                                egui::DragValue::new(&mut work.color[s].0)
                                    .range(a..=b)
                                    .speed(0.005)
                                    .max_decimals(3)
                                    .prefix("life "),
                            );
                            mark!(rects, "vfx:stop_t".into(), r.rect);
                        }
                    });
                    for (ch, name) in ["R", "G", "B", "A"].into_iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(name).monospace().color(theme::MUTED));
                            let r = ui.add(
                                egui::Slider::new(&mut work.color[s].1[ch], 0.0..=1.0)
                                    .max_decimals(3)
                                    .show_value(true),
                            );
                            mark!(rects, format!("vfx:channel:{ch}"), r.rect);
                        });
                    }
                });
            });
        });
        if let Some(edit) = reset {
            self.tuning.vfx.draft = None;
            self.tuning.vfx.key = 0;
            self.tuning.vfx.stop = 0;
            actions.extend(self.vfx_edit(&id, &edit));
            return;
        }
        // Draft bookkeeping and the single commit once the interaction is over.
        self.tuning.vfx.draft = (&work != authored).then(|| (id.clone(), work));
        let released = ui.input(|i| !i.pointer.any_down())
            && !ui.memory(|m| m.any_popup_open())
            && !super::panel::typing(ui.ctx());
        let idle = self.tuning.vfx.drag.is_none() && self.tuning.vfx.stop_drag.is_none();
        if released && idle {
            if let Some((id, v)) = self.tuning.vfx.draft.take() {
                // Both writes of this frame share `expected_rev`; the host's `coalesce` merges
                // them into one revision (= `vfx ID size ..; vfx ID gradient ..` in one script).
                if v.size != authored.size {
                    actions.extend(self.vfx_edit(&id, &size_edit(&v)));
                }
                if v.color != authored.color {
                    actions.extend(self.vfx_edit(&id, &color_edit(&v)));
                }
            }
        }
    }
}

/// Two-point fields while a two-point emitter keeps exactly two keys at life 0 and 1, else
/// the whole `size_curve`.
pub(crate) fn size_edit(v: &OverLife) -> VfxEdit {
    match v.size.as_slice() {
        [a, b] if !v.size_curve && a[0] == 0.0 && b[0] == 1.0 => VfxEdit::Size {
            start: a[1],
            end: b[1],
        },
        keys => VfxEdit::SizeCurve {
            keys: keys.to_vec(),
        },
    }
}

/// Two-stop fields while a two-stop emitter keeps exactly two stops at life 0 and 1, else the
/// whole `color_gradient`.
pub(crate) fn color_edit(v: &OverLife) -> VfxEdit {
    match v.color.as_slice() {
        [a, b] if !v.color_curve && a.0 == 0.0 && b.0 == 1.0 => VfxEdit::Color {
            start: a.1,
            end: b.1,
        },
        stops => VfxEdit::ColorGradient {
            stops: stops.to_vec(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_sampling_matches_the_runtime_curve() {
        let v = OverLife {
            size: vec![[0.2, 0.1], [0.5, 0.4], [0.9, 0.0]],
            color: vec![(0.0, [1.0, 0.0, 0.0, 1.0]), (1.0, [0.0, 0.0, 1.0, 0.0])],
            size_curve: true,
            color_curve: false,
        };
        let e = crate::vfx::Emitter {
            size_curve: Some(
                v.size
                    .iter()
                    .map(|k| crate::vfx::SizeKey {
                        t: k[0] as f32,
                        size: k[1] as f32,
                    })
                    .collect(),
            ),
            ..Default::default()
        };
        for i in 0..=20 {
            let t = i as f64 / 20.0;
            let cpu = crate::vfx::size_at(&e, t as f32);
            assert!((size_at(&v, t) - f64::from(cpu)).abs() < 1e-5, "t={t}");
        }
        assert_eq!(size_at(&v, 0.0), 0.1);
        assert_eq!(size_at(&v, 1.0), 0.0);
        assert_eq!(color_at(&v, 0.5), [0.5, 0.0, 0.5, 0.5]);
        assert_eq!(MAX_VFX_CURVE_KEYS, crate::vfx::MAX_CURVE_KEYS);
    }

    #[test]
    fn two_point_emitters_keep_two_point_fields_until_they_get_a_third_key() {
        let mut v = OverLife {
            size: vec![[0.0, 0.1], [1.0, 0.0]],
            color: vec![(0.0, [1.0; 4]), (1.0, [0.0; 4])],
            size_curve: false,
            color_curve: false,
        };
        assert!(matches!(size_edit(&v), VfxEdit::Size { .. }));
        assert!(matches!(color_edit(&v), VfxEdit::Color { .. }));
        v.size.insert(1, [0.5, 0.3]);
        v.color[1].0 = 0.8;
        assert_eq!(
            size_edit(&v),
            VfxEdit::SizeCurve {
                keys: vec![[0.0, 0.1], [0.5, 0.3], [1.0, 0.0]]
            }
        );
        assert!(matches!(color_edit(&v), VfxEdit::ColorGradient { .. }));
        assert_eq!(widest_gap([0.0, 0.2, 1.0].into_iter()), Some(0.6));
        // Gaps at the ends count (keys inside 0..1); no room = no key.
        assert_eq!(widest_gap([0.1, 0.2, 0.3].into_iter()), Some(0.65));
        let crowded: Vec<f64> = (0..=60).map(|i| f64::from(i) / 60.0).collect();
        assert_eq!(widest_gap(crowded.into_iter()), None);
        assert_eq!(t_range(&[0.0, 0.5, 1.0], 1), Some((0.01, 0.99)));
        assert_eq!(t_range(&[0.0, 1.0], 0), None);
        // Authored keys closer than the editor's gap: no drag range (no inverted clamp).
        assert_eq!(t_range(&[0.0, 0.005, 0.01, 1.0], 1), None);
    }
}
