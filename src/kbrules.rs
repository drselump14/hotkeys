//! Karabiner complex-modification rules written in YAML.
//!
//! The YAML is Karabiner's own JSON schema, so anything from the Karabiner
//! docs works as-is. On top, a few shorthands, expanded by `expand`:
//!
//!   manipulator `type`        defaults to `basic`
//!   from: hyper+comma         -> { key_code: comma, modifiers: { mandatory: [...] } }
//!   from: { key: caps_lock, modifiers: { optional: [any] } }
//!                             `key` expands and merges with the rest
//!   to: cmd+left              -> [{ key_code: left_arrow, modifiers: [left_command] }]
//!   to: [a, { shell: cmd }]   lists may mix strings and objects
//!   { shell: cmd }            -> { shell_command: "export PATH=...; cmd" }
//!   apps / unless_apps: [Firefox, com.apple.Safari]
//!                             -> frontmost_application_if / _unless condition
//!
//! The same applies to to_if_alone, to_if_held_down, to_after_key_up and
//! to_delayed_action.{to_if_invoked,to_if_canceled}.
//! `collapse` goes the other way, for `hotkeys convert to-yaml`.

use crate::apps;
use crate::keys::{self, Combo};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Map, Value};

const TO_KEYS: &[&str] = &["to", "to_if_alone", "to_if_held_down", "to_after_key_up"];
const DELAYED: &[&str] = &["to_if_invoked", "to_if_canceled"];

// ------------------------------------------------------------ YAML -> JSON

/// `apps: [...]` / `unless_apps: [...]` -> frontmost_application condition.
fn app_condition(k: &str, v: &Value) -> Result<Value> {
    let list = v.as_array().ok_or_else(|| anyhow!("{k} must be a list"))?;
    let ids: Result<Vec<Value>> = list
        .iter()
        .map(|a| {
            let a = a
                .as_str()
                .ok_or_else(|| anyhow!("{k} entries must be strings"))?;
            Ok(json!(format!("^{}$", regex_escape(&apps::bundle_id(a)?))))
        })
        .collect();
    let ty = if k == "apps" {
        "frontmost_application_if"
    } else {
        "frontmost_application_unless"
    };
    Ok(json!({ "type": ty, "bundle_identifiers": ids? }))
}

/// The reverse: a plain app condition -> ("apps" | "unless_apps", [ids]).
fn app_condition_short(c: &Value) -> Option<(&'static str, Value)> {
    let o = c.as_object()?;
    if o.len() != 2 {
        return None;
    }
    let k = match o.get("type")?.as_str()? {
        "frontmost_application_if" => "apps",
        "frontmost_application_unless" => "unless_apps",
        _ => return None,
    };
    let ids: Option<Vec<Value>> = o
        .get("bundle_identifiers")?
        .as_array()?
        .iter()
        .map(|r| {
            let inner = r.as_str()?.strip_prefix('^')?.strip_suffix('$')?;
            let mut id = String::new();
            let mut esc = false;
            for ch in inner.chars() {
                if esc || ch != '\\' {
                    id.push(ch);
                    esc = false;
                } else {
                    esc = true;
                }
            }
            (apps::is_bundle_id(&id) && regex_escape(&id) == inner).then(|| json!(id))
        })
        .collect();
    Some((k, Value::Array(ids?)))
}

pub fn expand_rule(rule: &Value, path_prefix: &str) -> Result<Value> {
    let obj = rule
        .as_object()
        .ok_or_else(|| anyhow!("a rule must be a mapping"))?;
    let desc = obj
        .get("description")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("rule needs a description"))?;
    let ms = obj
        .get("manipulators")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("rule \"{desc}\" needs a manipulators list"))?;
    // rule-level defaults, applied to every manipulator
    let mut rconds: Vec<Value> = match obj.get("conditions") {
        Some(Value::Array(a)) => a.clone(),
        Some(_) => bail!("rule \"{desc}\": conditions must be a list"),
        None => vec![],
    };
    for k in ["apps", "unless_apps"] {
        if let Some(v) = obj.get(k) {
            rconds.push(app_condition(k, v).with_context(|| format!("rule \"{desc}\""))?);
        }
    }
    let ropt = obj.get("optional").cloned();
    let mut out = Map::new();
    for (k, v) in obj {
        if !matches!(
            k.as_str(),
            "conditions" | "apps" | "unless_apps" | "optional"
        ) {
            out.insert(k.clone(), v.clone());
        }
    }
    let ms: Result<Vec<Value>> = ms
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let mut e = expand_manip(m, path_prefix)
                .with_context(|| format!("rule \"{desc}\", manipulator #{}", i + 1))?;
            if !rconds.is_empty() {
                let own = e
                    .get("conditions")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                e["conditions"] = Value::Array([rconds.clone(), own].concat());
            }
            if let (Some(opt), Some(from)) =
                (&ropt, e.get_mut("from").and_then(Value::as_object_mut))
            {
                let mods = from.entry("modifiers").or_insert_with(|| json!({}));
                if let Some(m) = mods.as_object_mut() {
                    m.entry("optional").or_insert_with(|| opt.clone());
                }
            }
            Ok(e)
        })
        .collect();
    out.insert("manipulators".into(), Value::Array(ms?));
    Ok(Value::Object(out))
}

fn expand_manip(m: &Value, pp: &str) -> Result<Value> {
    let src = m
        .as_object()
        .ok_or_else(|| anyhow!("manipulator must be a mapping"))?;
    let mut out = Map::new();
    if !src.contains_key("type") {
        out.insert("type".into(), json!("basic"));
    }
    let mut conds: Vec<Value> = vec![];
    for (k, v) in src {
        match k.as_str() {
            "from" => {
                out.insert(k.clone(), expand_event(v, true, pp)?);
            }
            k2 if TO_KEYS.contains(&k2) => {
                out.insert(k.clone(), expand_to_list(v, pp)?);
            }
            "to_delayed_action" => {
                let mut d = v
                    .as_object()
                    .cloned()
                    .ok_or_else(|| anyhow!("to_delayed_action must be a mapping"))?;
                for dk in DELAYED {
                    if let Some(x) = d.get(*dk).cloned() {
                        d.insert((*dk).into(), expand_to_list(&x, pp)?);
                    }
                }
                out.insert(k.clone(), Value::Object(d));
            }
            "apps" | "unless_apps" => conds.push(app_condition(k, v)?),
            "conditions" => {
                let list = v
                    .as_array()
                    .ok_or_else(|| anyhow!("conditions must be a list"))?;
                conds.splice(0..0, list.iter().cloned());
            }
            _ => {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    if !conds.is_empty() {
        out.insert("conditions".into(), Value::Array(conds));
    }
    Ok(Value::Object(out))
}

fn expand_to_list(v: &Value, pp: &str) -> Result<Value> {
    let items: Vec<Value> = match v {
        Value::Array(a) => a.clone(),
        other => vec![other.clone()],
    };
    Ok(Value::Array(
        items
            .iter()
            .map(|x| expand_event(x, false, pp))
            .collect::<Result<_>>()?,
    ))
}

/// One from/to event: a combo string, or a mapping with `key` / `shell`.
fn expand_event(v: &Value, is_from: bool, pp: &str) -> Result<Value> {
    let mut obj = match v {
        Value::String(s) => {
            let mut m = Map::new();
            m.insert("key".into(), json!(s));
            m
        }
        Value::Object(o) => o.clone(),
        _ => bail!("expected a key like `cmd+left` or a mapping"),
    };
    if let Some(sh) = obj.remove("shell") {
        if is_from {
            bail!("`shell` only goes in to-events");
        }
        let sh = sh
            .as_str()
            .ok_or_else(|| anyhow!("shell must be a string"))?;
        obj.insert("shell_command".into(), json!(format!("{pp}{sh}")));
    }
    let Some(k) = obj.remove("key") else {
        return Ok(Value::Object(obj));
    };
    let k = k.as_str().ok_or_else(|| anyhow!("key must be a string"))?;
    let raw_ok = !k.is_empty()
        && k.chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_');
    let c = match keys::parse(k) {
        Ok(c) => c,
        // not one of our key names: a raw Karabiner key_code (vk_launchpad, mute, ...)
        Err(_) if raw_ok => {
            let mut out = Map::new();
            out.insert("key_code".into(), json!(k));
            out.extend(obj);
            return Ok(Value::Object(out));
        }
        Err(e) => return Err(e),
    };
    let mut out = Map::new();
    out.insert("key_code".into(), json!(keys::kb_key(&c.key)));
    if is_from {
        let mut mods = obj
            .remove("modifiers")
            .and_then(|m| m.as_object().cloned())
            .unwrap_or_default();
        let mand = keys::kb_from_mods(&c.mods);
        if !mand.is_empty() {
            mods.insert("mandatory".into(), json!(mand));
        }
        if !mods.is_empty() {
            out.insert("modifiers".into(), Value::Object(mods));
        }
    } else {
        let mods = keys::kb_to_mods(&c.mods);
        if !mods.is_empty() {
            out.insert("modifiers".into(), json!(mods));
        }
    }
    out.extend(obj);
    Ok(Value::Object(out))
}

pub fn regex_escape(s: &str) -> String {
    s.chars()
        .flat_map(|ch| {
            if ".^$*+?()[]{}|\\".contains(ch) {
                vec!['\\', ch]
            } else {
                vec![ch]
            }
        })
        .collect()
}

/// simple_modifications / fn_function_keys entries: `{ from, to }` with the
/// same event shorthands as rules.
pub fn expand_simple(list: &[Value]) -> Result<Vec<Value>> {
    list.iter()
        .map(|e| {
            let mut o = e
                .as_object()
                .cloned()
                .ok_or_else(|| anyhow!("entry must be a mapping"))?;
            if let Some(f) = o.get("from").cloned() {
                o.insert("from".into(), expand_event(&f, true, "")?);
            }
            if let Some(t) = o.get("to").cloned() {
                o.insert("to".into(), expand_to_list(&t, "")?);
            }
            Ok(Value::Object(o))
        })
        .collect()
}

const SIMPLE_KEYS: &[&str] = &["simple_modifications", "fn_function_keys"];

/// Devices, with shorthands: `name` (a label, dropped), `keyboard: "V:P"`
/// (identifiers of a keyboard with vendor V, product P), `swap: [a, b]`
/// (a->b and b->a, first in simple_modifications).
pub fn expand_devices(list: &[Value]) -> Result<Vec<Value>> {
    list.iter()
        .enumerate()
        .map(|(n, d)| expand_device(d).with_context(|| format!("devices[{n}]")))
        .collect()
}

pub fn expand_device(d: &Value) -> Result<Value> {
    let src = d
        .as_object()
        .cloned()
        .ok_or_else(|| anyhow!("device must be a mapping"))?;
    let mut o = Map::new();
    if let Some(k) = src.get("keyboard") {
        if src.contains_key("identifiers") {
            bail!("use keyboard or identifiers, not both");
        }
        let k = k
            .as_str()
            .ok_or_else(|| anyhow!("keyboard is \"vendor:product\", e.g. \"1452:835\""))?;
        let (v, p) = k
            .split_once(':')
            .and_then(|(v, p)| Some((v.trim().parse::<i64>().ok()?, p.trim().parse::<i64>().ok()?)))
            .ok_or_else(|| anyhow!("keyboard is \"vendor:product\", e.g. \"1452:835\""))?;
        o.insert(
            "identifiers".into(),
            json!({ "is_keyboard": true, "product_id": p, "vendor_id": v }),
        );
    }
    let mut swaps = vec![];
    if let Some(sw) = src.get("swap") {
        let pair: Vec<&str> = sw
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let [a, b] = pair.as_slice() else {
            bail!("swap is a pair of keys, e.g. [caps_lock, lctrl]")
        };
        swaps = vec![json!({ "from": a, "to": b }), json!({ "from": b, "to": a })];
    }
    for (k, v) in &src {
        match k.as_str() {
            "name" | "keyboard" | "swap" => {}
            k2 if SIMPLE_KEYS.contains(&k2) => {
                let a = v.as_array().ok_or_else(|| anyhow!("{k} must be a list"))?;
                o.insert(k.clone(), Value::Array(expand_simple(a)?));
            }
            _ => {
                o.insert(k.clone(), v.clone());
            }
        }
    }
    if !swaps.is_empty() {
        let mut sm = expand_simple(&swaps)?;
        if let Some(Value::Array(rest)) = o.get("simple_modifications") {
            sm.extend(rest.iter().cloned());
        }
        o.insert("simple_modifications".into(), Value::Array(sm));
    }
    Ok(Value::Object(o))
}

/// Short form of one device (JSON in), labelled `name` if given; only used
/// if it expands back to the same JSON.
pub fn collapse_device(d: &Value, name: Option<&str>) -> Value {
    let Some(src) = d.as_object() else {
        return d.clone();
    };
    let mut head = Map::new();
    if let Some(n) = name {
        head.insert("name".into(), json!(n));
    }
    let mut o = src.clone();
    if let Some(id) = o.get("identifiers").and_then(Value::as_object) {
        if let (3, Some(true), Some(v), Some(p)) = (
            id.len(),
            id.get("is_keyboard").and_then(Value::as_bool),
            id.get("vendor_id").and_then(Value::as_i64),
            id.get("product_id").and_then(Value::as_i64),
        ) {
            head.insert("keyboard".into(), json!(format!("{v}:{p}")));
            o.remove("identifiers");
        }
    }
    if let Some(Value::Array(sm)) = o.get("simple_modifications").cloned() {
        let short = collapse_simple_raw(&sm);
        let is_swap = short.len() >= 2
            && short[0]["from"].is_string()
            && short[0]["to"].is_string()
            && short[0]["from"] == short[1]["to"]
            && short[0]["to"] == short[1]["from"];
        let rest = if is_swap {
            head.insert("swap".into(), json!([short[0]["from"], short[0]["to"]]));
            short[2..].to_vec()
        } else {
            short
        };
        if rest.is_empty() {
            o.remove("simple_modifications");
        } else {
            o.insert("simple_modifications".into(), Value::Array(rest));
        }
    }
    if let Some(Value::Array(f)) = o.get("fn_function_keys").cloned() {
        o.insert(
            "fn_function_keys".into(),
            Value::Array(collapse_simple_raw(&f)),
        );
    }
    head.extend(o);
    let short = Value::Object(head);
    match expand_device(&short) {
        Ok(back) if same(&back, d) => short,
        _ => {
            let mut raw = Map::new();
            if let Some(n) = name {
                raw.insert("name".into(), json!(n));
            }
            raw.extend(src.clone());
            Value::Object(raw)
        }
    }
}

// ------------------------------------------------------------ JSON -> YAML

fn collapse_simple_raw(list: &[Value]) -> Vec<Value> {
    list.iter()
        .map(|e| {
            let Some(mut o) = e.as_object().cloned() else {
                return e.clone();
            };
            if let Some(f) = o.get("from").cloned() {
                o.insert("from".into(), collapse_event(&f, true, ""));
            }
            if let Some(t) = o.get("to").cloned() {
                o.insert("to".into(), collapse_to_list(&t, ""));
            }
            Value::Object(o)
        })
        .collect()
}

/// Shorthand form, kept only if it expands back to the same JSON.
pub fn collapse_simple(list: &[Value]) -> Vec<Value> {
    let short = collapse_simple_raw(list);
    match expand_simple(&short) {
        Ok(back) if same(&Value::Array(back.clone()), &Value::Array(list.to_vec())) => short,
        _ => list.to_vec(),
    }
}

pub fn collapse_devices(list: &[Value]) -> Vec<Value> {
    list.iter().map(|d| collapse_device(d, None)).collect()
}

/// Shorthand form of a rule, used only if it expands back to the same JSON.
/// `path_prefix`: a shell_command starting with it becomes `{ shell: rest }`.
pub fn collapse_rule(rule: &Value, path_prefix: &str) -> Value {
    let Some(obj) = rule.as_object() else {
        return rule.clone();
    };
    let Some(mut ms) = obj
        .get("manipulators")
        .and_then(Value::as_array)
        .and_then(|a| {
            a.iter()
                .map(|m| m.as_object().cloned())
                .collect::<Option<Vec<_>>>()
        })
    else {
        return rule.clone();
    };
    let mut head = Map::new();
    if ms.len() >= 2 {
        // optional modifiers: if every `from` has some, the most common
        // value moves up; manipulators with a different one keep theirs
        let opt =
            |m: &Map<String, Value>| m.get("from")?.get("modifiers")?.get("optional").cloned();
        let opts: Vec<Option<Value>> = ms.iter().map(opt).collect();
        if opts.iter().all(Option::is_some) {
            let mut best: Option<(&Value, usize)> = None;
            for o in opts.iter().flatten() {
                let n = opts.iter().flatten().filter(|x| *x == o).count();
                if best.is_none_or(|(_, bn)| n > bn) {
                    best = Some((o, n));
                }
            }
            if let Some((common, _)) = best.filter(|(_, n)| *n >= 2) {
                let common = common.clone();
                for m in ms.iter_mut() {
                    if opt(m).as_ref() != Some(&common) {
                        continue;
                    }
                    let from = m.get_mut("from").and_then(Value::as_object_mut).unwrap();
                    let mods = from
                        .get_mut("modifiers")
                        .and_then(Value::as_object_mut)
                        .unwrap();
                    mods.remove("optional");
                    if mods.is_empty() {
                        from.remove("modifiers");
                    }
                }
                head.insert("optional".into(), common);
            }
        }
        // conditions every manipulator has (Karabiner ANDs them; order is free)
        let lists: Vec<Vec<Value>> = ms
            .iter()
            .map(|m| {
                m.get("conditions")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
            })
            .collect();
        let common: Vec<Value> = lists[0]
            .iter()
            .filter(|c| lists.iter().all(|l| l.contains(c)))
            .cloned()
            .collect();
        if !common.is_empty() {
            for (m, l) in ms.iter_mut().zip(&lists) {
                let rest: Vec<Value> = l.iter().filter(|c| !common.contains(c)).cloned().collect();
                if rest.is_empty() {
                    m.remove("conditions");
                } else {
                    m.insert("conditions".into(), Value::Array(rest));
                }
            }
            let mut cs = vec![];
            for c in &common {
                match app_condition_short(c) {
                    Some((k, ids)) if !head.contains_key(k) => {
                        head.insert(k.into(), ids);
                    }
                    _ => cs.push(c.clone()),
                }
            }
            if !cs.is_empty() {
                head.insert("conditions".into(), Value::Array(cs));
            }
        }
    }
    let mut out = Map::new();
    if let Some(d) = obj.get("description") {
        out.insert("description".into(), d.clone());
    }
    out.extend(head);
    for (k, v) in obj {
        if k != "description" && k != "manipulators" {
            out.insert(k.clone(), v.clone());
        }
    }
    let ms: Vec<Value> = ms
        .into_iter()
        .map(|m| collapse_manip(&Value::Object(m), path_prefix))
        .collect();
    out.insert("manipulators".into(), Value::Array(ms));
    let short = Value::Object(out);
    match expand_rule(&short, path_prefix) {
        Ok(back) if same(&back, rule) => short,
        _ => rule.clone(),
    }
}

fn collapse_manip(m: &Value, pp: &str) -> Value {
    let Some(obj) = m.as_object() else {
        return m.clone();
    };
    let mut out = Map::new();
    for (k, v) in obj {
        match k.as_str() {
            "type" if v == "basic" => {}
            "conditions" => match v.as_array().map(Vec::as_slice) {
                Some([c]) if app_condition_short(c).is_some() => {
                    let (k, ids) = app_condition_short(c).unwrap();
                    out.insert(k.into(), ids);
                }
                _ => {
                    out.insert(k.clone(), v.clone());
                }
            },
            "from" => {
                out.insert(k.clone(), collapse_event(v, true, pp));
            }
            k2 if TO_KEYS.contains(&k2) => {
                out.insert(k.clone(), collapse_to_list(v, pp));
            }
            "to_delayed_action" => {
                let mut d = v.as_object().cloned().unwrap_or_default();
                for dk in DELAYED {
                    if let Some(x) = d.get(*dk).cloned() {
                        d.insert((*dk).into(), collapse_to_list(&x, pp));
                    }
                }
                out.insert(k.clone(), Value::Object(d));
            }
            _ => {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    Value::Object(out)
}

fn collapse_to_list(v: &Value, pp: &str) -> Value {
    match v.as_array() {
        Some(a) if a.len() == 1 => collapse_event(&a[0], false, pp),
        Some(a) => Value::Array(a.iter().map(|x| collapse_event(x, false, pp)).collect()),
        None => v.clone(),
    }
}

fn collapse_event(v: &Value, is_from: bool, pp: &str) -> Value {
    if let (false, false, Some(o)) = (is_from, pp.is_empty(), v.as_object()) {
        if let (1, Some(rest)) = (
            o.len(),
            o.get("shell_command")
                .and_then(Value::as_str)
                .and_then(|c| c.strip_prefix(pp)),
        ) {
            return json!({ "shell": rest });
        }
    }
    let Some(obj) = v.as_object() else {
        return v.clone();
    };
    let Some(raw) = obj.get("key_code").and_then(Value::as_str) else {
        return v.clone();
    };
    let Some(key) = keys::from_kb_key(raw) else {
        // raw key_code with nothing else (no modifiers): plain string
        return if obj.len() == 1 {
            json!(raw)
        } else {
            v.clone()
        };
    };
    let mut rest = obj.clone();
    rest.remove("key_code");
    let names: Vec<String> = if is_from {
        let mut m = rest
            .remove("modifiers")
            .and_then(|m| m.as_object().cloned())
            .unwrap_or_default();
        let mand = m.remove("mandatory");
        if !m.is_empty() {
            rest.insert("modifiers".into(), Value::Object(m));
        }
        strs(mand.as_ref())
    } else {
        strs(rest.remove("modifiers").as_ref())
    };
    let Some(mods) = keys::from_kb_mods(&names) else {
        return v.clone();
    };
    let combo = Combo { mods, key }.to_string();
    if rest.is_empty() {
        return json!(combo);
    }
    let mut out = Map::new();
    out.insert("key".into(), json!(combo));
    out.extend(rest);
    Value::Object(out)
}

fn strs(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// Canonical form: keys sorted, order-free lists sorted (see `same`).
pub fn canonical(v: &Value) -> Value {
    norm(v)
}

/// JSON equality, ignoring modifier order (Karabiner does too).
pub fn same(a: &Value, b: &Value) -> bool {
    norm(a) == norm(b)
}

fn norm(v: &Value) -> Value {
    match v {
        // keys sorted, so to_string below is canonical
        Value::Object(o) => Value::Object({
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            keys.into_iter()
                .map(|k| (k, &o[k]))
                .map(|(k, x)| {
                    let mut x = norm(x);
                    if matches!(
                        k.as_str(),
                        "modifiers" | "mandatory" | "optional" | "conditions"
                    ) {
                        if let Value::Array(a) = &mut x {
                            a.sort_by_key(|e| e.to_string());
                        }
                    }
                    (k.clone(), x)
                })
                .collect()
        }),
        Value::Array(a) => Value::Array(a.iter().map(norm).collect()),
        x => x.clone(),
    }
}

// ------------------------------------------------------------ YAML emitter

/// YAML scalar: plain when unambiguous, else quoted.
pub fn q(s: &str) -> String {
    const RESERVED: &[&str] = &["true", "false", "yes", "no", "on", "off", "null", "y", "n"];
    let plain = s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-_./ ()".contains(c))
        && !s.ends_with(' ')
        && !RESERVED.contains(&s.to_ascii_lowercase().as_str());
    if plain {
        return s.to_string();
    }
    if s.chars().any(char::is_control)
        || (s.contains('\'') && !s.contains('"') && !s.contains('\\'))
    {
        let mut o = String::from("\"");
        for c in s.chars() {
            match c {
                '"' => o.push_str("\\\""),
                '\\' => o.push_str("\\\\"),
                '\n' => o.push_str("\\n"),
                '\t' => o.push_str("\\t"),
                c if c.is_control() => o.push_str(&format!("\\u{:04X}", c as u32)),
                c => o.push(c),
            }
        }
        o.push('"');
        return o;
    }
    format!("'{}'", s.replace('\'', "''"))
}

fn flow(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => q(s),
        Value::Array(a) => format!("[{}]", a.iter().map(flow).collect::<Vec<_>>().join(", ")),
        Value::Object(o) if o.is_empty() => "{}".into(),
        Value::Object(o) => format!(
            "{{ {} }}",
            o.iter()
                .map(|(k, x)| format!("{}: {}", q(k), flow(x)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

const WIDTH: usize = 110;

/// Block YAML; any node whose flow form fits on the line stays inline.
pub fn to_yaml(v: &Value, indent: usize) -> String {
    let pad = " ".repeat(indent);
    let mut o = String::new();
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                let f = flow(x);
                if indent + k.len() + 2 + f.len() <= WIDTH || !(x.is_object() || x.is_array()) {
                    o.push_str(&format!("{pad}{}: {f}\n", q(k)));
                } else {
                    o.push_str(&format!("{pad}{}:\n{}", q(k), to_yaml(x, indent + 2)));
                }
            }
        }
        Value::Array(a) => {
            for x in a {
                let f = flow(x);
                if indent + 2 + f.len() <= WIDTH || !(x.is_object() || x.is_array()) {
                    o.push_str(&format!("{pad}- {f}\n"));
                } else {
                    let inner = to_yaml(x, indent + 2);
                    o.push_str(&format!("{pad}- {}", &inner[indent + 2..]));
                }
            }
        }
        x => o.push_str(&format!("{pad}{}\n", flow(x))),
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_shorthand() {
        let y: Value = serde_yaml_ng::from_str(
            r#"
description: t
manipulators:
  - from: { key: caps_lock, modifiers: { optional: [any] } }
    to: lcmd+lctrl+lalt+lshift
    to_if_alone: escape
  - from: hyper+comma
    to: { shell: nvim x }
    apps: [com.x.y]
"#,
        )
        .unwrap();
        let j = expand_rule(&y, "P; ").unwrap();
        let want = json!({"description":"t","manipulators":[
            {"type":"basic","from":{"key_code":"caps_lock","modifiers":{"optional":["any"]}},
             "to":[{"key_code":"left_shift","modifiers":["left_command","left_option","left_control"]}],
             "to_if_alone":[{"key_code":"escape"}]},
            {"type":"basic","from":{"key_code":"comma","modifiers":{"mandatory":["command","option","control","shift"]}},
             "to":[{"shell_command":"P; nvim x"}],
             "conditions":[{"type":"frontmost_application_if","bundle_identifiers":["^com\\.x\\.y$"]}]}]});
        assert!(same(&j, &want), "{j:#}");
    }

    #[test]
    fn collapse_roundtrips_and_yaml_parses() {
        let j = json!({"description":"x","manipulators":[
            {"type":"basic","from":{"key_code":"d","modifiers":{"mandatory":["control"],"optional":["caps_lock","option"]}},
             "to":[{"key_code":"delete_forward"}],
             "conditions":[{"type":"frontmost_application_if","bundle_identifiers":["^com\\.microsoft\\.VSCode$"]}]},
            {"type":"basic","from":{"consumer_key_code":"volume_decrement"},"to":[{"set_variable":{"name":"v","value":1}}]}]});
        let c = collapse_rule(&j, "");
        assert_eq!(c["manipulators"][0]["to"], json!("delete"));
        let text = to_yaml(&c, 0);
        let back: Value = serde_yaml_ng::from_str(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
        assert!(same(&expand_rule(&back, "").unwrap(), &j), "{text}");
    }

    #[test]
    fn rule_level_defaults() {
        let y: Value = serde_yaml_ng::from_str(
            r#"
description: vs
apps: [com.microsoft.VSCode]
optional: [caps_lock]
manipulators:
  - { from: ctrl+d, to: delete }
  - { from: ctrl+h, to: backspace, conditions: [{ type: keyboard_type_if, keyboard_types: [ansi] }] }
"#,
        )
        .unwrap();
        let j = expand_rule(&y, "").unwrap();
        let app = json!({"type":"frontmost_application_if","bundle_identifiers":["^com\\.microsoft\\.VSCode$"]});
        assert_eq!(j["manipulators"][0]["conditions"], json!([app]));
        assert_eq!(j["manipulators"][1]["conditions"][0], app);
        assert_eq!(
            j["manipulators"][1]["from"]["modifiers"]["optional"],
            json!(["caps_lock"])
        );
        // and back: the shared parts move up again
        let c = collapse_rule(&j, "");
        assert_eq!(c["apps"], json!(["com.microsoft.VSCode"]));
        assert_eq!(c["optional"], json!(["caps_lock"]));
        assert_eq!(c["manipulators"][0], json!({"from":"ctrl+d","to":"delete"}));
    }

    #[test]
    fn device_shorthand() {
        let d = json!({"identifiers":{"is_keyboard":true,"product_id":610,"vendor_id":1452},
            "simple_modifications":[
                {"from":{"key_code":"caps_lock"},"to":[{"key_code":"left_control"}]},
                {"from":{"key_code":"left_control"},"to":[{"key_code":"caps_lock"}]},
                {"from":{"key_code":"page_down"},"to":[{"consumer_key_code":"volume_decrement"}]}]});
        let c = collapse_device(&d, Some("MBA"));
        assert_eq!(c["name"], "MBA");
        assert_eq!(c["keyboard"], "1452:610");
        assert_eq!(c["swap"], json!(["caps_lock", "lctrl"]));
        assert_eq!(c["simple_modifications"].as_array().unwrap().len(), 1);
        assert!(same(&expand_device(&c).unwrap(), &d));
        // pointing device keeps raw identifiers
        let p = json!({"identifiers":{"is_keyboard":true,"is_pointing_device":true,"product_id":1,"vendor_id":2}});
        assert!(collapse_device(&p, None).get("keyboard").is_none());
    }
}
