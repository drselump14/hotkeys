//! Karabiner-Elements: own only the rules whose description starts with
//! TAG, in one profile. Everything else in karabiner.json is left alone.

use crate::apps;
use crate::config::{Action, Binding, Resolved, Target};
use crate::kbrules::{self, regex_escape};
use crate::keys::{self, Combo};
use anyhow::{anyhow, bail, Context, Result};
use indexmap::IndexMap;
use serde_json::{json, Map, Value};

pub const TAG: &str = "[hotkeys]";

fn from(c: &Combo, any_mods: bool) -> Value {
    let mut m = Map::new();
    let mand = keys::kb_from_mods(&c.mods);
    if !mand.is_empty() {
        m.insert("mandatory".into(), json!(mand));
    }
    if any_mods {
        m.insert("optional".into(), json!(["any"]));
    }
    let mut f = json!({ "key_code": keys::kb_key(&c.key) });
    if !m.is_empty() {
        f["modifiers"] = Value::Object(m);
    }
    f
}

fn to_key(c: &Combo) -> Value {
    let mut t = json!({ "key_code": keys::kb_key(&c.key) });
    let mods = keys::kb_to_mods(&c.mods);
    if !mods.is_empty() {
        t["modifiers"] = json!(mods);
    }
    t
}

fn manipulator(b: &Binding, path_prefix: &str) -> Result<Value> {
    let to = match &b.action {
        Action::Send(k) => to_key(k),
        Action::Run(c) => json!({ "shell_command": format!("{path_prefix}{c}") }),
        _ => bail!("unreachable: {} on karabiner", b.action),
    };
    let mut m = json!({ "type": "basic", "from": from(&b.combo, b.any_mods), "to": [to] });
    if let Some(d) = &b.desc {
        m["description"] = json!(d);
    }
    if !b.apps.is_empty() {
        let ids: Result<Vec<String>> = b
            .apps
            .iter()
            .map(|a| Ok(format!("^{}$", regex_escape(&apps::bundle_id(a)?))))
            .collect();
        m["conditions"] =
            json!([{ "type": "frontmost_application_if", "bundle_identifiers": ids? }]);
    }
    Ok(m)
}

/// `export PATH=...; ` for shell_command ("~/" becomes "$HOME/").
pub fn path_prefix(paths: &[String]) -> String {
    if paths.is_empty() {
        return String::new();
    }
    let dirs: Vec<String> = paths
        .iter()
        .map(|p| match p.strip_prefix("~/") {
            Some(rest) => format!("$HOME/{rest}"),
            None => p.clone(),
        })
        .collect();
    format!("export PATH=\"{}:$PATH\"; ", dirs.join(":"))
}

const CLI: &str = "/Applications/Karabiner-Elements.app/Contents/Helpers/karabiner_cli";

/// Run Karabiner's own linter on `rules`; Err with its message if it would
/// reject them. Skipped (Ok) when karabiner_cli isn't installed.
pub fn lint(rules: &[Value]) -> Result<()> {
    if !std::path::Path::new(CLI).exists() {
        return Ok(());
    }
    let dir = std::env::temp_dir().join(format!("hotkeys-lint-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let f = dir.join("rules.json");
    std::fs::write(
        &f,
        serde_json::to_string(&json!({ "title": "hotkeys", "rules": rules }))?,
    )?;
    let out = std::process::Command::new(CLI)
        .arg("--lint-complex-modifications")
        .arg(&f)
        .output();
    std::fs::remove_dir_all(&dir).ok();
    let out = out.context("running karabiner_cli")?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stdout).to_string()
            + &String::from_utf8_lossy(&out.stderr);
        bail!(
            "Karabiner would reject the generated rules (nothing written):\n{}",
            msg.trim()
        );
    }
    Ok(())
}

/// Labels for devices: product names of connected ones (karabiner_cli),
/// else "<vendor> <product id>" for vendors we know.
pub fn device_names() -> std::collections::HashMap<(i64, i64), String> {
    let mut out = std::collections::HashMap::new();
    let cli = "/Applications/Karabiner-Elements.app/Contents/Helpers/karabiner_cli";
    if let Ok(o) = std::process::Command::new(cli)
        .arg("--list-connected-devices")
        .output()
    {
        if let Ok(Value::Array(ds)) = serde_json::from_slice::<Value>(&o.stdout) {
            for d in ds {
                let id = &d["device_identifiers"];
                if let (Some(v), Some(p), Some(n)) = (
                    id["vendor_id"].as_i64(),
                    id["product_id"].as_i64(),
                    d["product"].as_str(),
                ) {
                    out.entry((v, p)).or_insert_with(|| n.trim().to_string());
                }
            }
        }
    }
    out
}

pub fn vendor_name(v: i64) -> Option<&'static str> {
    Some(match v {
        76 | 1452 => "Apple",
        1133 => "Logitech",
        1204 => "Cypress",
        2131 => "Topre",
        9390 => "ITON",
        13364 => "Keychron",
        _ => return None,
    })
}

/// Managed rules: one per binding group, then the hand-written YAML rules.
/// `src`: the YAML file, named in a first, empty rule that shows at the
/// top of Karabiner's Complex Modifications list (JSON has no comments).
pub fn rules(
    r: &Resolved,
    yaml_rules: &[Value],
    path_prefix: &str,
    src: &str,
) -> Result<Vec<Value>> {
    let mut groups: IndexMap<&str, Vec<&Binding>> = IndexMap::new();
    for b in r.bindings.iter().filter(|b| b.target == Target::Karabiner) {
        groups.entry(&b.group).or_default().push(b);
    }
    let mut out = vec![json!({
        "description": format!(
            "{TAG} ⚠ GENERATED - edit {} and run `hotkeys`; changes made here are overwritten",
            if src.is_empty() { "~/.config/hotkeys" } else { src }
        ),
        // Karabiner refuses an empty rule; this one can never fire
        "manipulators": [{
            "type": "basic",
            "from": { "key_code": "f20" },
            "to": [{ "key_code": "f20" }],
            "conditions": [{ "type": "variable_if", "name": "hotkeys_banner_never_set", "value": 1 }],
        }],
    })];
    for (g, mut bs) in groups {
        // App-specific first: Karabiner takes the first match.
        bs.sort_by_key(|b| b.apps.is_empty());
        let ms: Result<Vec<Value>> = bs
            .into_iter()
            .map(|b| manipulator(b, path_prefix))
            .collect();
        out.push(json!({ "description": format!("{TAG} {g}"), "manipulators": ms? }));
    }
    for (i, y) in yaml_rules.iter().enumerate() {
        let mut rule = kbrules::expand_rule(y, path_prefix)
            .with_context(|| format!("karabiner.rules[{i}]"))?;
        let d = rule["description"].as_str().unwrap_or_default().to_string();
        rule["description"] = json!(format!("{TAG} {d}"));
        out.push(rule);
    }
    Ok(out)
}

fn profile<'a>(doc: &'a mut Value, name: Option<&str>) -> Result<&'a mut Value> {
    let ps = doc["profiles"]
        .as_array_mut()
        .ok_or_else(|| anyhow!("karabiner.json has no profiles"))?;
    let idx = match name {
        Some(n) => ps
            .iter()
            .position(|p| p["name"] == n)
            .ok_or_else(|| anyhow!("no Karabiner profile named \"{n}\""))?,
        None => ps.iter().position(|p| p["selected"] == true).unwrap_or(0),
    };
    ps.get_mut(idx)
        .ok_or_else(|| anyhow!("karabiner.json has no profiles"))
}

fn is_managed(rule: &Value) -> bool {
    rule["description"]
        .as_str()
        .is_some_and(|d| d.starts_with(TAG))
}

/// Profile settings owned by hotkeys.yaml: (key, value); `parameters`
/// lives under complex_modifications.
pub fn settings(cfg: &crate::config::KarabinerCfg) -> Result<Vec<(&'static str, Value)>> {
    let mut v = vec![];
    if let Some(x) = &cfg.parameters {
        v.push(("parameters", x.clone()));
    }
    if let Some(x) = &cfg.simple_modifications {
        v.push((
            "simple_modifications",
            Value::Array(kbrules::expand_simple(x).context("simple_modifications")?),
        ));
    }
    if let Some(x) = &cfg.fn_function_keys {
        v.push((
            "fn_function_keys",
            Value::Array(kbrules::expand_simple(x).context("fn_function_keys")?),
        ));
    }
    if let Some(x) = &cfg.devices {
        v.push((
            "devices",
            Value::Array(kbrules::expand_devices(x).context("devices")?),
        ));
    }
    if let Some(x) = &cfg.virtual_hid_keyboard {
        v.push(("virtual_hid_keyboard", x.clone()));
    }
    Ok(v)
}

/// Current values of the settings `settings` can own (for import).
pub fn current_settings(
    current: &str,
    profile_name: Option<&str>,
) -> Result<Vec<(&'static str, Value)>> {
    let mut doc: Value = serde_json::from_str(current).context("parsing karabiner.json")?;
    let p = profile(&mut doc, profile_name)?;
    let mut v = vec![];
    if let Some(x) = p
        .get("complex_modifications")
        .and_then(|c| c.get("parameters"))
    {
        v.push(("parameters", x.clone()));
    }
    for k in [
        "simple_modifications",
        "fn_function_keys",
        "devices",
        "virtual_hid_keyboard",
    ] {
        if let Some(x) = p.get(k) {
            v.push((k, x.clone()));
        }
    }
    Ok(v)
}

/// Swap our rules into `current` (karabiner.json text). Ours go where the
/// old ones were, or first: Karabiner tries rules top-down. Owned profile
/// settings replace the profile's.
pub fn merge(
    current: &str,
    ours: Vec<Value>,
    settings: Vec<(&'static str, Value)>,
    profile_name: Option<&str>,
) -> Result<String> {
    let mut doc: Value = serde_json::from_str(current).context("parsing karabiner.json")?;
    let p = profile(&mut doc, profile_name)?;
    for (k, v) in settings {
        if k == "parameters" {
            if p.get("complex_modifications").is_none() {
                p["complex_modifications"] = json!({});
            }
            p["complex_modifications"]["parameters"] = v;
        } else {
            p[k] = v;
        }
    }
    if p.get("complex_modifications").is_none() {
        p["complex_modifications"] = json!({});
    }
    let cm = &mut p["complex_modifications"];
    if cm.get("rules").is_none() {
        cm["rules"] = json!([]);
    }
    let rules = cm["rules"]
        .as_array_mut()
        .ok_or_else(|| anyhow!("complex_modifications.rules is not a list"))?;
    let at = rules.iter().position(is_managed).unwrap_or(0);
    let replaced: Vec<String> = ours
        .iter()
        .filter_map(|r| r["description"].as_str())
        .map(|d| d.strip_prefix(TAG).unwrap_or(d).trim().to_string())
        .collect();
    rules.retain(|r| {
        !is_managed(r)
            && !r["description"]
                .as_str()
                .is_some_and(|d| replaced.iter().any(|x| x == d))
    });
    let at = at.min(rules.len());
    rules.splice(at..at, ours);
    let mut s = serde_json::to_string_pretty(&doc)?;
    s.push('\n');
    Ok(s)
}

/// Rules in karabiner.json that hotkeys doesn't own.
pub fn foreign_rules(current: &str, profile_name: Option<&str>) -> Result<Vec<Value>> {
    let mut doc: Value = serde_json::from_str(current).context("parsing karabiner.json")?;
    let p = profile(&mut doc, profile_name)?;
    Ok(p["complex_modifications"]["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| !is_managed(r))
        .cloned()
        .collect())
}

/// Combos these rules grab, for overlap warnings. Skips manipulators behind
/// a condition (app, variable, input source) and ones that still emit
/// their own key: those don't steal the press.
pub fn claims(rules: &[Value]) -> Vec<(String, Combo)> {
    let mut out = vec![];
    for r in rules {
        let desc = r["description"].as_str().unwrap_or("?").to_string();
        for m in r["manipulators"].as_array().into_iter().flatten() {
            if m.get("conditions")
                .and_then(|c| c.as_array())
                .is_some_and(|c| !c.is_empty())
            {
                continue;
            }
            let f = &m["from"];
            let passthrough = m["to"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|t| t["key_code"] == f["key_code"]);
            if passthrough {
                continue;
            }
            let Some(key) = f["key_code"].as_str().and_then(keys::from_kb_key) else {
                continue;
            };
            let mand: Vec<String> = f["modifiers"]["mandatory"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(String::from))
                .collect();
            let Some(mods) = keys::from_kb_mods(&mand) else {
                continue;
            };
            out.push((desc.clone(), Combo { mods, key }));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_keeps_foreign_rules() {
        let cur = r#"{"profiles":[{"name":"P","selected":true,"complex_modifications":{"rules":[
            {"description":"mine","manipulators":[]},
            {"description":"[hotkeys] old","manipulators":[]},
            {"description":"other","manipulators":[]}]}}]}"#;
        let out = merge(
            cur,
            vec![json!({"description":"[hotkeys] new","manipulators":[]})],
            vec![],
            None,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let d: Vec<&str> = v["profiles"][0]["complex_modifications"]["rules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["description"].as_str().unwrap())
            .collect();
        assert_eq!(d, ["mine", "[hotkeys] new", "other"]);
    }
}
