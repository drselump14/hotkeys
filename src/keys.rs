//! Key combos: one canonical form, rendered per backend.
//!
//! Syntax: `mod+mod+key`, e.g. `hyper+t`, `lcmd+lctrl+return`, `escape`.

use anyhow::{bail, Result};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Side {
    Any,
    Left,
    Right,
}

impl Side {
    fn overlaps(self, other: Side) -> bool {
        self == Side::Any || other == Side::Any || self == other
    }
    fn prefix(self) -> &'static str {
        match self {
            Side::Any => "",
            Side::Left => "l",
            Side::Right => "r",
        }
    }
}

/// Modifier state. `None` = not held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Mods {
    pub cmd: Option<Side>,
    pub alt: Option<Side>,
    pub ctrl: Option<Side>,
    pub shift: Option<Side>,
    pub fn_: bool,
}

impl Mods {
    pub fn is_empty(&self) -> bool {
        *self == Mods::default()
    }

    /// All four of cmd/alt/ctrl/shift held (any side), nothing else.
    pub fn is_hyper(&self) -> bool {
        self.cmd.is_some()
            && self.alt.is_some()
            && self.ctrl.is_some()
            && self.shift.is_some()
            && !self.fn_
    }

    fn slots(&self) -> [(&'static str, Option<Side>); 4] {
        [
            ("cmd", self.cmd),
            ("alt", self.alt),
            ("ctrl", self.ctrl),
            ("shift", self.shift),
        ]
    }

    pub fn overlaps(&self, o: &Mods) -> bool {
        self.fn_ == o.fn_
            && self
                .slots()
                .iter()
                .zip(o.slots().iter())
                .all(|((_, a), (_, b))| match (a, b) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a.overlaps(*b),
                    _ => false,
                })
    }

    pub fn has_sided(&self) -> bool {
        self.slots()
            .iter()
            .any(|(_, s)| matches!(s, Some(Side::Left | Side::Right)))
    }

    /// Names like `lcmd`, `alt`, in a fixed order.
    pub fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .slots()
            .iter()
            .filter_map(|(n, s)| s.map(|s| format!("{}{}", s.prefix(), n)))
            .collect();
        if self.fn_ {
            v.push("fn".into());
        }
        v
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Combo {
    pub mods: Mods,
    pub key: String,
}

impl fmt::Display for Combo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let all_any = [
            self.mods.cmd,
            self.mods.alt,
            self.mods.ctrl,
            self.mods.shift,
        ]
        .iter()
        .all(|s| *s == Some(Side::Any));
        let mut parts = if all_any && !self.mods.fn_ {
            vec!["hyper".to_string()]
        } else {
            self.mods.names()
        };
        parts.push(self.key.clone());
        write!(f, "{}", parts.join("+"))
    }
}

impl Combo {
    pub fn overlaps(&self, o: &Combo) -> bool {
        self.key == o.key && self.mods.overlaps(&o.mods)
    }
}

fn set(slot: &mut Option<Side>, side: Side, tok: &str) -> Result<()> {
    if let Some(prev) = *slot {
        if prev != side {
            bail!("modifier `{tok}` conflicts with another side of the same modifier");
        }
    }
    *slot = Some(side);
    Ok(())
}

/// Apply one modifier token. Returns false if `tok` isn't a modifier.
fn apply_mod(m: &mut Mods, tok: &str) -> Result<bool> {
    let (side, base) = match tok {
        "hyper" => {
            for s in [&mut m.cmd, &mut m.alt, &mut m.ctrl, &mut m.shift] {
                set(s, Side::Any, tok)?;
            }
            return Ok(true);
        }
        "meh" => {
            for s in [&mut m.alt, &mut m.ctrl, &mut m.shift] {
                set(s, Side::Any, tok)?;
            }
            return Ok(true);
        }
        "fn" => {
            m.fn_ = true;
            return Ok(true);
        }
        t => match t.strip_prefix('l').filter(|r| is_mod_base(r)) {
            Some(r) => (Side::Left, r),
            None => match t.strip_prefix('r').filter(|r| is_mod_base(r)) {
                Some(r) => (Side::Right, r),
                None => (Side::Any, t),
            },
        },
    };
    let slot = match base {
        "cmd" | "command" => &mut m.cmd,
        "alt" | "opt" | "option" => &mut m.alt,
        "ctrl" | "control" => &mut m.ctrl,
        "shift" => &mut m.shift,
        _ => return Ok(false),
    };
    set(slot, side, tok)?;
    Ok(true)
}

fn is_mod_base(s: &str) -> bool {
    matches!(
        s,
        "cmd" | "command" | "alt" | "opt" | "option" | "ctrl" | "control" | "shift"
    )
}

/// Canonical key names (see KEYS). Accepts a few aliases.
pub fn canon_key(k: &str) -> Result<String> {
    let k = k.to_ascii_lowercase();
    let c = match k.as_str() {
        "enter" => "return",
        "esc" => "escape",
        "bs" | "delete_or_backspace" => "backspace",
        "forwarddelete" | "delete_forward" => "delete",
        "spacebar" => "space",
        "," => "comma",
        "." => "period",
        "/" => "slash",
        ";" => "semicolon",
        "'" => "quote",
        "-" | "hyphen" => "minus",
        "=" => "equal",
        "[" => "lbracket",
        "]" => "rbracket",
        "\\" => "backslash",
        "`" => "grave",
        "page_up" => "pageup",
        "page_down" => "pagedown",
        "capslock" => "caps_lock",
        other => other,
    };
    if !KEYS.contains(&c) && !is_fkey(c) && !is_modkey(c) {
        bail!(
            "unknown key `{k}` (valid: a-z 0-9 f1-f20 {})",
            KEYS[36..].join(" ")
        );
    }
    Ok(c.to_string())
}

pub fn is_fkey(k: &str) -> bool {
    k.strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=20).contains(&n))
}

/// Modifier keys usable as a key (e.g. send = "lshift" for caps->hyper).
pub fn is_modkey(k: &str) -> bool {
    matches!(
        k,
        "lcmd" | "rcmd" | "lalt" | "ralt" | "lctrl" | "rctrl" | "lshift" | "rshift" | "fn"
    )
}

pub const KEYS: &[&str] = &[
    "a",
    "b",
    "c",
    "d",
    "e",
    "f",
    "g",
    "h",
    "i",
    "j",
    "k",
    "l",
    "m",
    "n",
    "o",
    "p",
    "q",
    "r",
    "s",
    "t",
    "u",
    "v",
    "w",
    "x",
    "y",
    "z",
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    // non-alnum, index 36+
    "return",
    "tab",
    "space",
    "backspace",
    "escape",
    "delete",
    "comma",
    "period",
    "slash",
    "semicolon",
    "quote",
    "minus",
    "equal",
    "lbracket",
    "rbracket",
    "backslash",
    "grave",
    "left",
    "right",
    "up",
    "down",
    "home",
    "end",
    "pageup",
    "pagedown",
    "caps_lock",
    "eisuu",
    "kana",
];

pub fn parse(s: &str) -> Result<Combo> {
    let s = s.trim();
    if s.is_empty() {
        bail!("empty key");
    }
    // `+` alone or trailing `++` would be odd; keys use names, so plain split is fine.
    let toks: Vec<&str> = s.split('+').map(str::trim).collect();
    let (key, mods) = toks.split_last().unwrap();
    let mut m = Mods::default();
    for t in mods {
        if !apply_mod(&mut m, &t.to_ascii_lowercase())? {
            bail!("`{t}` in `{s}` is not a modifier (cmd alt ctrl shift fn hyper meh, l/r prefix for one side)");
        }
    }
    Ok(Combo {
        mods: m,
        key: canon_key(key).map_err(|e| anyhow::anyhow!("{e} in `{s}`"))?,
    })
}

// ---------------------------------------------------------------- skhd

pub fn skhd_key(k: &str) -> Result<String> {
    Ok(match k {
        "comma" => "0x2B",
        "period" => "0x2F",
        "slash" => "0x2C",
        "semicolon" => "0x29",
        "quote" => "0x27",
        "minus" => "0x1B",
        "equal" => "0x18",
        "lbracket" => "0x21",
        "rbracket" => "0x1E",
        "backslash" => "0x2A",
        "grave" => "0x32",
        "eisuu" => "0x66",
        "kana" => "0x68",
        "caps_lock" => bail!("skhd can't bind caps_lock; remap it in Karabiner (send=...)"),
        k if is_modkey(k) => bail!("skhd can't bind a bare modifier key `{k}`"),
        k => k,
    }
    .to_string())
}

/// skhd hex keycode -> canonical name (for import).
pub fn from_skhd_key(k: &str) -> String {
    match k.to_ascii_uppercase().as_str() {
        "0X2B" => "comma",
        "0X2F" => "period",
        "0X2C" => "slash",
        "0X29" => "semicolon",
        "0X27" => "quote",
        "0X1B" => "minus",
        "0X18" => "equal",
        "0X21" => "lbracket",
        "0X1E" => "rbracket",
        "0X2A" => "backslash",
        "0X32" => "grave",
        "0X66" => "eisuu",
        "0X68" => "kana",
        _ => return k.to_string(),
    }
    .to_string()
}

pub fn skhd_combo(c: &Combo) -> Result<String> {
    let key = skhd_key(&c.key)?;
    if c.mods.is_empty() {
        return Ok(key);
    }
    let all_any = [c.mods.cmd, c.mods.alt, c.mods.ctrl, c.mods.shift]
        .iter()
        .all(|s| *s == Some(Side::Any));
    let mods = if all_any && !c.mods.fn_ {
        "hyper".to_string()
    } else {
        c.mods.names().join(" + ")
    };
    Ok(format!("{mods} - {key}"))
}

// ---------------------------------------------------------------- Karabiner

pub fn kb_key(k: &str) -> String {
    match k {
        "return" => "return_or_enter",
        "space" => "spacebar",
        "backspace" => "delete_or_backspace",
        "delete" => "delete_forward",
        "minus" => "hyphen",
        "equal" => "equal_sign",
        "lbracket" => "open_bracket",
        "rbracket" => "close_bracket",
        "grave" => "grave_accent_and_tilde",
        "left" => "left_arrow",
        "right" => "right_arrow",
        "up" => "up_arrow",
        "down" => "down_arrow",
        "pageup" => "page_up",
        "pagedown" => "page_down",
        "eisuu" => "japanese_eisuu",
        "kana" => "japanese_kana",
        "lcmd" => "left_command",
        "rcmd" => "right_command",
        "lalt" => "left_option",
        "ralt" => "right_option",
        "lctrl" => "left_control",
        "rctrl" => "right_control",
        "lshift" => "left_shift",
        "rshift" => "right_shift",
        k => k,
    }
    .to_string()
}

pub fn from_kb_key(k: &str) -> Option<String> {
    let c = match k {
        "return_or_enter" => "return",
        "spacebar" => "space",
        "delete_or_backspace" => "backspace",
        "delete_forward" => "delete",
        "hyphen" => "minus",
        "equal_sign" => "equal",
        "open_bracket" => "lbracket",
        "close_bracket" => "rbracket",
        "grave_accent_and_tilde" => "grave",
        "left_arrow" => "left",
        "right_arrow" => "right",
        "up_arrow" => "up",
        "down_arrow" => "down",
        "page_up" => "pageup",
        "page_down" => "pagedown",
        "japanese_eisuu" => "eisuu",
        "japanese_kana" => "kana",
        "left_command" => "lcmd",
        "right_command" => "rcmd",
        "left_option" => "lalt",
        "right_option" => "ralt",
        "left_control" => "lctrl",
        "right_control" => "rctrl",
        "left_shift" => "lshift",
        "right_shift" => "rshift",
        k => k,
    };
    canon_key(c).ok()
}

/// `from.modifiers.mandatory` names.
pub fn kb_from_mods(m: &Mods) -> Vec<String> {
    let mut v = vec![];
    for (name, s) in [
        ("command", m.cmd),
        ("option", m.alt),
        ("control", m.ctrl),
        ("shift", m.shift),
    ] {
        match s {
            Some(Side::Any) => v.push(name.to_string()),
            Some(Side::Left) => v.push(format!("left_{name}")),
            Some(Side::Right) => v.push(format!("right_{name}")),
            None => {}
        }
    }
    if m.fn_ {
        v.push("fn".into());
    }
    v
}

/// `to.modifiers` names (must be concrete keys; Any -> left).
pub fn kb_to_mods(m: &Mods) -> Vec<String> {
    let mut v = vec![];
    for (name, s) in [
        ("command", m.cmd),
        ("option", m.alt),
        ("control", m.ctrl),
        ("shift", m.shift),
    ] {
        match s {
            Some(Side::Right) => v.push(format!("right_{name}")),
            Some(_) => v.push(format!("left_{name}")),
            None => {}
        }
    }
    if m.fn_ {
        v.push("fn".into());
    }
    v
}

pub fn from_kb_mods(names: &[String]) -> Option<Mods> {
    let mut m = Mods::default();
    for n in names {
        let tok = match n.as_str() {
            "command" => "cmd",
            "left_command" => "lcmd",
            "right_command" => "rcmd",
            "option" => "alt",
            "left_option" | "left_alt" => "lalt",
            "right_option" | "right_alt" => "ralt",
            "control" => "ctrl",
            "left_control" => "lctrl",
            "right_control" => "rctrl",
            "shift" => "shift",
            "left_shift" => "lshift",
            "right_shift" => "rshift",
            "fn" => "fn",
            _ => return None,
        };
        apply_mod(&mut m, tok).ok()?;
    }
    Some(m)
}

// ---------------------------------------------------------------- Hammerspoon

pub fn hs_key(k: &str) -> Result<String> {
    Ok(match k {
        "backspace" => "delete",
        "delete" => "forwarddelete",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        "semicolon" => ";",
        "quote" => "'",
        "minus" => "-",
        "equal" => "=",
        "lbracket" => "[",
        "rbracket" => "]",
        "backslash" => "\\",
        "grave" => "`",
        "caps_lock" | "eisuu" | "kana" => bail!("Hammerspoon can't bind `{k}`; use Karabiner"),
        k if is_modkey(k) => bail!("Hammerspoon can't bind a bare modifier key `{k}`"),
        k => k,
    }
    .to_string())
}

pub fn hs_mods(m: &Mods) -> Result<Vec<&'static str>> {
    if m.has_sided() {
        bail!("Hammerspoon can't tell left/right modifiers apart; use cmd/alt/ctrl/shift");
    }
    let mut v = vec![];
    for (n, s) in [
        ("cmd", m.cmd),
        ("alt", m.alt),
        ("ctrl", m.ctrl),
        ("shift", m.shift),
    ] {
        if s.is_some() {
            v.push(n);
        }
    }
    if m.fn_ {
        v.push("fn");
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_render() {
        let c = parse("hyper+comma").unwrap();
        assert!(c.mods.is_hyper());
        assert_eq!(c.to_string(), "hyper+comma");
        assert_eq!(skhd_combo(&c).unwrap(), "hyper - 0x2B");

        let c = parse("lcmd+lctrl+Enter").unwrap();
        assert_eq!(c.to_string(), "lcmd+lctrl+return");
        assert_eq!(skhd_combo(&c).unwrap(), "lcmd + lctrl - return");
        assert_eq!(kb_from_mods(&c.mods), ["left_command", "left_control"]);
        assert!(hs_mods(&c.mods).is_err());

        assert_eq!(skhd_combo(&parse("escape").unwrap()).unwrap(), "escape");
        assert!(parse("cmd+wat").is_err());
        assert!(parse("lcmd+rcmd+a").is_err());
        assert!(parse("foo+a").is_err());
    }

    #[test]
    fn overlap() {
        let a = parse("cmd+h").unwrap();
        assert!(a.overlaps(&parse("lcmd+h").unwrap()));
        assert!(!parse("lcmd+h").unwrap().overlaps(&parse("rcmd+h").unwrap()));
        assert!(!a.overlaps(&parse("cmd+shift+h").unwrap()));
    }
}
