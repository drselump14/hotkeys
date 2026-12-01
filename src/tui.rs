//! `hotkeys tui`: browse every binding, see which keys are free on a
//! keyboard map, add / edit / delete binds, record a key press, save, build,
//! ask aichat which bindings fit the search text (Ctrl-S).
//!
//! Edits live in an in-memory copy of the config; `w` writes only the lists
//! that changed (skhd.groups, hammerspoon.binds / remaps, alfred.hotkeys),
//! after the same checks `hotkeys check` runs, and only if the files read
//! back to the same config. Karabiner rules are shown, not edited here.

use crate::alfred::AlfredHotkey;
use crate::config::{self, Bind, Cmd, Config, Group, Remap};
use crate::keys::{self, Combo, Mods, Side};
use crate::{files, kbrules, yamledit};
use anyhow::{Context, Result};
use ratatui::crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::{execute, terminal};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState, Wrap};
use ratatui::{DefaultTerminal, Frame};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

// ------------------------------------------------------------ model

#[derive(Clone, Copy, PartialEq, Debug)]
enum Src {
    Skhd(usize, usize),
    HsBind(usize),
    HsRemap(usize),
    Alfred(usize),
    Karabiner,
}

struct Entry {
    src: Src,
    key: String,
    tool: &'static str,
    mode: String,
    group: String,
    action: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Tgt {
    Skhd,
    HsBind,
    HsRemap,
    Alfred,
}

impl Tgt {
    fn name(self) -> &'static str {
        match self {
            Tgt::Skhd => "skhd bind",
            Tgt::HsBind => "hammerspoon bind",
            Tgt::HsRemap => "hammerspoon remap",
            Tgt::Alfred => "alfred hotkey",
        }
    }
}

struct Field {
    label: &'static str,
    value: String,
    choices: &'static [&'static str],
    is_key: bool,
    /// cursor position in chars (text fields)
    cur: usize,
}

impl Field {
    fn text(label: &'static str, v: &str) -> Self {
        Field {
            label,
            value: v.to_string(),
            cur: v.chars().count(),
            choices: &[],
            is_key: false,
        }
    }
    fn byte(&self, c: usize) -> usize {
        self.value
            .char_indices()
            .nth(c)
            .map_or(self.value.len(), |(b, _)| b)
    }
    fn cycle(&mut self, back: bool) {
        let n = self.choices.len();
        let i = self
            .choices
            .iter()
            .position(|c| *c == self.value)
            .unwrap_or(0);
        self.value = self.choices[(i + if back { n - 1 } else { 1 }) % n].to_string();
    }
    fn set(&mut self, v: String) {
        self.cur = v.chars().count();
        self.value = v;
    }
    fn key(label: &'static str, v: &str) -> Self {
        Field {
            label,
            value: v.to_string(),
            cur: v.chars().count(),
            choices: &[],
            is_key: true,
        }
    }
    fn pick(label: &'static str, v: &str, choices: &'static [&'static str]) -> Self {
        Field {
            label,
            value: v.to_string(),
            cur: v.chars().count(),
            choices,
            is_key: false,
        }
    }
}

struct Form {
    tgt: Tgt,
    src: Option<Src>,
    fields: Vec<Field>,
    focus: usize,
    recording: bool,
    error: Option<String>,
    /// vim normal mode (Esc from insert); `pending` holds a `d`/`c` operator
    vi: bool,
    pending: Option<char>,
}

impl Form {
    /// Clamp text cursors for normal mode (on a char, not past the end).
    fn normal(mut self) -> Self {
        for f in &mut self.fields {
            f.cur = f.cur.min(f.value.chars().count().saturating_sub(1));
        }
        self
    }
}

enum Mode {
    Normal,
    Search,
    Form(Form),
    PickTarget(Option<String>),
    ConfirmDelete,
    ConfirmQuit,
    Help,
}

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    List,
    Map,
}

struct App {
    cfg_path: PathBuf,
    cfg: Config,
    saved: Config,
    dirty: [bool; 3], // skhd, hammerspoon, alfred
    kb_claims: Vec<(String, Combo)>,
    entries: Vec<Entry>,
    tool_filter: usize, // index into TOOLS
    search: String,
    /// AI search (Ctrl-S): pending reply, current result
    ai_rx: Option<Receiver<(String, Result<crate::ai::Answer>)>>,
    ai: Option<AiHit>,
    table: TableState,
    mode: Mode,
    focus: Focus,
    map_mods: Mods,
    map_mode: String,
    map_cursor: (usize, usize),
    status: String,
    enhanced: bool,
}

struct AiHit {
    query: String,
    ids: Vec<usize>, // into entries, most relevant first
    answer: String,
}

const TOOLS: [&str; 6] = [
    "all",
    "skhd",
    "hammerspoon",
    "alfred",
    "karabiner",
    "free text",
];

// ------------------------------------------------------------ entries

fn bind_action(b: &Bind) -> String {
    if let Some(r) = &b.run {
        format!("run: {}", r.joined())
    } else if let Some(m) = &b.mode {
        format!("mode -> {m}")
    } else if let Some(s) = &b.send {
        format!("send {s}")
    } else if let Some(l) = &b.lua {
        format!("lua: {}", l.lines().next().unwrap_or(""))
    } else if let Some(s) = &b.setup {
        format!("setup: {}", s.lines().next().unwrap_or(""))
    } else {
        String::new()
    }
}

fn build_entries(cfg: &Config, kb: &[(String, Combo)]) -> Vec<Entry> {
    let mut v = vec![];
    for (gi, g) in cfg.skhd.groups.iter().enumerate() {
        for (bi, b) in g.binds.iter().enumerate() {
            v.push(Entry {
                src: Src::Skhd(gi, bi),
                key: b.key.clone(),
                tool: "skhd",
                mode: b
                    .in_mode
                    .clone()
                    .or_else(|| g.in_mode.clone())
                    .unwrap_or_else(|| "default".into()),
                group: g.name.clone(),
                action: bind_action(b)
                    + &if b.off {
                        "  (off)".to_string()
                    } else {
                        String::new()
                    },
            });
        }
    }
    for (i, b) in cfg.hammerspoon.binds.iter().enumerate() {
        v.push(Entry {
            src: Src::HsBind(i),
            key: b.key.clone(),
            tool: "hammerspoon",
            mode: "default".into(),
            group: "binds".into(),
            action: bind_action(b),
        });
    }
    for (i, r) in cfg.hammerspoon.remaps.iter().enumerate() {
        let scope = if !r.apps.is_empty() {
            format!(" [{}]", r.apps.join(","))
        } else if !r.unless_apps.is_empty() {
            format!(" [except {}]", r.unless_apps.join(","))
        } else {
            String::new()
        };
        v.push(Entry {
            src: Src::HsRemap(i),
            key: r.from.clone(),
            tool: "hammerspoon",
            mode: "default".into(),
            group: "remaps".into(),
            action: format!("-> {}{scope}", r.to),
        });
    }
    for (i, h) in cfg.alfred.hotkeys.iter().enumerate() {
        v.push(Entry {
            src: Src::Alfred(i),
            key: h.key.clone(),
            tool: "alfred",
            mode: "default".into(),
            group: "workflows".into(),
            action: format!(
                "workflow {}",
                h.desc.clone().unwrap_or_else(|| h.workflow.clone())
            ),
        });
    }
    for (d, c) in kb {
        v.push(Entry {
            src: Src::Karabiner,
            key: c.to_string(),
            tool: "karabiner",
            mode: "any".into(),
            group: "rules".into(),
            action: d.clone(),
        });
    }
    v
}

fn karabiner_claims(cfg: &Config) -> Vec<(String, Combo)> {
    let rules: Vec<serde_json::Value> = cfg
        .karabiner
        .rules
        .iter()
        .filter_map(|y| kbrules::expand_rule(y, "").ok())
        .collect();
    crate::karabiner::claims(&rules)
        .into_iter()
        .map(|(d, c)| {
            (
                d.trim_start_matches(crate::karabiner::TAG)
                    .trim()
                    .to_string(),
                c,
            )
        })
        .collect()
}

// ------------------------------------------------------------ key recording

/// US-layout base key of a shifted symbol.
fn unshift(c: char) -> char {
    match c {
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        '_' => '-',
        '+' => '=',
        '{' => '[',
        '}' => ']',
        '|' => '\\',
        ':' => ';',
        '"' => '\'',
        '<' => ',',
        '>' => '.',
        '?' => '/',
        '~' => '`',
        c => c.to_ascii_lowercase(),
    }
}

/// A key press -> `mod+mod+key` (None for a bare modifier press).
fn spec_of(k: &KeyEvent) -> Option<String> {
    let key = match k.code {
        KeyCode::Char(' ') => "space".to_string(),
        KeyCode::Char(c) => keys::canon_key(&unshift(c).to_string()).ok()?,
        KeyCode::Enter => "return".into(),
        KeyCode::Tab | KeyCode::BackTab => "tab".into(),
        KeyCode::Backspace => "backspace".into(),
        KeyCode::Delete => "delete".into(),
        KeyCode::Esc => "escape".into(),
        KeyCode::Left => "left".into(),
        KeyCode::Right => "right".into(),
        KeyCode::Up => "up".into(),
        KeyCode::Down => "down".into(),
        KeyCode::Home => "home".into(),
        KeyCode::End => "end".into(),
        KeyCode::PageUp => "pageup".into(),
        KeyCode::PageDown => "pagedown".into(),
        KeyCode::F(n) if (1..=20).contains(&n) => format!("f{n}"),
        _ => return None,
    };
    let m = k.modifiers;
    let mut mods = Mods::default();
    if m.contains(KeyModifiers::SUPER) || m.contains(KeyModifiers::META) {
        mods.cmd = Some(Side::Any);
    }
    if m.contains(KeyModifiers::ALT) {
        mods.alt = Some(Side::Any);
    }
    if m.contains(KeyModifiers::CONTROL) {
        mods.ctrl = Some(Side::Any);
    }
    if m.contains(KeyModifiers::SHIFT) || k.code == KeyCode::BackTab {
        mods.shift = Some(Side::Any);
    }
    if m.contains(KeyModifiers::HYPER) {
        mods = Mods {
            cmd: Some(Side::Any),
            alt: Some(Side::Any),
            ctrl: Some(Side::Any),
            shift: Some(Side::Any),
            fn_: false,
        };
    }
    Some(Combo { mods, key }.to_string())
}

// ------------------------------------------------------------ forms

impl App {
    fn new(cfg_path: &Path, enhanced: bool) -> Result<Self> {
        let cfg = config::load(cfg_path)?;
        let kb_claims = karabiner_claims(&cfg);
        let entries = build_entries(&cfg, &kb_claims);
        let mut table = TableState::default();
        table.select(Some(0));
        Ok(App {
            cfg_path: cfg_path.to_path_buf(),
            saved: cfg.clone(),
            cfg,
            dirty: [false; 3],
            kb_claims,
            entries,
            tool_filter: 0,
            search: String::new(),
            ai_rx: None,
            ai: None,
            table,
            mode: Mode::Normal,
            focus: Focus::List,
            map_mods: keys::parse("hyper+a").map(|c| c.mods).unwrap_or_default(),
            map_mode: "default".into(),
            map_cursor: (1, 0),
            status: "? help".into(),
            enhanced,
        })
    }

    fn visible(&self) -> Vec<usize> {
        let q = self.search.to_lowercase();
        let order: Vec<usize> = match &self.ai {
            Some(hit) => hit.ids.clone(),
            None => (0..self.entries.len()).collect(),
        };
        order
            .into_iter()
            .map(|i| (i, &self.entries[i]))
            .filter(|(_, e)| match TOOLS[self.tool_filter] {
                "all" | "free text" => true,
                t => e.tool == t,
            })
            .filter(|(_, e)| {
                q.is_empty()
                    || [&e.key, &e.group, &e.action, &e.mode]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn selected(&self) -> Option<&Entry> {
        let vis = self.visible();
        self.table
            .selected()
            .and_then(|i| vis.get(i))
            .map(|&i| &self.entries[i])
    }

    fn refresh(&mut self) {
        self.entries = build_entries(&self.cfg, &self.kb_claims);
        // AI ids point into the old entry list
        self.ai = None;
        let n = self.visible().len();
        if let Some(i) = self.table.selected() {
            if i >= n {
                self.table.select(if n == 0 { None } else { Some(n - 1) });
            }
        }
    }

    /// Ctrl-S: the search text goes to aichat instead of substring matching.
    fn ask_ai(&mut self) {
        let q = self.search.trim().to_string();
        if self.ai_rx.is_some() {
            self.status = "ai: still asking…".into();
        } else if q.is_empty() {
            self.status = "ai: type a question after / first, then Ctrl-S".into();
        } else {
            self.start_ai(q);
        }
    }

    /// Send the question to aichat on a thread; `poll_ai` picks up the reply.
    fn start_ai(&mut self, question: String) {
        let rows: Vec<Vec<String>> = self
            .entries
            .iter()
            .map(|e| {
                vec![
                    e.key.clone(),
                    e.tool.to_string(),
                    e.mode.clone(),
                    e.group.clone(),
                    e.action.clone(),
                ]
            })
            .collect();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let r = crate::ai::ask(&rows, &question);
            let _ = tx.send((question, r));
        });
        self.ai_rx = Some(rx);
        self.status = "asking aichat…".into();
    }

    /// True if a reply arrived (needs a redraw).
    fn poll_ai(&mut self) -> bool {
        let Some(rx) = &self.ai_rx else {
            return false;
        };
        let Ok((query, r)) = rx.try_recv() else {
            return false;
        };
        self.ai_rx = None;
        match r {
            Ok(a) => {
                self.status = format!("ai: {} match(es) · Esc clears", a.ids.len());
                self.search.clear();
                self.ai = Some(AiHit {
                    query,
                    ids: a.ids,
                    answer: a.text,
                });
                self.table.select(Some(0));
                self.focus = Focus::List;
            }
            Err(e) => self.status = format!("ai: {}", format!("{e:#}").replace('\n', " · ")),
        }
        true
    }

    fn is_dirty(&self) -> bool {
        self.dirty.iter().any(|d| *d)
    }

    fn form_for(&self, src: Src) -> Option<Form> {
        let c = &self.cfg;
        let (tgt, fields) = match src {
            Src::Skhd(g, b) => {
                let (g, b) = (&c.skhd.groups[g], &c.skhd.groups[g].binds[b]);
                let (kind, val) = if let Some(r) = &b.run {
                    ("run", r.joined())
                } else if let Some(m) = &b.mode {
                    ("mode", m.clone())
                } else {
                    ("send", b.send.clone().unwrap_or_default())
                };
                (
                    Tgt::Skhd,
                    vec![
                        Field::text("group", &g.name),
                        Field::key("key", &b.key),
                        Field::pick("action", kind, &["run", "mode", "send"]),
                        Field::text("value", &val),
                        Field::text("in mode", b.in_mode.as_deref().unwrap_or("")),
                        Field::text("apps", &b.apps.clone().unwrap_or_default().join(", ")),
                        Field::text("desc", b.desc.as_deref().unwrap_or("")),
                    ],
                )
            }
            Src::HsBind(i) => {
                let b = &c.hammerspoon.binds[i];
                let (kind, val) = if let Some(l) = &b.lua {
                    ("lua", l.clone())
                } else if let Some(s) = &b.setup {
                    ("setup", s.clone())
                } else {
                    ("run", b.run.as_ref().map(Cmd::joined).unwrap_or_default())
                };
                (
                    Tgt::HsBind,
                    vec![
                        Field::key("key", &b.key),
                        Field::pick("action", kind, &["lua", "setup", "run"]),
                        Field::text("value", &val),
                        Field::text("desc", b.desc.as_deref().unwrap_or("")),
                    ],
                )
            }
            Src::HsRemap(i) => {
                let r = &c.hammerspoon.remaps[i];
                (
                    Tgt::HsRemap,
                    vec![
                        Field::key("from", &r.from),
                        Field::key("to", &r.to),
                        Field::text("apps", &r.apps.join(", ")),
                        Field::text("unless apps", &r.unless_apps.join(", ")),
                        Field::text("desc", r.desc.as_deref().unwrap_or("")),
                    ],
                )
            }
            Src::Alfred(i) => {
                let h = &c.alfred.hotkeys[i];
                (
                    Tgt::Alfred,
                    vec![
                        Field::text("workflow", &h.workflow),
                        Field::key("key", &h.key),
                        Field::text("slot", h.slot.as_deref().unwrap_or("")),
                        Field::text("desc", h.desc.as_deref().unwrap_or("")),
                    ],
                )
            }
            Src::Karabiner => return None,
        };
        Some(
            Form {
                tgt,
                src: Some(src),
                fields,
                focus: 0,
                recording: false,
                error: None,
                vi: true,
                pending: None,
            }
            .normal(),
        )
    }

    fn new_form(&self, tgt: Tgt, key: &str) -> Form {
        let fields = match tgt {
            Tgt::Skhd => {
                // a group whose mode matches the map's mode, so a key picked
                // as free in "default" doesn't land in a mode-only group
                let want = (self.map_mode != "default").then_some(self.map_mode.as_str());
                let existing = self
                    .cfg
                    .skhd
                    .groups
                    .iter()
                    .rev()
                    .find(|g| g.in_mode.as_deref() == want);
                let (group, in_mode) = match existing {
                    Some(g) => (g.name.clone(), String::new()), // the group carries its mode
                    None => match want {
                        Some(m) => (m.to_string(), m.to_string()),
                        None => ("general".to_string(), String::new()),
                    },
                };
                vec![
                    Field::text("group", &group),
                    Field::key("key", key),
                    Field::pick("action", "run", &["run", "mode", "send"]),
                    Field::text("value", ""),
                    Field::text("in mode", &in_mode),
                    Field::text("apps", ""),
                    Field::text("desc", ""),
                ]
            }
            Tgt::HsBind => vec![
                Field::key("key", key),
                Field::pick("action", "lua", &["lua", "setup", "run"]),
                Field::text("value", ""),
                Field::text("desc", ""),
            ],
            Tgt::HsRemap => vec![
                Field::key("from", key),
                Field::key("to", ""),
                Field::text("apps", ""),
                Field::text("unless apps", ""),
                Field::text("desc", ""),
            ],
            Tgt::Alfred => vec![
                Field::text("workflow", ""),
                Field::key("key", key),
                Field::text("slot", ""),
                Field::text("desc", ""),
            ],
        };
        let focus = fields.iter().position(|f| f.value.is_empty()).unwrap_or(0);
        Form {
            tgt,
            src: None,
            fields,
            focus,
            recording: false,
            error: None,
            vi: true,
            pending: None,
        }
        .normal()
    }

    /// Apply a form to a candidate config; checked like `hotkeys check`.
    fn apply_form(&self, f: &Form) -> Result<(Config, usize)> {
        let get = |l: &str| {
            f.fields
                .iter()
                .find(|x| x.label == l)
                .map(|x| x.value.trim().to_string())
                .unwrap_or_default()
        };
        let opt = |l: &str| Some(get(l)).filter(|s| !s.is_empty());
        let list = |l: &str| {
            get(l)
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        };
        let mut c = self.cfg.clone();
        let section;
        match f.tgt {
            Tgt::Skhd | Tgt::HsBind => {
                let kind = get("action");
                let val = get("value");
                anyhow::ensure!(!val.is_empty(), "value is empty");
                let mut b = Bind {
                    key: get("key"),
                    run: None,
                    mode: None,
                    send: None,
                    lua: None,
                    setup: None,
                    in_mode: opt("in mode"),
                    apps: Some(list("apps")).filter(|v| !v.is_empty()),
                    desc: opt("desc"),
                    off: false,
                };
                match kind.as_str() {
                    "run" => b.run = Some(Cmd::One(val)),
                    "mode" => b.mode = Some(val),
                    "send" => b.send = Some(val),
                    "lua" => b.lua = Some(val),
                    _ => b.setup = Some(val),
                }
                if f.tgt == Tgt::HsBind {
                    section = 1;
                    match f.src {
                        Some(Src::HsBind(i)) => c.hammerspoon.binds[i] = b,
                        _ => c.hammerspoon.binds.push(b),
                    }
                } else {
                    section = 0;
                    let gname = get("group");
                    anyhow::ensure!(!gname.is_empty(), "group is empty");
                    if let Some(Src::Skhd(gi, bi)) = f.src {
                        b.off = c.skhd.groups[gi].binds[bi].off;
                        if c.skhd.groups[gi].name == gname {
                            c.skhd.groups[gi].binds[bi] = b;
                            return Ok((c, section));
                        }
                        c.skhd.groups[gi].binds.remove(bi);
                        if c.skhd.groups[gi].binds.is_empty() {
                            c.skhd.groups.remove(gi);
                        }
                    }
                    match c.skhd.groups.iter_mut().find(|g| g.name == gname) {
                        Some(g) => g.binds.push(b),
                        None => c.skhd.groups.push(Group {
                            name: gname,
                            in_mode: None,
                            apps: vec![],
                            then: None,
                            binds: vec![b],
                        }),
                    }
                }
            }
            Tgt::HsRemap => {
                section = 1;
                let r = Remap {
                    from: get("from"),
                    to: get("to"),
                    apps: list("apps"),
                    unless_apps: list("unless apps"),
                    desc: opt("desc"),
                    off: false,
                };
                match f.src {
                    Some(Src::HsRemap(i)) => c.hammerspoon.remaps[i] = r,
                    _ => c.hammerspoon.remaps.push(r),
                }
            }
            Tgt::Alfred => {
                section = 2;
                let h = AlfredHotkey {
                    workflow: get("workflow"),
                    key: get("key"),
                    slot: opt("slot"),
                    desc: opt("desc"),
                    off: false,
                };
                anyhow::ensure!(!h.workflow.is_empty(), "workflow is empty");
                match f.src {
                    Some(Src::Alfred(i)) => c.alfred.hotkeys[i] = h,
                    _ => c.alfred.hotkeys.push(h),
                }
            }
        }
        Ok((c, section))
    }

    fn validate(c: &Config) -> Result<()> {
        let r = config::resolve(c)?;
        crate::check_key_conflicts(c, &r)
    }

    fn delete(&mut self, src: Src) {
        match src {
            Src::Skhd(g, b) => {
                self.cfg.skhd.groups[g].binds.remove(b);
                if self.cfg.skhd.groups[g].binds.is_empty() {
                    self.cfg.skhd.groups.remove(g);
                }
                self.dirty[0] = true;
            }
            Src::HsBind(i) => {
                self.cfg.hammerspoon.binds.remove(i);
                self.dirty[1] = true;
            }
            Src::HsRemap(i) => {
                self.cfg.hammerspoon.remaps.remove(i);
                self.dirty[1] = true;
            }
            Src::Alfred(i) => {
                self.cfg.alfred.hotkeys.remove(i);
                self.dirty[2] = true;
            }
            Src::Karabiner => {}
        }
        self.refresh();
    }

    // -------------------------------------------------------- save

    fn save(&mut self) -> Result<String> {
        if !self.is_dirty() {
            return Ok("nothing to save".into());
        }
        Self::validate(&self.cfg)?;
        let mut p = files::Pending::default();
        let list = |v: serde_json::Value| kbrules::to_yaml(&v, 4);
        if self.dirty[0] {
            let items = crate::tidy::emit_groups(&self.cfg.skhd.groups)?;
            p.edit(&self.cfg_path, "skhd", |t| {
                put_list(t, "skhd", "groups", &items)
            })?;
        }
        if self.dirty[1] {
            let binds = list(serde_json::to_value(&self.cfg.hammerspoon.binds)?);
            let remaps = list(serde_json::to_value(&self.cfg.hammerspoon.remaps)?);
            p.edit(&self.cfg_path, "hammerspoon", |t| {
                put_list(t, "hammerspoon", "binds", &binds)?;
                put_list(t, "hammerspoon", "remaps", &remaps)
            })?;
        }
        if self.dirty[2] {
            let hk = list(serde_json::to_value(&self.cfg.alfred.hotkeys)?);
            p.edit(&self.cfg_path, "alfred", |t| {
                put_list(t, "alfred", "hotkeys", &hk)
            })?;
        }
        // the files must read back as exactly what's on screen
        let back = files::load_with(&self.cfg_path, &p.0)
            .context("edited files don't parse (bug); nothing written")?;
        if files::outputs(&back)? != files::outputs(&self.cfg)? {
            anyhow::bail!("edited files would read back differently (bug); nothing written");
        }
        let written = p.write()?;
        self.saved = self.cfg.clone();
        self.dirty = [false; 3];
        Ok(format!(
            "saved {} (old copies in .bak) — b to build",
            written
                .iter()
                .filter_map(|p| p.file_name())
                .map(|f| f.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(", ")
        ))
    }
}

/// Replace `sec.key` list, or add it (empty lists become `key: []`).
fn put_list(t: &mut String, sec: &str, key: &str, items: &str) -> Result<()> {
    let items = if items.trim().is_empty() || items.trim() == "[]" {
        String::new()
    } else {
        items.to_string()
    };
    if items.is_empty() {
        if !yamledit::replace_list(t, sec, key, "") {
            yamledit::append_to_section(t, sec, &format!("  {key}: []\n"));
        } else {
            *t = t.replace(&format!("  {key}:\n"), &format!("  {key}: []\n"));
        }
        return Ok(());
    }
    if !yamledit::replace_list(t, sec, key, &items) {
        yamledit::append_to_section(t, sec, &format!("  {key}:\n{items}"));
    }
    Ok(())
}

// ------------------------------------------------------------ keyboard map

const ROWS: [&[&str]; 6] = [
    &[
        "escape", "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12",
    ],
    &[
        "grave",
        "1",
        "2",
        "3",
        "4",
        "5",
        "6",
        "7",
        "8",
        "9",
        "0",
        "minus",
        "equal",
        "backspace",
    ],
    &[
        "tab",
        "q",
        "w",
        "e",
        "r",
        "t",
        "y",
        "u",
        "i",
        "o",
        "p",
        "lbracket",
        "rbracket",
        "backslash",
    ],
    &[
        "a",
        "s",
        "d",
        "f",
        "g",
        "h",
        "j",
        "k",
        "l",
        "semicolon",
        "quote",
        "return",
    ],
    &[
        "z", "x", "c", "v", "b", "n", "m", "comma", "period", "slash", "up",
    ],
    &[
        "space", "left", "down", "right", "home", "end", "pageup", "pagedown", "delete",
    ],
];

fn label(k: &str) -> &str {
    match k {
        "escape" => "esc",
        "grave" => "`",
        "minus" => "-",
        "equal" => "=",
        "backspace" => "⌫",
        "lbracket" => "[",
        "rbracket" => "]",
        "backslash" => "\\",
        "semicolon" => ";",
        "quote" => "'",
        "return" => "↩",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        "up" => "↑",
        "down" => "↓",
        "left" => "←",
        "right" => "→",
        "space" => "space",
        "pageup" => "pgup",
        "pagedown" => "pgdn",
        "delete" => "⌦",
        "tab" => "⇥",
        k => k,
    }
}

fn tool_color(t: &str) -> Color {
    match t {
        "skhd" => Color::Green,
        "hammerspoon" => Color::Yellow,
        "alfred" => Color::Magenta,
        "karabiner" => Color::Red,
        _ => Color::DarkGray,
    }
}

impl App {
    /// Who uses combo (map_mods + key) in map_mode: (tool, what).
    fn users(&self, key: &str) -> Vec<(&'static str, String)> {
        let combo = Combo {
            mods: self.map_mods,
            key: key.to_string(),
        };
        let mut out = vec![];
        if let Ok(r) = config::resolve(&self.cfg) {
            for b in r
                .bindings
                .iter()
                .filter(|b| b.combo.overlaps(&combo) && (b.mode == self.map_mode))
            {
                let t = match b.target {
                    config::Target::Skhd => "skhd",
                    config::Target::Hammerspoon => "hammerspoon",
                    config::Target::Karabiner => "karabiner",
                    config::Target::Alfred => "alfred",
                };
                out.push((t, format!("{} ({})", b.action, b.group)));
            }
        }
        for h in self.cfg.alfred.hotkeys.iter().filter(|h| !h.off) {
            if keys::parse(&h.key).is_ok_and(|c| c.overlaps(&combo)) {
                out.push((
                    "alfred",
                    format!(
                        "workflow {}",
                        h.desc.clone().unwrap_or_else(|| h.workflow.clone())
                    ),
                ));
            }
        }
        for (d, c) in &self.kb_claims {
            if c.overlaps(&combo) {
                out.push(("karabiner", d.clone()));
            }
        }
        out
    }

    fn map_key(&self) -> &'static str {
        let (r, c) = self.map_cursor;
        ROWS[r][c.min(ROWS[r].len() - 1)]
    }

    fn modes(&self) -> Vec<String> {
        let mut v = vec!["default".to_string()];
        v.extend(
            self.cfg
                .skhd
                .modes
                .keys()
                .filter(|m| *m != "default")
                .cloned(),
        );
        v
    }
}

// ------------------------------------------------------------ drawing

fn draw(f: &mut Frame, app: &mut App) {
    let [top, main, bottom] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(2),
    ])
    .areas(f.area());
    let [left, right] =
        Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)]).areas(main);

    // header
    let mut hdr = vec![
        Span::styled(" hotkeys ", Style::new().bold().reversed()),
        Span::raw(" "),
    ];
    for (i, t) in TOOLS[..5].iter().enumerate() {
        let st = if i == app.tool_filter {
            Style::new().bold().underlined()
        } else {
            Style::new().dim()
        };
        hdr.push(Span::styled(format!(" {t} "), st));
    }
    if !app.search.is_empty() || matches!(app.mode, Mode::Search) {
        hdr.push(Span::raw(format!("  /{}", app.search)));
    }
    if app.ai_rx.is_some() {
        hdr.push(Span::styled(
            "  ai: asking…",
            Style::new().fg(Color::Magenta),
        ));
    } else if let Some(hit) = &app.ai {
        hdr.push(Span::styled(
            format!("  ai: {}", hit.query),
            Style::new().fg(Color::Magenta),
        ));
    }
    if app.is_dirty() {
        hdr.push(Span::styled("  ● unsaved", Style::new().fg(Color::Yellow)));
    }
    f.render_widget(Line::from(hdr), top);

    // list
    let vis = app.visible();
    let rows: Vec<Row> = vis
        .iter()
        .map(|&i| {
            let e = &app.entries[i];
            Row::new(vec![
                Cell::from(e.key.clone()),
                Cell::from(Span::styled(e.tool, Style::new().fg(tool_color(e.tool)))),
                Cell::from(if e.mode == "default" {
                    String::new()
                } else {
                    e.mode.clone()
                }),
                Cell::from(e.group.clone()),
                Cell::from(e.action.clone()),
            ])
        })
        .collect();
    let lb = Block::new()
        .borders(Borders::ALL)
        .title(format!(" bindings {} ", vis.len()))
        .border_style(if app.focus == Focus::List {
            Style::new().fg(Color::Cyan)
        } else {
            Style::new()
        });
    let t = Table::new(
        rows,
        [
            Constraint::Length(20),
            Constraint::Length(11),
            Constraint::Length(7),
            Constraint::Length(16),
            Constraint::Min(10),
        ],
    )
    .header(Row::new(["KEY", "TOOL", "MODE", "GROUP", "ACTION"]).style(Style::new().bold()))
    .row_highlight_style(Style::new().reversed())
    .block(lb);
    f.render_stateful_widget(t, left, &mut app.table);

    // map
    let [map_area, detail_area] =
        Layout::vertical([Constraint::Length(14), Constraint::Min(3)]).areas(right);
    let mods = if app.map_mods.is_empty() {
        "none".to_string()
    } else {
        Combo {
            mods: app.map_mods,
            key: String::new(),
        }
        .to_string()
        .trim_end_matches('+')
        .to_string()
    };
    let mb = Block::new()
        .borders(Borders::ALL)
        .title(format!(
            " map: {mods}  mode: {}  ·  c⌘ o⌥ t⌃ s⇧ H hyper n none · M mode ",
            app.map_mode
        ))
        .border_style(if app.focus == Focus::Map {
            Style::new().fg(Color::Cyan)
        } else {
            Style::new()
        });
    let mut lines = vec![];
    for (ri, row) in ROWS.iter().enumerate() {
        let mut spans = vec![Span::raw(" ".repeat([0, 0, 1, 3, 4, 6][ri]))];
        for (ci, k) in row.iter().enumerate() {
            let users = app.users(k);
            let mut st = match users.as_slice() {
                [] => Style::new().fg(Color::DarkGray),
                [(t, _)] => Style::new().fg(Color::Black).bg(tool_color(t)),
                _ => Style::new()
                    .fg(Color::White)
                    .bg(Color::Red)
                    .add_modifier(Modifier::BOLD),
            };
            if app.focus == Focus::Map && app.map_cursor == (ri, ci) {
                st = st.add_modifier(Modifier::REVERSED | Modifier::UNDERLINED);
            }
            spans.push(Span::styled(format!(" {} ", label(k)), st));
            spans.push(Span::raw(" "));
        }
        lines.push(Line::from(spans));
        lines.push(Line::raw(""));
    }
    lines.push(Line::from(vec![
        Span::styled(" skhd ", Style::new().bg(Color::Green).fg(Color::Black)),
        Span::raw(" "),
        Span::styled(
            " hammerspoon ",
            Style::new().bg(Color::Yellow).fg(Color::Black),
        ),
        Span::raw(" "),
        Span::styled(" alfred ", Style::new().bg(Color::Magenta).fg(Color::Black)),
        Span::raw(" "),
        Span::styled(" karabiner ", Style::new().bg(Color::Red).fg(Color::Black)),
        Span::raw("  free = grey"),
    ]));
    f.render_widget(Paragraph::new(lines).block(mb), map_area);

    // detail: map cursor key, or selected entry
    let detail: Vec<Line> = if app.focus == Focus::Map {
        let k = app.map_key();
        let combo = Combo {
            mods: app.map_mods,
            key: k.to_string(),
        }
        .to_string();
        let users = app.users(k);
        let mut v = vec![Line::from(Span::styled(combo, Style::new().bold()))];
        if users.is_empty() {
            v.push(Line::raw("free — Enter to bind it"));
        }
        for (t, w) in users {
            v.push(Line::from(vec![
                Span::styled(format!("{t:<12}"), Style::new().fg(tool_color(t))),
                Span::raw(w),
            ]));
        }
        v
    } else {
        let mut v = match app.selected() {
            Some(e) => vec![
                Line::from(Span::styled(e.key.clone(), Style::new().bold())),
                Line::from(vec![
                    Span::styled(e.tool, Style::new().fg(tool_color(e.tool))),
                    Span::raw(format!("  {}  {}", e.group, e.mode)),
                ]),
                Line::raw(e.action.clone()),
            ],
            None => vec![Line::raw("no binding selected")],
        };
        if let Some(hit) = app.ai.as_ref().filter(|h| !h.answer.is_empty()) {
            v.push(Line::raw(""));
            v.push(Line::from(vec![
                Span::styled("ai ", Style::new().fg(Color::Magenta).bold()),
                Span::raw(hit.answer.clone()),
            ]));
        }
        v
    };
    f.render_widget(
        Paragraph::new(detail)
            .wrap(Wrap { trim: false })
            .block(Block::new().borders(Borders::ALL).title(" detail ")),
        detail_area,
    );

    // footer
    let help = match &app.mode {
        Mode::Search => "type to filter · Ctrl-S ask aichat instead · Enter/Esc done",
        _ if app.focus == Focus::Map => "hjkl/arrows key · c/o/t/s/H/n mods · M mode · Enter bind/edit · Tab list · ? help",
        _ => "j/k move · / search · Ctrl-S ai search · f tool · e edit · a add · d delete · Tab map · c/o/t/s/H/n map mods · w save · b build · q quit · ? help",
    };
    let msg = if app.status.is_empty() {
        String::new()
    } else {
        format!(" {}", app.status)
    };
    f.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(msg, Style::new().fg(Color::Cyan))),
            Line::from(Span::styled(format!(" {help}"), Style::new().dim())),
        ]),
        bottom,
    );

    // overlays
    match &app.mode {
        Mode::Form(form) => draw_form(f, form, app.enhanced),
        Mode::PickTarget(_) => popup(
            f,
            " add what? ",
            &[
                "1  skhd bind",
                "2  hammerspoon bind",
                "3  hammerspoon remap",
                "4  alfred workflow hotkey",
                "",
                "Esc cancel",
            ],
        ),
        Mode::ConfirmDelete => popup(
            f,
            " delete? ",
            &[
                "delete the selected binding?",
                "",
                "y yes · any other key no",
            ],
        ),
        Mode::ConfirmQuit => popup(
            f,
            " unsaved changes ",
            &[
                "w save and quit",
                "y quit without saving",
                "any other key: stay",
            ],
        ),
        Mode::Help => popup(f, " help ", HELP),
        _ => {}
    }
}

const HELP: &[&str] = &[
    "list:  j/k ↑↓ move · / search · f cycle tool filter",
    "       Ctrl-S ask aichat about the search text · Esc clear",
    "       e / Enter edit · a add · d delete",
    "map:   which keys are free for a modifier set, coloured by owner",
    "       c cmd · o alt · t ctrl · s shift · H hyper · n none (any pane)",
    "       Tab focus the map · hjkl / arrows pick a key",
    "       M cycle skhd mode · Enter: edit binding or bind free key",
    "form:  Tab/↑↓ field · ←→ change choice · Ctrl-R record key",
    "       Enter save field set · Esc cancel",
    "w save files (checked first) · b save + build · q quit",
    "",
    "Recording needs a terminal with the kitty keyboard protocol",
    "(kitty does). Keys skhd/Karabiner already grab never reach",
    "the terminal, and kitty keeps some ⌘ shortcuts for itself.",
    "",
    "any key to close",
];

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

fn popup(f: &mut Frame, title: &str, lines: &[&str]) {
    let w = lines.iter().map(|l| l.chars().count()).max().unwrap_or(20) as u16 + 6;
    let a = centered(f.area(), w, lines.len() as u16 + 2);
    f.render_widget(Clear, a);
    f.render_widget(
        Paragraph::new(
            lines
                .iter()
                .map(|l| Line::raw(format!(" {l}")))
                .collect::<Vec<_>>(),
        )
        .block(Block::bordered().title(title)),
        a,
    );
}

fn draw_form(f: &mut Frame, form: &Form, enhanced: bool) {
    let a = centered(f.area(), 90, form.fields.len() as u16 + 7);
    f.render_widget(Clear, a);
    let title = format!(
        " {} {} · {} ",
        if form.src.is_some() { "edit" } else { "new" },
        form.tgt.name(),
        if form.vi { "NORMAL" } else { "INSERT" }
    );
    let mut lines = vec![];
    for (i, fld) in form.fields.iter().enumerate() {
        let focus = i == form.focus;
        let mut val = fld.value.clone();
        let mut block: Option<(String, String, String)> = None;
        if !fld.choices.is_empty() {
            val = fld
                .choices
                .iter()
                .map(|c| {
                    if *c == fld.value {
                        format!("[{c}]")
                    } else {
                        format!(" {c} ")
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");
        } else if focus && form.vi {
            let ch: Vec<char> = fld.value.chars().collect();
            let i = fld.cur.min(ch.len());
            block = Some((
                ch[..i].iter().collect(),
                ch.get(i).map_or(" ".into(), |c| c.to_string()),
                ch.get(i + 1..).unwrap_or(&[]).iter().collect(),
            ));
        } else if focus {
            val.insert(fld.byte(fld.cur), '▏');
        }
        if fld.is_key && focus && form.recording {
            val = "press the key combo…".into();
        }
        let mut spans = vec![Span::styled(
            format!(" {:>12}  ", fld.label),
            if focus {
                Style::new().bold().fg(Color::Cyan)
            } else {
                Style::new().dim()
            },
        )];
        match block {
            Some((a, b, c)) => spans.extend([
                Span::raw(a),
                Span::styled(b, Style::new().reversed()),
                Span::raw(c),
            ]),
            None => spans.push(Span::raw(val)),
        }
        if fld.is_key && !fld.value.is_empty() {
            let ok = fld.value.contains('{') || keys::parse(&fld.value).is_ok();
            spans.push(Span::styled(
                if ok { "  ✓" } else { "  ✗ not a key" },
                Style::new().fg(if ok { Color::Green } else { Color::Red }),
            ));
        }
        lines.push(Line::from(spans));
    }
    lines.push(Line::raw(""));
    if let Some(e) = &form.error {
        lines.push(Line::from(Span::styled(
            format!(" {e}"),
            Style::new().fg(Color::Red),
        )));
    } else {
        lines.push(Line::raw(""));
    }
    let rec = if enhanced {
        " · Ctrl-R record key"
    } else {
        ""
    };
    lines.push(Line::from(Span::styled(
        format!(" Tab/↑↓ field · ←→ choice/cursor{rec} · Enter apply · i insert · Esc normal · q/Esc close"),
        Style::new().dim(),
    )));
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(Block::bordered().title(title)),
        a,
    );
}

// ------------------------------------------------------------ input

/// Vim normal mode inside a form field: motions `h l 0 ^ $ w b e`,
/// `x X D C s S`, operators `d`/`c` with a motion (or `dd`/`cc`),
/// `i a I A` back to insert, `j k` between fields.
fn vi_normal(form: &mut Form, k: &KeyEvent) {
    let n = form.fields.len();
    let pending = form.pending.take();
    let c = match k.code {
        KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => c,
        KeyCode::Left => 'h',
        KeyCode::Right => 'l',
        KeyCode::Down | KeyCode::Tab => 'j',
        KeyCode::Up | KeyCode::BackTab => 'k',
        KeyCode::Home => '0',
        KeyCode::End => '$',
        KeyCode::Delete => 'x',
        _ => return,
    };
    match c {
        'j' => form.focus = (form.focus + 1) % n,
        'k' => form.focus = (form.focus + n - 1) % n,
        _ => {}
    }
    let fld = &mut form.fields[form.focus];
    if matches!(c, 'j' | 'k') {
        fld.cur = fld.cur.min(fld.value.chars().count().saturating_sub(1));
        return;
    }
    if !fld.choices.is_empty() {
        match c {
            'h' => fld.cycle(true),
            'l' | ' ' => fld.cycle(false),
            _ => {}
        }
        return;
    }
    let ch: Vec<char> = fld.value.chars().collect();
    let len = ch.len();
    let cur = fld.cur.min(len);
    // delete chars [a, b) and leave the cursor at a
    let cut = |fld: &mut Field, a: usize, b: usize| {
        fld.value = ch[..a].iter().chain(&ch[b.min(len)..]).collect();
        fld.cur = a;
    };
    if let Some(op) = pending {
        let range = if c == op {
            Some((0, len))
        } else {
            vi_motion(&ch, cur, if op == 'c' && c == 'w' { 'e' } else { c }).map(|(t, incl)| {
                if t < cur {
                    (t, cur)
                } else {
                    (cur, if incl { t + 1 } else { t })
                }
            })
        };
        if let Some((a, b)) = range {
            cut(fld, a, b);
            form.vi = op == 'd';
        }
    } else {
        match c {
            'd' | 'c' => form.pending = Some(c),
            'i' => form.vi = false,
            'a' => {
                fld.cur = (cur + 1).min(len);
                form.vi = false;
            }
            'I' => {
                fld.cur = 0;
                form.vi = false;
            }
            'A' => {
                fld.cur = len;
                form.vi = false;
            }
            'x' if cur < len => cut(fld, cur, cur + 1),
            'X' if cur > 0 => cut(fld, cur - 1, cur),
            's' => {
                cut(fld, cur, cur + 1);
                form.vi = false;
            }
            'D' => cut(fld, cur, len),
            'C' => {
                cut(fld, cur, len);
                form.vi = false;
            }
            'S' => {
                cut(fld, 0, len);
                form.vi = false;
            }
            _ => {
                if let Some((t, _)) = vi_motion(&ch, cur, c) {
                    fld.cur = t;
                }
            }
        }
    }
    if form.vi {
        fld.cur = fld.cur.min(fld.value.chars().count().saturating_sub(1));
    }
}

/// Target of a vim motion from `cur`, and whether an operator includes it.
fn vi_motion(ch: &[char], cur: usize, m: char) -> Option<(usize, bool)> {
    let len = ch.len();
    let class = |c: char| {
        if c.is_whitespace() {
            0
        } else if c.is_alphanumeric() || c == '_' {
            1
        } else {
            2
        }
    };
    Some(match m {
        'h' => (cur.saturating_sub(1), false),
        'l' | ' ' => ((cur + 1).min(len), false),
        '0' => (0, false),
        '^' => (
            ch.iter().position(|c| !c.is_whitespace()).unwrap_or(0),
            false,
        ),
        '$' => (len.saturating_sub(1), true),
        'w' => {
            let mut i = cur;
            if i < len {
                let cl = class(ch[i]);
                while i < len && cl != 0 && class(ch[i]) == cl {
                    i += 1;
                }
            }
            while i < len && class(ch[i]) == 0 {
                i += 1;
            }
            (i, false)
        }
        'b' => {
            let mut i = cur.min(len);
            while i > 0 && class(ch[i - 1]) == 0 {
                i -= 1;
            }
            if i > 0 {
                let cl = class(ch[i - 1]);
                while i > 0 && class(ch[i - 1]) == cl {
                    i -= 1;
                }
            }
            (i, false)
        }
        'e' => {
            let mut i = cur + 1;
            while i < len && class(ch[i]) == 0 {
                i += 1;
            }
            if i >= len {
                return Some((len.saturating_sub(1), true));
            }
            let cl = class(ch[i]);
            while i + 1 < len && class(ch[i + 1]) == cl {
                i += 1;
            }
            (i, true)
        }
        _ => return None,
    })
}

enum Flow {
    Go,
    Quit,
    Build,
}

fn on_key(app: &mut App, k: KeyEvent) -> Flow {
    let mode = std::mem::replace(&mut app.mode, Mode::Normal);
    match mode {
        Mode::Help => {}
        Mode::Search => match k.code {
            KeyCode::Char('s') if k.modifiers.contains(KeyModifiers::CONTROL) => app.ask_ai(),
            KeyCode::Enter | KeyCode::Esc => {}
            KeyCode::Backspace => {
                app.search.pop();
                app.table.select(Some(0));
                app.mode = Mode::Search;
            }
            KeyCode::Char(c) => {
                app.search.push(c);
                app.table.select(Some(0));
                app.mode = Mode::Search;
            }
            _ => app.mode = Mode::Search,
        },
        Mode::ConfirmDelete => {
            if k.code == KeyCode::Char('y') {
                if let Some(src) = app.selected().map(|e| e.src) {
                    app.delete(src);
                    app.status = "deleted (w to save)".into();
                }
            }
        }
        Mode::ConfirmQuit => match k.code {
            KeyCode::Char('y') => return Flow::Quit,
            KeyCode::Char('w') => match app.save() {
                Ok(_) => return Flow::Quit,
                Err(e) => app.status = format!("not saved: {e:#}"),
            },
            _ => {}
        },
        Mode::PickTarget(key) => {
            let tgt = match k.code {
                KeyCode::Char('1') => Some(Tgt::Skhd),
                KeyCode::Char('2') => Some(Tgt::HsBind),
                KeyCode::Char('3') => Some(Tgt::HsRemap),
                KeyCode::Char('4') => Some(Tgt::Alfred),
                _ => None,
            };
            if let Some(t) = tgt {
                app.mode = Mode::Form(app.new_form(t, key.as_deref().unwrap_or("")));
            }
        }
        Mode::Form(mut form) => {
            if form.recording {
                // first non-modifier press is the combo
                if let Some(spec) = spec_of(&k) {
                    form.fields[form.focus].set(spec);
                    form.recording = false;
                    let _ = execute!(std::io::stdout(), PopKeyboardEnhancementFlags);
                }
                app.mode = Mode::Form(form);
                return Flow::Go;
            }
            let ctrl_r = k.code == KeyCode::Char('r') && k.modifiers == KeyModifiers::CONTROL;
            if form.vi && k.code != KeyCode::Enter && !ctrl_r {
                if matches!(k.code, KeyCode::Esc | KeyCode::Char('q')) && form.pending.is_none() {
                    return Flow::Go;
                }
                vi_normal(&mut form, &k);
                app.mode = Mode::Form(form);
                return Flow::Go;
            }
            let n = form.fields.len();
            let fld = &mut form.fields[form.focus];
            match (k.code, k.modifiers) {
                (KeyCode::Esc, _) => {
                    form.vi = true;
                    fld.cur = fld.cur.saturating_sub(1);
                }
                (KeyCode::Tab | KeyCode::Down, _) => form.focus = (form.focus + 1) % n,
                (KeyCode::BackTab | KeyCode::Up, _) => form.focus = (form.focus + n - 1) % n,
                (KeyCode::Char('r'), KeyModifiers::CONTROL) if fld.is_key && app.enhanced => {
                    let flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES;
                    let _ = execute!(std::io::stdout(), PushKeyboardEnhancementFlags(flags));
                    form.recording = true;
                }
                (KeyCode::Left | KeyCode::Right | KeyCode::Char(' '), _)
                    if !fld.choices.is_empty() =>
                {
                    fld.cycle(k.code == KeyCode::Left)
                }
                (KeyCode::Left, _) if fld.choices.is_empty() => fld.cur = fld.cur.saturating_sub(1),
                (KeyCode::Right, _) if fld.choices.is_empty() => {
                    fld.cur = (fld.cur + 1).min(fld.value.chars().count())
                }
                (KeyCode::Home, _) => fld.cur = 0,
                (KeyCode::Char('a'), KeyModifiers::CONTROL) => fld.cur = 0,
                (KeyCode::End, _) | (KeyCode::Char('e'), KeyModifiers::CONTROL) => {
                    fld.cur = fld.value.chars().count()
                }
                (KeyCode::Backspace, _) if fld.choices.is_empty() && fld.cur > 0 => {
                    fld.cur -= 1;
                    let b = fld.byte(fld.cur);
                    fld.value.remove(b);
                }
                (KeyCode::Delete, _)
                    if fld.choices.is_empty() && fld.cur < fld.value.chars().count() =>
                {
                    let b = fld.byte(fld.cur);
                    fld.value.remove(b);
                }
                (KeyCode::Char(c), m)
                    if fld.choices.is_empty() && !m.contains(KeyModifiers::CONTROL) =>
                {
                    let b = fld.byte(fld.cur);
                    fld.value.insert(b, c);
                    fld.cur += 1;
                }
                (KeyCode::Enter, _) => match app
                    .apply_form(&form)
                    .and_then(|(c, s)| App::validate(&c).map(|_| (c, s)))
                {
                    Ok((c, s)) => {
                        app.cfg = c;
                        app.dirty[s] = true;
                        app.refresh();
                        app.status = "applied (w to save)".into();
                        return Flow::Go;
                    }
                    Err(e) => form.error = Some(format!("{e:#}").replace('\n', " · ")),
                },
                _ => {}
            }
            app.mode = Mode::Form(form);
        }
        Mode::Normal => {
            app.status.clear();
            if k.code == KeyCode::Char('s') && k.modifiers.contains(KeyModifiers::CONTROL) {
                app.ask_ai();
                return Flow::Go;
            }
            // map modifiers / mode: from either pane (no list key uses these)
            let toggle =
                |m: &mut Option<Side>| *m = if m.is_some() { None } else { Some(Side::Any) };
            match k.code {
                KeyCode::Char('c') => {
                    return {
                        toggle(&mut app.map_mods.cmd);
                        Flow::Go
                    }
                }
                KeyCode::Char('o') => {
                    return {
                        toggle(&mut app.map_mods.alt);
                        Flow::Go
                    }
                }
                KeyCode::Char('t') => {
                    return {
                        toggle(&mut app.map_mods.ctrl);
                        Flow::Go
                    }
                }
                KeyCode::Char('s') => {
                    return {
                        toggle(&mut app.map_mods.shift);
                        Flow::Go
                    }
                }
                KeyCode::Char('H') => {
                    app.map_mods = keys::parse("hyper+a").map(|c| c.mods).unwrap_or_default();
                    return Flow::Go;
                }
                KeyCode::Char('n') => {
                    app.map_mods = Mods::default();
                    return Flow::Go;
                }
                KeyCode::Char('M') => {
                    let ms = app.modes();
                    let i = ms.iter().position(|m| *m == app.map_mode).unwrap_or(0);
                    app.map_mode = ms[(i + 1) % ms.len()].clone();
                    return Flow::Go;
                }
                _ => {}
            }
            if app.focus == Focus::Map {
                let mut global = false;
                let (r, c) = app.map_cursor;
                match k.code {
                    KeyCode::Tab | KeyCode::Esc => app.focus = Focus::List,
                    KeyCode::Left | KeyCode::Char('h') => app.map_cursor.1 = c.saturating_sub(1),
                    KeyCode::Right | KeyCode::Char('l') => {
                        app.map_cursor.1 = (c + 1).min(ROWS[r].len() - 1)
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        app.map_cursor.0 = r.saturating_sub(1);
                        app.map_cursor.1 = c.min(ROWS[app.map_cursor.0].len() - 1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        app.map_cursor.0 = (r + 1).min(ROWS.len() - 1);
                        app.map_cursor.1 = c.min(ROWS[app.map_cursor.0].len() - 1);
                    }
                    KeyCode::Enter => {
                        let key = Combo {
                            mods: app.map_mods,
                            key: app.map_key().to_string(),
                        };
                        let spec = key.to_string();
                        // edit the binding there, or bind the free key
                        let hit = app.entries.iter().find(|e| {
                            e.src != Src::Karabiner
                                && keys::parse(&e.key).is_ok_and(|c| c.overlaps(&key))
                                && e.mode == app.map_mode
                        });
                        match hit.and_then(|e| app.form_for(e.src)) {
                            Some(form) => app.mode = Mode::Form(form),
                            None if app.users(app.map_key()).is_empty() => {
                                app.mode = Mode::PickTarget(Some(spec))
                            }
                            None => app.status =
                                "taken by a Karabiner rule or a key range; edit it from the list"
                                    .into(),
                        }
                    }
                    KeyCode::Char('q') => return quit(app),
                    KeyCode::Char('?') => app.mode = Mode::Help,
                    // save / build / add / search / filter work from the map too
                    KeyCode::Char('w' | 'b' | 'a' | '/' | 'f') => global = true,
                    _ => {}
                }
                if !global {
                    return Flow::Go;
                }
            }
            let n = app.visible().len();
            let i = app.table.selected().unwrap_or(0);
            match k.code {
                KeyCode::Char('q') => return quit(app),
                KeyCode::Char('j') | KeyCode::Down if n > 0 => {
                    app.table.select(Some((i + 1).min(n - 1)))
                }
                KeyCode::Char('k') | KeyCode::Up => app.table.select(Some(i.saturating_sub(1))),
                KeyCode::Char('g') | KeyCode::Home => app.table.select(Some(0)),
                KeyCode::Char('G') | KeyCode::End if n > 0 => app.table.select(Some(n - 1)),
                KeyCode::PageDown if n > 0 => app.table.select(Some((i + 20).min(n - 1))),
                KeyCode::PageUp => app.table.select(Some(i.saturating_sub(20))),
                KeyCode::Char('/') => {
                    app.search.clear();
                    app.mode = Mode::Search;
                }
                KeyCode::Esc => {
                    app.search.clear();
                    if app.ai.take().is_some() {
                        app.table.select(Some(0));
                    }
                }
                KeyCode::Char('f') => {
                    app.tool_filter = (app.tool_filter + 1) % 5;
                    app.table.select(Some(0));
                }
                KeyCode::Tab => app.focus = Focus::Map,
                KeyCode::Char('e') | KeyCode::Enter => match app.selected().map(|e| e.src) {
                    Some(Src::Karabiner) => {
                        app.status = "Karabiner rules are edited in karabiner.yaml".into()
                    }
                    Some(src) => app.mode = Mode::Form(app.form_for(src).expect("editable")),
                    None => {}
                },
                KeyCode::Char('a') => app.mode = Mode::PickTarget(None),
                KeyCode::Char('d') => match app.selected().map(|e| e.src) {
                    Some(Src::Karabiner) => {
                        app.status = "Karabiner rules are edited in karabiner.yaml".into()
                    }
                    Some(_) => app.mode = Mode::ConfirmDelete,
                    None => {}
                },
                KeyCode::Char('w') => {
                    app.status = match app.save() {
                        Ok(m) => m,
                        Err(e) => format!("not saved: {}", format!("{e:#}").replace('\n', " · ")),
                    }
                }
                KeyCode::Char('b') => match app.save() {
                    Ok(_) => return Flow::Build,
                    Err(e) => {
                        app.status = format!("not saved: {}", format!("{e:#}").replace('\n', " · "))
                    }
                },
                KeyCode::Char('?') => app.mode = Mode::Help,
                _ => {}
            }
        }
    }
    Flow::Go
}

fn quit(app: &mut App) -> Flow {
    if app.is_dirty() {
        app.mode = Mode::ConfirmQuit;
        Flow::Go
    } else {
        Flow::Quit
    }
}

pub fn run(cfg_path: &Path) -> Result<()> {
    let enhanced = terminal::supports_keyboard_enhancement().unwrap_or(false);
    let mut app = App::new(cfg_path, enhanced)?;
    let mut term = ratatui::init();
    let res = event_loop(&mut term, &mut app);
    let _ = execute!(std::io::stdout(), PopKeyboardEnhancementFlags);
    ratatui::restore();
    res
}

fn event_loop(term: &mut DefaultTerminal, app: &mut App) -> Result<()> {
    loop {
        term.draw(|f| draw(f, app))?;
        // poll while an aichat reply is pending so it shows without a key press
        while app.ai_rx.is_some() && !event::poll(Duration::from_millis(100))? {
            if app.poll_ai() {
                term.draw(|f| draw(f, app))?;
            }
        }
        let Event::Key(k) = event::read()? else {
            continue;
        };
        if k.kind != KeyEventKind::Press {
            continue;
        }
        match on_key(app, k) {
            Flow::Go => {}
            Flow::Quit => return Ok(()),
            Flow::Build => {
                ratatui::restore();
                println!();
                if let Err(e) = crate::build(&app.cfg_path, false, &[]) {
                    println!("build failed: {e:#}");
                }
                println!("\npress Enter to go back");
                let mut s = String::new();
                std::io::stdin().read_line(&mut s)?;
                *term = ratatui::init();
                app.status = "built".into();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kev(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, m)
    }

    #[test]
    fn records_keys() {
        let sup = KeyModifiers::SUPER;
        assert_eq!(
            spec_of(&kev(KeyCode::Char('h'), sup)).as_deref(),
            Some("cmd+h")
        );
        let hyper =
            KeyModifiers::SUPER | KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT;
        assert_eq!(
            spec_of(&kev(KeyCode::Char('T'), hyper)).as_deref(),
            Some("hyper+t")
        );
        assert_eq!(
            spec_of(&kev(
                KeyCode::Char('<'),
                KeyModifiers::SHIFT | KeyModifiers::CONTROL
            ))
            .as_deref(),
            Some("ctrl+shift+comma")
        );
        assert_eq!(
            spec_of(&kev(KeyCode::Backspace, KeyModifiers::CONTROL)).as_deref(),
            Some("ctrl+backspace")
        );
        assert_eq!(
            spec_of(&kev(KeyCode::F(5), KeyModifiers::NONE)).as_deref(),
            Some("f5")
        );
        assert_eq!(
            spec_of(&kev(
                KeyCode::Modifier(event::ModifierKeyCode::LeftShift),
                KeyModifiers::SHIFT
            )),
            None
        );
    }

    fn temp_cfg() -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("hk-tui-{}-{}", std::process::id(), rand_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let main = dir.join("hotkeys.yaml");
        std::fs::write(
            &main,
            "# overview\ninclude:\n  skhd: skhd.yaml\n  hammerspoon: hs.yaml\n",
        )
        .unwrap();
        std::fs::write(dir.join("skhd.yaml"), "# skhd doc\ntarget_path: /tmp/x\ngroups:\n  - name: apps\n    binds:\n      - { key: hyper+t, run: echo t }\n").unwrap();
        std::fs::write(dir.join("hs.yaml"), "# hs doc\nremaps: []\n").unwrap();
        (dir, main)
    }

    fn rand_id() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    }

    #[test]
    fn edit_add_delete_save_roundtrip() {
        let (dir, main) = temp_cfg();
        let mut app = App::new(&main, false).unwrap();
        assert_eq!(app.entries.len(), 1);

        // edit hyper+t -> hyper+y
        let mut f = app.form_for(Src::Skhd(0, 0)).unwrap();
        f.fields[1].value = "hyper+y".into();
        let (c, s) = app.apply_form(&f).unwrap();
        app.cfg = c;
        app.dirty[s] = true;

        // add a remap and a bind in a new group
        let mut r = app.new_form(Tgt::HsRemap, "ctrl+h");
        r.fields[1].value = "backspace".into();
        let (c, s) = app.apply_form(&r).unwrap();
        app.cfg = c;
        app.dirty[s] = true;
        let mut b = app.new_form(Tgt::Skhd, "hyper+u");
        b.fields[0].value = "new group".into();
        b.fields[3].value = "echo u".into();
        let (c, s) = app.apply_form(&b).unwrap();
        app.cfg = c;
        app.dirty[s] = true;

        // a clash is refused before it ever reaches the config
        let mut clash = app.new_form(Tgt::Skhd, "hyper+y");
        clash.fields[3].value = "echo dup".into();
        let bad = app.apply_form(&clash).and_then(|(c, _)| App::validate(&c));
        assert!(bad.is_err());

        app.refresh();
        app.save().unwrap();
        let back = config::load(&main).unwrap();
        assert_eq!(back.skhd.groups.len(), 2);
        assert_eq!(back.skhd.groups[0].binds[0].key, "hyper+y");
        assert_eq!(back.hammerspoon.remaps[0].to, "backspace");
        let skhd = std::fs::read_to_string(dir.join("skhd.yaml")).unwrap();
        assert!(
            skhd.starts_with("# skhd doc\ntarget_path: /tmp/x\n"),
            "{skhd}"
        );

        // delete everything in hammerspoon -> `remaps: []` again
        app.delete(Src::HsRemap(0));
        app.save().unwrap();
        let hs = std::fs::read_to_string(dir.join("hs.yaml")).unwrap();
        assert!(hs.contains("remaps: []"), "{hs}");
        assert_eq!(config::load(&main).unwrap().hammerspoon.remaps.len(), 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn renders_live_config() {
        // the real config, read-only: proves draw() copes with it
        let main = crate::config::expand("~/.config/hotkeys/hotkeys.yaml");
        if !main.exists() {
            return;
        }
        let mut app = App::new(&main, true).unwrap();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(170, 40)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        app.focus = Focus::Map;
        term.draw(|f| draw(f, &mut app)).unwrap();
        let screen: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            screen.contains("bindings") && screen.contains("map: hyper"),
            "{screen}"
        );
        let users = |k| app.users(k).into_iter().map(|(t, _)| t).collect::<Vec<_>>();
        assert_eq!(users("t"), ["skhd"]);
        assert_eq!(users("comma"), ["karabiner"]);
        assert!(users("q").is_empty(), "hyper+q should be free");
        if std::env::var_os("HK_SHOW").is_some() {
            for line in screen.as_bytes().chunks(170) {
                println!("{}", String::from_utf8_lossy(line));
            }
        }
    }

    #[test]
    fn form_text_cursor_moves_and_edits() {
        let (dir, main) = temp_cfg();
        let mut app = App::new(&main, false).unwrap();
        let mut f = app.new_form(Tgt::HsRemap, "");
        f.focus = 1;
        f.fields[1].set("bckspace".into());
        f.vi = false;
        app.mode = Mode::Form(f);
        let k = |app: &mut App, c| {
            on_key(app, kev(c, KeyModifiers::NONE));
        };
        for _ in 0..7 {
            k(&mut app, KeyCode::Left);
        }
        k(&mut app, KeyCode::Char('a'));
        k(&mut app, KeyCode::End);
        k(&mut app, KeyCode::Backspace);
        k(&mut app, KeyCode::Home);
        k(&mut app, KeyCode::Delete);
        k(&mut app, KeyCode::Right);
        k(&mut app, KeyCode::Right);
        let Mode::Form(f) = &app.mode else { panic!() };
        assert_eq!(f.fields[1].value, "ackspac");
        assert_eq!(f.fields[1].cur, 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn form_vim_normal_mode() {
        let (dir, main) = temp_cfg();
        let mut app = App::new(&main, false).unwrap();
        let mut f = app.new_form(Tgt::HsRemap, "");
        f.focus = 1;
        f.fields[1].set("cmd+shift+left".into());
        app.mode = Mode::Form(f);
        let keys = |app: &mut App, ks: &str| {
            for c in ks.chars() {
                let code = if c == '\x1b' {
                    KeyCode::Esc
                } else {
                    KeyCode::Char(c)
                };
                on_key(app, kev(code, KeyModifiers::NONE));
            }
        };
        let val = |app: &App| match &app.mode {
            Mode::Form(f) => (f.fields[1].value.clone(), f.fields[1].cur, f.vi),
            _ => panic!("form closed"),
        };
        let f = app.form_for(Src::Skhd(0, 0)).unwrap();
        assert!(f.vi, "forms open in normal mode");
        keys(&mut app, "0wwdw"); // to "shift", delete it
        assert_eq!(val(&app), ("cmd++left".into(), 4, true));
        keys(&mut app, "x$");
        assert_eq!(val(&app), ("cmd+left".into(), 7, true));
        keys(&mut app, "bcwright\x1b");
        assert_eq!(val(&app), ("cmd+right".into(), 8, true));
        keys(&mut app, "0cwalt\x1bAx\x1b");
        assert_eq!(val(&app), ("alt+rightx".into(), 9, true));
        keys(&mut app, "x");
        assert_eq!(val(&app), ("alt+right".into(), 8, true));
        keys(&mut app, "X");
        assert_eq!(val(&app), ("alt+rigt".into(), 7, true));
        keys(&mut app, "dd");
        assert_eq!(val(&app), ("".into(), 0, true));
        keys(&mut app, "\x1b"); // Esc in normal cancels
        assert!(matches!(app.mode, Mode::Normal));
        app.mode = Mode::Form(app.form_for(Src::Skhd(0, 0)).unwrap());
        keys(&mut app, "jAq"); // q in insert is text
        assert!(val(&app).0.ends_with('q'));
        keys(&mut app, "\x1bq"); // q in normal closes
        assert!(matches!(app.mode, Mode::Normal));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ai_only_on_ctrl_s() {
        let (dir, main) = temp_cfg();
        let mut app = App::new(&main, false).unwrap();
        let ctrl_s = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
        // empty search: Ctrl-S asks nothing, and never toggles shift on the map
        let mods = app.map_mods;
        on_key(&mut app, ctrl_s);
        assert!(app.ai_rx.is_none());
        assert!(app.map_mods == mods);
        // typing a search (and Enter) stays a plain substring filter
        on_key(&mut app, kev(KeyCode::Char('/'), KeyModifiers::NONE));
        for c in "terminal".chars() {
            on_key(&mut app, kev(KeyCode::Char(c), KeyModifiers::NONE));
        }
        assert!(matches!(app.mode, Mode::Search));
        on_key(&mut app, kev(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.ai_rx.is_none() && app.ai.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn map_mods_from_list_pane() {
        let (dir, main) = temp_cfg();
        let mut app = App::new(&main, false).unwrap();
        assert!(app.focus == Focus::List);
        for c in ['n', 'c', 's'] {
            on_key(
                &mut app,
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
            );
        }
        assert_eq!(
            Combo {
                mods: app.map_mods,
                key: "a".into()
            }
            .to_string(),
            "cmd+shift+a"
        );
        on_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('H'), KeyModifiers::NONE),
        );
        assert!(app.map_mods.is_hyper());
        // hjkl move on the map
        app.focus = Focus::Map;
        app.map_cursor = (3, 0); // a
        for c in ['l', 'l', 'k', 'h', 'j'] {
            on_key(
                &mut app,
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
            );
        }
        assert_eq!(app.map_key(), "s");
        assert!(
            app.map_mods.is_hyper(),
            "h in the map moves, it doesn't change mods"
        );
        assert_eq!(
            app.users("t"),
            vec![("skhd", "run: echo t (apps)".to_string())]
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
