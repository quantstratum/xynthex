//! What a change of the actors changes, as the audit log keeps it: every
//! parameter with its value before and after, in the service's own names and
//! units. Who shows it gives them the names and the units of the panel's
//! form (`parameters.json`, which the panel's tests write from the form).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use xynthex_types::Decimal;

/// The longest name or value it keeps, in characters: a name has 40 at most.
const VALUE_CHARS: usize = 40;
/// The most bytes of one change: the largest roster with every parameter
/// changed takes less (tested).
const MAX_BYTES: usize = 1 << 19;

/// The change of a roster.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RosterChange {
    /// The actors that change, those removed last.
    pub actors: Vec<ActorChange>,
    /// How many changes were left out because the entry was too large.
    #[serde(default)]
    pub cut: u64,
}

/// Whether an actor comes, goes or stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Fate {
    /// It was not there.
    Added,
    /// It is not there any more.
    Removed,
    /// It stays, with something else.
    Changed,
}

/// What changes of one actor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorChange {
    /// Its name; of one renamed, the new one.
    pub actor: String,
    /// Its type, which names its parameters; empty when it says none.
    #[serde(rename = "type")]
    pub kind: String,
    /// Whether it comes, goes or stays.
    pub change: Fate,
    /// Its name before, if it had another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
    /// Whether it is on now, if that changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The parameters that changed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldChange>,
}

/// One parameter that changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldChange {
    /// Its key; of one inside another, `outer.inner`.
    pub key: String,
    /// Its value before, in the service's unit; none if it had none.
    pub old: Option<String>,
    /// Its value now.
    pub new: Option<String>,
}

/// `text` in one line of at most `most` characters.
pub(crate) fn short(text: &str, most: usize) -> String {
    let mut chars = text.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut out: String = chars.by_ref().take(most).collect();
    if chars.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
}

/// A value as kept; those of a list are joined by `+`.
fn value_text(v: &Value) -> Option<String> {
    let text = match v {
        Value::Null => return None,
        Value::String(s) => s.clone(),
        Value::Array(all) => {
            let all: Vec<_> = all.iter().filter_map(value_text).collect();
            all.join("+")
        }
        other => other.to_string(),
    };
    Some(short(&text, VALUE_CHARS))
}

/// The parameters inside `v`; of nothing, those of `none`.
fn parts<'a>(v: &'a Value, none: &'a Map<String, Value>) -> Option<&'a Map<String, Value>> {
    if v.is_null() {
        Some(none)
    } else {
        v.as_object()
    }
}

/// The parameters in which `new` is not `old`. Of an actor of another type
/// only the type is said: it shares no parameter.
fn differences(at: &str, old: &Value, new: &Value, found: &mut Vec<FieldChange>) {
    if old == new {
        return;
    }
    // Parameters that come or go together (the options of a market maker of
    // several books) are said one by one.
    let none = Map::new();
    let (Some(o), Some(n)) = (parts(old, &none), parts(new, &none)) else {
        found.push(FieldChange {
            key: at.to_owned(),
            old: value_text(old),
            new: value_text(new),
        });
        return;
    };
    let path = |key: &str| match at {
        "" => short(key, VALUE_CHARS),
        _ => format!("{at}.{}", short(key, VALUE_CHARS)),
    };
    let only_type = at.is_empty() && o.get("type") != n.get("type");
    let added = n.keys().filter(|k| !o.contains_key(*k));
    for key in o.keys().chain(added) {
        if !only_type || key == "type" {
            let of = |m: &Map<String, Value>| m.get(key).cloned().unwrap_or_default();
            differences(&path(key), &of(o), &of(n), found);
        }
    }
}

/// Bytes of `v` as written, with the comma after it.
fn bytes(v: &impl Serialize) -> usize {
    serde_json::to_string(v).map_or(usize::MAX, |t| t.len().saturating_add(1))
}

impl RosterChange {
    /// What changes from `old` to `new`, whole up to [`MAX_BYTES`]: neither
    /// was checked by `serve` yet.
    pub(crate) fn between(old: &[Value], new: &[Value]) -> Self {
        // By id: a roster may have some hundreds of them.
        let by_id = |all: &[Value]| -> BTreeMap<String, usize> {
            let ids = all.iter().enumerate();
            ids.map(|(n, a)| (a["id"].to_string(), n)).collect()
        };
        let (had, has) = (by_id(old), by_id(new));
        let name = |a: &Value| short(a["name"].as_str().unwrap_or("?"), VALUE_CHARS);
        let whole = |a: &Value, change| ActorChange {
            actor: name(a),
            kind: short(a["actor"]["type"].as_str().unwrap_or(""), VALUE_CHARS),
            change,
            was: None,
            enabled: None,
            fields: Vec::new(),
        };
        let mut out = Self::default();
        let mut room = MAX_BYTES;
        for a in new {
            let Some(b) = had.get(&a["id"].to_string()).map(|n| &old[*n]) else {
                out.keep(whole(a, Fate::Added), &mut room);
                continue;
            };
            let mut c = whole(a, Fate::Changed);
            c.was = (b["name"] != a["name"]).then(|| name(b));
            c.enabled = (b["enabled"] != a["enabled"]).then(|| a["enabled"] == true);
            differences("", &b["actor"], &a["actor"], &mut c.fields);
            if c.was.is_some() || c.enabled.is_some() || !c.fields.is_empty() {
                out.keep(c, &mut room);
            }
        }
        for a in old
            .iter()
            .filter(|a| !has.contains_key(&a["id"].to_string()))
        {
            out.keep(whole(a, Fate::Removed), &mut room);
        }
        out
    }

    /// Adds `c`, as much of it as there is room for.
    fn keep(&mut self, mut c: ActorChange, room: &mut usize) {
        let fields = std::mem::take(&mut c.fields);
        let itself = u64::from(c.was.is_some() || c.enabled.is_some() || c.change != Fate::Changed);
        let all = itself.saturating_add(u64::try_from(fields.len()).unwrap_or(u64::MAX));
        // With the empty list of its parameters.
        let Some(mut left) = room.checked_sub(bytes(&c).saturating_add(12)) else {
            self.cut = self.cut.saturating_add(all);
            return;
        };
        for f in fields {
            if let Some(rest) = left.checked_sub(bytes(&f)) {
                left = rest;
                c.fields.push(f);
            } else {
                self.cut = self.cut.saturating_add(1);
            }
        }
        *room = left;
        self.actors.push(c);
    }

    /// Whom it is about, in a few words: the entry's target.
    pub(crate) fn target(&self) -> String {
        match (self.actors.as_slice(), self.cut) {
            ([], 0) => "no change".to_owned(),
            ([one], 0) => one.actor.clone(),
            (all, 0) => format!("{} actors", all.len()),
            (all, _) => format!("{} actors or more", all.len()),
        }
    }

    /// One row for each change, for the CSV: the actor, what happens to it,
    /// the parameter, its unit and its value before and after.
    pub(crate) fn rows(&self) -> Vec<[String; 6]> {
        let mut rows = Vec::new();
        for c in &self.actors {
            let mut row = |what: &str, name: &str, unit: &str, old: String, new: String| {
                let (what, name, unit) = (what.to_owned(), name.to_owned(), unit.to_owned());
                rows.push([c.actor.clone(), what, name, unit, old, new]);
            };
            let mut plain = |what: &str| row(what, "", "", String::new(), String::new());
            match c.change {
                Fate::Added => plain("added"),
                Fate::Removed => plain("removed"),
                Fate::Changed => {}
            }
            match c.enabled {
                Some(true) => plain("activated"),
                Some(false) => plain("deactivated"),
                None => {}
            }
            if let Some(was) = &c.was {
                row("renamed", "", "", was.clone(), c.actor.clone());
            }
            for f in &c.fields {
                let p = PARAMETERS.get(&c.kind).and_then(|of| of.get(&f.key));
                let shown = |v: &Option<String>| match (v, p) {
                    (None, _) => String::new(),
                    (Some(v), Some(p)) => p.shown(v),
                    (Some(v), None) => v.clone(),
                };
                let (name, unit) = p.map_or((f.key.as_str(), ""), |p| {
                    (p.label.as_str(), p.unit.as_str())
                });
                row("configured", name, unit, shown(&f.old), shown(&f.new));
            }
        }
        if self.cut > 0 {
            let said = format!("{} more changes were not kept", self.cut);
            let none = String::new;
            rows.push([none(), said, none(), none(), none(), none()]);
        }
        rows
    }
}

/// A parameter as the panel's form shows it.
#[derive(Debug, Deserialize)]
struct Parameter {
    label: String,
    unit: String,
    /// The value kept is the one shown times ten to this power.
    shift: i32,
    /// The names of its values, when it is one or some of a few.
    #[serde(default)]
    options: BTreeMap<String, String>,
}

impl Parameter {
    fn shown(&self, kept: &str) -> String {
        if !self.options.is_empty() {
            let name = |v: &str| self.options.get(v).cloned().unwrap_or_else(|| v.to_owned());
            return kept.split('+').map(name).collect::<Vec<_>>().join(", ");
        }
        let ten = |n: u32| 10_i64.checked_pow(n).map(Decimal::from);
        let by = if self.shift < 0 {
            ten(self.shift.unsigned_abs())
        } else {
            Some(Decimal::new(1, self.shift.unsigned_abs()))
        };
        let value = kept.parse::<Decimal>().ok().zip(by);
        value
            .and_then(|(v, by)| v.checked_mul(by))
            .map_or_else(|| kept.to_owned(), |v| v.normalize().to_string())
    }
}

/// By type and key. A file that does not read names nothing: the keys are
/// shown then (a test reads it).
static PARAMETERS: LazyLock<BTreeMap<String, BTreeMap<String, Parameter>>> =
    LazyLock::new(|| serde_json::from_str(include_str!("parameters.json")).unwrap_or_default());

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{MAX_BYTES, PARAMETERS, RosterChange};

    fn actor(id: &str, on: bool, actor: &Value) -> Value {
        json!({ "id": id, "name": format!("{id}-name"), "enabled": on, "actor": actor })
    }

    fn rows(old: &[Value], new: &[Value]) -> Vec<String> {
        let change = RosterChange::between(old, new);
        // As it is read again from the log.
        let kept = serde_json::to_string(&change).expect("text");
        assert_eq!(
            serde_json::from_str::<RosterChange>(&kept).expect("json"),
            change
        );
        change.rows().iter().map(|r| r.join("|")).collect()
    }

    #[test]
    fn it_keeps_each_actor_and_what_happens_to_it() {
        let a = |id: &str, on: bool, n: u32| actor(id, on, &json!({ "size": n }));
        let old = [a("a", true, 1), a("b", true, 1), a("c", false, 1)];
        let new = [a("a", false, 1), a("c", false, 2), a("d", true, 1)];
        assert_eq!(
            rows(&old, &new),
            [
                "a-name|deactivated||||",
                // Of no known type: as it is kept.
                "c-name|configured|size||1|2",
                "d-name|added||||",
                "b-name|removed||||",
            ]
        );
        assert_eq!(RosterChange::between(&old, &new).target(), "4 actors");
        assert_eq!(RosterChange::between(&old, &old).target(), "no change");
        assert_eq!(RosterChange::between(&old, &old[..2]).target(), "c-name");
        // QA N225: all of them, however many.
        let many: Vec<_> = (0..46).map(|n| a(&n.to_string(), true, 1)).collect();
        assert_eq!(rows(&many, &[]).len(), 46);
    }

    /// QA N224: with the names, the units and the values of the form.
    #[test]
    fn it_reads_as_the_form() {
        let value = |gap: u64, delay: u64, book: &str| {
            actor(
                "value-7",
                true,
                &json!({ "type": "value", "book": book,
                "meanGapNs": gap, "delayNs": delay, "weight": 105 }),
            )
        };
        assert_eq!(
            rows(
                &[value(6_000_000_000, 250_000_000, "spot")],
                &[value(1_500_000_000, 500_000, "perpetual")]
            ),
            [
                "value-7-name|configured|Book||XYZ spot|XYZ-PERP",
                "value-7-name|configured|Value seen late by|ms|250|0.5",
                "value-7-name|configured|Looks every|ms|6000|1500",
            ]
        );
        let old = actor(
            "a",
            true,
            &json!({ "type": "relation", "relations": ["calendar"], "tau": "0.5",
                "marketData": { "floorNs": 5_000, "meanNs": 0 } }),
        );
        let mut new = actor(
            "a",
            false,
            &json!({ "type": "relation", "relations": ["calendar", "perpBasis"], "tau": "0.75",
                "marketData": { "floorNs": 7_000, "meanNs": 0 }, "odd": 3 }),
        );
        new["name"] = json!("deep");
        assert_eq!(
            rows(std::slice::from_ref(&old), &[new]),
            [
                "deep|deactivated||||",
                "deep|renamed|||a-name|deep",
                "deep|configured|Market data latency|us|5|7",
                "deep|configured|Relations||Calendar|Calendar, Perp basis",
                "deep|configured|Least edge per package|USDC|0.5|0.75",
                "deep|configured|odd|||3",
            ]
        );
        let maker = |s: &str| actor("m", true, &json!({ "type": "maker", "halfSpread": s }));
        assert_eq!(
            rows(&[maker("0.0005")], &[maker("0.00065")]),
            ["m-name|configured|Half spread|bps|5|6.5"]
        );
        // The options of a market maker of several books, which come at once.
        let desk = |books: &Value, options: &Value| {
            let all = json!({ "type": "desk", "books": books, "options": options });
            actor("d", true, &all)
        };
        assert_eq!(
            rows(
                &[desk(&json!(["spot"]), &Value::Null)],
                &[desk(
                    &json!(["spot", "option"]),
                    &json!({ "halfSpread": "0.015" })
                )]
            ),
            [
                "d-name|configured|Books it quotes||XYZ spot|XYZ spot, Options",
                "d-name|configured|Options, half spread|bps||150",
            ]
        );
        // Another type shares no parameter.
        assert_eq!(
            rows(
                &[old],
                &[actor("a", true, &json!({ "type": "retail", "spot": 1 }))]
            ),
            ["a-name|configured|Type||Relations|Retail"]
        );
    }

    /// The most actors `serve` takes, with the longest names and every
    /// parameter changed, are kept whole.
    #[test]
    fn the_largest_change_fits() {
        // roster.rs: 200 retail traders, 30 of each other type; the makers
        // of each of the three books are fewer than 30.
        let side = |text: &str, whole: u64| -> Vec<Value> {
            let mut n = 0;
            let mut all = Vec::new();
            for (kind, of) in PARAMETERS.iter() {
                let most = match kind.as_str() {
                    "retail" => 200,
                    "maker" => 90,
                    "desk" => 16,
                    _ => 30,
                };
                for _ in 0..most {
                    let mut a = json!({ "type": kind });
                    for (key, p) in of.iter().filter(|(k, _)| *k != "type") {
                        let v = if p.options.is_empty() {
                            json!(whole)
                        } else {
                            json!(text)
                        };
                        match key.split_once('.') {
                            Some((outer, inner)) => a[outer][inner] = v,
                            None => a[key] = v,
                        }
                    }
                    let name = format!("{text}{n:03}");
                    n += 1;
                    all.push(json!({ "id": n, "name": name, "enabled": whole == 1, "actor": a }));
                }
            }
            all
        };
        let old = side(&"o".repeat(37), 1);
        let new = side(&"n".repeat(37), 86_400_000_000_000);
        let change = RosterChange::between(&old, &new);
        assert_eq!((change.cut, change.actors.len()), (0, old.len()));
        assert!(old.len() >= 400, "{}", old.len());
        assert!(change.actors.iter().all(|a| a.fields.len() >= 6));
        let size = serde_json::to_string(&change).expect("text").len();
        assert!(size < MAX_BYTES, "{size}");
    }

    #[test]
    fn it_is_bounded_whatever_is_sent_and_says_what_it_left_out() {
        let long = "x\"\n".repeat(10_000);
        let make = |n: u32, v: &str| {
            let all: serde_json::Map<String, Value> = (0..1_000)
                .map(|k| (format!("{k}{long}"), json!(v)))
                .collect();
            json!({ "id": n, "name": long, "enabled": true, "actor": all })
        };
        let old: Vec<_> = (0..5).map(|n| make(n, "a")).collect();
        let new: Vec<_> = (0..5).map(|n| make(n, &long)).collect();
        let change = RosterChange::between(&old, &new);
        let size = serde_json::to_string(&change).expect("text").len();
        assert!(size <= MAX_BYTES + 64, "{size}");
        let kept: usize = change.actors.iter().map(|a| a.fields.len()).sum();
        assert!(change.cut > 0);
        assert_eq!(kept + usize::try_from(change.cut).expect("few"), 5_000);
        let last = change.rows().pop().expect("rows");
        assert_eq!(
            last[1],
            format!("{} more changes were not kept", change.cut)
        );
    }
}
