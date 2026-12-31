//! Fields a value leaves out because they are as they are without it: a form shows them, and
//! what is not changed in it, or is changed to what leaving it out means, is not written.
use super::form::{Kind, Spec};
use serde_json::{Map, Value};

/// 1 is 1.0.
fn same(a: &Value, b: &Value) -> bool {
    a == b || a.as_f64().is_some_and(|a| b.as_f64() == Some(a))
}

fn blank(value: Option<&Value>) -> bool {
    value.is_none_or(|v| v.is_null() || v.as_str().is_some_and(|text| text.trim().is_empty()))
}

impl Spec {
    /// What the fields of `value` are described by.
    fn of(&self, value: &Value) -> &Spec {
        match &self.kind {
            Kind::Tagged(tag) => tag.of(value).map_or(self, |variant| &variant.spec),
            _ => self,
        }
    }

    /// `value` with the fields it leaves out.
    pub(super) fn filled(&self, value: &Value) -> Value {
        let spec = self.of(value);
        let filled = |spec: Option<&Spec>, value: &Value| match spec {
            Some(spec) => spec.filled(value),
            None => value.clone(),
        };
        match value {
            Value::Object(map) => {
                let field =
                    |(key, now): (&String, &Value)| (key.clone(), filled(spec.child(key), now));
                let mut out: Map<_, _> = map.iter().map(field).collect();
                for (key, absent, _) in &spec.absent {
                    if out.get(key).is_none_or(Value::is_null) {
                        out.insert(key.clone(), filled(spec.child(key), absent));
                    }
                }
                for (key, other) in &spec.needs {
                    if blank(out.get(other)) {
                        out.remove(key);
                    }
                }
                Value::Object(out)
            }
            Value::Array(items) => {
                let item = |(at, now): (usize, &Value)| filled(spec.item(at), now);
                Value::Array(items.iter().enumerate().map(item).collect())
            }
            _ => value.clone(),
        }
    }

    /// The value the form `now` stands for, which `was` that of `base` before it was edited.
    /// Null: there was none.
    pub(super) fn sparse(&self, now: &Value, was: &Value, base: &Value) -> Value {
        if now == was && !base.is_null() {
            return base.clone();
        }
        let spec = self.of(now);
        let sparse = |spec: Option<&Spec>, now: &Value, was: &Value, base: &Value| match spec {
            Some(spec) => spec.sparse(now, was, base),
            None => now.clone(),
        };
        match now {
            Value::Object(map) => {
                let mut out = Map::new();
                for (key, kept) in base.as_object().into_iter().flatten() {
                    // The form did not show it.
                    if was.get(key).is_none() && !map.contains_key(key) {
                        out.insert(key.clone(), kept.clone());
                    }
                }
                let lost = |key: &String| {
                    let mut needs = spec.needs.iter();
                    needs.any(|(name, other)| name == key && blank(map.get(other)))
                };
                for (key, now) in map.iter().filter(|(key, _)| !lost(key)) {
                    let [was, base] = [was, base].map(|of| of.get(key).unwrap_or(&Value::Null));
                    let child = spec.child(key);
                    let absent = spec.absent.iter().find(|(name, ..)| name == key);
                    // A name with a blank around it is none.
                    let trimmed = now.as_str().filter(|_| now != was && absent.is_some());
                    let trimmed = trimmed.map(|text| Value::from(text.trim()));
                    let now = trimmed.as_ref().unwrap_or(now);
                    let left_out = absent.is_some_and(|(_, absent, keep)| {
                        if now == was {
                            base.is_null()
                        } else {
                            let absent = child.map_or(absent.clone(), |spec| spec.filled(absent));
                            !keep && same(now, &absent)
                        }
                    });
                    if left_out {
                        continue;
                    }
                    let value = sparse(child, now, was, base);
                    // Nothing in it says anything, and it was not there.
                    let empty = absent.is_some_and(|(_, absent, keep)| {
                        !keep && base.is_null() && value == *absent
                    });
                    if !empty {
                        out.insert(key.clone(), value);
                    }
                }
                Value::Object(out)
            }
            Value::Array(items) => {
                let none = vec![];
                let [was, base] = [was, base].map(|of| of.as_array().unwrap_or(&none));
                let item = |(at, now): (usize, &Value)| {
                    let here = was.get(at) == Some(now);
                    let same = if here {
                        Some(at)
                    } else {
                        was.iter().position(|was| was == now)
                    };
                    // One that was moved is as it was; one that was edited is in its place.
                    if let Some(kept) = same.and_then(|at| base.get(at)) {
                        return kept.clone();
                    }
                    let at_it = |of: &Vec<Value>| match of.get(at) {
                        Some(of) if items.len() == was.len() => of.clone(),
                        _ => Value::Null,
                    };
                    sparse(spec.item(at), now, &at_it(was), &at_it(base))
                };
                Value::Array(items.iter().enumerate().map(item).collect())
            }
            _ => now.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_what_says_something_is_written() {
        let part = json!({"type": "object", "x-absent": {"speed": 1.0, "on": true}});
        let spec = Spec::compile(&json!({"type": "object",
            "x-absent": {"kind": {"kind": "stop"}, "name": "", "parts": [], "one": {}},
            "x-keep": ["kind"],
            "properties": {"parts": {"type": "array", "items": part}, "one": part}}));
        let base =
            json!({"parts": [{"a": 1}, {"a": 2, "speed": 1.0}, {"a": 3, "on": null}], "x": 5});
        let was = spec.filled(&base);
        let part = |a: i32| json!({"a": a, "speed": 1.0, "on": true});
        assert_eq!(
            was,
            json!({"kind": {"kind": "stop"}, "name": "", "x": 5,
                "parts": [part(1), part(2), part(3)], "one": {"speed": 1.0, "on": true}})
        );
        let after = |edit: &dyn Fn(&mut Value)| {
            let mut now = was.clone();
            edit(&mut now);
            spec.sparse(&now, &was, &base)
        };
        assert_eq!(after(&|_| {}), base);
        // 1 is 1.0.
        assert_eq!(after(&|now| now["one"]["speed"] = json!(1)), base);
        // One field of one item: the others are as they were, also what need not be there.
        let mut want = base.clone();
        want["parts"][0]["speed"] = json!(2.0);
        assert_eq!(after(&|now| now["parts"][0]["speed"] = json!(2.0)), want);
        // Moved, removed and added items.
        let mut want = base.clone();
        let [a, b, c] = [0, 1, 2].map(|at| base["parts"][at].clone());
        want["parts"] = json!([c, a, {"a": 4}]);
        let now = json!([part(3), part(1), part(4)]);
        assert_eq!(after(&|out| out["parts"] = now.clone()), want);
        want["parts"] = json!([b]);
        assert_eq!(after(&|out| out["parts"] = json!([part(2)])), want);
        // Set to what leaving it out means: gone, unless it is one that is said all the same.
        let gone = after(&|out| out["parts"] = json!([]));
        assert_eq!(gone, json!({"x": 5}));
        let named = json!({"kind": {"kind": "go"}, "name": "n", "one": {"on": false}});
        let was = spec.filled(&named);
        let mut now = was.clone();
        now["name"] = json!("");
        now["kind"] = json!({"kind": "stop"});
        now["one"]["on"] = json!(true);
        assert_eq!(
            spec.sparse(&now, &was, &named),
            json!({"kind": {"kind": "stop"}})
        );
    }
}
