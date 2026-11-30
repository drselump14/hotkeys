//! `hotkeys tidy`: rewrite skhd.groups and karabiner.rules in their short
//! forms (ranges, `then:`, rule-level defaults). Writes only if every
//! resolved binding and every expanded rule comes out identical.

use crate::config::{self, Bind, Cmd, Group};
use crate::{kbrules, yamledit};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::path::Path;

/// Longest run of trailing "; "-segments every run command shares.
fn common_then(g: &Group) -> Option<String> {
    if g.then.is_some() || g.binds.len() < 2 {
        return None;
    }
    let segs: Vec<Vec<&str>> = g
        .binds
        .iter()
        .map(|b| match (&b.run, b.off, &b.mode, &b.send) {
            (Some(Cmd::One(c)), false, None, None) => Some(c.split("; ").collect()),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let mut k = 0;
    loop {
        let next = k + 1;
        let ok = segs.iter().all(|s| s.len() > next)
            && segs
                .iter()
                .all(|s| s[s.len() - next] == segs[0][segs[0].len() - next]);
        if !ok {
            break;
        }
        k = next;
    }
    (k > 0).then(|| segs[0][segs[0].len() - k..].join("; "))
}

fn split_key(k: &str) -> (&str, &str) {
    match k.rfind('+') {
        Some(i) if i + 1 < k.len() => (&k[..=i], &k[i + 1..]),
        _ => ("", k),
    }
}

/// Values -> `{a..b}` if consecutive numbers (3+), else `{a,b,c}`.
fn group_of(vals: &[String]) -> String {
    let nums: Option<Vec<i64>> = vals.iter().map(|v| v.parse().ok()).collect();
    if let Some(n) = nums {
        if n.len() >= 3 && n.windows(2).all(|w| w[1] == w[0] + 1) {
            return format!("{{{}..{}}}", n[0], n[n.len() - 1]);
        }
    }
    format!("{{{}}}", vals.join(","))
}

fn plain_token(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || ":_-".contains(c))
}

/// Split into alternating runs of word chars (alnum `:_-`) and the rest;
/// concatenating the pieces gives the input back.
fn tokens(s: &str) -> Vec<&str> {
    let word = |c: char| c.is_ascii_alphanumeric() || ":_-".contains(c);
    let mut out = vec![];
    let mut start = 0;
    let mut prev: Option<bool> = None;
    for (i, c) in s.char_indices() {
        let w = word(c);
        if prev.is_some_and(|p| p != w) {
            out.push(&s[start..i]);
            start = i;
        }
        prev = Some(w);
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Try to fold binds into one ranged bind. `identity`: only when each
/// value equals its key (`{}` form), which reads best.
fn fold(bs: &[Bind], identity: bool) -> Option<Bind> {
    if bs.len() < 3 {
        return None;
    }
    let (prefix, _) = split_key(&bs[0].key);
    let keys: Vec<&str> = bs.iter().map(|b| split_key(&b.key).1).collect();
    let runs: Vec<&str> = bs
        .iter()
        .map(|b| match &b.run {
            Some(Cmd::One(c)) => Some(c.as_str()),
            _ => None,
        })
        .collect::<Option<_>>()?;
    for b in bs {
        let (p, k) = split_key(&b.key);
        if p != prefix
            || !plain_token(k)
            || b.off
            || b.desc.is_some()
            || b.mode.is_some()
            || b.send.is_some()
            || b.lua.is_some()
            || b.setup.is_some()
        {
            return None;
        }
        if b.in_mode != bs[0].in_mode || b.apps != bs[0].apps {
            return None;
        }
    }
    let toks: Vec<Vec<&str>> = runs.iter().map(|r| tokens(r)).collect();
    if toks.iter().any(|t| t.len() != toks[0].len()) {
        return None;
    }
    let diff: Vec<usize> = (0..toks[0].len())
        .filter(|&p| toks.iter().any(|t| t[p] != toks[0][p]))
        .collect();
    if diff.is_empty() {
        return None;
    }
    // every differing position carries the same value within a bind
    let vals: Vec<String> = toks
        .iter()
        .map(|t| {
            let v = t[diff[0]];
            (diff.iter().all(|&p| t[p] == v) && plain_token(v)).then(|| v.to_string())
        })
        .collect::<Option<_>>()?;
    let key_vals: Vec<String> = keys.iter().map(|k| k.to_string()).collect();
    // `{}` ranges read fine at any length and with any value. A zipped
    // list only for plain words (west,south,... / recent,prev,next);
    // lists of `2:2:0:0:1:2` or `left:-20:0` are unreadable.
    let words = vals.iter().all(|v| {
        v.chars()
            .all(|c| c.is_ascii_alphabetic() || c == '-' || c == '_')
    });
    if vals != key_vals && (identity || !words) {
        return None;
    }
    let slot = if vals == key_vals {
        "{}".to_string()
    } else {
        group_of(&vals)
    };
    let mut t = toks[0].clone();
    for &p in &diff {
        t[p] = &slot;
    }
    let mut out = bs[0].clone();
    out.key = format!("{prefix}{}", group_of(&key_vals));
    out.run = Some(Cmd::One(t.concat()));
    Some(out)
}

pub fn compact_group(g: &mut Group) {
    if let Some(t) = common_then(g) {
        let suffix = format!("; {t}");
        for b in g.binds.iter_mut() {
            if let Some(Cmd::One(c)) = &b.run {
                b.run = Some(Cmd::One(c.strip_suffix(&suffix).unwrap_or(c).to_string()));
            }
        }
        g.then = Some(Cmd::One(t));
    }
    let src = std::mem::take(&mut g.binds);
    // pass 1: `{}` ranges; pass 2: zip what's left between them
    let mut parts: Vec<(bool, Vec<Bind>)> = vec![]; // (folded, binds)
    let mut i = 0;
    while i < src.len() {
        match (i + 3..=src.len())
            .rev()
            .find_map(|j| fold(&src[i..j], true).map(|b| (j, b)))
        {
            Some((j, b)) => {
                parts.push((true, vec![b]));
                i = j;
            }
            None => {
                match parts.last_mut() {
                    Some((false, v)) => v.push(src[i].clone()),
                    _ => parts.push((false, vec![src[i].clone()])),
                }
                i += 1;
            }
        }
    }
    for (folded, bs) in parts {
        if folded {
            g.binds.extend(bs);
            continue;
        }
        let mut i = 0;
        while i < bs.len() {
            // a zipped list longer than 4 hides which key does what: leave
            // the whole run as separate lines rather than chopping it up
            let longest = (i + 3..=bs.len())
                .rev()
                .find(|&j| fold(&bs[i..j], false).is_some());
            if let Some(j) = longest.filter(|j| j - i > 4) {
                g.binds.extend(bs[i..j].iter().cloned());
                i = j;
                continue;
            }
            match (i + 3..=bs.len())
                .rev()
                .find_map(|j| fold(&bs[i..j], false).map(|b| (j, b)))
            {
                Some((j, b)) => {
                    g.binds.push(b);
                    i = j;
                }
                None => {
                    g.binds.push(bs[i].clone());
                    i += 1;
                }
            }
        }
    }
}

/// Groups in block style, one bind per line (flow) where it fits.
pub fn emit_groups(groups: &[Group]) -> Result<String> {
    let mut o = String::new();
    for (i, g) in groups.iter().enumerate() {
        if i > 0 {
            o.push('\n');
        }
        let mut head = serde_json::to_value(g)?;
        let binds = head
            .as_object_mut()
            .unwrap()
            .remove("binds")
            .unwrap_or(Value::Array(vec![]));
        let lines = kbrules::to_yaml(&head, 6);
        o.push_str(&format!("    - {}", &lines[6..]));
        o.push_str("      binds:\n");
        o.push_str(&kbrules::to_yaml(&binds, 8));
    }
    Ok(o)
}

/// What a config means: (binding, rules) in comparable form.
fn meaning(cfg: &config::Config) -> Result<(Vec<String>, Value)> {
    let r = config::resolve(cfg)?;
    let b = r
        .bindings
        .iter()
        .map(|b| {
            format!(
                "{}|{}|{}|{:?}|{}|{:?}",
                b.combo, b.mode, b.action, b.apps, b.group, b.desc
            )
        })
        .collect();
    let rules: Result<Vec<Value>> = cfg
        .karabiner
        .rules
        .iter()
        // marker prefix, so `shell:` and a raw `shell_command:` can never compare equal
        .map(|y| kbrules::expand_rule(y, "\u{1}PATH; "))
        .collect();
    Ok((b, Value::Array(rules?)))
}

pub fn run(cfg_path: &Path, dry_run: bool) -> Result<()> {
    let cfg = config::load(cfg_path)?;
    let mut pending = crate::files::Pending::default();

    let mut groups = cfg.skhd.groups.clone();
    for g in groups.iter_mut() {
        compact_group(g);
    }
    if !groups.is_empty() {
        let items = emit_groups(&groups)?;
        pending.edit(cfg_path, "skhd", |t| {
            if !yamledit::replace_list(t, "skhd", "groups", &items) {
                bail!("couldn't find `groups:` under skhd");
            }
            Ok(())
        })?;
    }

    let pp = crate::karabiner::path_prefix(&cfg.karabiner.paths);
    let rules: Vec<Value> = cfg
        .karabiner
        .rules
        .iter()
        .map(|y| kbrules::expand_rule(y, &pp).map(|j| kbrules::collapse_rule(&j, &pp)))
        .collect::<Result<_>>()?;
    if !rules.is_empty() {
        let items = kbrules::to_yaml(&Value::Array(rules), 4);
        pending.edit(cfg_path, "karabiner", |t| {
            if !yamledit::replace_list(t, "karabiner", "rules", &items) {
                bail!("couldn't find `rules:` under karabiner");
            }
            Ok(())
        })?;
    }

    if let Some(devs) = &cfg.karabiner.devices {
        let names = crate::karabiner::device_names();
        let short: Vec<Value> = devs
            .iter()
            .map(|d| {
                let e = kbrules::expand_device(d)?;
                let id = &e["identifiers"];
                let (v, p) = (id["vendor_id"].as_i64(), id["product_id"].as_i64());
                // keep a name you wrote; else connected product name; else vendor + id
                let name = d["name"].as_str().map(String::from).or_else(|| {
                    let (v, p) = (v?, p?);
                    names.get(&(v, p)).cloned().or_else(|| {
                        crate::karabiner::vendor_name(v).map(|n| format!("{n} {p} (not connected)"))
                    })
                });
                Ok(kbrules::collapse_device(&e, name.as_deref()))
            })
            .collect::<Result<_>>()?;
        let items = kbrules::to_yaml(&Value::Array(short), 4);
        pending.edit(cfg_path, "karabiner", |t| {
            if !yamledit::replace_list(t, "karabiner", "devices", &items) {
                bail!("couldn't find `devices:` under karabiner");
            }
            Ok(())
        })?;
    }

    let new_cfg = crate::files::load_with(cfg_path, &pending.0)
        .context("tidied config doesn't parse (bug); nothing written")?;
    if crate::files::outputs(&cfg)? != crate::files::outputs(&new_cfg)? {
        bail!("tidy would change a generated file (bug); nothing written");
    }
    let (b0, r0) = meaning(&cfg)?;
    let (b1, r1) = meaning(&new_cfg)?;
    if b0 != b1 {
        let d = b0.iter().zip(&b1).find(|(a, b)| a != b);
        bail!("tidy changed a binding (bug); nothing written: {d:?}");
    }
    if !kbrules::same(&r0, &r1) {
        bail!("tidy changed a Karabiner rule (bug); nothing written");
    }

    if dry_run {
        for (p, t) in &pending.0 {
            println!("# ==== {}\n{t}", p.display());
        }
        return Ok(());
    }
    let written = pending.write()?;
    if written.is_empty() {
        eprintln!("already tidy");
    }
    for p in written {
        eprintln!(
            "tidied {} (same bindings and rules; old one in .bak)",
            p.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds() {
        let c: config::Config = serde_yaml_ng::from_str(
            r#"
skhd:
  groups:
    - name: g
      binds:
        - { key: alt+x, run: 'yabai -m space --focus recent; sb x' }
        - { key: alt+1, run: 'yabai -m space --focus 1; sb x' }
        - { key: alt+2, run: 'yabai -m space --focus 2; sb x' }
        - { key: alt+3, run: 'yabai -m space --focus 3; sb x' }
        - { key: alt+0, run: 'yabai -m space --focus 10; sb x' }
    - name: h
      binds:
        - { key: lcmd+h, run: yabai -m window --focus west }
        - { key: lcmd+j, run: yabai -m window --focus south }
        - { key: lcmd+k, run: yabai -m window --focus north }
"#,
        )
        .unwrap();
        let mut gs = c.skhd.groups.clone();
        gs.iter_mut().for_each(compact_group);
        assert_eq!(gs[0].then, Some(Cmd::One("sb x".into())));
        let k: Vec<(&str, String)> = gs[0]
            .binds
            .iter()
            .map(|b| (b.key.as_str(), b.run.as_ref().unwrap().joined()))
            .collect();
        assert_eq!(
            k,
            [
                ("alt+x", "yabai -m space --focus recent".to_string()),
                ("alt+{1..3}", "yabai -m space --focus {}".to_string()),
                ("alt+0", "yabai -m space --focus 10".to_string()),
            ]
        );
        assert_eq!(gs[1].binds[0].key, "lcmd+{h,j,k}");
        assert_eq!(
            gs[1].binds[0].run,
            Some(Cmd::One(
                "yabai -m window --focus {west,south,north}".into()
            ))
        );
    }
}
