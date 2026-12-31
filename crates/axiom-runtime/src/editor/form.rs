//! Inspector forms built from the typed schema of a component or resource
//! (`axiom_core::typed_schema`): ranged drags with units, enum dropdowns, colour pickers,
//! quaternions as Euler degrees, entity pickers (search, drag from the Hierarchy), clip /
//! event / machine dropdowns, collapsible objects and arrays with add / insert / remove /
//! reorder. Shapes the schema does not cover follow the value's JSON shape; values no widget
//! fits fall back to an inline JSON field. Only changed leaves are written back (`changes`),
//! so prefab-inherited fields stay inherited. Array structure changes are returned as
//! `ArrayEdit`s for `axiom_core::ops::edit_array`.
use axiom_core::World;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use super::form_kinds::{Next, Tag};
/// "—": the selected objects have different values here.
pub(super) const MIXED: &str = "—";
/// Array items drawn per page; longer arrays page so a frame never lays out thousands.
pub(super) const PAGE: usize = 32;

pub(super) fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// Widget for one value, from the typed schema.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Kind {
    /// No schema type: the widget follows the value's JSON shape.
    Auto,
    Bool,
    Int,
    Number,
    Text,
    Enum(Vec<String>),
    Color,
    /// Unit quaternion `[x,y,z,w]` edited as Euler degrees (XYZ, like the Inspector).
    Euler,
    Vec3,
    Rect,
    /// 1–4 numbers without a schema widget, edited in one row.
    Numbers,
    Entity {
        has: Option<String>,
    },
    /// A `behavior.program` event name.
    Event,
    /// A key of the object at `pointer` in resource `resource` (audio clips, machines, ...).
    Key {
        resource: String,
        pointer: String,
    },
    /// One of the names the panel lists under this one.
    Named(String),
    Object,
    Array,
    /// An object that is of one of several kinds, each with fields of its own.
    Tagged(Tag),
}

/// Compiled typed schema of one value (cached per type; never rebuilt per frame).
#[derive(Clone, Debug)]
pub(super) struct Spec {
    pub kind: Kind,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// How far a number goes with a point of a drag, where the range does not say.
    pub step: Option<f64>,
    pub unit: Option<String>,
    pub desc: Option<String>,
    pub default: Option<Value>,
    pub fields: BTreeMap<String, Spec>,
    /// Schema of every value of a map-like object (`additionalProperties`).
    pub any: Option<Box<Spec>>,
    pub items: Option<Box<Spec>>,
    pub max_items: Option<usize>,
    /// The fields that come first, in this order; the others are in the value's own.
    pub order: Vec<String>,
    /// What the options of an [`Kind::Enum`] are called, where that is not their name.
    pub titles: BTreeMap<String, String>,
    /// Fields the form does not show.
    pub hidden: Vec<String>,
    /// What a field that is not there stands for, and whether that is written all the same when
    /// it was something else (`form_absent.rs`).
    pub absent: Vec<(String, Value, bool)>,
    /// Entries of the map can be added by name, and removed. Of an array: what is added to it is
    /// typed.
    pub keyed: bool,
    /// A field and the one it is about: without that it is neither shown nor written.
    pub needs: Vec<(String, String)>,
    /// Null, where there is none, is a number too.
    pub optional: bool,
    /// Starts open.
    pub open: bool,
    pub min_items: usize,
    /// What a new item is, if not a copy.
    pub next: Option<Next>,
    /// The type has a valid default value (component Reset is offered).
    pub resettable: bool,
    /// The component's default value (`ops::default_value`): top-level fields still equal
    /// to it are drawn under the "Advanced" summary row.
    pub value_default: Option<Value>,
}

impl Spec {
    pub(super) fn auto() -> Self {
        Spec {
            kind: Kind::Auto,
            min: None,
            max: None,
            step: None,
            unit: None,
            desc: None,
            default: None,
            fields: BTreeMap::new(),
            any: None,
            items: None,
            max_items: None,
            order: vec![],
            titles: BTreeMap::new(),
            hidden: vec![],
            absent: vec![],
            keyed: false,
            needs: vec![],
            optional: false,
            open: false,
            min_items: 0,
            next: None,
            resettable: false,
            value_default: None,
        }
    }

    /// Compiles a typed schema node (see `axiom_core::typed_schema`).
    pub fn compile(node: &Value) -> Self {
        let mut spec = Spec::auto();
        let text = |k: &str| node.get(k).and_then(Value::as_str);
        spec.desc = text("description").map(str::to_owned);
        spec.unit = text("x-unit").map(str::to_owned);
        spec.min = node.get("minimum").and_then(Value::as_f64);
        spec.max = node.get("maximum").and_then(Value::as_f64);
        spec.step = node.get("x-step").and_then(Value::as_f64);
        spec.default = node.get("default").cloned();
        spec.max_items = node
            .get("maxItems")
            .and_then(Value::as_f64)
            .map(|v| v as usize);
        if let Some(props) = node.get("properties").and_then(Value::as_object) {
            spec.fields = props
                .iter()
                .map(|(k, v)| (k.clone(), Spec::compile(v)))
                .collect();
        }
        let names = |key: &str| -> Vec<String> {
            let names = node
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten();
            names.filter_map(Value::as_str).map(str::to_owned).collect()
        };
        (spec.order, spec.hidden) = (names("x-order"), names("x-hidden"));
        let kept = names("x-keep");
        if let Some(absent) = node.get("x-absent").and_then(Value::as_object) {
            let field = |(k, v): (&String, &Value)| (k.clone(), v.clone(), kept.contains(k));
            spec.absent = absent.iter().map(field).collect();
        }
        let flag = |key: &str| node.get(key) == Some(&Value::Bool(true));
        (spec.keyed, spec.optional, spec.open) =
            (flag("x-keyed"), flag("x-optional"), flag("x-open"));
        if let Some(needs) = node.get("x-needs").and_then(Value::as_object) {
            let field = |(k, v): (&String, &Value)| Some((k.clone(), v.as_str()?.to_owned()));
            spec.needs = needs.iter().filter_map(field).collect();
        }
        let least = node.get("minItems").and_then(Value::as_u64);
        spec.min_items = least.unwrap_or_default() as usize;
        spec.next = text("x-next").and_then(Next::named);
        if let Some(titles) = node.get("x-titles").and_then(Value::as_object) {
            let title = |(k, v): (&String, &Value)| Some((k.clone(), v.as_str()?.to_owned()));
            spec.titles = titles.iter().filter_map(title).collect();
        }
        spec.any = node
            .get("additionalProperties")
            .filter(|v| v.is_object())
            .map(|v| Box::new(Spec::compile(v)));
        spec.items = node
            .get("items")
            .filter(|v| v.is_object())
            .map(|v| Box::new(Spec::compile(v)));
        let enums: Option<Vec<String>> = node.get("enum").and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        });
        if let Some(tag) = text("x-kinds").and_then(Tag::named) {
            spec.kind = Kind::Tagged(tag);
            return spec;
        }
        spec.kind = match (text("x-ref"), text("x-widget"), text("type")) {
            (Some("entity"), _, _) => Kind::Entity {
                has: text("x-has").map(str::to_owned),
            },
            (Some("event"), _, _) => Kind::Event,
            (Some(r), _, _) if r.starts_with("list:") => Kind::Named(r[5..].to_owned()),
            (Some(r), _, _) if r.starts_with("key:") => {
                let rest = &r[4..];
                let (resource, pointer) = rest.split_once('/').unwrap_or((rest, ""));
                Kind::Key {
                    resource: resource.to_owned(),
                    pointer: format!("/{pointer}"),
                }
            }
            (_, Some("color"), _) => Kind::Color,
            (_, Some("euler"), _) => Kind::Euler,
            (_, Some("vec3"), _) => Kind::Vec3,
            (_, Some("rect"), _) => Kind::Rect,
            (_, _, Some("string")) if enums.is_some() => Kind::Enum(enums.unwrap()),
            (_, _, Some("boolean")) => Kind::Bool,
            (_, _, Some("integer")) => Kind::Int,
            (_, _, Some("number")) => Kind::Number,
            (_, _, Some("string")) => Kind::Text,
            (_, _, Some("object")) => Kind::Object,
            (_, _, Some("array")) => Kind::Array,
            _ => Kind::Auto,
        };
        spec
    }

    pub(super) fn child(&self, key: &str) -> Option<&Spec> {
        self.fields.get(key).or(self.any.as_deref())
    }

    /// Of the item `at`: one can have a schema of its own.
    pub(super) fn item(&self, at: usize) -> Option<&Spec> {
        if self.fields.is_empty() {
            return self.items.as_deref();
        }
        self.fields.get(&at.to_string()).or(self.items.as_deref())
    }

    pub(super) fn range(&self) -> (f64, f64) {
        (
            self.min.unwrap_or(f64::NEG_INFINITY),
            self.max.unwrap_or(f64::INFINITY),
        )
    }

    /// How far a number that is `x` goes with a point of a drag.
    pub(super) fn speed(&self, x: f64) -> f64 {
        if let Some(step) = self.step {
            return step;
        }
        let (lo, hi) = self.range();
        if lo.is_finite() && hi.is_finite() && hi > lo {
            ((hi - lo) / 400.0).clamp(0.001, 10.0)
        } else {
            (x.abs() * 0.01).max(0.01)
        }
    }

    /// The spec of the value at JSON `pointer` under this one (a resource projection).
    pub fn at(&self, pointer: &str) -> Option<&Spec> {
        self.find(pointer, &Value::Null)
    }

    /// The same in `value`, whose kinds decide what the fields of a [`Kind::Tagged`] are.
    pub(super) fn find(&self, pointer: &str, value: &Value) -> Option<&Spec> {
        let (mut spec, mut value) = (self, Some(value));
        for segment in pointer.split('/').skip(1) {
            let key = segment.replace("~1", "/").replace("~0", "~");
            if let Kind::Tagged(tag) = &spec.kind {
                spec = &tag.of(value?)?.spec;
            }
            value = value.and_then(|value| match value {
                Value::Array(items) => items.get(key.parse::<usize>().ok()?),
                _ => value.get(&key),
            });
            spec = match (spec.child(&key), spec.items.as_deref()) {
                (Some(child), _) => child,
                (None, Some(items)) if key.parse::<usize>().is_ok() => items,
                _ => return None,
            };
        }
        Some(spec)
    }

    /// The kind to draw `v` with: the schema's when it fits the value, else from the shape.
    pub(super) fn kind_for(&self, key: &str, v: &Value) -> Kind {
        let numbers = |n: usize| {
            v.as_array()
                .is_some_and(|a| a.len() == n && a.iter().all(Value::is_number))
        };
        let fits = match &self.kind {
            Kind::Bool => v.is_boolean(),
            Kind::Int => v.is_i64() || v.is_u64(),
            Kind::Number => v.is_number() || self.optional && v.is_null(),
            Kind::Text
            | Kind::Enum(_)
            | Kind::Entity { .. }
            | Kind::Event
            | Kind::Key { .. }
            | Kind::Named(_) => v.is_string(),
            Kind::Color => is_color(key, v) || numbers(3) || numbers(4),
            Kind::Euler => numbers(4),
            Kind::Vec3 => numbers(3),
            Kind::Rect => numbers(4),
            Kind::Numbers => small_numbers(v),
            Kind::Object | Kind::Tagged(_) => v.is_object(),
            Kind::Array => v.is_array(),
            Kind::Auto => false,
        };
        if fits {
            return self.kind.clone();
        }
        match v {
            Value::Bool(_) => Kind::Bool,
            Value::Number(n) if n.is_f64() => Kind::Number,
            Value::Number(_) => Kind::Int,
            Value::String(_) => Kind::Text,
            Value::Array(_) if is_color(key, v) => Kind::Color,
            Value::Array(_) if small_numbers(v) => Kind::Numbers,
            Value::Array(_) => Kind::Array,
            Value::Object(_) => Kind::Object,
            Value::Null => Kind::Auto,
        }
    }
}

/// Typed form specs per component / resource type. Registry types are keyed by ID and
/// dropped when the host installs another registry; world-defined record types are kept
/// with the schema they were built from and rebuilt only when it changes.
#[derive(Default)]
pub(super) struct SpecCache {
    map: HashMap<String, (Option<axiom_core::RecordSchema>, Arc<Spec>)>,
    /// Specs built so far (tests check this does not grow per frame).
    pub builds: usize,
}

impl SpecCache {
    pub fn clear(&mut self) {
        self.map.clear();
    }

    /// Gives `id`, which no registry knows, the schema `node`.
    #[cfg(test)]
    pub fn put(&mut self, id: &str, node: &Value) {
        let spec = Arc::new(Spec::compile(node));
        self.map.insert(id.to_owned(), (None, spec));
    }

    pub fn get(&mut self, registry: &axiom_core::Registry, world: &World, id: &str) -> Arc<Spec> {
        let record = if registry.components.contains_key(id) || registry.resources.contains_key(id)
        {
            None
        } else {
            world
                .component_schemas
                .get(id)
                .or_else(|| world.resource_schemas.get(id))
        };
        if let Some((built_from, spec)) = self.map.get(id) {
            if built_from.as_ref() == record {
                return spec.clone();
            }
        }
        self.builds += 1;
        let mut spec = axiom_core::typed_schema::typed_schema(registry, world, id)
            .map_or_else(Spec::auto, |v| Spec::compile(&v));
        spec.value_default = axiom_core::ops::default_value(world, registry, id);
        spec.resettable = spec.value_default.is_some();
        let spec = Arc::new(spec);
        self.map
            .insert(id.to_owned(), (record.cloned(), spec.clone()));
        spec
    }
}

/// Whether the field at `pointer` (or something under it) matches the filter.
pub(super) fn matches_filter(filter: &str, pointer: &str, v: &Value) -> bool {
    if filter.is_empty() || pointer.to_lowercase().contains(filter) {
        return true;
    }
    match v {
        Value::Object(map) => map
            .iter()
            .any(|(k, c)| matches_filter(filter, &format!("{pointer}/{}", escape(k)), c)),
        Value::Array(items) => items
            .iter()
            .take(4096)
            .enumerate()
            .any(|(i, c)| matches_filter(filter, &format!("{pointer}/{i}"), c)),
        _ => false,
    }
}

/// Top-level fields drawn under "Advanced": still equal (committed) to the component's default,
/// not mixed across the selection, not a prefab override, not the header's `enabled`. Only
/// when that leaves at least two fields above and hides at least two.
pub(super) fn advanced_keys(
    base: &Value,
    (root, mixed): (&str, &HashSet<String>),
    marked: impl Fn(&str) -> bool,
    spec: &Spec,
    keys: &[String],
) -> Vec<String> {
    let Some(Value::Object(default)) = &spec.value_default else {
        return vec![];
    };
    let hidden: Vec<String> = keys
        .iter()
        .filter(|key| {
            let pointer = format!("{root}/{}", escape(key));
            key.as_str() != "enabled"
                && default.get(key.as_str()).is_some()
                && base.get(key.as_str()) == default.get(key.as_str())
                && !mixed
                    .iter()
                    .any(|m| m == &pointer || m.starts_with(&format!("{pointer}/")))
                && !marked(&pointer)
        })
        .cloned()
        .collect();
    if hidden.len() >= 2 && keys.len() - hidden.len() >= 2 {
        hidden
    } else {
        vec![]
    }
}

/// Up to `limit` characters of `v` as compact text (… when cut), without serializing the
/// whole value: closed object headers draw this every frame.
pub(super) fn summarize(v: &Value, out: &mut String, limit: usize) {
    if out.chars().count() >= limit {
        return;
    }
    match v {
        Value::Object(map) => {
            out.push('{');
            for (i, (k, child)) in map.iter().enumerate() {
                if out.chars().count() >= limit {
                    break;
                }
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(k);
                out.push_str(": ");
                summarize(child, out, limit);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, child) in items.iter().enumerate() {
                if out.chars().count() >= limit {
                    break;
                }
                if i > 0 {
                    out.push(',');
                }
                summarize(child, out, limit);
            }
            out.push(']');
        }
        Value::String(s) => out.extend(s.chars().take(limit)),
        other => out.push_str(&other.to_string()),
    }
    if out.chars().count() > limit {
        let cut: String = out.chars().take(limit).collect();
        *out = cut;
        out.push('…');
    }
}

pub(super) fn small_numbers(v: &Value) -> bool {
    v.as_array()
        .is_some_and(|a| (1..=4).contains(&a.len()) && a.iter().all(Value::is_number))
}

/// The value a new array item starts with: a copy of a neighbour, else the schema default,
/// else an empty value of the item kind; `None` when nothing says what an item looks like
/// (an empty array without an item schema: + Add item is disabled, use JSON).
pub(super) fn new_item(spec: &Spec, items: &[Value], at: usize) -> Option<Value> {
    if let Some(v) = items.get(at.min(items.len().saturating_sub(1))) {
        return Some(match spec.next {
            Some(next) => next.item(items, at),
            None => v.clone(),
        });
    }
    let item = spec.items.as_deref()?;
    if let Some(d) = item.default.clone() {
        return Some(d);
    }
    Some(match item.kind {
        Kind::Bool => json!(false),
        Kind::Int => json!(0),
        Kind::Number => json!(0.0),
        Kind::Vec3 => json!([0.0, 0.0, 0.0]),
        Kind::Text
        | Kind::Enum(_)
        | Kind::Entity { .. }
        | Kind::Event
        | Kind::Key { .. }
        | Kind::Named(_) => json!(""),
        Kind::Tagged(tag) => tag.first(),
        _ => return None,
    })
}

/// Writes `x`; a value that was an integer stays an integer while `x` is whole (integer
/// fields typed only as numbers would refuse `33.0`).
pub(super) fn set_f64(v: &mut Value, x: f64) {
    if !x.is_finite() {
        return;
    }
    let was_integer = v.is_i64() || v.is_u64();
    *v = if was_integer && x.fract() == 0.0 && x.abs() < 9.0e15 {
        json!(x as i64)
    } else {
        serde_json::Number::from_f64(x).map_or(Value::Null, Value::Number)
    };
}

pub(super) fn has_component(world: &World, e: &axiom_core::Entity, component: &str) -> bool {
    e.components.contains_key(component)
        || e.prefab
            .as_ref()
            .and_then(|p| world.prefabs.get(p))
            .is_some_and(|p| p.components.contains_key(component))
}

/// `color`/`tint`-named fields holding 3–4 numbers in 0..=1 get a color picker.
pub(super) fn is_color(key: &str, v: &Value) -> bool {
    let key = key.to_ascii_lowercase();
    (key.contains("color") || key.contains("tint") || key == "accent")
        && v.as_array().is_some_and(|a| {
            (3..=4).contains(&a.len())
                && a.iter()
                    .all(|x| x.as_f64().is_some_and(|x| (0.0..=1.0).contains(&x)))
        })
}

/// Whether `next` leaves out a field of `base`, which [`changes`] cannot say.
pub(super) fn loses(base: &Value, next: &Value) -> bool {
    match (base, next) {
        (Value::Object(a), Value::Object(b)) => a
            .iter()
            .any(|(key, old)| b.get(key).is_none_or(|new| loses(old, new))),
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            a.iter().zip(b).any(|(old, new)| loses(old, new))
        }
        _ => false,
    }
}

/// Changed leaves between two versions of the same shape, as (JSON pointer, new value).
/// Shape changes (different types or array lengths) replace the whole subtree.
pub(super) fn changes(base: &Value, next: &Value, prefix: &str, out: &mut Vec<(String, Value)>) {
    match (base, next) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                let path = format!("{prefix}/{}", escape(k));
                match a.get(k) {
                    Some(old) => changes(old, v, &path, out),
                    None => out.push((path, v.clone())),
                }
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (old, new)) in a.iter().zip(b).enumerate() {
                changes(old, new, &format!("{prefix}/{i}"), out);
            }
        }
        _ if base != next => out.push((prefix.to_owned(), next.clone())),
        _ => {}
    }
}

/// Pointers (relative to `primary`) of the leaves whose value differs in any of `others`
/// that has the same field. Quaternions also mark their Euler axes (`/rotation/euler0..2`).
pub(super) fn mixed_leaves(primary: &Value, others: &[Value], spec: &Spec) -> HashSet<String> {
    let mut out = HashSet::new();
    walk_mixed(primary, others, spec, "", &mut out);
    out
}

fn walk_mixed(v: &Value, others: &[Value], spec: &Spec, pointer: &str, out: &mut HashSet<String>) {
    match v {
        Value::Object(map) => {
            for (k, c) in map {
                let auto = Spec::auto();
                let child = spec.child(k).unwrap_or(&auto);
                walk_mixed(c, others, child, &format!("{pointer}/{}", escape(k)), out);
            }
        }
        Value::Array(items) if spec.kind == Kind::Euler && items.len() == 4 => {
            let angles = |v: &Value| -> Option<[f32; 3]> {
                let q: Vec<f32> = v
                    .as_array()?
                    .iter()
                    .filter_map(|x| Some(x.as_f64()? as f32))
                    .collect();
                let rotation = <[f32; 4]>::try_from(q).ok()?;
                Some(super::viewport::degrees(&axiom_core::Transform {
                    rotation,
                    ..Default::default()
                }))
            };
            let mine = angles(v);
            for o in others.iter().filter_map(|o| o.pointer(pointer)) {
                if o != v {
                    out.insert(pointer.to_owned());
                }
                if let (Some(a), Some(b)) = (mine, angles(o)) {
                    for k in 0..3 {
                        if (a[k] - b[k]).abs() > 1e-3 {
                            out.insert(format!("{pointer}/euler{k}"));
                        }
                    }
                }
            }
        }
        Value::Array(items) => {
            // A colour / vector edited as one widget is mixed as a whole too.
            if small_numbers(v)
                && others
                    .iter()
                    .filter_map(|o| o.pointer(pointer))
                    .any(|o| o != v)
            {
                out.insert(pointer.to_owned());
            }
            let auto = Spec::auto();
            let item = spec.items.as_deref().unwrap_or(&auto);
            for (i, c) in items.iter().enumerate().take(4096) {
                walk_mixed(c, others, item, &format!("{pointer}/{i}"), out);
            }
        }
        leaf => {
            if others
                .iter()
                .filter_map(|o| o.pointer(pointer))
                .any(|o| o != leaf)
            {
                out.insert(pointer.to_owned());
            }
        }
    }
}

/// Registry descriptors keyed by component ID, merged with the world's typed schemas (shown
/// as the schema text of a component typed as JSON).
pub(super) fn hints_for(
    registry: &BTreeMap<String, Value>,
    world: &World,
    component: &str,
) -> Option<Value> {
    if let Some(schema) = world.component_schemas.get(component) {
        return serde_json::to_value(schema).ok();
    }
    registry.get(component).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_changed_leaves_are_reported() {
        let base =
            json!({"speed":1.8,"damage":8,"shape":{"radius":0.4,"kind":"capsule"},"p":[0,1,2]});
        let mut next = base.clone();
        next["speed"] = json!(2.5);
        next["shape"]["radius"] = json!(0.5);
        next["p"][1] = json!(3);
        let mut out = vec![];
        changes(&base, &next, "", &mut out);
        assert_eq!(
            out,
            vec![
                ("/p/1".to_owned(), json!(3)),
                ("/shape/radius".to_owned(), json!(0.5)),
                ("/speed".to_owned(), json!(2.5)),
            ]
        );
        let mut none = vec![];
        changes(&base, &base, "", &mut none);
        assert!(none.is_empty());
    }

    #[test]
    fn specs_pick_widgets_from_the_typed_schema_and_fall_back_to_the_shape() {
        let registry = crate::installed_registry().authoring;
        let world = World::empty("t");
        let mut cache = SpecCache::default();
        let light = cache.get(&registry, &world, "render.light");
        assert_eq!(
            light.fields["kind"].kind,
            Kind::Enum(vec![
                "directional".into(),
                "point".into(),
                "spot".into(),
                "area".into()
            ])
        );
        assert_eq!(
            light.fields["color"].kind_for("color", &json!([1, 0.5, 0])),
            Kind::Color
        );
        // A value that does not fit the schema type is drawn by its shape.
        assert_eq!(
            light.fields["intensity"].kind_for("intensity", &json!("x")),
            Kind::Text
        );
        let audio = cache.get(&registry, &world, "audio.source");
        assert!(
            matches!(&audio.fields["clip"].kind, Kind::Key { resource, pointer } if resource == "audio.library" && pointer == "/clips")
        );
        let fsm = cache.get(&registry, &world, "fsm.agent");
        assert!(matches!(&fsm.fields["machine"].kind, Kind::Key { .. }));
        // Cached: the same type again is not rebuilt.
        let builds = cache.builds;
        cache.get(&registry, &world, "render.light");
        assert_eq!(cache.builds, builds);
        // Unknown type: an empty spec, every field by shape.
        assert_eq!(cache.get(&registry, &world, "no.such").kind, Kind::Auto);
    }

    #[test]
    fn whole_drags_keep_integer_fields_integers() {
        let mut v = json!(32);
        set_f64(&mut v, 33.0);
        assert!(v.is_i64(), "{v}");
        set_f64(&mut v, 33.5);
        assert_eq!(v, json!(33.5));
        let mut f = json!(1.5);
        set_f64(&mut f, 2.0);
        assert!(f.is_f64());
    }

    #[test]
    fn mixed_leaves_mark_differing_fields_and_euler_axes() {
        let spec = Spec::compile(
            &json!({"type":"object","properties":{"rotation":{"type":"array","x-widget":"euler"}}}),
        );
        let h = std::f64::consts::FRAC_1_SQRT_2;
        let a = json!({"speed":1.0,"name":"a","rotation":[0.0,0.0,0.0,1.0],"same":true,"color":[1.0,0.0,0.0]});
        let b = json!({"speed":2.0,"name":"a","rotation":[0.0,h,0.0,h],"same":true,"color":[1.0,1.0,0.0]});
        let mixed = mixed_leaves(&a, &[b], &spec);
        assert!(mixed.contains("/speed"));
        assert!(!mixed.contains("/name") && !mixed.contains("/same"));
        assert!(mixed.contains("/rotation/euler1"));
        // A colour differs as a whole (one picker) and per channel.
        assert!(mixed.contains("/color") && mixed.contains("/color/1"));
        assert!(!mixed.contains("/color/0"));
        assert!(!mixed.contains("/rotation/euler0"));
    }

    /// Every component and resource in the shipped content fits its typed schema: ranges,
    /// enums and item counts derived from the description text never reject real data.
    #[test]
    fn shipped_content_fits_the_typed_schemas() {
        let registry = crate::installed_registry().authoring;
        let mut cache = SpecCache::default();
        let mut problems = vec![];
        let mut checked = 0;
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../content");
        for pack in std::fs::read_dir(root).unwrap().flatten() {
            if !pack.path().join("manifest.json").exists() {
                continue;
            }
            let Ok(package) = axiom_core::ContentPackage::load(pack.path(), &registry) else {
                continue;
            };
            let world = package.world;
            let mut check = |id: &str, value: &Value| {
                let spec = cache.get(&registry, &world, id);
                checked += 1;
                fits(
                    &spec,
                    id,
                    value,
                    &format!("{}:{id}", pack.file_name().to_string_lossy()),
                    &mut problems,
                );
            };
            for e in &world.entities {
                for (c, v) in world.resolved_components(e) {
                    check(&c, &v);
                }
            }
            for (r, v) in &world.resources {
                check(r, v);
            }
        }
        assert!(checked > 100, "only {checked} values checked");
        assert!(problems.is_empty(), "{problems:#?}");
    }

    fn fits(spec: &Spec, key: &str, v: &Value, at: &str, problems: &mut Vec<String>) {
        match spec.kind_for(key, v) {
            Kind::Number | Kind::Int => {
                let x = v.as_f64().unwrap();
                if spec.min.is_some_and(|m| x < m) || spec.max.is_some_and(|m| x > m) {
                    problems.push(format!("{at}: {x} outside {:?}..{:?}", spec.min, spec.max));
                }
            }
            Kind::Enum(options) => {
                if !options.iter().any(|o| v.as_str() == Some(o)) {
                    problems.push(format!("{at}: {v} not in {options:?}"));
                }
            }
            Kind::Object => {
                for (k, c) in v.as_object().unwrap() {
                    if let Some(child) = spec.child(k) {
                        fits(child, k, c, &format!("{at}/{k}"), problems);
                    }
                }
            }
            Kind::Array => {
                let items = v.as_array().unwrap();
                if spec.max_items.is_some_and(|m| items.len() > m) {
                    problems.push(format!(
                        "{at}: {} items > {:?}",
                        items.len(),
                        spec.max_items
                    ));
                }
                if let Some(item) = spec.items.as_deref() {
                    for (i, c) in items.iter().enumerate() {
                        fits(item, key, c, &format!("{at}/{i}"), problems);
                    }
                }
            }
            Kind::Color | Kind::Vec3 | Kind::Rect | Kind::Numbers => {
                for x in v.as_array().unwrap().iter().filter_map(Value::as_f64) {
                    if spec.min.is_some_and(|m| x < m) || spec.max.is_some_and(|m| x > m) {
                        problems.push(format!("{at}: {x} outside {:?}..{:?}", spec.min, spec.max));
                    }
                }
            }
            _ => {}
        }
    }
}
