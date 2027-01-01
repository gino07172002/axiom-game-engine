//! A form in a panel: its lines ([`super::form_lines`]) in `Rows`, a real field over the value that
//! is typed, and the colour picker over the colour that is picked. A panel has [`FORM`] in its
//! document, gives [`FormView::input`] the value after `Panel::begin`, and calls
//! [`FormView::write`] in `Panel::end` and [`FormView::after`] after it.
use super::asset_browser::AssetDrag;
use super::canvas::Key as Hash;
use super::form::{self, Kind, Spec, MIXED};
use super::form_kinds::{Tag, Variant};
use super::form_lines::{dragged, Folds, Form, Line, What};
use super::icons::Icon;
use super::panel::{Panel, PanelMenu};
use super::parts;
use super::rows::{Cell, Click, Drop, Row, Slide, Text, GAP, TOOL};
use super::theme::{ACCENT, ERROR, FIELD, MUTED, PREFAB, TEXT, WARNING};
use super::Editor;
use crate::ui_shell;
use crate::ui_shell::{Color32, DragAndDrop, Event, Key, Ui};
use axiom_core::{ops::ArrayEdit, World};
use axiom_ui::{PointerButton, TypedValue};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;

/// The part of a panel's document a form is. The colour picker is over the swatch of the colour
/// that is picked; `colour` is that colour as numbers, as it is shown (not linear).
pub(super) const FORM: &str = "    Overlay #grid fill clip=true visible=@form:
      Rows #rows fill
      ColorPicker #colour x=@colour_x y=@cell_y w=20 h=22 visible=@colouring <-> colour
      Input #cell x=@cell_x y=@cell_y w=@cell_w h=24 font=12.5 visible=@editing <-> cell
";
/// [`FORM`] as high as the value `@form_h`: other things come below it.
pub(super) fn form_of_a_height() -> String {
    FORM.replacen("#grid fill", "#grid h=@form_h", 1)
}

/// How high a line is.
pub(super) const HEIGHT: f32 = 25.0;
const INDENT: f32 = 12.0;
/// The narrowest a value is typed in.
const TYPED: f32 = 64.0;
/// How wide the names are in rows of `width`: in narrow ones less, for the four numbers of a colour.
pub(super) fn names_width(width: f32) -> f32 {
    (width - 162.0).clamp(48.0, 96.0)
}
/// Where the values begin.
fn start(width: f32) -> f32 {
    6.0 + names_width(width) + GAP
}
const SWATCH: f32 = 14.0;
/// The menu entry that asks for a name not in it.
const NEW: &str = "\u{0}new";
/// Those of the menu of an item of an array.
const UP: &str = "\u{0}up";
const DOWN: &str = "\u{0}down";
const INSERT: &str = "\u{0}insert";
const REMOVE: &str = "\u{0}remove";

/// What a form is about besides its value.
pub(super) struct About<'a> {
    pub world: &'a World,
    pub world_version: u64,
    pub spec: &'a Spec,
    pub base: &'a Value,
    pub mixed: &'a HashSet<String>,
    pub filter: &'a str,
    pub marked: &'a dyn Fn(&str) -> bool,
    pub editable: bool,
    /// Whether the items of an array can be added and moved now; `None`: never here.
    pub arrays: Option<bool>,
    /// The names there are for a [`Kind::Named`].
    pub lists: &'a [Names],
    /// What else the list has.
    pub around: Option<&'a dyn Around>,
}

/// One thing after another in a list that has more than one form.
pub(super) enum Piece {
    /// A row of the caller's, by the name it has for it.
    Own(String),
    /// The fields of what is at a pointer, and whether the filter is for them.
    Form(&'static str, bool),
}

/// What is around the forms of a list, and on their lines.
pub(super) trait Around {
    /// Another one when [`Self::pieces`] or a row would be.
    fn key(&self) -> u64;
    fn pieces(&self) -> Vec<Piece>;
    fn row(&self, name: &str, row: &mut Row);
    /// More about the line at `pointer`.
    fn line(&self, pointer: &str, row: &mut Row);
}

/// Names the panel knows, for the fields whose schema says `list:ID`.
pub(super) struct Names {
    pub id: &'static str,
    pub all: Vec<String>,
    /// There can be others it does not know.
    pub more: bool,
}

/// A form without a selection: nothing is mixed or overridden.
pub(super) fn plain<'a>(
    world: &'a World,
    world_version: u64,
    spec: &'a Spec,
    base: &'a Value,
    editable: bool,
) -> About<'a> {
    static NONE: LazyLock<HashSet<String>> = LazyLock::new(HashSet::new);
    About {
        world,
        world_version,
        spec,
        base,
        mixed: &NONE,
        filter: "",
        marked: &|_| false,
        editable,
        arrays: None,
        lists: &[],
        around: None,
    }
}

/// What the input came to.
#[derive(Default)]
pub(super) struct Heard {
    pub changed: bool,
    /// What to do with the array at a pointer.
    pub array: Option<(String, ArrayEdit)>,
    /// For [`Editor::open_form_menu`].
    pub menu: Option<Menu>,
    /// Where something was typed and ended with Enter.
    pub entered: Option<String>,
    /// Clicks on the rows of [`Around`].
    pub own: Vec<(String, Click)>,
    /// The line at a pointer was clicked with the right button, and where a menu goes.
    pub right: Option<(String, ui_shell::Pos2)>,
}

pub(super) struct Menu {
    at: ui_shell::Pos2,
    choices: Vec<(String, String)>,
    now: String,
    /// The values that cannot be picked now.
    off: Vec<&'static str>,
}

/// A value that is typed.
struct Edit {
    line: Line,
    part: usize,
    text: String,
    was: String,
    /// The field has the keyboard.
    open: bool,
}

/// A number that is dragged.
struct Held {
    line: Line,
    part: usize,
    from: f64,
    /// Those of a rotation when it began: the other two stay.
    angles: [f32; 3],
    before: Value,
    /// How far, with what the keys held made of each step.
    way: f64,
    by: f32,
}

/// The objects a reference can be to, under its line.
struct Pick {
    pointer: String,
    has: Option<String>,
    query: String,
    found: Vec<usize>,
    /// The world and the query that were searched.
    of: Option<(u64, String)>,
}

enum Shown {
    Line(Line),
    /// An object of the world; none.
    Choice(Option<usize>),
    /// A row of [`Around`].
    Own(String),
}

pub(super) struct FormView {
    folds: Folds,
    shown: Vec<Shown>,
    /// Another one whenever something shown changed; none is used twice.
    stamp: u64,
    built: Option<u64>,
    edit: Option<Edit>,
    held: Option<Held>,
    pick: Option<Pick>,
    /// The line whose menu is open.
    menu: Option<Line>,
    /// The colour that is picked, and what the picker was last given or gave; `None`: it is not
    /// open yet.
    colour: Option<(Line, Option<Vec<f64>>)>,
    /// The angles last given to a rotation: one that is dragged leaves the others alone.
    angles: Option<(String, [f32; 3], [f32; 4])>,
}

impl Default for FormView {
    fn default() -> Self {
        Self {
            folds: Folds::default(),
            shown: vec![],
            stamp: stamp(),
            built: None,
            edit: None,
            held: None,
            pick: None,
            menu: None,
            colour: None,
            angles: None,
        }
    }
}

pub(super) fn stamp() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed) + 1
}

fn id_of(shown: &Shown) -> u64 {
    let mut key = Hash::default();
    match shown {
        Shown::Choice(at) => key.add(at),
        Shown::Own(name) => key.add(name),
        Shown::Line(line) => key.add((&line.pointer, std::mem::discriminant(&line.what))),
    };
    key.finish()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Name,
    Swatch,
    Value(usize),
    Copy,
    Reveal,
    More,
}

/// Where the parts of a line are.
struct Place {
    start: f32,
    first: f32,
    width: f32,
    count: usize,
    /// What comes after the values.
    tools: Vec<Part>,
}

impl Place {
    fn of(kind: &Kind, value: &Value, tools: Vec<Part>, width: f32) -> Self {
        let count = match kind {
            Kind::Euler => 3,
            Kind::Vec3 | Kind::Rect | Kind::Numbers | Kind::Color => {
                value.as_array().map_or(1, Vec::len)
            }
            _ => 1,
        };
        let start = start(width);
        let first = start
            + if *kind == Kind::Color {
                SWATCH + GAP
            } else {
                0.0
            };
        let after = tools.len() as f32 * (TOOL + GAP);
        let room = width - first - 6.0 - after - GAP * (count - 1) as f32;
        let width = match kind {
            Kind::Bool => 44.0,
            _ => (room / count as f32).max(16.0),
        };
        Self {
            start,
            first,
            width,
            count,
            tools,
        }
    }

    fn x(&self, part: usize) -> f32 {
        self.first + part as f32 * (self.width + GAP)
    }

    fn part(&self, x: f32) -> Part {
        if x < self.start - GAP * 0.5 {
            return Part::Name;
        }
        if x < self.first - GAP * 0.5 {
            return Part::Swatch;
        }
        match ((x - self.first + GAP * 0.5) / (self.width + GAP)) as usize {
            at if at < self.count => Part::Value(at),
            at => {
                let tool = ((x - self.x(self.count) + GAP * 0.5) / (TOOL + GAP)) as usize;
                self.tools.get(tool).copied().unwrap_or(Part::Value(at))
            }
        }
    }
}

fn quaternion(value: &Value) -> Option<[f32; 4]> {
    let q: Vec<f32> = (value.as_array()?.iter())
        .filter_map(|x| x.as_f64().map(|x| x as f32))
        .collect();
    q.try_into().ok()
}

fn numeric(kind: &Kind) -> bool {
    matches!(
        kind,
        Kind::Int
            | Kind::Number
            | Kind::Euler
            | Kind::Vec3
            | Kind::Rect
            | Kind::Numbers
            | Kind::Color
    )
}

fn short(x: f64) -> String {
    let text = format!("{x:.4}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0" } else { text }.to_owned()
}

fn colour_of(value: &Value) -> Option<Color32> {
    let c: Vec<f32> = (value.as_array()?.iter())
        .map(|x| x.as_f64().unwrap_or(0.0) as f32)
        .collect();
    let [r, g, b] = [0, 1, 2].map(|at| {
        let x = c.get(at).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        ui_shell::gamma_u8_from_linear_f32(x)
    });
    let a = c.get(3).copied().unwrap_or(1.0).clamp(0.0, 1.0);
    Some(Color32::from_rgba_unmultiplied(
        r,
        g,
        b,
        (a * 255.0).round() as u8,
    ))
}

/// A part of a colour as it is shown, of a linear one, and the other way round.
fn encoded(x: f64) -> f64 {
    if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

fn linear(x: f64) -> f64 {
    if x <= 0.040_45 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

/// The names a reference can have: the keys of a map of a resource.
fn names<'a>(world: &'a World, kind: &Kind) -> Option<Vec<&'a String>> {
    let (resource, at) = location(kind)?;
    let map = world.resources.get(resource).and_then(|r| r.pointer(at));
    let map = map.and_then(Value::as_object);
    Some(map.map(|o| o.keys().collect()).unwrap_or_default())
}

fn location(kind: &Kind) -> Option<(&str, &str)> {
    match kind {
        Kind::Event => Some(("behavior.program", "/events")),
        Kind::Key { resource, pointer } => Some((resource, pointer)),
        _ => None,
    }
}

/// `kind:id` of the asset a reference is to, if that is there.
fn asset(world: &World, kind: &Kind, value: &Value) -> Option<String> {
    let (at, now) = (location(kind)?, value.as_str()?);
    let mut kinds = axiom_core::assets::AssetKind::ALL.into_iter();
    let asset = kinds.find(|k| k.location() == Some(at))?;
    let known = names(world, kind)?.iter().any(|name| *name == now);
    known.then(|| format!("{}:{now}", asset.name()))
}

/// The array an item is of.
fn array_of(item: &str) -> &str {
    item.rsplit_once('/').map_or("", |(array, _)| array)
}

impl About<'_> {
    fn place(&self, line: &Line, kind: &Kind, now: &Value, width: f32) -> Place {
        let mut tools = vec![];
        if asset(self.world, kind, now).is_some() {
            tools.extend([Part::Copy, Part::Reveal]);
        }
        if self.arrays.is_some() && line.listed() {
            tools.push(Part::More);
        }
        Place::of(kind, now, tools, width)
    }

    fn list(&self, kind: &Kind) -> Option<&Names> {
        match kind {
            Kind::Named(id) => self.lists.iter().find(|names| names.id == *id),
            _ => None,
        }
    }

    /// What is wrong with a value.
    fn trouble(&self, kind: &Kind, now: &Value) -> Option<String> {
        let Some(names) = self.list(kind).filter(|names| !names.more) else {
            return trouble(self.world, kind, now);
        };
        let name = now.as_str()?;
        let known = names.all.iter().any(|known| known == name);
        (!known).then(|| match name {
            "" => "Pick one".to_owned(),
            _ => format!("There is no '{name}' any more, or not for this. Pick another"),
        })
    }

    /// A new value of the kind `name`, about the first of what there is for it: the menus of
    /// its fields offer the others.
    fn fresh(&self, kinds: Tag, name: &str) -> Option<Value> {
        let kind = kinds.all().iter().find(|kind| kind.name == name)?;
        let mut value = kind.template.clone();
        self.name_first(&kind.spec, &mut value, 0, true);
        Some(value)
    }

    /// Fills in the names `value` leaves blank: of several in an array, one after another.
    /// `world`: also with those of the world.
    fn name_first(&self, spec: &Spec, value: &mut Value, at: usize, world: bool) {
        let first = |names: &[&String]| names.get(at).map(|name| json!(name));
        match value {
            Value::String(text) if text.is_empty() => {
                let name = match self.list(&spec.kind) {
                    Some(names) => first(&names.all.iter().collect::<Vec<_>>()),
                    None if !world => None,
                    None => names(self.world, &spec.kind).and_then(|names| first(&names)),
                };
                if let Some(name) = name {
                    *value = name;
                }
            }
            Value::Object(map) => {
                for (key, value) in map {
                    if let Some(spec) = spec.child(key) {
                        self.name_first(spec, value, 0, world);
                    }
                }
            }
            Value::Array(items) => {
                for (at, value) in items.iter_mut().enumerate() {
                    if let Some(spec) = spec.item(at) {
                        self.name_first(spec, value, at, world);
                    }
                }
            }
            _ => {}
        }
    }

    /// Something can be added where the line is.
    fn can_add(&self, line: &Line, value: &Value) -> bool {
        let keyed = |spec: &Spec| spec.keyed;
        let asks = self.spec.find(&line.pointer, value).is_some_and(keyed);
        if asks {
            !self.full(&line.pointer, value)
        } else {
            self.new_item(&line.pointer, value, usize::MAX).is_some()
        }
    }

    /// The name that is typed for what is added is `name`: what comes of it.
    fn add_named(&self, line: &Line, name: &str, value: &mut Value) -> bool {
        let entry = self.spec.find(&line.pointer, value).and_then(|spec| {
            let entry = spec.any.as_deref()?;
            Some(match entry.kind {
                Kind::Tagged(tag) => self.fresh(tag, tag.all()[0].name)?,
                _ => entry.default.clone()?,
            })
        });
        let can = !name.is_empty() && self.can_add(line, value);
        match (value.pointer_mut(&line.pointer).filter(|_| can), entry) {
            (Some(Value::Array(items)), _) => items.push(json!(name)),
            (Some(Value::Object(map)), Some(entry)) if !map.contains_key(name) => {
                map.insert(name.to_owned(), entry);
            }
            _ => return false,
        }
        true
    }

    /// The array at `pointer` can have no more items.
    fn full(&self, pointer: &str, value: &Value) -> bool {
        let most = self
            .spec
            .find(pointer, value)
            .and_then(|spec| spec.max_items);
        let items = value.pointer(pointer).and_then(Value::as_array);
        most.zip(items)
            .is_some_and(|(most, items)| items.len() >= most)
    }

    /// The kinds the items of the array at `pointer` are of.
    fn item_kinds(&self, pointer: &str, value: &Value) -> Option<Tag> {
        match self.spec.find(pointer, value)?.items.as_ref()?.kind {
            Kind::Tagged(tag) => Some(tag),
            _ => None,
        }
    }

    /// What is added to the array at `pointer` before the item `at`.
    fn new_item(&self, pointer: &str, value: &Value, at: usize) -> Option<Value> {
        let auto = Spec::auto();
        let spec = self.spec.find(pointer, value).unwrap_or(&auto);
        let items = value.pointer(pointer)?.as_array()?;
        let mut item = form::new_item(spec, items, at).filter(|_| !self.full(pointer, value))?;
        if let Some(spec) = spec.item(0).filter(|_| items.is_empty()) {
            self.name_first(spec, &mut item, 0, false);
        }
        Some(item)
    }

    /// What the menu of an item asks for.
    fn array_edit(&self, line: &Line, value: &Value, what: &str) -> Option<(String, ArrayEdit)> {
        let array = array_of(&line.pointer);
        let items = value.pointer(array)?.as_array()?;
        let at = line
            .item
            .filter(|&at| self.arrays == Some(true) && at < items.len())?;
        let edit = match what {
            UP => ArrayEdit::Move(at, at.checked_sub(1)?),
            DOWN if at + 1 < items.len() => ArrayEdit::Move(at, at + 1),
            INSERT => ArrayEdit::Insert(at, self.new_item(array, value, at)?),
            REMOVE => {
                let least = self
                    .spec
                    .find(array, value)
                    .map_or(0, |spec| spec.min_items);
                (items.len() > least).then_some(ArrayEdit::Remove(at))?
            }
            _ => return None,
        };
        Some((array.to_owned(), edit))
    }

    fn spec_of(&self, line: &Line, value: &Value) -> Spec {
        self.spec
            .find(&line.pointer, value)
            .cloned()
            .unwrap_or_else(Spec::auto)
    }

    /// What a number of `kind` keeps to.
    fn number(&self, line: &Line, kind: &Kind, value: &Value) -> Spec {
        let mut spec = self.spec_of(line, value);
        match kind {
            Kind::Euler => {
                (spec.min, spec.max) = (Some(-36000.0), Some(36000.0));
                spec.step = Some(0.5);
            }
            Kind::Color => {
                (spec.min, spec.max) = (spec.min.or(Some(0.0)), spec.max.or(Some(1.0)));
            }
            _ => {}
        }
        spec
    }

    /// The part differs across the selection, and was not edited since.
    fn is_mixed(&self, line: &Line, kind: &Kind, part: usize, value: &Value) -> bool {
        let same = |at: &str| self.base.pointer(at) == value.pointer(at);
        let whole = &line.pointer;
        if self.mixed.is_empty() {
            return false;
        }
        match kind {
            Kind::Euler => self.mixed.contains(&format!("{whole}/euler{part}")) && same(whole),
            Kind::Vec3 | Kind::Rect | Kind::Numbers | Kind::Color => {
                let at = format!("{whole}/{part}");
                self.mixed.contains(&at) && same(&at)
            }
            _ => self.mixed.contains(whole) && same(whole),
        }
    }
}

impl FormView {
    fn changed(&mut self) {
        self.stamp = stamp();
    }

    /// The caller changed the value.
    pub(super) fn renew(&mut self) {
        self.changed();
    }

    /// Writes what is still typed: the value is about to be used without the panel. `true`: it
    /// changed.
    pub(super) fn finish(&mut self, about: &About, value: &mut Value) -> bool {
        let edit = self.edit.take().filter(|_| self.pick.is_none());
        edit.is_some_and(|edit| self.commit(about, &edit, value))
    }

    /// The field typed in, the menu and what else is open belong to another value now.
    pub(super) fn close(&mut self) {
        (self.edit, self.held, self.pick) = (None, None, None);
        (self.menu, self.colour, self.angles) = (None, None, None);
        self.changed();
    }

    /// How high all that was last written is.
    pub(super) fn height(&self) -> f32 {
        self.shown.len() as f32 * HEIGHT
    }

    /// Something was typed that is not in the value yet.
    pub(super) fn typing(&self) -> bool {
        self.pick.is_none() && self.edit.as_ref().is_some_and(|edit| edit.text != edit.was)
    }

    /// Something is typed, or held and moved: there is more to come of it.
    pub(super) fn busy(&self, ui: &Ui) -> bool {
        let moved = self.held.is_some() || self.colour.is_some();
        self.edit.is_some() || moved && ui.input(|i| i.pointer.any_down())
    }

    /// What is typed for the value at `pointer`.
    pub(super) fn typed_at(&self, pointer: &str) -> Option<&str> {
        let edit = self.edit.as_ref()?;
        (edit.line.pointer == pointer).then_some(&edit.text)
    }

    /// The row the caller calls `name`.
    pub(super) fn own(&self, name: &str) -> Option<usize> {
        let is = |shown: &Shown| matches!(shown, Shown::Own(own) if own == name);
        self.shown.iter().position(is)
    }

    /// The angles of the rotation at `pointer` as they are shown.
    pub(super) fn angles(&self, pointer: &str, value: &Value) -> [f32; 3] {
        let Some(rotation) = quaternion(value) else {
            return [0.0; 3];
        };
        match &self.angles {
            Some((of, angles, q)) if of == pointer && *q == rotation => *angles,
            _ => super::viewport::degrees(&axiom_core::Transform {
                rotation,
                ..Default::default()
            }),
        }
    }

    fn number(&self, line: &Line, kind: &Kind, part: usize, value: &Value) -> f64 {
        match kind {
            Kind::Euler => f64::from(self.angles(&line.pointer, value)[part.min(2)]),
            Kind::Int | Kind::Number => value.as_f64().unwrap_or(0.0),
            _ => value[part].as_f64().unwrap_or(0.0),
        }
    }

    fn set_number(&mut self, line: &Line, kind: &Kind, part: usize, value: &mut Value, x: f64) {
        match kind {
            Kind::Int => *value = json!(x.round() as i64),
            Kind::Number => form::set_f64(value, x),
            Kind::Euler => {
                let mut angles = self.angles(&line.pointer, value);
                angles[part.min(2)] = x as f32;
                let q = super::viewport::rotation(angles);
                *value = json!(q);
                self.angles = Some((line.pointer.clone(), angles, q));
            }
            _ => {
                if let Some(item) = value.get_mut(part) {
                    form::set_f64(item, x);
                }
            }
        }
    }

    /// What the field starts with.
    fn text(&self, line: &Line, kind: &Kind, part: usize, value: &Value) -> String {
        match kind {
            Kind::Euler => short(self.number(line, kind, part, value)),
            Kind::Object | Kind::Array | Kind::Auto => value.to_string(),
            _ if numeric(kind) && value.is_null() => String::new(),
            _ if numeric(kind) => {
                let x = self.number(line, kind, part, value);
                let small = x as f32;
                // One that came from an `f32` has digits nobody wrote.
                if f64::from(small) == x {
                    small.to_string()
                } else {
                    x.to_string()
                }
            }
            _ => value.as_str().unwrap_or_default().to_owned(),
        }
    }

    fn open(&mut self, about: &About, line: &Line, part: usize, value: &Value) {
        let Some(now) = value.pointer(&line.pointer) else {
            return;
        };
        let text = match &line.what {
            What::Field(kind) if !about.is_mixed(line, kind, part, value) => {
                self.text(line, kind, part, now)
            }
            What::Field(_) | What::Add => String::new(),
            _ => return,
        };
        self.edit = Some(Edit {
            line: line.clone(),
            part,
            was: text.clone(),
            text,
            open: false,
        });
        self.changed();
    }

    /// Writes what was typed. `false`: nothing new, or nothing the value can be.
    fn commit(&mut self, about: &About, edit: &Edit, value: &mut Value) -> bool {
        self.changed();
        if edit.text == edit.was {
            return false;
        }
        let kind = match &edit.line.what {
            What::Field(kind) => kind,
            What::Add => return about.add_named(&edit.line, edit.text.trim(), value),
            _ => return false,
        };
        let spec = about.number(&edit.line, kind, value);
        let Some(now) = value.pointer_mut(&edit.line.pointer) else {
            return false;
        };
        let before = now.clone();
        match kind {
            Kind::Object | Kind::Array | Kind::Auto => {
                if let Ok(next) = serde_json::from_str(&edit.text) {
                    *now = next;
                }
            }
            _ if numeric(kind) => {
                let text = edit.text.trim();
                let text = spec.unit.as_deref().map_or(text, |unit| {
                    text.strip_suffix(unit).unwrap_or(text).trim_end()
                });
                let typed = text.parse::<f64>().ok().filter(|x| x.is_finite());
                let (lo, hi) = spec.range();
                if let Some(x) = typed.filter(|_| lo <= hi) {
                    self.set_number(&edit.line, kind, edit.part, now, x.clamp(lo, hi));
                } else if spec.optional && text.is_empty() {
                    *now = Value::Null;
                }
            }
            _ => *now = json!(edit.text),
        }
        *now != before
    }

    /// The next number or text after (`by` 1) or before (-1) the one that was typed.
    fn step(&self, from: &Edit, by: isize, value: &Value) -> Option<(Line, usize)> {
        let fields = self.shown.iter().flat_map(|shown| {
            let field = match shown {
                Shown::Line(line) => Some(line),
                _ => None,
            };
            let count = field.map_or(0, |line| match &line.what {
                What::Field(kind) if numeric(kind) => {
                    let now = value.pointer(&line.pointer).unwrap_or(&Value::Null);
                    Place::of(kind, now, vec![], 0.0).count
                }
                What::Field(Kind::Text | Kind::Auto) => 1,
                _ => 0,
            });
            (0..count).filter_map(move |part| Some((field?, part)))
        });
        let fields: Vec<_> = fields.collect();
        let is =
            |(line, part): &(&Line, usize)| line.pointer == from.line.pointer && *part == from.part;
        let to = fields.iter().position(is)?.checked_add_signed(by)?;
        fields.get(to).map(|(line, part)| ((*line).clone(), *part))
    }

    fn line(&self, id: u64) -> Option<&Shown> {
        self.shown.iter().find(|shown| id_of(shown) == id)
    }

    /// Runs the input of the frame on `value`. `picked`: what came from the form's menu.
    pub(super) fn input(
        &mut self,
        ui: &Ui,
        panel: &mut Panel,
        about: &About,
        value: &mut Value,
        picked: Option<String>,
    ) -> Heard {
        let mut heard = Heard::default();
        let width = panel.size("rows").x;
        let mut rows = panel.rows();
        if !panel.holds() {
            rows.release();
        }
        let clicks: Vec<Click> = rows.clicks().collect();
        let slides: Vec<Slide> = rows.slides().collect();
        let sliding = rows.sliding();
        drop(rows);
        if !about.editable {
            if let Some(held) = self.held.take() {
                heard.changed |= self.put_back(held, value);
            }
            if self.edit.is_some() || self.pick.is_some() || self.colour.is_some() {
                self.close();
            }
        }
        heard.changed |= self.typed(ui, panel, about, value, &mut heard.entered);
        heard.changed |= self.coloured(panel, value);
        if let Some(name) = picked {
            match self.menu.take() {
                Some(line) if name == NEW => self.open(about, &line, 0, value),
                Some(line) if name == REMOVE && line.entry => {
                    heard.changed |= about.editable && remove_entry(&line, value);
                    self.changed();
                }
                Some(line) if [UP, DOWN, INSERT, REMOVE].contains(&name.as_str()) => {
                    heard.array = about.array_edit(&line, value, &name);
                }
                Some(line) if about.editable => self.picked(about, line, value, &name, &mut heard),
                _ => {}
            }
        }
        for slide in slides {
            heard.changed |= self.slid(ui, about, slide, width, value);
        }
        let escape = panel.pressed(ui, Key::Escape) || ui.input(|i| i.key_pressed(Key::Escape));
        if let Some(held) = self.held.take_if(|_| escape || !sliding) {
            // Broken off: a release would have ended it.
            panel.rows().release();
            heard.changed |= self.put_back(held, value);
        }
        if escape && self.edit.is_none() && self.pick.take().is_some() {
            self.changed();
        }
        if escape && self.colour.take().is_some() {
            panel.session().close_overlays(1);
        }
        for click in clicks {
            self.clicked(ui, panel, about, value, (click, width), &mut heard);
        }
        heard.changed |= self.dropped(ui, panel, about, value);
        heard
    }

    /// `name` was picked in the menu of `line`.
    fn picked(
        &mut self,
        about: &About,
        line: Line,
        value: &mut Value,
        name: &str,
        heard: &mut Heard,
    ) {
        match &line.what {
            What::Add => {
                let can = about.arrays == Some(true) && !about.full(&line.pointer, value);
                let item = about.item_kinds(&line.pointer, value).filter(|_| can);
                let item = item.and_then(|kinds| about.fresh(kinds, name));
                heard.array = item.map(|item| (line.pointer, ArrayEdit::Append(item)));
            }
            What::Field(Kind::Tagged(kinds)) => {
                let now = value.pointer(&line.pointer).and_then(|now| kinds.of(now));
                let other = now.is_none_or(|now| now.name != name);
                if let Some(fresh) = about.fresh(*kinds, name).filter(|_| other) {
                    heard.changed |= self.set(&line, value, fresh);
                }
            }
            _ => heard.changed |= self.set(&line, value, json!(name)),
        }
    }

    fn put_back(&mut self, held: Held, value: &mut Value) -> bool {
        self.changed();
        self.set(&held.line, value, held.before)
    }

    fn set(&mut self, line: &Line, value: &mut Value, to: Value) -> bool {
        let Some(now) = value.pointer_mut(&line.pointer).filter(|now| **now != to) else {
            return false;
        };
        *now = to;
        self.changed();
        true
    }

    /// The field: Enter, Tab and a click elsewhere write it, Escape does not.
    fn typed(
        &mut self,
        ui: &Ui,
        panel: &mut Panel,
        about: &About,
        value: &mut Value,
        entered: &mut Option<String>,
    ) -> bool {
        let Some(edit) = self.edit.as_mut().filter(|edit| edit.open) else {
            return false;
        };
        if let Some(typed) = panel
            .session()
            .state_str("cell")
            .filter(|t| *t != edit.text)
        {
            typed.clone_into(&mut edit.text);
            if let Some(pick) = &mut self.pick {
                pick.query.clone_from(&edit.text);
                self.stamp = stamp();
            }
        }
        let [escape, enter, tab] =
            [Key::Escape, Key::Enter, Key::Tab].map(|k| panel.pressed(ui, k));
        if escape {
            self.edit = None;
            self.pick = None;
            self.changed();
            return false;
        }
        if panel.has_focus("cell") && !enter && !tab {
            return false;
        }
        let edit = self.edit.take().expect("matched above");
        *entered = enter.then(|| edit.line.pointer.clone());
        self.changed();
        if let Some(pick) = &mut self.pick {
            // What it was typed for is picked; a click on one is still to come.
            pick.search(about);
            let first = pick
                .found
                .first()
                .filter(|_| enter && !pick.query.is_empty());
            let first = first.map(|&at| json!(about.world.entities[at].id));
            if enter || tab {
                self.pick = None;
            }
            return first.is_some_and(|id| self.set(&edit.line, value, id));
        }
        let changed = self.commit(about, &edit, value);
        if tab {
            let back = |event: &Event| matches!(event, Event::Key { key: Key::Tab, pressed: true, modifiers, .. } if modifiers.shift);
            let back = ui.input(|i| i.events.iter().any(back));
            let by = if back { -1 } else { 1 };
            if let Some((line, part)) = self.step(&edit, by, value) {
                self.open(about, &line, part, value);
            }
        }
        changed
    }

    fn coloured(&mut self, panel: &mut Panel, value: &mut Value) -> bool {
        let Some((line, Some(last))) = &mut self.colour else {
            return false;
        };
        let now: Vec<f64> = match panel.session().state("colour") {
            Some(TypedValue::List(now)) => now.iter().filter_map(TypedValue::as_f64).collect(),
            _ => vec![],
        };
        let picked = (now.len() == last.len() && now != *last)
            .then(|| (std::mem::replace(last, now.clone()), now));
        let line = line.clone();
        let open = panel.widget("colour", "open").and_then(|v| v.as_bool());
        if open != Some(true) {
            self.colour = None;
            self.changed();
        }
        let is = value.pointer(&line.pointer).and_then(Value::as_array);
        let (Some((before, now)), Some(is)) = (picked, is) else {
            return false;
        };
        // What was not picked keeps its digits.
        let next = is.iter().enumerate().map(|(at, is)| {
            let (Some(before), Some(now)) = (before.get(at), now.get(at)) else {
                return is.clone();
            };
            if (before - now).abs() < 1e-6 {
                return is.clone();
            }
            let now = if at < 3 { linear(*now) } else { *now };
            json!((now * 10000.0).round() / 10000.0)
        });
        let next = Value::Array(next.collect());
        self.set(&line, value, next)
    }

    fn slid(
        &mut self,
        ui: &Ui,
        about: &About,
        slide: Slide,
        width: f32,
        value: &mut Value,
    ) -> bool {
        if self.held.is_none() {
            let line = match self.line(slide.id) {
                Some(Shown::Line(line)) if about.editable => line.clone(),
                _ => return false,
            };
            let (What::Field(kind), Some(now)) = (&line.what, value.pointer(&line.pointer)) else {
                return false;
            };
            let place = about.place(&line, kind, now, width - 12.0);
            let (true, Part::Value(part)) = (numeric(kind), place.part(slide.from)) else {
                return false;
            };
            self.held = Some(Held {
                part,
                from: self.number(&line, kind, part, now),
                angles: match kind {
                    Kind::Euler => self.angles(&line.pointer, now),
                    _ => [0.0; 3],
                },
                before: now.clone(),
                way: 0.0,
                by: 0.0,
                line,
            });
            self.edit = None;
        }
        let mut held = self.held.take().expect("set above");
        let step = ui.input(|i| match () {
            () if i.modifiers.shift => 0.1,
            () if i.modifiers.ctrl => 10.0,
            () => 1.0,
        });
        held.way += f64::from(slide.by - held.by) * step;
        held.by = slide.by;
        let What::Field(kind) = held.line.what.clone() else {
            return false;
        };
        let to = dragged(
            &about.number(&held.line, &kind, value),
            kind == Kind::Int,
            held.from,
            held.way,
        );
        // From the value it began with: nothing adds up on the way, and back is back.
        let mut next = held.before.clone();
        if let Some(q) = quaternion(&next) {
            self.angles = Some((held.line.pointer.clone(), held.angles, q));
        }
        if to != held.from {
            self.set_number(&held.line, &kind, held.part, &mut next, to);
        }
        let changed = self.set(&held.line, value, next);
        if !slide.done {
            self.held = Some(held);
        }
        changed
    }

    fn clicked(
        &mut self,
        ui: &Ui,
        panel: &mut Panel,
        about: &About,
        value: &mut Value,
        (click, width): (Click, f32),
        heard: &mut Heard,
    ) {
        let line = match self.line(click.id) {
            Some(Shown::Line(line)) => line.clone(),
            Some(Shown::Choice(at)) => {
                // The world can be another one than the list is of.
                let id = match at.map(|at| about.world.entities.get(at)) {
                    None => "",
                    Some(Some(e)) => &e.id,
                    Some(None) => return,
                };
                if let Some(pick) = self.pick.take().filter(|_| about.editable) {
                    self.edit = None;
                    self.changed();
                    if let Some(now) = value.pointer_mut(&pick.pointer) {
                        heard.changed |= now.as_str() != Some(id);
                        *now = json!(id);
                    }
                }
                return;
            }
            Some(Shown::Own(name)) => return heard.own.push((name.clone(), click)),
            None => return,
        };
        if click.button == PointerButton::Right {
            let at = self.under(panel, click.id, 6.0);
            heard.right = at.map(|at| (line.pointer.clone(), at));
        }
        let again = self
            .pick
            .take()
            .is_some_and(|pick| pick.pointer == line.pointer);
        if again {
            self.edit = None;
        }
        self.changed();
        if click.button != PointerButton::Left {
            return;
        }
        let right = Some(true) == click.part(|x, _| x > width - 12.0 - 6.0 - TOOL - GAP * 0.5);
        let kind = match &line.what {
            What::Group { .. } if about.arrays.is_some() && line.listed() && right => {
                heard.menu = self.item_menu(panel, about, value, click.id, line);
                return;
            }
            What::Add if (about.spec.find(&line.pointer, value)).is_some_and(|spec| spec.keyed) => {
                if about.arrays == Some(true) && about.can_add(&line, value) {
                    self.open(about, &line, 0, value);
                }
                return;
            }
            What::Add => {
                let item = about.new_item(&line.pointer, value, usize::MAX);
                let item = item.filter(|_| about.arrays == Some(true));
                if let (Some(_), Some(kinds)) = (&item, about.item_kinds(&line.pointer, value)) {
                    let at = self.under(panel, click.id, 6.0);
                    heard.menu = at.map(|at| kinds_menu(at, kinds, ""));
                    self.menu = Some(line);
                    return;
                }
                heard.array = item.map(|item| (line.pointer, ArrayEdit::Append(item)));
                return;
            }
            What::Group { .. } | What::Advanced { .. } => return self.folds.turn(&line.pointer),
            What::Page { of, .. } => {
                // "<" and ">" before the text.
                let by = click.part(|x, _| ((x - 6.0) / (24.0 + GAP)) as isize);
                if let Some(by @ (0 | 1)) = by {
                    self.folds.page(&line.pointer, by * 2 - 1, *of);
                }
                return;
            }
            What::Field(kind) => kind.clone(),
        };
        let Some(now) = value.pointer(&line.pointer).cloned() else {
            return;
        };
        let reference = asset(about.world, &kind, &now);
        let place = about.place(&line, &kind, &now, width - 12.0);
        let part = match (click.part(|x, _| place.part(x)), reference) {
            (Some(Part::Copy), Some(reference)) => return ui.ctx().copy_text(reference),
            (Some(Part::Reveal), Some(reference)) => {
                return super::asset_browser::request_reveal(ui.ctx(), reference);
            }
            (Some(Part::More), _) => {
                heard.menu = self.item_menu(panel, about, value, click.id, line);
                return;
            }
            (Some(Part::Swatch), _) if about.editable => {
                self.colour = Some((line, None));
                return;
            }
            (Some(Part::Value(part)), _) if about.editable && part < place.count => part,
            _ => return,
        };
        let mixed = about.is_mixed(&line, &kind, part, value);
        match &kind {
            Kind::Bool => {
                // The first click turns all of a mixed selection on.
                let on = mixed || !now.as_bool().unwrap_or(false);
                heard.changed |= self.set(&line, value, json!(on));
            }
            Kind::Entity { has } => {
                if !again {
                    self.pick = Some(Pick {
                        pointer: line.pointer.clone(),
                        has: has.clone(),
                        query: String::new(),
                        found: vec![],
                        of: None,
                    });
                    self.edit = Some(Edit {
                        line,
                        part: 0,
                        text: String::new(),
                        was: String::new(),
                        open: false,
                    });
                }
            }
            Kind::Tagged(kinds) => {
                let at = self.under(panel, click.id, place.x(0));
                let now = kinds.of(&now).map_or("", |now| now.name);
                heard.menu = at.map(|at| kinds_menu(at, *kinds, now));
                self.menu = Some(line);
            }
            Kind::Enum(_) | Kind::Event | Kind::Key { .. } | Kind::Named(_) => {
                let spec = about.spec_of(&line, value);
                let title = |o: &String| match spec.titles.get(o) {
                    Some(title) => title.clone(),
                    None if o.is_empty() => "(none)".into(),
                    None => o.clone(),
                };
                let titled = |all: &[String]| -> Vec<(String, String)> {
                    all.iter().map(|o| (title(o), o.clone())).collect()
                };
                let list = about.list(&kind);
                let mut choices: Vec<(String, String)> = match (&kind, names(about.world, &kind)) {
                    (Kind::Enum(options), _) => titled(options),
                    (Kind::Named(_), _) => titled(list.map_or(&[], |names| &names.all)),
                    (_, names) => (names.into_iter().flatten())
                        .map(|name| (name.clone(), name.clone()))
                        .collect(),
                };
                if kind == Kind::Event {
                    choices.insert(0, ("(none)".into(), String::new()));
                    choices.push(("New event…".into(), NEW.into()));
                }
                if list.is_some_and(|names| names.more) {
                    choices.push(("Another…".into(), NEW.into()));
                }
                let at = self.under(panel, click.id, place.x(0));
                let now = now.as_str().filter(|_| !mixed).unwrap_or(NEW).to_owned();
                let off = vec![];
                heard.menu = at.map(|at| Menu {
                    at,
                    choices,
                    now,
                    off,
                });
                self.menu = Some(line);
            }
            _ => self.open(about, &line, part, value),
        }
    }

    /// The same for the row the caller calls `name`.
    pub(super) fn below(&self, panel: &Panel, name: &str, x: f32) -> Option<ui_shell::Pos2> {
        let x = x.min(panel.size("rows").x - 150.0).max(6.0);
        self.under(panel, id_of(self.shown.get(self.own(name)?)?), x)
    }

    /// The place in the window `x` along and below the row `id`.
    fn under(&self, panel: &Panel, id: u64, x: f32) -> Option<ui_shell::Pos2> {
        let at = self.shown.iter().position(|s| id_of(s) == id)?;
        let size = panel.size("rows");
        let all = axiom_ui::Rect::new(0.0, 0.0, size.x, size.y);
        let row = panel.rows().place(all, at)?;
        Some(panel.rect("rows")?.min + ui_shell::vec2(x, row.bottom() + 2.0))
    }

    /// Opens the menu of an item of an array.
    fn item_menu(
        &mut self,
        panel: &Panel,
        about: &About,
        value: &Value,
        id: u64,
        line: Line,
    ) -> Option<Menu> {
        let at = self.under(panel, id, panel.size("rows").x - 150.0)?;
        let all = [
            ("Move Up", UP),
            ("Move Down", DOWN),
            ("Insert a Copy Before", INSERT),
            ("Remove", REMOVE),
        ];
        // The entries of a map have no order.
        let all = if line.entry { &all[3..] } else { &all[..] };
        let can = |what: &str| match line.entry {
            true => about.arrays == Some(true),
            false => about.array_edit(&line, value, what).is_some(),
        };
        let off = all.iter().map(|(_, what)| *what);
        let choice = |(says, what): &(&str, &str)| ((*says).into(), (*what).into());
        let menu = Menu {
            at,
            off: off.filter(|what| !can(what)).collect(),
            choices: all.iter().map(choice).collect(),
            now: String::new(),
        };
        self.menu = Some(line);
        Some(menu)
    }

    /// An object of the Hierarchy or an asset let go over a reference that takes it.
    fn dropped(&mut self, ui: &Ui, panel: &mut Panel, about: &About, value: &mut Value) -> bool {
        let ctx = ui.ctx();
        let mut to = None;
        if about.editable && DragAndDrop::has_any_payload(ctx) {
            let at = ctx.input(|i| i.pointer.interact_pos());
            let at = at.filter(|&at| panel.owns(ctx, at)).zip(panel.rect("rows"));
            let under = at.and_then(|(at, list)| panel.rows().under(at.y - list.min.y));
            let line = under.and_then(|(id, _)| match self.line(id)? {
                Shown::Line(line) => Some((id, line.clone())),
                _ => None,
            });
            to = line.and_then(|(id, line)| {
                let What::Field(kind) = &line.what else {
                    return None;
                };
                let name = if matches!(kind, Kind::Entity { .. }) {
                    let id = DragAndDrop::payload::<String>(ctx)?;
                    about.world.entity(&id)?;
                    id.to_string()
                } else {
                    let asset = DragAndDrop::payload::<AssetDrag>(ctx)?;
                    (asset.kind.location() == Some(location(kind)?)).then(|| asset.id.clone())?
                };
                Some((id, line, name))
            });
        }
        let released = to.is_some() && ctx.input(|i| i.pointer.any_released());
        let mark = to
            .as_ref()
            .filter(|_| !released)
            .map(|(id, ..)| (*id, Drop::Into));
        if panel.rows().mark(mark) {
            panel.redraw();
        }
        let Some((_, line, name)) = to.filter(|_| released) else {
            return false;
        };
        DragAndDrop::clear_payload(ctx);
        self.set(&line, value, json!(name))
    }

    /// Writes the rows and the place of the field; in `Panel::end`.
    pub(super) fn write(&mut self, panel: &mut Panel, about: &About, value: &Value) {
        let mut key = Hash::default();
        key.add((
            self.stamp,
            about.world_version,
            about.filter,
            about.editable,
            about.arrays,
            about.around.map(|around| around.key()),
        ));
        let key = key.finish();
        if self.built != Some(key) {
            self.built = Some(key);
            self.build(about, value);
        }
        let size = panel.size("rows");
        let width = size.x - 12.0;
        let mut key = Hash::default();
        key.add(self.built).nums([width]);
        let key = key.finish();
        // The objects to choose from are counted: they have to be the same ones.
        let mut shape = Hash::default();
        let choices = self.pick.as_ref().and(self.built);
        let shape = shape.add(choices).nums([width]).finish();
        let mut rows = panel.rows();
        (rows.height, rows.fields, rows.slidable) = (HEIGHT, true, true);
        (rows.shape, rows.by_row) = (shape, true);
        let changed = rows.fill(size.y, self.shown.len(), key, |at, row| {
            row.id(id_of(&self.shown[at]));
            match &self.shown[at] {
                Shown::Line(line) => {
                    self.row(row, line, about, value, width);
                    if let Some(around) = about.around {
                        around.line(&line.pointer, row);
                    }
                }
                Shown::Choice(at) => choice(row, *at, about.world, width),
                Shown::Own(name) => {
                    if let Some(around) = about.around {
                        around.row(name, row);
                    }
                }
            }
        });
        drop(rows);
        if changed {
            panel.redraw();
        }
        let place = |view: &Self, panel: &Panel, line: &Line, part: usize| {
            let is = |s: &Shown| matches!(s, Shown::Line(l) if l.pointer == line.pointer && l.what == line.what);
            let row = view.shown.iter().position(is)?;
            let all = axiom_ui::Rect::new(0.0, 0.0, size.x, size.y);
            let row = panel.rows().place(all, row)?;
            let place = match &line.what {
                What::Field(kind) => {
                    let now = value.pointer(&line.pointer)?;
                    about.place(line, kind, now, width)
                }
                _ => Place::of(&Kind::Text, &Value::Null, vec![], width),
            };
            let middle = row.y + row.h * 0.5;
            (0.0..size.y)
                .contains(&middle)
                .then_some([place.x(part), row.y, place.width])
        };
        let cell = self
            .edit
            .as_ref()
            .and_then(|e| place(self, panel, &e.line, e.part));
        let colour = self
            .colour
            .as_ref()
            .and_then(|(line, ..)| place(self, panel, line, 0));
        let mut v = panel.values();
        v.flag("form", true);
        v.flag("editing", cell.is_some());
        v.flag("colouring", colour.is_some());
        if let (Some([x, y, w]), Some(edit)) = (cell, &self.edit) {
            // Over its neighbours, where it is too narrow to type in.
            let w = w.max(TYPED);
            let x = x.min(width - 6.0 - w);
            v.length("cell_x", x);
            v.length("cell_y", y);
            v.length("cell_w", w);
            v.text("cell", &edit.text);
        } else if let Some([_, y, _]) = colour {
            // What it shows of the colour is 3 in from its sides.
            v.length("colour_x", start(width) - 3.0);
            v.length("cell_y", y);
        }
        if colour.is_none() {
            self.colour = None;
        }
    }

    /// Gives a field that was just opened the keyboard; after `Panel::end`. `true`: the value
    /// changed, because the field went out of sight.
    pub(super) fn after(
        &mut self,
        ui: &Ui,
        panel: &mut Panel,
        about: &About,
        value: &mut Value,
    ) -> bool {
        let shows = panel.session().state("editing").and_then(|v| v.as_bool()) == Some(true);
        if let Some((line, last @ None)) = &mut self.colour {
            let now = value.pointer(&line.pointer).and_then(Value::as_array);
            let now = now.map_or(&[][..], |now| &now[..now.len().min(4)]);
            let shown = now.iter().enumerate().map(|(at, x)| {
                let x = x.as_f64().unwrap_or(0.0);
                if at < 3 {
                    encoded(x)
                } else {
                    x
                }
            });
            let shown = last.insert(shown.collect());
            let list = shown.iter().map(|x| TypedValue::Float(*x)).collect();
            panel.session().set_state("colour", TypedValue::List(list));
            if !panel.session().open_context_menu(1, "colour", 0.0, 0.0) {
                self.colour = None;
            }
            ui.ctx().request_repaint();
        }
        match &mut self.edit {
            Some(edit) if shows && !edit.open => {
                edit.open = true;
                panel.focus(ui.ctx(), "cell");
                panel.select_all("cell");
                ui.ctx().request_repaint();
                false
            }
            Some(edit) if !shows && edit.open => {
                // Scrolled or folded away: as clicking elsewhere.
                let edit = self.edit.take().expect("matched above");
                ui.ctx().request_repaint();
                if self.pick.take().is_some() {
                    // What was searched is no name.
                    self.changed();
                    return false;
                }
                self.commit(about, &edit, value)
            }
            _ => false,
        }
    }

    /// The places of the lines on screen, as `form:POINTER` and, for a part, `form:POINTER/2`.
    #[cfg(test)]
    pub(super) fn mark(
        &self,
        panel: &Panel,
        value: Option<&Value>,
        about: &About,
        rects: &mut std::collections::HashMap<String, ui_shell::Rect>,
    ) {
        rects.retain(|key, _| !key.starts_with("form:"));
        let width = panel.size("rows").x - 12.0;
        for (at, shown) in self.shown.iter().enumerate() {
            let Some(row) = panel.row_rect("rows", at).filter(|_| value.is_some()) else {
                continue;
            };
            let part = |x: f32, w: f32| {
                ui_shell::Rect::from_min_size(
                    row.min + ui_shell::vec2(x, 0.0),
                    ui_shell::vec2(w, row.height()),
                )
            };
            let line = match shown {
                Shown::Line(line) => line,
                Shown::Choice(at) => {
                    let id = at.map_or("", |at| &about.world.entities[at].id);
                    rects.insert(format!("form:pick:{id}"), row);
                    continue;
                }
                Shown::Own(name) => {
                    rects.insert(format!("form:own:{name}"), row);
                    continue;
                }
            };
            let pointer = &line.pointer;
            rects.insert(format!("form:line:{pointer}"), row);
            if line.listed() && about.arrays.is_some() {
                let more = part(width - 6.0 - TOOL, TOOL);
                rects.insert(format!("form:more:{pointer}"), more);
            }
            let What::Field(kind) = &line.what else {
                let what = match line.what {
                    What::Page { .. } => "page:",
                    What::Add => "add:",
                    _ => "",
                };
                rects.insert(format!("form:{what}{pointer}"), row);
                continue;
            };
            let now = value
                .and_then(|v| v.pointer(pointer))
                .unwrap_or(&Value::Null);
            let place = about.place(line, kind, now, width);
            for at in 0..place.count {
                let name = if place.count > 1 {
                    format!("{pointer}/{at}")
                } else {
                    pointer.clone()
                };
                rects.insert(format!("form:{name}"), part(place.x(at), place.width));
            }
            rects.insert(format!("form:swatch:{pointer}"), part(place.start, SWATCH));
        }
    }

    fn build(&mut self, about: &About, value: &Value) {
        let form = Form {
            root: "",
            spec: about.spec,
            value,
            base: about.base,
            mixed: about.mixed,
            filter: about.filter,
            marked: about.marked,
            arrays: about.arrays.is_some(),
        };
        let lines = |form: &Form| form.lines(&self.folds).into_iter().map(Shown::Line);
        self.shown = match about.around {
            None => lines(&form).collect(),
            Some(around) => {
                let mut shown = vec![];
                for piece in around.pieces() {
                    let (root, filtered) = match piece {
                        Piece::Form(root, filtered) => (root, filtered),
                        Piece::Own(name) => {
                            shown.push(Shown::Own(name));
                            continue;
                        }
                    };
                    let spec = about.spec.at(root);
                    let (Some(spec), Some(value)) = (spec, value.pointer(root)) else {
                        continue;
                    };
                    shown.extend(lines(&Form {
                        root,
                        spec,
                        value,
                        base: about.base.pointer(root).unwrap_or(&Value::Null),
                        filter: if filtered { about.filter } else { "" },
                        ..form
                    }));
                }
                shown
            }
        };
        let Some(pick) = &mut self.pick else {
            return;
        };
        pick.search(about);
        let is = |s: &Shown| matches!(s, Shown::Line(line) if line.pointer == pick.pointer);
        let Some(at) = self.shown.iter().position(is) else {
            self.pick = None;
            return;
        };
        let found = pick.found.iter().map(|&at| Shown::Choice(Some(at)));
        let all: Vec<_> = [Shown::Choice(None)].into_iter().chain(found).collect();
        self.shown.splice(at + 1..at + 1, all);
    }

    fn row(&self, row: &mut Row, line: &Line, about: &About, value: &Value, width: f32) {
        let spec = about.spec.find(&line.pointer, value);
        let marked = (about.marked)(&line.pointer);
        let names = names_width(width);
        let indent = (line.depth as f32 * INDENT).min(names - 40.0);
        if indent > 0.0 {
            row.add(text("", MUTED, indent - GAP));
        }
        let ink = if marked { TEXT } else { MUTED };
        if let Some(desc) = spec.and_then(|spec| spec.desc.as_deref()) {
            row.tip(desc);
        }
        let turned = |open: bool| Cell::Icon {
            icon: if open {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            },
            size: 12.0,
            tint: MUTED,
        };
        let kind = match &line.what {
            What::Group { items, open, short } => {
                let count = items.map_or(String::new(), |count| format!("  [{count}]"));
                row.add(turned(*open))
                    .add(text(&format!("{}{count}", line.name), ink, 0.0));
                if !short.is_empty() {
                    row.add(cut(short, MUTED.gamma_multiply(0.75)));
                }
                if let Some(on) = about.arrays.filter(|_| line.listed()) {
                    row.add(Cell::Space).add(more(on));
                }
                return;
            }
            What::Add => {
                let can = about.can_add(line, value);
                let on = can && about.arrays == Some(true);
                let ink = if on { TEXT } else { MUTED.gamma_multiply(0.6) };
                row.add(text(&line.name, ink, 0.0));
                if !can {
                    row.tip("Nothing says what an item looks like, or there is no room for more");
                }
                return;
            }
            What::Advanced { open, names } => {
                row.add(turned(*open)).add(text(&line.name, MUTED, 0.0));
                if !open {
                    row.add(cut(&names.join(", "), MUTED.gamma_multiply(0.75)));
                }
                row.tip("Fields still at the component's default value. They move up once a committed value differs.");
                return;
            }
            What::Page { from, to, of } => {
                for (label, on) in [("<", *from > 0), (">", to < of)] {
                    row.add(field(label, if on { TEXT } else { MUTED }, 24.0));
                }
                row.add(text(&line.name, MUTED, 0.0));
                return;
            }
            What::Field(kind) => kind,
        };
        row.add(text(&line.name, ink, names - indent));
        let null = Value::Null;
        let now = value.pointer(&line.pointer).unwrap_or(&null);
        let place = about.place(line, kind, now, width);
        if *kind == Kind::Color {
            row.add(Cell::Swatch(colour_of(now).unwrap_or(Color32::TRANSPARENT)));
        }
        let narrow = place.count > 1 && place.width < 48.0;
        for part in 0..place.count {
            let (mut says, mut ink) = self.says(line, kind, part, now, spec, about);
            if about.is_mixed(line, kind, part, value) {
                (says, ink) = (MIXED.to_owned(), WARNING);
            } else if !about.editable && ink == TEXT {
                ink = MUTED;
            }
            if narrow {
                row.tip("\n").tip(&says);
            }
            row.add(field(&says, ink, place.width));
        }
        for tool in &place.tools {
            row.add(match tool {
                Part::Copy => Cell::Tool(Icon::Copy, Some(MUTED)),
                Part::Reveal => Cell::Tool(Icon::Search, Some(MUTED)),
                _ => more(about.arrays == Some(true)),
            });
        }
        if let Some(why) = about.trouble(kind, now) {
            row.tip("\n").tip(&why);
        } else if matches!(kind, Kind::Object | Kind::Array | Kind::Auto) {
            row.tip("\nNo form widget for this value; edit it as JSON");
        }
    }

    fn says(
        &self,
        line: &Line,
        kind: &Kind,
        part: usize,
        now: &Value,
        spec: Option<&Spec>,
        about: &About,
    ) -> (String, Color32) {
        if numeric(kind) && now.is_null() {
            return ("(none)".into(), MUTED);
        }
        if numeric(kind) {
            let axis = match kind {
                Kind::Vec3 | Kind::Euler => ["X ", "Y ", "Z "].get(part),
                Kind::Rect => ["x ", "y ", "w ", "h "].get(part),
                _ => None,
            };
            let unit = spec.and_then(|spec| spec.unit.as_deref());
            let unit = match kind {
                Kind::Euler => "°".into(),
                _ => unit.map_or(String::new(), |unit| format!(" {unit}")),
            };
            let x = short(self.number(line, kind, part, now));
            return (format!("{}{x}{unit}", axis.unwrap_or(&"")), TEXT);
        }
        let name = now.as_str().unwrap_or_default();
        let ink = match about.trouble(kind, now) {
            Some(why) if why.starts_with("No object") => ERROR,
            Some(_) => WARNING,
            None if matches!(kind, Kind::Entity { .. }) => PREFAB,
            None => TEXT,
        };
        match kind {
            Kind::Bool if now.as_bool() == Some(true) => ("On".into(), ACCENT),
            Kind::Bool => ("Off".into(), MUTED),
            Kind::Object | Kind::Array | Kind::Auto => (now.to_string(), WARNING),
            Kind::Text => (name.to_owned(), TEXT),
            Kind::Tagged(kinds) => {
                let kind = kinds.of(now).map(|kind| &*kind.title);
                let kind = kind.or(now["kind"].as_str()).unwrap_or("?");
                (kind.to_owned(), ink)
            }
            Kind::Enum(_) if !name.is_empty() => {
                let title = spec.and_then(|spec| spec.titles.get(name));
                (title.map_or(name, String::as_str).to_owned(), ink)
            }
            _ if name.is_empty() => ("(none)".into(), MUTED),
            _ => (name.to_owned(), ink),
        }
    }
}

/// Takes an entry out of the map it is in.
fn remove_entry(line: &Line, value: &mut Value) -> bool {
    let Some((map, key)) = line.pointer.rsplit_once('/') else {
        return false;
    };
    let key = key.replace("~1", "/").replace("~0", "~");
    let map = value.pointer_mut(map).and_then(Value::as_object_mut);
    map.is_some_and(|map| map.remove(&key).is_some())
}

/// What is wrong with a reference.
fn trouble(world: &World, kind: &Kind, now: &Value) -> Option<String> {
    if let Kind::Tagged(kinds) = kind {
        return (kinds.of(now).is_none()).then(|| "Unknown kind: pick one".to_owned());
    }
    let name = now.as_str().filter(|name| !name.is_empty())?;
    match kind {
        Kind::Entity { has } => match (world.entity(name), has) {
            (None, _) => Some(format!(
                "No object '{name}'. Pick one or drag a Hierarchy row here."
            )),
            (Some(e), Some(c)) if !form::has_component(world, e, c) => {
                Some(format!("'{name}' has no {c}"))
            }
            _ => None,
        },
        _ => {
            let known = names(world, kind)?.iter().any(|known| *known == name);
            (!known).then(|| format!("no {name} in {}", location(kind).unwrap_or_default().0))
        }
    }
}

impl Pick {
    /// Brings what is found up to the world and what is typed.
    fn search(&mut self, about: &About) {
        let query = self.query.trim().to_lowercase();
        let of = Some((about.world_version, query));
        if self.of == of {
            return;
        }
        let query = &of.as_ref().expect("made above").1;
        let fits = |text: &str| query.is_empty() || text.to_lowercase().contains(query);
        let has = |e: &axiom_core::Entity| match &self.has {
            Some(c) => form::has_component(about.world, e, c),
            None => true,
        };
        self.found = (about.world.entities.iter().enumerate())
            .filter(|(_, e)| has(e) && (fits(&e.id) || e.label.as_deref().is_some_and(fits)))
            .map(|(at, _)| at)
            .collect();
        self.of = of;
    }
}

pub(super) fn text(says: &str, color: Color32, width: f32) -> Cell {
    Cell::Text(Text {
        text: says.to_owned(),
        color,
        size: 12.0,
        mono: false,
        width,
        cut: false,
    })
}

pub(super) fn cut(says: &str, color: Color32) -> Cell {
    Cell::Text(Text {
        text: says.to_owned(),
        color,
        size: 11.0,
        mono: false,
        width: 0.0,
        cut: true,
    })
}

fn field(says: &str, ink: Color32, width: f32) -> Cell {
    Cell::Field {
        text: says.to_owned(),
        ink,
        back: FIELD,
        width,
    }
}

fn kinds_menu(at: ui_shell::Pos2, kinds: Tag, now: &str) -> Menu {
    let choice = |v: &Variant| (v.title.clone(), v.name.to_owned());
    Menu {
        at,
        choices: kinds.all().iter().map(choice).collect(),
        now: now.to_owned(),
        off: vec![],
    }
}

/// What opens the menu of an item.
pub(super) fn more(on: bool) -> Cell {
    let ink = if on { MUTED } else { MUTED.gamma_multiply(0.5) };
    Cell::Tool(Icon::More, Some(ink))
}

fn choice(row: &mut Row, at: Option<usize>, world: &World, width: f32) {
    row.add(text("", MUTED, names_width(width)));
    let Some(e) = at.map(|at| &world.entities[at]) else {
        row.add(cut("(none)", MUTED));
        return;
    };
    row.add(text(&e.id, TEXT, 0.0));
    if let Some(label) = &e.label {
        row.add(cut(label, MUTED));
    }
}

impl Editor {
    /// Opens the menu a form of the panel `panel` asked for: what is picked comes to
    /// [`Editor::take_pick`] under that name.
    pub(super) fn open_form_menu(&mut self, ui: &Ui, panel: &'static str, menu: Menu) {
        let Menu {
            at,
            choices,
            now,
            off,
        } = menu;
        let items = move |_: &Editor| {
            let mut items = parts::choices(panel, &choices, |value| value == now);
            for (item, (_, value)) in items.iter_mut().zip(&choices) {
                item.disabled |= off.contains(&&**value);
            }
            items
        };
        self.panel_menu = Some(PanelMenu {
            panel,
            id: panel,
            at,
            items: Box::new(items),
        });
        ui.ctx().request_repaint();
    }
}
