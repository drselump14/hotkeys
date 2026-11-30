//! Bootstrap hotkeys.yaml from an existing skhdrc (+ Karabiner F-key relays).

use crate::kbrules::q;
use crate::keys::{self, Combo};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt::Write;

pub const DOC_MAIN: &str = r#"# hotkeys.yaml — one place for global hotkeys.
# `hotkeys` compiles it to skhd, Karabiner-Elements and Hammerspoon.
#   hotkeys            build all targets (alias: hotkeys build)
#   hotkeys diff       show what would change
#   hotkeys check      validate + find clashes, write nothing
#   hotkeys list       table of every binding
#   hotkeys tidy       rewrite into short forms (see app files; same result)
#   hotkeys split      move sections out into per-app files
#   hotkeys schema     editor completion/checks via hotkeys.schema.json
#
# Keys    mod+mod+key: hyper+t, lcmd+lctrl+return, shift+h, escape
#         mods: cmd alt ctrl shift fn, l/r prefix = one side, hyper, meh
#         keys: a-z 0-9 f1-f20 return tab space backspace delete escape
#               comma period slash semicolon quote minus equal lbracket
#               rbracket backslash grave left right up down home end
#               pageup pagedown caps_lock eisuu kana
# Each tool has its own section; what's in it only goes to that tool.
#   (`hotkeys build` refuses if two of them grab the same key.)
#
# Files: `include:` below names the file holding each app's section (path
# relative to this file). A section may instead sit here inline under
# `skhd:` / `karabiner:` / `hammerspoon:`, but not both.
"#;
pub const DOC_SKHD: &str = r#"# skhd.groups: [{ name, in?, apps?, binds: [...] }]  one action per bind:
#   run: cmd | [cmd, cmd]    shell command
#   mode: resize             switch skhd mode
#   send: f6                 forward a key (needs apps: [...])
#   in: resize               bind only inside that mode
#   apps: [firefox]          only in these apps (process names / bundle ids)
#   desc: ...                comment in skhdrc;   off: true  skip it
# group `then: cmd`          appended after "; " to every run in the group
# key ranges                 one line, several binds:
#   { key: 'alt+{1..9}', run: 'yabai -m space --focus {}' }      {} = key
#   { key: 'lcmd+{h,j,k,l}', run: 'yabai -m window --focus {west,south,north,east}' }
# (hyper+comma / hyper+period: macOS grabs them first -> use karabiner.rules)
"#;
pub const DOC_HAMMERSPOON: &str = r#"# hammerspoon.binds: same shape, actions:
#   lua: hs.alert('hi')      Lua on press (use `|` for multi-line)
#   setup: require("vimouse")(mods, key)
#                            Lua run once at load with `mods`/`key` from this
#                            bind, for modules that bind keys themselves
#   run: cmd                 shell command
# hammerspoon.remaps: [{ from: ctrl+h, to: backspace, apps: [Slack] }]
#   key -> key remaps (also unless_apps), via one event tap
"#;
pub const DOC_ALFRED: &str = r#"# alfred.hotkeys: keys of Alfred workflow hotkey triggers, set through the
# `alf` CLI (`alf hotkey set`: only that slot's key, then Alfred reloads the
# workflow); input mode, apps, etc. stay as set in Alfred.
# `alf hotkey list --all` shows every slot.
#   - { workflow: <bundle id or name>, key: ctrl+cmd+c }
#   slot: <uid prefix or note text>   when a workflow has several hotkeys
# Keys set in Alfred but not listed here are reported by `hotkeys check`.
# target_path: Alfred.alfredpreferences (default: the one Alfred uses)
"#;
pub const DOC_KARABINER: &str = r#"# karabiner.rules: Karabiner complex-modification rules in YAML (its JSON
# schema as-is) with shorthands: `type` defaults to basic;
#   from: hyper+comma     to: cmd+left     to: [escape, { shell: cmd }]
#   from: { key: caps_lock, modifiers: { optional: [any] } }
#   apps / unless_apps: [Firefox]   -> frontmost_application condition
#   rule-level apps / unless_apps / conditions / optional apply to every
#   manipulator (optional: only where it doesn't set its own)
#   to: vk_launchpad      any raw Karabiner key_code works as a string
# devices: { name: label, keyboard: "vendor:product", swap: [caps_lock, lctrl] }
#   name is just for you; keyboard/swap expand to identifiers/simple_modifications
# hotkeys import karabiner [SOURCE]   add rules from the web gallery
#   (id like emacs_key_bindings, page/JSON URL, karabiner:// link, file);
#   no SOURCE = local karabiner.json incl. profile settings
# hotkeys convert to-yaml | to-json   convert rules either way
"#;

pub fn modeline(name: &str) -> String {
    format!("# yaml-language-server: $schema=./{name}.schema.json\n")
}

/// Header for a file: the doc for `app` ("hotkeys" = main / single file).
pub fn doc_for(app: &str, single_file: bool) -> String {
    let mut o = modeline(app);
    match app {
        "skhd" => o.push_str(DOC_SKHD),
        "karabiner" => o.push_str(DOC_KARABINER),
        "hammerspoon" => o.push_str(DOC_HAMMERSPOON),
        "alfred" => o.push_str(DOC_ALFRED),
        _ => {
            o.push_str(DOC_MAIN);
            if single_file {
                for d in [DOC_SKHD, DOC_HAMMERSPOON, DOC_KARABINER] {
                    o.push_str("#\n");
                    o.push_str(d);
                }
            }
        }
    }
    o
}

/// (field, YAML-encoded value)
type Fields = Vec<(&'static str, String)>;

struct Bind {
    fields: Fields,
}

struct Group {
    name: String,
    mode: String,
    binds: Vec<Bind>,
}

/// F-key -> original combo, from Karabiner rules like "hyper+comma -> f17".
pub fn karabiner_bridges(kb_json: &str) -> HashMap<String, Combo> {
    let mut out = HashMap::new();
    let Ok(doc) = serde_json::from_str::<Value>(kb_json) else {
        return out;
    };
    for p in doc["profiles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["selected"] == true)
    {
        for r in p["complex_modifications"]["rules"]
            .as_array()
            .into_iter()
            .flatten()
        {
            for m in r["manipulators"].as_array().into_iter().flatten() {
                let to = m["to"].as_array();
                let Some([t]) = to.map(|v| v.as_slice()) else {
                    continue;
                };
                let Some(fk) = t["key_code"].as_str().filter(|k| keys::is_fkey(k)) else {
                    continue;
                };
                if t.get("modifiers").is_some() || m.get("conditions").is_some() {
                    continue;
                }
                let Some(key) = m["from"]["key_code"].as_str().and_then(keys::from_kb_key) else {
                    continue;
                };
                let mand: Vec<String> = m["from"]["modifiers"]["mandatory"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect();
                if let Some(mods) = keys::from_kb_mods(&mand).filter(|m| !m.is_empty()) {
                    out.insert(fk.to_string(), Combo { mods, key });
                }
            }
        }
    }
    out
}

fn skhd_combo(s: &str) -> Result<Combo> {
    let s = s.trim();
    let (mods, key) = match s.rfind('-') {
        Some(i) => (&s[..i], s[i + 1..].trim()),
        None => ("", s),
    };
    let mut parts: Vec<String> = mods
        .split('+')
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
        .collect();
    parts.push(keys::from_skhd_key(key));
    keys::parse(&parts.join("+")).with_context(|| format!("skhd combo `{s}`"))
}

/// Split skhd text into logical lines (`\` continues a line).
fn logical_lines(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    for raw in text.lines() {
        let line = raw.trim_end();
        if let Some(body) = line.strip_suffix('\\') {
            cur.push_str(body.trim_end());
            cur.push(' ');
            continue;
        }
        if cur.is_empty() {
            out.push(line.to_string());
        } else {
            cur.push_str(line.trim_start());
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    s.strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .unwrap_or(s)
        .to_string()
}

pub fn from_skhd(
    text: &str,
    bridges: &HashMap<String, Combo>,
    notes: &mut Vec<String>,
) -> Result<String> {
    let mut shell = None;
    let mut paths = vec![];
    let mut blacklist = vec![];
    let mut modes: Vec<(String, bool, Option<String>)> = vec![];
    let mut groups: Vec<Group> = vec![];
    // combos macOS grabs before skhd: become Karabiner manipulators
    let mut kb_manips: Vec<String> = vec![];
    let mut group_name = "general".to_string();

    let lines = logical_lines(text);
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim().to_string();
        i += 1;
        if line.is_empty() {
            continue;
        }
        if let Some(c) = line.strip_prefix('#') {
            let c = c.trim();
            if let Some(name) = c.strip_prefix("---") {
                let name = name.trim_start_matches('-').trim();
                if !name.is_empty() {
                    group_name = name.to_string();
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix(".shell") {
            shell = Some(unquote(rest));
            continue;
        }
        if let Some(rest) = line.strip_prefix(".path") {
            paths.push(unquote(rest));
            continue;
        }
        if let Some(rest) = line.strip_prefix(".blacklist") {
            let mut body = rest.trim().trim_start_matches('[').to_string();
            while !body.contains(']') && i < lines.len() {
                body.push(' ');
                body.push_str(&lines[i]);
                i += 1;
            }
            for item in body
                .trim_end()
                .trim_end_matches(']')
                .split('"')
                .skip(1)
                .step_by(2)
            {
                blacklist.push(item.to_string());
            }
            continue;
        }
        if line.starts_with('.') {
            notes.push(format!("skipped unsupported directive: {line}"));
            continue;
        }
        if let Some(rest) = line.strip_prefix("::") {
            let (decl, cmd) = match rest.find(':') {
                Some(p) => (&rest[..p], Some(rest[p + 1..].trim().to_string())),
                None => (rest, None),
            };
            let capture = decl.contains('@');
            let name = decl.replace('@', "").trim().to_string();
            modes.push((name, capture, cmd));
            continue;
        }

        // binding
        let stop = |s: &str, set: &[char]| s.find(|c| set.contains(&c));
        let (mode, rest) = match stop(&line, &[':', ';', '[', '|', '<']) {
            Some(p) if line.as_bytes()[p] == b'<' => {
                (line[..p].trim().to_string(), line[p + 1..].to_string())
            }
            _ => ("default".to_string(), line.clone()),
        };
        if mode.contains(',') {
            notes.push(format!(
                "multi-mode binding needs one line per mode, skipped: {line}"
            ));
            continue;
        }
        let Some(p) = stop(&rest, &[':', ';', '[', '|']) else {
            notes.push(format!("can't parse, skipped: {line}"));
            continue;
        };
        let combo_txt = rest[..p].replace('~', "");
        let mut combo = skhd_combo(&combo_txt)?;
        let mut key_fields = vec![];
        if combo.mods.is_empty() {
            if let Some(orig) = bridges.get(&combo.key) {
                notes.push(format!(
                    "{} was a Karabiner relay for {orig}; imported as {orig}, now bound in Karabiner directly",
                    combo.key
                ));
                combo = orig.clone();
            }
        }
        key_fields.insert(0, ("key", q(&combo.to_string())));
        let tail = rest[p + 1..].trim().to_string();
        let mut new_binds = vec![];
        match rest.as_bytes()[p] {
            b':' => new_binds.push(Bind {
                fields: [key_fields, vec![("run", q(tail.trim()))]].concat(),
            }),
            b';' => new_binds.push(Bind {
                fields: [key_fields, vec![("mode", q(tail.trim()))]].concat(),
            }),
            b'|' => {
                let k = keys::canon_key(&keys::from_skhd_key(tail.trim()))?;
                new_binds.push(Bind {
                    fields: [key_fields, vec![("send", q(&k))]].concat(),
                })
            }
            b'[' => {
                // process list until `]`
                let mut by_action: Vec<(Fields, Vec<String>)> = vec![];
                let mut fallback = None;
                while i < lines.len() {
                    let l = lines[i].trim().to_string();
                    i += 1;
                    if l.starts_with(']') {
                        break;
                    }
                    if l.is_empty() || l.starts_with('#') {
                        continue;
                    }
                    let (who, act) = match l.find(['|', ':', '~']) {
                        Some(x) => (l[..x].trim().to_string(), l[x..].to_string()),
                        None => continue,
                    };
                    let field = if let Some(k) = act.strip_prefix('|') {
                        let k = keys::canon_key(&keys::from_skhd_key(k.trim()))?;
                        Some(vec![("send", q(&k))])
                    } else {
                        act.strip_prefix(':').map(|c| vec![("run", q(c.trim()))])
                        // None: `~` passthrough
                    };
                    if who == "*" {
                        fallback = field;
                        continue;
                    }
                    let Some(field) = field else { continue };
                    let app = unquote(&who);
                    match by_action.iter_mut().find(|(f, _)| *f == field) {
                        Some((_, apps)) => apps.push(app),
                        None => by_action.push((field, vec![app])),
                    }
                }
                for (field, apps) in by_action {
                    let apps = format!(
                        "[{}]",
                        apps.iter().map(|a| q(a)).collect::<Vec<_>>().join(", ")
                    );
                    new_binds.push(Bind {
                        fields: [key_fields.clone(), field, vec![("apps", apps)]].concat(),
                    });
                }
                if let Some(f) = fallback {
                    new_binds.push(Bind {
                        fields: [key_fields.clone(), f].concat(),
                    });
                }
            }
            _ => unreachable!(),
        }

        if crate::config::swallowed_by_macos(&combo) {
            for b in &new_binds {
                if let Some((_, cmd)) = b.fields.iter().find(|(k, _)| *k == "run") {
                    kb_manips.push(format!(
                        "{{ from: {}, to: {{ shell: {cmd} }} }}",
                        q(&combo.to_string())
                    ));
                } else {
                    notes.push(format!(
                        "skipped {combo}: macOS grabs it and only `run` can move to Karabiner"
                    ));
                }
            }
            continue;
        }
        let need_new = groups
            .last()
            .is_none_or(|g| g.name != group_name || g.mode != mode);
        if need_new {
            groups.push(Group {
                name: group_name.clone(),
                mode: mode.clone(),
                binds: vec![],
            });
        }
        let g = groups.last_mut().unwrap();
        g.binds.extend(new_binds);
    }

    // ------------------------------------------------------------ emit
    let mut o = String::new();
    o.push_str(&doc_for("hotkeys", true));
    let list = |v: &[String]| {
        format!(
            "[{}]",
            v.iter().map(|x| q(x)).collect::<Vec<_>>().join(", ")
        )
    };
    let (sk, kb, hs) = (
        crate::config::SkhdCfg::default(),
        crate::config::KarabinerCfg::default(),
        crate::config::HsCfg::default(),
    );
    writeln!(o, "\nkarabiner:")?;
    writeln!(o, "  target_path: {}", q(&kb.target_path))?;
    writeln!(
        o,
        "  # profile: Default profile   # omit = the selected profile"
    )?;
    writeln!(
        o,
        "  # PATH for run commands (Karabiner's shell_command starts with a bare PATH)"
    )?;
    writeln!(o, "  paths: {}", list(&kb.paths))?;
    writeln!(o, "  # rules in Karabiner's own schema, as YAML (`hotkeys convert to-yaml` converts existing ones)")?;
    if kb_manips.is_empty() {
        writeln!(o, "  rules: []")?;
    } else {
        writeln!(o, "  rules:")?;
        writeln!(
            o,
            "    - description: {}",
            q("hyper+comma / hyper+period (macOS grabs these before skhd)")
        )?;
        writeln!(o, "      manipulators:")?;
        for m in &kb_manips {
            writeln!(o, "        - {m}")?;
        }
    }
    writeln!(
        o,
        "  # profile settings (parameters, devices, fn_function_keys, simple_modifications,"
    )?;
    writeln!(
        o,
        "  # virtual_hid_keyboard): `hotkeys import karabiner` copies them here"
    )?;
    writeln!(o, "\nhammerspoon:")?;
    writeln!(
        o,
        "  target_path: {}   # init.lua needs: hotkeys = require(\"hotkeys\")",
        q(&hs.target_path)
    )?;
    writeln!(
        o,
        "  # key -> key remaps via one event tap; apps / unless_apps scope them"
    )?;
    writeln!(
        o,
        "  #   - {{ from: ctrl+h, to: backspace, apps: [Slack] }}"
    )?;
    writeln!(o, "  remaps: []")?;
    writeln!(o, "  # hotkeys: lua / setup / run, e.g.")?;
    writeln!(
        o,
        "  #   - {{ key: cmd+shift+u, setup: 'require(\"vimouse\")(mods, key)' }}"
    )?;
    writeln!(o, "  binds: []")?;
    writeln!(o, "\nskhd:")?;
    writeln!(o, "  target_path: {}", q(&sk.target_path))?;
    if let Some(s) = shell {
        writeln!(o, "  shell: {}", q(&s))?;
    }
    if !paths.is_empty() {
        writeln!(o, "  paths: {}", list(&paths))?;
    }
    if !blacklist.is_empty() {
        writeln!(o, "  blacklist: {}", list(&blacklist))?;
    }
    if !modes.is_empty() {
        writeln!(o, "  modes:")?;
    }
    for (name, capture, cmd) in &modes {
        writeln!(
            o,
            "    {name}:{}",
            if !*capture && cmd.is_none() {
                " {}"
            } else {
                ""
            }
        )?;
        if *capture {
            writeln!(o, "      capture: true")?;
        }
        if let Some(c) = cmd {
            writeln!(o, "      on_enter: {}", q(c))?;
        }
    }
    writeln!(o, "  groups:")?;
    let declared: Vec<&str> = modes.iter().map(|m| m.0.as_str()).collect();
    for g in &groups {
        if g.mode != "default" && !declared.contains(&g.mode.as_str()) {
            bail!("binding in undeclared mode `{}`", g.mode);
        }
        if !std::ptr::eq(g, &groups[0]) {
            writeln!(o)?;
        }
        writeln!(o, "    - name: {}", q(&g.name))?;
        if g.mode != "default" {
            writeln!(o, "      in: {}", q(&g.mode))?;
        }
        writeln!(o, "      binds:")?;
        for b in &g.binds {
            let fs: Vec<String> = b.fields.iter().map(|(k, v)| format!("{k}: {v}")).collect();
            writeln!(o, "        - {{ {} }}", fs.join(", "))?;
        }
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;

    #[test]
    fn imports_and_resolves() {
        let src = r#"
.shell "/bin/sh"
.blacklist [
  "Alfred"
]
:: default : hs -c "x"
:: resize @ : echo in
# --- modes
lcmd + lctrl - r ; resize
# --- apps
hyper - t : echo \
   time
f17 : nvim
ctrl - l [
  "firefox"  | f6
  "waterfox" | f6
  *          ~
]
resize < escape ; default
resize < shift - h : yabai -m window --resize left:-20:0
"#;
        let mut br = HashMap::new();
        br.insert("f17".to_string(), keys::parse("hyper+comma").unwrap());
        let mut notes = vec![];
        let t = from_skhd(src, &br, &mut notes).unwrap();
        let cfg: config::Config =
            serde_yaml_ng::from_str(&t).unwrap_or_else(|e| panic!("{e}\n{t}"));
        let r = config::resolve(&cfg).unwrap();
        let keys: Vec<String> = r.bindings.iter().map(|b| b.combo.to_string()).collect();
        assert_eq!(
            keys,
            ["lcmd+lctrl+r", "hyper+t", "ctrl+l", "escape", "shift+h"]
        );
        assert_eq!(r.bindings[2].apps, ["firefox", "waterfox"]);
        assert_eq!(cfg.karabiner.rules.len(), 1, "{t}");
        assert!(t.contains("from: hyper+comma, to: { shell: nvim }"), "{t}");
        assert!(t.contains("run: echo time }"), "{t}");
    }
}
