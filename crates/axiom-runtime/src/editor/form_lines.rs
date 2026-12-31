//! What a form shows, line by line, and what a drag makes of a number: no interface in here.
//! A form is a list of lines, of which a panel draws those on screen (plan "Inspector 與表單").
use super::form::{self, Kind, Spec, PAGE};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Deeper values are edited as JSON.
const DEEPEST: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum What {
    /// An object, or an array of so many items. Closed, it says in short what is in it.
    Group {
        items: Option<usize>,
        open: bool,
        short: String,
    },
    /// The fields that are as the component's default has them.
    Advanced {
        open: bool,
        names: Vec<String>,
    },
    /// The items `from..to` of an array are the ones shown.
    Page {
        from: usize,
        to: usize,
        of: usize,
    },
    /// Adds an item to an array, or an entry to a map.
    Add,
    Field(Kind),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Line {
    /// Of the value, from the form's own; that of the [`What::Advanced`] is `ADVANCED`.
    pub pointer: String,
    pub name: String,
    pub depth: usize,
    /// Its number, if it is an item of an array.
    pub item: Option<usize>,
    /// It is an entry of a map that can have any.
    pub entry: bool,
    pub what: What,
}

/// No field has it: a pointer starts with a slash.
pub(super) const ADVANCED: &str = "advanced";

/// What of a form was opened, closed and paged by hand.
#[derive(Default)]
pub(super) struct Folds {
    /// Groups that are not as they start: open at the top, closed below.
    turned: HashSet<String>,
    pages: HashMap<String, usize>,
}

impl Line {
    /// There can be more like it, and fewer.
    pub(super) fn listed(&self) -> bool {
        self.item.is_some() || self.entry
    }
}

impl Folds {
    fn open(&self, pointer: &str, depth: usize) -> bool {
        (depth == 0 && pointer != ADVANCED) != self.turned.contains(pointer)
    }

    pub(super) fn turn(&mut self, pointer: &str) {
        if !self.turned.remove(pointer) {
            self.turned.insert(pointer.to_owned());
        }
    }

    /// Goes on by `by` pages in the array `pointer`, which has `len` items.
    pub(super) fn page(&mut self, pointer: &str, by: isize, len: usize) {
        let to = self.first(pointer, len) / PAGE;
        let to = to
            .saturating_add_signed(by)
            .min(len.div_ceil(PAGE).max(1) - 1);
        self.pages.insert(pointer.to_owned(), to);
    }

    /// The first item shown of an array of `len`, which can have become shorter.
    fn first(&self, pointer: &str, len: usize) -> usize {
        let last = len.div_ceil(PAGE).max(1) - 1;
        self.pages.get(pointer).map_or(0, |&page| page.min(last)) * PAGE
    }
}

/// A value and what decides which of its fields are shown.
pub(super) struct Form<'a> {
    /// Where the value is in the one the panel edits: all its pointers start with it.
    pub root: &'a str,
    pub spec: &'a Spec,
    pub value: &'a Value,
    /// The committed value.
    pub base: &'a Value,
    /// Pointers of what differs across the selection.
    pub mixed: &'a HashSet<String>,
    /// Lower case; with one, everything it finds is open.
    pub filter: &'a str,
    /// Pointers a prefab instance overrides.
    pub marked: &'a dyn Fn(&str) -> bool,
    /// The items of an array can be added and moved.
    pub arrays: bool,
}

impl Form<'_> {
    pub(super) fn lines(&self, folds: &Folds) -> Vec<Line> {
        let mut out = vec![];
        self.fields(self.spec, self.value, self.root, 0, folds, &mut out);
        out
    }

    fn fields(
        &self,
        spec: &Spec,
        value: &Value,
        prefix: &str,
        depth: usize,
        folds: &Folds,
        out: &mut Vec<Line>,
    ) {
        let Value::Object(map) = value else {
            return;
        };
        let auto = Spec::auto();
        let mut advanced = vec![];
        if prefix == self.root && self.filter.is_empty() {
            // The flag of a component is seen too, in its header.
            let seen = |key: &&String| *key == "enabled" || !spec.hidden.contains(key);
            let keys = map.keys().filter(seen);
            let keys: Vec<String> = keys.cloned().collect();
            let of = (self.root, self.mixed);
            advanced = form::advanced_keys(self.base, of, self.marked, spec, &keys);
        }
        let add = |key: &str, child: &Value, out: &mut Vec<Line>| {
            let pointer = format!("{prefix}/{}", form::escape(key));
            if form::matches_filter(self.filter, &pointer[self.root.len()..], child) {
                let of = spec.child(key).unwrap_or(&auto);
                let at = out.len();
                self.value(of, key, None, child, pointer, depth, folds, out);
                out[at].entry = spec.keyed;
                if let Some(title) = spec.titles.get(key) {
                    out[at].name.clone_from(title);
                }
            }
        };
        // The value's own order: the schema's is the alphabet.
        let shown =
            |(key, _): &(&String, &Value)| !(advanced.contains(key) || spec.hidden.contains(key));
        let mut all: Vec<_> = map.iter().filter(shown).collect();
        if !spec.order.is_empty() {
            let place = |key: &String| spec.order.iter().position(|first| first == key);
            all.sort_by_key(|(key, _)| place(key).unwrap_or(usize::MAX));
        }
        for (key, child) in all {
            add(key, child, out);
        }
        if advanced.is_empty() {
            return;
        }
        let open = folds.open(ADVANCED, 0);
        out.push(Line {
            pointer: ADVANCED.into(),
            name: format!("Advanced ({})", advanced.len()),
            depth,
            item: None,
            entry: false,
            what: What::Advanced {
                open,
                names: advanced.clone(),
            },
        });
        for key in advanced.iter().filter(|_| open) {
            add(key, &map[key], out);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn value(
        &self,
        spec: &Spec,
        key: &str,
        item: Option<usize>,
        value: &Value,
        pointer: String,
        depth: usize,
        folds: &Folds,
        out: &mut Vec<Line>,
    ) {
        let mut kind = spec.kind_for(key, value);
        if depth >= DEEPEST && matches!(kind, Kind::Tagged(_)) {
            kind = Kind::Object;
        }
        let group = match (&kind, value) {
            _ if depth >= DEEPEST => None,
            // An empty one that can have any fields: nothing but JSON puts one there.
            (Kind::Object, Value::Object(map))
                if depth > 0 && map.is_empty() && spec.fields.is_empty() && !spec.keyed =>
            {
                None
            }
            (Kind::Object, _) => Some(None),
            // A few numbers are one line, unless the schema says how the list goes on.
            (Kind::Array, Value::Array(items))
                if spec.next.is_some() || !form::small_numbers(value) =>
            {
                Some(Some(items))
            }
            _ => None,
        };
        let line = |what| Line {
            pointer: pointer.clone(),
            name: item.map_or_else(|| key.to_owned(), |item| item.to_string()),
            depth,
            item,
            entry: false,
            what,
        };
        let Some(items) = group else {
            let fields = match &kind {
                Kind::Tagged(tag) => tag.of(value),
                _ => None,
            };
            out.push(line(What::Field(kind)));
            if let Some(of) = fields {
                self.fields(&of.spec, value, &pointer, depth + 1, folds, out);
            }
            return;
        };
        // The items of an array are seen when it is opened.
        let start = item.is_some() || spec.open && depth > 0;
        let open = !self.filter.is_empty() || start != folds.open(&pointer, depth);
        let mut short = String::new();
        if !open && items.is_none() {
            form::summarize(value, &mut short, 36);
        }
        out.push(line(What::Group {
            items: items.map(Vec::len),
            open,
            short,
        }));
        if !open {
            return;
        }
        let add = |name: &str| Line {
            depth: depth + 1,
            name: name.into(),
            item: None,
            ..line(What::Add)
        };
        let Some(items) = items else {
            self.fields(spec, value, &pointer, depth + 1, folds, out);
            if self.arrays && spec.keyed {
                out.push(add("+ Add by name"));
            }
            return;
        };
        let (from, of) = (folds.first(&pointer, items.len()), items.len());
        let to = (from + PAGE).min(of);
        if of > PAGE {
            out.push(Line {
                depth: depth + 1,
                name: format!("{from}–{} of {of}", to - 1),
                item: None,
                ..line(What::Page { from, to, of })
            });
        }
        let auto = Spec::auto();
        for (at, item) in items.iter().enumerate().take(to).skip(from) {
            let pointer = format!("{pointer}/{at}");
            let spec = spec.item(at).unwrap_or(&auto);
            self.value(spec, "", Some(at), item, pointer, depth + 1, folds, out);
        }
        let fixed = spec.max_items == Some(spec.min_items);
        if self.arrays && !fixed {
            out.push(add("+ Add item"));
        }
    }
}

/// What a number that was `from` is after a drag of `by` points: in range, and rounded to what a
/// point stands for.
pub(super) fn dragged(spec: &Spec, whole: bool, from: f64, by: f64) -> f64 {
    let (lo, hi) = spec.range();
    let speed = if whole {
        spec.speed(from).max(0.1)
    } else {
        spec.speed(from)
    };
    let digits = if whole {
        0
    } else {
        (-speed.log10()).ceil().clamp(0.0, 4.0) as i32
    };
    let unit = 10f64.powi(digits);
    let to = ((from + by * speed) * unit).round() / unit;
    if lo > hi {
        return from;
    }
    // One that was out of range is not pulled in by a drag that did not move it.
    if by == 0.0 {
        from
    } else {
        to.clamp(lo, hi)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shown(form: &Form, folds: &Folds) -> Vec<String> {
        let line = |l: Line| {
            let mark = match &l.what {
                What::Group { open, .. } | What::Advanced { open, .. } => {
                    ["+", "-"][usize::from(*open)]
                }
                What::Page { .. } => "#",
                What::Add => "",
                What::Field(_) => "",
            };
            format!("{}{mark}{}", " ".repeat(l.depth), l.name)
        };
        form.lines(folds).into_iter().map(line).collect()
    }

    fn form<'a>(
        spec: &'a Spec,
        value: &'a Value,
        filter: &'a str,
        none: &'a HashSet<String>,
    ) -> Form<'a> {
        Form {
            root: "",
            spec,
            value,
            base: value,
            mixed: none,
            filter,
            marked: &|_| false,
            arrays: false,
        }
    }

    #[test]
    fn groups_open_close_and_page() {
        let (spec, none) = (Spec::auto(), HashSet::new());
        let long: Vec<Value> = (0..70).map(|i| json!(format!("t{i}"))).collect();
        let value = json!({"speed": 1.0, "at": [1, 2, 3], "box": {"in": {"a": true}}, "list": long,
            "parts": [{"k": 1}, {"k": 2}]});
        let form = form(&spec, &value, "", &none);
        let mut folds = Folds::default();
        let lines = shown(&form, &folds);
        // Vectors are one line; what is in an object of the top is seen, what is in that is not.
        assert_eq!(
            lines[..5],
            ["at", "-box", " +in", "-list", " #0–31 of 70"],
            "{lines:?}"
        );
        assert_eq!(lines.len(), 5 + 32 + 1 + 4 + 1, "{lines:?}");
        assert!(lines.ends_with(&["-parts", " -0", "  k", " -1", "  k", "speed"].map(String::from)));
        folds.page("/list", 5, 70);
        let lines = shown(&form, &folds);
        assert_eq!(lines[4], " #64–69 of 70");
        assert_eq!(lines[5], " 64");
        folds.page("/list", -1, 70);
        assert_eq!(shown(&form, &folds)[4], " #32–63 of 70");
        for pointer in ["/list", "/box/in", "/parts/0"] {
            folds.turn(pointer);
        }
        let lines = shown(&form, &folds);
        let want = [
            "at", "-box", " -in", "  a", "+list", "-parts", " +0", " -1", "  k", "speed",
        ];
        assert_eq!(lines, want);
        folds.turn("/list");
        assert_eq!(shown(&form, &folds)[5], " #32–63 of 70", "the page is kept");
        // A list that became shorter has a last page all the same.
        let short = json!({"list": (0..33).map(|i| json!(format!("t{i}"))).collect::<Vec<_>>()});
        folds.page("/list", 9, 70);
        let form = Form {
            value: &short,
            ..form
        };
        assert_eq!(shown(&form, &folds)[1..], [" #32–32 of 33", " 32"]);
    }

    #[test]
    fn an_open_array_ends_with_a_line_that_adds() {
        let (spec, none) = (Spec::auto(), HashSet::new());
        let value = json!({"none": [], "parts": [{"k": 1}]});
        let form = Form {
            arrays: true,
            ..form(&spec, &value, "", &none)
        };
        let mut folds = Folds::default();
        let lines = shown(&form, &folds);
        let want = [
            "-none",
            " + Add item",
            "-parts",
            " -0",
            "  k",
            " + Add item",
        ];
        assert_eq!(lines, want);
        folds.turn("/parts");
        assert_eq!(shown(&form, &folds)[2..], ["+parts"]);
    }

    #[test]
    fn a_filter_opens_what_it_finds_and_deep_values_are_json() {
        let (spec, none) = (Spec::auto(), HashSet::new());
        let value = json!({"a": {"b": {"needle": 1, "other": 2}}, "c": 3});
        assert_eq!(
            shown(&form(&spec, &value, "needle", &none), &Folds::default()),
            ["-a", " -b", "  needle"]
        );
        let mut deep = json!({"end": 1});
        for _ in 0..12 {
            deep = json!({"d": deep});
        }
        let form = form(&spec, &deep, "d", &none);
        let last = form.lines(&Folds::default()).pop().unwrap();
        assert_eq!(
            (last.depth, last.what),
            (DEEPEST, What::Field(Kind::Object))
        );
    }

    #[test]
    fn defaults_are_under_advanced_until_they_differ() {
        let mut spec = Spec::auto();
        spec.value_default = Some(json!({"a": 1, "b": 2, "c": 3, "d": 4}));
        let none = HashSet::new();
        let value = json!({"a": 1, "b": 2, "c": 30, "d": 40});
        let mut folds = Folds::default();
        let all = form(&spec, &value, "", &none);
        assert_eq!(shown(&all, &folds), ["c", "d", "+Advanced (2)"]);
        folds.turn(ADVANCED);
        assert_eq!(shown(&all, &folds), ["c", "d", "-Advanced (2)", "a", "b"]);
        let marked = Form {
            marked: &|pointer| pointer == "/a",
            ..all
        };
        assert_eq!(shown(&marked, &folds), ["a", "b", "c", "d"]);
    }

    #[test]
    fn a_kind_has_its_own_fields_in_their_order() {
        let spec = Spec::compile(&json!({"type": "object", "x-order": ["when", "do"],
            "properties": {"when": {"x-kinds": "rule.condition"},
                "do": {"type": "array", "items": {"x-kinds": "rule.action"}}}}));
        let none = HashSet::new();
        let add = json!({"kind": "add", "variable": "n", "value": {"kind": "variable", "id": "m"}});
        let mut deep = json!({"kind": "always"});
        for _ in 0..12 {
            deep = json!({"kind": "not", "condition": deep});
        }
        let emit = json!({"kind": "emit", "event": "e", "fields": {}});
        let call = json!({"kind": "call", "capability": "c", "action": "a", "args": {}});
        let value = json!({"do": [add, {"kind": "odd", "x": 1}, emit, call], "when": deep});
        let all = form(&spec, &value, "", &none);
        let lines = shown(&all, &Folds::default());
        let mut want: Vec<String> = vec!["when".into()];
        want.extend((1..=DEEPEST).map(|depth| format!("{}condition", " ".repeat(depth))));
        // One of no known kind has no fields.
        let rest = [
            "-do",
            " 0",
            "  variable",
            "  value",
            "   id",
            " 1",
            " 2",
            "  event",
            // Its entries are added by name; an object that says nothing of them is JSON.
            "  -fields",
            " 3",
            "  capability",
            "  action",
            "  args",
        ];
        want.extend(rest.map(String::from));
        assert_eq!(lines, want);
        let last = &all.lines(&Folds::default())[DEEPEST];
        assert_eq!(last.what, What::Field(Kind::Object), "deeper is JSON");
        // What a field is depends on the kinds on the way to it.
        let kind = |at: &str| spec.find(at, &value).map(|spec| spec.kind.clone());
        assert!(matches!(kind("/do/0/value/id"), Some(Kind::Key { .. })));
        assert!(matches!(kind("/when/condition"), Some(Kind::Tagged(_))));
        assert_eq!(kind("/do/1/x"), None);
        assert_eq!(kind("/do/0/value/nothing"), None);
    }

    #[test]
    fn a_drag_keeps_to_the_range_and_to_round_numbers() {
        let free = Spec::auto();
        assert_eq!(dragged(&free, false, 1.0, 10.0), 1.1);
        assert_eq!(dragged(&free, false, 0.123456, 0.0), 0.123456);
        assert_eq!(dragged(&free, true, 5.0, 10.0), 6.0);
        let mut some = Spec::auto();
        (some.min, some.max) = (Some(0.0), Some(1.0));
        assert_eq!(dragged(&some, false, 0.5, 40.0), 0.6);
        assert_eq!(dragged(&some, false, 0.5, 4000.0), 1.0);
        assert_eq!(dragged(&some, false, 7.0, 0.0), 7.0);
        assert_eq!(dragged(&some, false, 7.0, -1.0), 1.0);
    }
}
