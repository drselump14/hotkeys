//! hotkeys.yaml schema and resolution into per-backend bindings.

use crate::keys::{self, Combo};
use anyhow::{bail, Result};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;

#[derive(Deserialize, Default, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub skhd: SkhdCfg,
    #[serde(default)]
    pub karabiner: KarabinerCfg,
    #[serde(default)]
    pub hammerspoon: HsCfg,
    #[serde(default)]
    pub alfred: crate::alfred::AlfredCfg,
    /// app -> file holding that section (read by files.rs before parsing)
    #[serde(default)]
    #[allow(dead_code)]
    pub include: IndexMap<String, String>,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct SkhdCfg {
    #[serde(default = "d_skhd_path")]
    pub target_path: String,
    pub shell: Option<String>,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub blacklist: Vec<String>,
    /// skhd modes. `default` may be listed to give it an on_enter command.
    #[serde(default)]
    pub modes: IndexMap<String, ModeCfg>,
    /// skhd bindings, in named groups.
    #[serde(default)]
    pub groups: Vec<Group>,
}
fn d_skhd_path() -> String {
    "~/.config/skhd/skhdrc".into()
}
impl Default for SkhdCfg {
    fn default() -> Self {
        Self {
            target_path: d_skhd_path(),
            shell: None,
            paths: vec![],
            blacklist: vec![],
            modes: IndexMap::new(),
            groups: vec![],
        }
    }
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct KarabinerCfg {
    #[serde(default = "d_kb_path")]
    pub target_path: String,
    /// Profile name; default = the selected profile.
    pub profile: Option<String>,
    /// Prepended to PATH for `run` commands: Karabiner's shell_command
    /// starts with only /usr/bin:/bin:/usr/sbin:/sbin.
    #[serde(default = "d_kb_paths")]
    pub paths: Vec<String>,
    /// Hand-written complex-modification rules, Karabiner's JSON schema
    /// written as YAML, plus shorthands (see kbrules.rs).
    #[serde(default)]
    pub rules: Vec<serde_json::Value>,
    // Profile settings. Each one present here replaces the profile's own;
    // absent ones are left as they are in karabiner.json.
    /// complex_modifications.parameters
    pub parameters: Option<serde_json::Value>,
    pub simple_modifications: Option<Vec<serde_json::Value>>,
    pub fn_function_keys: Option<Vec<serde_json::Value>>,
    pub devices: Option<Vec<serde_json::Value>>,
    pub virtual_hid_keyboard: Option<serde_json::Value>,
}
fn d_kb_path() -> String {
    "~/.config/karabiner/karabiner.json".into()
}
fn d_kb_paths() -> Vec<String> {
    ["~/.local/bin", "/opt/homebrew/bin", "/usr/local/bin"]
        .map(String::from)
        .to_vec()
}
impl Default for KarabinerCfg {
    fn default() -> Self {
        Self {
            target_path: d_kb_path(),
            profile: None,
            paths: d_kb_paths(),
            rules: vec![],
            parameters: None,
            simple_modifications: None,
            fn_function_keys: None,
            devices: None,
            virtual_hid_keyboard: None,
        }
    }
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct HsCfg {
    #[serde(default = "d_hs_path")]
    pub target_path: String,
    /// Key -> key remaps, done by one event tap (works per app).
    #[serde(default)]
    pub remaps: Vec<Remap>,
    /// Hammerspoon hotkeys (lua / setup / run), same shape as group binds.
    #[serde(default)]
    pub binds: Vec<Bind>,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Remap {
    pub from: String,
    pub to: String,
    /// Only in these apps (names or bundle ids).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<String>,
    /// Everywhere except these apps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unless_apps: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}
fn d_hs_path() -> String {
    "~/.hammerspoon/hotkeys.lua".into()
}
impl Default for HsCfg {
    fn default() -> Self {
        Self {
            target_path: d_hs_path(),
            remaps: vec![],
            binds: vec![],
        }
    }
}

#[derive(Deserialize, Default, Clone)]
#[serde(deny_unknown_fields)]
pub struct ModeCfg {
    /// Swallow keys that have no binding in this mode (skhd `@`).
    #[serde(default)]
    pub capture: bool,
    pub on_enter: Option<Cmd>,
}

/// A shell command: one string, or a list joined with "; ".
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum Cmd {
    One(String),
    Many(Vec<String>),
}
impl Cmd {
    pub fn joined(&self) -> String {
        match self {
            Cmd::One(s) => s.trim().to_string(),
            Cmd::Many(v) => v.iter().map(|s| s.trim()).collect::<Vec<_>>().join("; "),
        }
    }
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub name: String,
    /// Defaults applied to every bind in the group.
    #[serde(rename = "in", skip_serializing_if = "Option::is_none")]
    pub in_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<String>,
    /// Appended (after "; ") to every `run` in the group.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub then: Option<Cmd>,
    #[serde(default)]
    pub binds: Vec<Bind>,
}

#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Bind {
    pub key: String,
    // exactly one action
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<Cmd>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lua: Option<String>,
    /// Hammerspoon Lua run once at load with `mods` / `key` set from `key`,
    /// for modules that register their own hotkey (vimouse, spoons).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup: Option<String>,

    #[serde(rename = "in", skip_serializing_if = "Option::is_none")]
    pub in_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apps: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

impl Bind {
    /// `{a,b}` / `{1..9}` in the key -> one Bind per value (see braces.rs).
    pub fn expand(&self) -> Result<Vec<Bind>> {
        let Some(vals) = crate::braces::key_values(&self.key)? else {
            return Ok(vec![self.clone()]);
        };
        let n = vals.len();
        let mut out = vec![];
        for (i, v) in vals.iter().enumerate() {
            let s = |x: &str| crate::braces::subst(x, i, v, n);
            let o = |x: &Option<String>| x.as_deref().map(s).transpose();
            let mut b = self.clone();
            b.key = s(&self.key)?;
            b.run = match &self.run {
                Some(Cmd::One(c)) => Some(Cmd::One(s(c)?)),
                Some(Cmd::Many(cs)) => {
                    Some(Cmd::Many(cs.iter().map(|c| s(c)).collect::<Result<_>>()?))
                }
                None => None,
            };
            b.mode = o(&self.mode)?;
            b.send = o(&self.send)?;
            b.lua = o(&self.lua)?;
            b.setup = o(&self.setup)?;
            b.desc = o(&self.desc)?;
            out.push(b);
        }
        Ok(out)
    }
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Skhd,
    Karabiner,
    Hammerspoon,
    Alfred,
}
impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Target::Skhd => "skhd",
            Target::Karabiner => "karabiner",
            Target::Hammerspoon => "hammerspoon",
            Target::Alfred => "alfred",
        })
    }
}

#[derive(Clone, Debug)]
pub enum Action {
    Run(String),
    Mode(String),
    Send(Combo),
    Lua(String),
    Setup(String),
}
impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Action::Run(s) => write!(f, "run: {s}"),
            Action::Mode(m) => write!(f, "mode -> {m}"),
            Action::Send(c) => write!(f, "send {c}"),
            Action::Lua(s) => write!(f, "lua: {}", s.lines().next().unwrap_or("")),
            Action::Setup(s) => write!(f, "setup: {}", s.lines().next().unwrap_or("")),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Binding {
    pub combo: Combo,
    pub mode: String,
    pub action: Action,
    pub apps: Vec<String>,
    pub target: Target,
    pub group: String,
    pub desc: Option<String>,
    pub any_mods: bool,
    /// `apps` lists apps to skip rather than apps to act in.
    pub unless_apps: bool,
}

impl Binding {
    pub fn label(&self) -> String {
        let mut s = format!("`{}`", self.combo);
        if self.mode != "default" {
            s = format!("{} in mode {}", s, self.mode);
        }
        if !self.apps.is_empty() {
            let pre = if self.unless_apps { "except " } else { "" };
            s = format!("{} [{pre}{}]", s, self.apps.join(", "));
        }
        format!("{s} ({}, group \"{}\")", self.target, self.group)
    }
}

pub struct Resolved {
    pub bindings: Vec<Binding>,
    pub modes: IndexMap<String, ModeCfg>,
    pub warnings: Vec<String>,
}

pub fn expand(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(rest),
        None => PathBuf::from(p),
    }
}

/// hotkeys.yaml plus any per-app files next to it (see files.rs).
pub fn load(path: &std::path::Path) -> Result<Config> {
    crate::files::load(path)
}

/// Combos macOS grabs (sysdiagnose) before skhd/Hammerspoon see them;
/// only Karabiner, below the OS shortcut layer, can bind them.
pub fn swallowed_by_macos(c: &Combo) -> bool {
    c.mods.is_hyper() && matches!(c.key.as_str(), "comma" | "period")
}

pub fn resolve(cfg: &Config) -> Result<Resolved> {
    let mut out = vec![];
    let mut errs = vec![];

    for g in &cfg.skhd.groups {
        for raw in g.binds.iter().filter(|b| !b.off) {
            let binds = match raw.expand() {
                Ok(v) => v,
                Err(e) => {
                    errs.push(format!("group \"{}\", key `{}`: {e:#}", g.name, raw.key));
                    continue;
                }
            };
            for b in &binds {
                match resolve_one(cfg, g, b, Target::Skhd) {
                    Ok(x) => out.push(x),
                    Err(e) => errs.push(format!("group \"{}\", key `{}`: {e:#}", g.name, b.key)),
                }
            }
        }
    }
    let hs_group = Group {
        name: "hammerspoon".into(),
        in_mode: None,
        apps: vec![],
        then: None,
        binds: vec![],
    };
    for raw in cfg.hammerspoon.binds.iter().filter(|b| !b.off) {
        match raw.expand() {
            Ok(binds) => {
                for b in &binds {
                    match resolve_one(cfg, &hs_group, b, Target::Hammerspoon) {
                        Ok(x) => out.push(x),
                        Err(e) => errs.push(format!("hammerspoon.binds `{}`: {e:#}", b.key)),
                    }
                }
            }
            Err(e) => errs.push(format!("hammerspoon.binds `{}`: {e:#}", raw.key)),
        }
    }
    for (i, r) in cfg
        .hammerspoon
        .remaps
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.off)
    {
        match resolve_remap(r) {
            Ok(x) => out.push(x),
            Err(e) => errs.push(format!("hammerspoon.remaps[{i}] `{}`: {e:#}", r.from)),
        }
    }
    for (name, _) in &cfg.skhd.modes {
        if name.contains(char::is_whitespace) || name.is_empty() {
            errs.push(format!("mode name `{name}` must be one word"));
        }
    }
    if !errs.is_empty() {
        bail!("{}", errs.join("\n"));
    }

    check_conflicts(&out)?;
    let warnings = vec![];
    Ok(Resolved {
        bindings: out,
        modes: cfg.skhd.modes.clone(),
        warnings,
    })
}

fn resolve_one(cfg: &Config, g: &Group, b: &Bind, target: Target) -> Result<Binding> {
    let combo = keys::parse(&b.key)?;
    let mode = b
        .in_mode
        .clone()
        .or_else(|| g.in_mode.clone())
        .unwrap_or_else(|| "default".into());
    if mode != "default" && !cfg.skhd.modes.contains_key(&mode) {
        bail!("mode `{mode}` is not declared under skhd.modes");
    }
    let apps = b.apps.clone().unwrap_or_else(|| g.apps.clone());

    let n = [
        b.run.is_some(),
        b.mode.is_some(),
        b.send.is_some(),
        b.lua.is_some(),
        b.setup.is_some(),
    ]
    .iter()
    .filter(|x| **x)
    .count();
    if n != 1 {
        bail!("needs exactly one of run / mode / send / lua / setup");
    }
    let action = if let Some(r) = &b.run {
        match &g.then {
            Some(t) => Action::Run(format!("{}; {}", r.joined(), t.joined())),
            None => Action::Run(r.joined()),
        }
    } else if let Some(m) = &b.mode {
        if m != "default" && !cfg.skhd.modes.contains_key(m) {
            bail!("mode `{m}` is not declared under skhd.modes");
        }
        Action::Mode(m.clone())
    } else if let Some(s) = &b.send {
        Action::Send(keys::parse(s)?)
    } else if let Some(l) = &b.lua {
        Action::Lua(l.clone())
    } else {
        Action::Setup(b.setup.clone().unwrap())
    };

    let grabbed = swallowed_by_macos(&combo);

    // What each backend can express.
    match (&action, target) {
        (Action::Mode(_), t) if t != Target::Skhd => bail!("modes are skhd-only"),
        (Action::Lua(_) | Action::Setup(_), t) if t != Target::Hammerspoon => {
            bail!("lua / setup run in Hammerspoon only")
        }
        (Action::Send(_), Target::Skhd) if apps.is_empty() => {
            bail!("skhd can only forward keys per app; add apps: [...] or use karabiner.rules")
        }
        _ => {}
    }
    if grabbed && target != Target::Karabiner {
        bail!("macOS grabs `{combo}` before {target} sees it; bind it in karabiner.rules");
    }
    if mode != "default" && target != Target::Skhd {
        bail!("`in: {mode}` needs skhd (modes live there)");
    }
    if target == Target::Hammerspoon && !apps.is_empty() && !matches!(action, Action::Send(_)) {
        bail!("apps only works for Hammerspoon key remaps (send); use skhd or karabiner");
    }

    // Backend-specific key validity, so errors show up at check time.
    match target {
        Target::Skhd => {
            keys::skhd_key(&combo.key)?;
            if let Action::Send(s) = &action {
                if !s.mods.is_empty() {
                    bail!(
                        "skhd forwards a bare key only (`{s}` has modifiers); use karabiner.rules"
                    );
                }
                keys::skhd_key(&s.key)?;
            }
        }
        Target::Hammerspoon => {
            keys::hs_key(&combo.key)?;
            keys::hs_mods(&combo.mods)?;
            if let Action::Send(s) = &action {
                keys::hs_key(&s.key)?;
                keys::hs_mods(&s.mods)?;
            }
        }
        Target::Karabiner | Target::Alfred => {}
    }

    Ok(Binding {
        combo,
        mode,
        action,
        apps,
        target,
        group: g.name.clone(),
        desc: b.desc.clone(),
        any_mods: false,
        unless_apps: false,
    })
}

fn resolve_remap(r: &Remap) -> Result<Binding> {
    if !r.apps.is_empty() && !r.unless_apps.is_empty() {
        bail!("use apps or unless_apps, not both");
    }
    let combo = keys::parse(&r.from)?;
    let to = keys::parse(&r.to)?;
    if swallowed_by_macos(&combo) {
        bail!("macOS grabs `{combo}` before Hammerspoon sees it; use karabiner.rules");
    }
    keys::hs_key(&combo.key)?;
    keys::hs_mods(&combo.mods)?;
    keys::hs_key(&to.key)?;
    keys::hs_mods(&to.mods)?;
    let unless = !r.unless_apps.is_empty();
    Ok(Binding {
        combo,
        mode: "default".into(),
        action: Action::Send(to),
        apps: if unless {
            r.unless_apps.clone()
        } else {
            r.apps.clone()
        },
        target: Target::Hammerspoon,
        group: "hammerspoon remaps".into(),
        desc: r.desc.clone(),
        any_mods: false,
        unless_apps: unless,
    })
}

/// Two bindings clash when the same physical press could fire both.
/// Karabiner runs below skhd/Hammerspoon and ignores skhd modes, so its
/// bindings clash with every mode.
fn check_conflicts(bs: &[Binding]) -> Result<()> {
    let mut errs = vec![];
    for (i, a) in bs.iter().enumerate() {
        for b in &bs[i + 1..] {
            if !a.combo.overlaps(&b.combo) {
                continue;
            }
            let kb = a.target == Target::Karabiner || b.target == Target::Karabiner;
            if a.mode != b.mode && !kb {
                continue;
            }
            // an "except these apps" binding is active nearly everywhere
            let scoped = |x: &Binding| !x.apps.is_empty() && !x.unless_apps;
            let apps_clash = match (!scoped(a), !scoped(b)) {
                (true, true) => true,
                (false, false) => a
                    .apps
                    .iter()
                    .any(|x| b.apps.iter().any(|y| x.eq_ignore_ascii_case(y))),
                // app-specific + global fallback is fine within one backend
                // (skhd `*`, Karabiner rule order); across backends the
                // global one is shadowed inside that app — fine as well.
                _ => false,
            };
            if apps_clash {
                errs.push(format!("conflict: {}\n      vs: {}", a.label(), b.label()));
            }
        }
    }
    if !errs.is_empty() {
        bail!("key conflicts (nothing written):\n  {}", errs.join("\n  "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(s: &str) -> Config {
        serde_yaml_ng::from_str(s).unwrap()
    }

    #[test]
    fn sections_pick_the_target() {
        let c = cfg(r#"
skhd:
  groups:
    - name: x
      binds:
        - { key: hyper+t, run: [a, b] }
        - { key: ctrl+l, send: f6, apps: [com.x] }
hammerspoon:
  binds:
    - key: cmd+shift+u
      lua: |
        print(1)
    - { key: cmd+shift+m, setup: 'require("vimouse")(mods, key)' }
  remaps:
    - { from: ctrl+h, to: backspace }
"#);
        let r = resolve(&c).unwrap();
        assert!(matches!(&r.bindings[0].action, Action::Run(s) if s == "a; b"));
        assert_eq!(r.bindings[0].target, Target::Skhd);
        assert_eq!(r.bindings[1].target, Target::Skhd);
        assert_eq!(r.bindings[2].target, Target::Hammerspoon);
        assert!(matches!(r.bindings[3].action, Action::Setup(_)));
        assert_eq!(r.bindings[4].target, Target::Hammerspoon);
    }

    #[test]
    fn ranges_and_then() {
        let c = cfg(r#"
skhd:
  groups:
    - name: x
      then: sketchybar --trigger focus
      binds:
        - { key: 'alt+{1..3}', run: 'yabai -m space --focus {}' }
        - { key: 'lcmd+{h,l}', run: 'yabai -m window --focus {west,east}', desc: 'focus {west,east}' }
"#);
        let r = resolve(&c).unwrap();
        let got: Vec<String> = r
            .bindings
            .iter()
            .map(|b| format!("{} {}", b.combo, b.action))
            .collect();
        assert_eq!(
            got,
            [
                "alt+1 run: yabai -m space --focus 1; sketchybar --trigger focus",
                "alt+2 run: yabai -m space --focus 2; sketchybar --trigger focus",
                "alt+3 run: yabai -m space --focus 3; sketchybar --trigger focus",
                "lcmd+h run: yabai -m window --focus west; sketchybar --trigger focus",
                "lcmd+l run: yabai -m window --focus east; sketchybar --trigger focus",
            ]
        );
        assert_eq!(r.bindings[4].desc.as_deref(), Some("focus east"));
        let bad =
            cfg("skhd: { groups: [{ name: x, binds: [{ key: 'a+{1..3}', run: 'x {a,b}' }] }] }");
        assert!(resolve(&bad).is_err());
    }

    #[test]
    fn conflicts() {
        let c = cfg(r#"
skhd:
  modes: { resize: {} }
  groups:
    - name: x
      binds:
        - { key: cmd+h, run: a }
        - { key: h, run: b, in: resize }
hammerspoon:
  binds: [{ key: cmd+h, lua: x }]
"#);
        let e = resolve(&c).err().unwrap().to_string();
        assert!(e.contains("skhd") && e.contains("hammerspoon"), "{e}");
        assert!(!e.contains("mode resize"), "{e}");
    }

    #[test]
    fn rejects_what_a_tool_cant_do() {
        for b in [
            "skhd: { groups: [{ name: x, binds: [{ key: a, lua: x }] }] }",
            "skhd: { groups: [{ name: x, binds: [{ key: a, send: b }] }] }",
            "skhd: { groups: [{ name: x, binds: [{ key: a, run: x, mode: y }] }] }",
            "skhd: { groups: [{ name: x, binds: [{ key: hyper+period, run: x }] }] }",
            "hammerspoon: { binds: [{ key: lcmd+a, lua: x }] }",
            "hammerspoon: { binds: [{ key: a, mode: default }] }",
            "hammerspoon: { remaps: [{ from: hyper+comma, to: a }] }",
        ] {
            assert!(resolve(&cfg(b)).is_err(), "{b}");
        }
    }
}
