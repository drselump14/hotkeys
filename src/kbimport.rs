//! `hotkeys import karabiner [SOURCE]`: pull Karabiner rules (and, from the
//! local karabiner.json, profile settings) into hotkeys.yaml.
//!
//! SOURCE: a gallery id (`emacs_key_bindings`), a gallery page URL
//! (https://ke-complex-modifications.pqrs.org/#emacs_key_bindings), any
//! JSON URL, a `karabiner://karabiner/assets/complex_modifications/import?url=...`
//! link, or a local file. Without SOURCE: the local karabiner.json.

use crate::config::{self, expand};
use crate::karabiner;
use crate::kbrules;
use crate::yamledit;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::process::Command;

const GALLERY: &str = "https://ke-complex-modifications.pqrs.org";

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(x) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(x);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Where to fetch SOURCE from: Ok(url) or Err(local path).
pub fn locate(src: &str) -> std::result::Result<String, std::path::PathBuf> {
    if let Some(q) = src.strip_prefix("karabiner://") {
        let url = q
            .split(['?', '&'])
            .find_map(|kv| kv.strip_prefix("url="))
            .unwrap_or("");
        return Ok(percent_decode(url));
    }
    if src.starts_with("http://") || src.starts_with("https://") {
        if src.starts_with(GALLERY) {
            if let Some((_, id)) = src.split_once('#') {
                return Ok(format!("{GALLERY}/json/{id}.json"));
            }
        }
        return Ok(src.to_string());
    }
    let p = expand(src);
    if p.exists() || src.contains('/') || src.ends_with(".json") {
        return Err(p);
    }
    Ok(format!(
        "{GALLERY}/json/{}.json",
        src.trim_end_matches(".json")
    ))
}

fn fetch(url: &str) -> Result<String> {
    let out = Command::new("curl")
        .args(["-fsSL", "--max-time", "30", url])
        .output()
        .context("running curl")?;
    if !out.status.success() {
        bail!(
            "fetching {url} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub struct Opts {
    pub source: Option<String>,
    pub list: bool,
    pub pick: Vec<usize>,
    pub rule: Option<String>,
    pub dry_run: bool,
}

fn yaml_block(key: &str, v: &Value) -> String {
    let mut m = Map::new();
    m.insert(key.into(), v.clone());
    kbrules::to_yaml(&Value::Object(m), 2)
}

pub fn run(cfg_path: &Path, o: Opts) -> Result<()> {
    let cfg = config::load(cfg_path)?;

    // gather rules (+ settings when importing the local file)
    let mut settings: Vec<(&str, Value)> = vec![];
    let (origin, rules) = match &o.source {
        None => {
            let path = expand(&cfg.karabiner.target_path);
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            let prof = cfg.karabiner.profile.as_deref();
            settings = karabiner::current_settings(&text, prof)?;
            (
                path.display().to_string(),
                karabiner::foreign_rules(&text, prof)?,
            )
        }
        Some(src) => {
            let (origin, text) = match locate(src) {
                Ok(url) => (url.clone(), fetch(&url)?),
                Err(p) => (
                    p.display().to_string(),
                    std::fs::read_to_string(&p)
                        .with_context(|| format!("reading {}", p.display()))?,
                ),
            };
            let v: Value =
                serde_json::from_str(&text).with_context(|| format!("{origin} is not JSON"))?;
            let rules = if v.get("profiles").is_some() {
                karabiner::foreign_rules(&text, None)?
            } else {
                v.get("rules")
                    .and_then(Value::as_array)
                    .cloned()
                    .ok_or_else(|| anyhow!("no `rules` in {origin}"))?
            };
            if let Some(t) = v.get("title").and_then(Value::as_str) {
                eprintln!("{t}");
            }
            (origin, rules)
        }
    };

    if o.list {
        for (i, r) in rules.iter().enumerate() {
            println!("{:>3}. {}", i + 1, r["description"].as_str().unwrap_or("?"));
        }
        return Ok(());
    }

    let have: Vec<&Value> = cfg
        .karabiner
        .rules
        .iter()
        .map(|r| &r["description"])
        .collect();
    let mut chosen = vec![];
    for (i, r) in rules.iter().enumerate() {
        if !o.pick.is_empty() && !o.pick.contains(&(i + 1)) {
            continue;
        }
        let d = r["description"].as_str().unwrap_or("");
        if o.rule
            .as_ref()
            .is_some_and(|q| !d.to_lowercase().contains(&q.to_lowercase()))
        {
            continue;
        }
        if have.contains(&&json!(d)) {
            eprintln!("skip (already in hotkeys.yaml): {d}");
            continue;
        }
        chosen.push(kbrules::collapse_rule(
            r,
            &karabiner::path_prefix(&cfg.karabiner.paths),
        ));
    }

    let mut added_settings = vec![];
    let (file, yaml) = crate::files::edit_section(cfg_path, "karabiner", |yaml| {
        for (k, v) in &settings {
            if yamledit::has_key(yaml, "karabiner", k) {
                continue;
            }
            let v = match *k {
                "simple_modifications" | "fn_function_keys" => Value::Array(
                    kbrules::collapse_simple(v.as_array().map(Vec::as_slice).unwrap_or(&[])),
                ),
                "devices" => Value::Array(kbrules::collapse_devices(
                    v.as_array().map(Vec::as_slice).unwrap_or(&[]),
                )),
                _ => v.clone(),
            };
            yamledit::append_to_section(yaml, "karabiner", &yaml_block(k, &v));
            added_settings.push(*k);
        }
        if !chosen.is_empty() {
            yamledit::append_to_list(
                yaml,
                "karabiner",
                "rules",
                &kbrules::to_yaml(&Value::Array(chosen.clone()), 4),
            );
        }
        Ok(())
    })?;
    if chosen.is_empty() && added_settings.is_empty() {
        eprintln!("nothing new to import from {origin}");
        return Ok(());
    }

    // the edit must parse and contain exactly what we added
    let new_cfg = crate::files::load_with(cfg_path, &[(file.clone(), yaml.clone())])
        .context("edited config doesn't parse (bug); nothing written")?;
    if new_cfg.karabiner.rules.len() != cfg.karabiner.rules.len() + chosen.len() {
        bail!("edited config lost or duplicated rules (bug); nothing written");
    }
    for (i, r) in new_cfg.karabiner.rules[cfg.karabiner.rules.len()..]
        .iter()
        .enumerate()
    {
        let want = kbrules::expand_rule(&chosen[i], "")?;
        if !kbrules::same(&kbrules::expand_rule(r, "")?, &want) {
            bail!(
                "rule \"{}\" didn't survive the YAML round trip (bug); nothing written",
                r["description"]
            );
        }
    }

    if o.dry_run {
        print!("{yaml}");
        return Ok(());
    }
    if file.exists() {
        let mut bak = file.as_os_str().to_owned();
        bak.push(".bak");
        std::fs::copy(&file, &bak)?;
    }
    std::fs::write(&file, &yaml)?;
    for k in &added_settings {
        eprintln!("added karabiner.{k}");
    }
    for r in &chosen {
        eprintln!("added rule: {}", r["description"].as_str().unwrap_or("?"));
    }
    eprintln!("into {}, from {origin}. Run `hotkeys` to apply (it replaces Karabiner's own copies of these rules).", file.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources() {
        assert_eq!(
            locate("emacs_key_bindings").unwrap(),
            format!("{GALLERY}/json/emacs_key_bindings.json")
        );
        assert_eq!(
            locate(&format!("{GALLERY}/#vim")).unwrap(),
            format!("{GALLERY}/json/vim.json")
        );
        assert_eq!(
            locate("karabiner://karabiner/assets/complex_modifications/import?url=https%3A%2F%2Fx.org%2Fa.json").unwrap(),
            "https://x.org/a.json"
        );
        assert!(locate("./rules.json").is_err());
    }
}
