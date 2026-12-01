mod ai;
mod alfred;
mod apps;
mod banner;
mod braces;
mod config;
mod files;
mod hammerspoon;
mod import;
mod karabiner;
mod kbimport;
mod kbrules;
mod keys;
mod skhd;
mod tidy;
mod tui;
mod yamledit;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use config::{expand, Resolved, Target};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Parser)]
#[command(
    version,
    about = "One hotkeys.yaml -> skhd, Karabiner-Elements, Hammerspoon"
)]
struct Cli {
    /// Config file [env: HOTKEYS_CONFIG] [default: ~/.config/hotkeys/hotkeys.yaml]
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate and write every target (default)
    Build {
        /// Print what would change, write nothing
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Only these targets
        #[arg(long, value_delimiter = ',')]
        only: Vec<Target>,
    },
    /// Unified diff of generated vs. current files
    Diff {
        #[arg(long, value_delimiter = ',')]
        only: Vec<Target>,
    },
    /// Validate config and report clashes; writes nothing
    Check,
    /// Table of all bindings
    List {
        /// Filter by target
        #[arg(long)]
        via: Option<Target>,
        /// Filter by skhd mode
        #[arg(long)]
        mode: Option<String>,
        /// Substring match on key, group or action
        /// (with --ai: a question in plain words)
        query: Option<String>,
        /// Ask aichat which bindings match QUERY ($HOTKEYS_AI_MODEL picks the model)
        #[arg(long, requires = "query")]
        ai: bool,
    },
    /// Write a hotkeys.yaml from an existing skhdrc (+ Karabiner F-key relays)
    Import {
        #[command(subcommand)]
        what: ImportWhat,
    },
    /// Open the config in $EDITOR, then build
    Edit,
    /// Browse, map and edit bindings in a terminal UI
    Tui,
    /// Write hotkeys.schema.json next to the config and add the
    /// yaml-language-server modeline to it (completion + checks in your editor)
    Schema {
        /// Print the schema instead
        #[arg(long)]
        print: bool,
    },
    /// Move each app's section out of hotkeys.yaml into skhd.yaml,
    /// karabiner.yaml, hammerspoon.yaml (same config, checked before writing)
    Split {
        /// Print the files instead of writing them
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Rewrite skhd.groups / karabiner.rules in short form (ranges, then:,
    /// rule defaults); writes only if every binding and rule stays the same
    Tidy {
        /// Print the result instead of writing it
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Convert Karabiner rules between YAML (with shorthands) and JSON
    Convert {
        #[command(subcommand)]
        dir: ConvertDir,
    },
}

#[derive(Subcommand)]
enum ImportWhat {
    /// Write a new hotkeys.yaml from an existing skhdrc (+ Karabiner F-key relays)
    Skhd {
        #[arg(long, default_value = "~/.config/skhd/skhdrc")]
        skhd: String,
        #[arg(long, default_value = "~/.config/karabiner/karabiner.json")]
        karabiner: String,
        /// Write here instead of stdout
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Overwrite --out if it exists
        #[arg(long)]
        force: bool,
    },
    /// Write alfred.yaml from the hotkeys set in Alfred's workflows and add
    /// it to `include:`
    Alfred {
        /// Print instead of writing
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Add Karabiner rules to hotkeys.yaml from the web, a file, or (no SOURCE)
    /// the local karabiner.json, which also brings over its profile settings
    Karabiner {
        /// gallery id (emacs_key_bindings), gallery/JSON URL, karabiner:// import link, or file
        source: Option<String>,
        /// Only print the rules in SOURCE, numbered
        #[arg(long)]
        list: bool,
        /// Only these rules (numbers from --list), e.g. --pick 1,3
        #[arg(long, value_delimiter = ',')]
        pick: Vec<usize>,
        /// Only rules whose description contains this
        #[arg(long)]
        rule: Option<String>,
        /// Print the resulting hotkeys.yaml instead of writing it
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum ConvertDir {
    /// YAML rules -> Karabiner JSON ({title, rules}, the complex_modifications asset format)
    ToJson {
        /// YAML with `rules:`, `karabiner.rules`, or a bare list [default: the config's karabiner.rules]
        file: Option<PathBuf>,
    },
    /// Karabiner JSON -> YAML, ready to paste under `karabiner:`
    ToYaml {
        /// karabiner.json (unmanaged rules of the profile), an asset file with `rules`, or a list
        /// [default: karabiner.target_path]
        file: Option<PathBuf>,
        /// Only rules whose description contains this
        #[arg(long)]
        only: Option<String>,
    },
}

impl clap::ValueEnum for Target {
    fn value_variants<'a>() -> &'a [Self] {
        &[
            Target::Skhd,
            Target::Karabiner,
            Target::Hammerspoon,
            Target::Alfred,
        ]
    }
    fn to_possible_value(&self) -> Option<clap::builder::PossibleValue> {
        Some(clap::builder::PossibleValue::new(match self {
            Target::Skhd => "skhd",
            Target::Karabiner => "karabiner",
            Target::Hammerspoon => "hammerspoon",
            Target::Alfred => "alfred",
        }))
    }
}

fn config_path(cli: &Cli) -> PathBuf {
    cli.config
        .clone()
        .or_else(|| std::env::var_os("HOTKEYS_CONFIG").map(PathBuf::from))
        .unwrap_or_else(|| {
            let yaml = expand("~/.config/hotkeys/hotkeys.yaml");
            let yml = yaml.with_extension("yml");
            if !yaml.exists() && yml.exists() {
                yml
            } else {
                yaml
            }
        })
}

/// A generated file and where it goes.
struct Output {
    target: Target,
    path: PathBuf,
    new: String,
    old: Option<String>,
}

fn tilde(p: &Path) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match p.strip_prefix(&home) {
        Ok(r) if !home.is_empty() => format!("~/{}", r.display()),
        _ => p.display().to_string(),
    }
}

fn read_opt(p: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(p) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", p.display())),
    }
}

/// Some(edited by hand?) if a generated file of ours, None if not ours.
fn ours(c: &str, old_header: &str, text: &str) -> Option<bool> {
    banner::edited(c, text).or_else(|| text.starts_with(old_header).then_some(false))
}

fn edited_warning(path: &Path, src: &str) -> String {
    format!(
        "{} was edited by hand since the last build; `hotkeys build` overwrites those edits (keeping the old file as .hotkeys-bak). Make them in {src} instead.",
        tilde(path)
    )
}

/// Unconditional combos each karabiner.rules entry grabs.
fn yaml_rule_claims(cfg: &config::Config) -> Result<Vec<(String, keys::Combo)>> {
    let expanded: Vec<serde_json::Value> = cfg
        .karabiner
        .rules
        .iter()
        .enumerate()
        .map(|(i, y)| kbrules::expand_rule(y, "").with_context(|| format!("karabiner.rules[{i}]")))
        .collect::<Result<_>>()?;
    Ok(karabiner::claims(&expanded))
}

/// One key, two owners anywhere in hotkeys.yaml = error. Bindings among
/// themselves are checked in config::resolve; this adds karabiner.rules
/// against bindings and against each other. Karabiner sees keys first, so
/// a clash means the other side would silently never fire.
fn check_key_conflicts(cfg: &config::Config, r: &Resolved) -> Result<()> {
    let claims = yaml_rule_claims(cfg)?;
    let mut errs = vec![];
    for (i, (da, ca)) in claims.iter().enumerate() {
        for (db, cb) in &claims[i + 1..] {
            if ca.overlaps(cb) {
                errs.push(format!(
                    "karabiner.rules \"{da}\" and \"{db}\" both grab `{ca}`"
                ));
            }
        }
        for b in r.bindings.iter().filter(|b| b.combo.overlaps(ca)) {
            errs.push(format!(
                "karabiner.rules \"{da}\" grabs `{ca}`, also {}: Karabiner fires first, so the other never would",
                b.label()
            ));
        }
    }
    // Alfred hotkeys: against everything above and each other
    let mut alf: Vec<(String, keys::Combo)> = vec![];
    for h in cfg.alfred.hotkeys.iter().filter(|h| !h.off) {
        let c = keys::parse(&h.key).with_context(|| format!("alfred.hotkeys `{}`", h.workflow))?;
        alfred::check_combo(&c).with_context(|| format!("alfred.hotkeys `{}`", h.workflow))?;
        let who = format!("alfred `{}`", h.workflow);
        for (w, o) in &alf {
            if o.overlaps(&c) {
                errs.push(format!("{who} and {w} both use `{c}`"));
            }
        }
        for b in r.bindings.iter().filter(|b| b.combo.overlaps(&c)) {
            errs.push(format!("{who} uses `{c}`, also {}", b.label()));
        }
        for (d, _) in claims.iter().filter(|(_, k)| k.overlaps(&c)) {
            errs.push(format!(
                "{who} uses `{c}`, also karabiner.rules \"{d}\" (Karabiner fires first)"
            ));
        }
        alf.push((who, c));
    }
    if !errs.is_empty() {
        bail!("key conflicts (nothing written):\n  {}", errs.join("\n  "));
    }
    Ok(())
}

/// Everything a build would do.
struct Gen {
    outs: Vec<Output>,
    r: Resolved,
    warnings: Vec<String>,
    /// Alfred hotkeys to set via alf, and the config to run alf with
    alfred: Vec<alfred::Change>,
    alfred_cfg: alfred::AlfredCfg,
}

impl Gen {
    fn summary(&self) -> String {
        let n = self.alfred_cfg.hotkeys.iter().filter(|h| !h.off).count();
        if n > 0 {
            format!("{}, alfred {n}", summary(&self.r))
        } else {
            summary(&self.r)
        }
    }
}

fn generate(cfg_path: &Path, only: &[Target]) -> Result<Gen> {
    let cfg = config::load(cfg_path)?;
    let r = config::resolve(&cfg)?;
    check_key_conflicts(&cfg, &r)?;
    let mut warnings = r.warnings.clone();
    for p in files::unlisted(cfg_path) {
        warnings.push(format!(
            "{} is not in `include:` of {}, so it's ignored",
            tilde(&p),
            tilde(cfg_path)
        ));
    }
    let src = |app: &str| tilde(&files::locate(cfg_path, app).path);
    let want = |t| only.is_empty() || only.contains(&t);
    let mut outs = vec![];

    if want(Target::Skhd) {
        let path = expand(&cfg.skhd.target_path);
        let old = read_opt(&path)?;
        if let Some(o) = &old {
            match ours("#", skhd::OLD_HEADER, o) {
                None => warnings.push(format!(
                    "{} was hand-written; build replaces it (backup: .hotkeys-bak). Run `hotkeys import skhd` first if you haven't.",
                    tilde(&path)
                )),
                Some(true) => warnings.push(edited_warning(&path, &src("skhd"))),
                Some(false) => {}
            }
        }
        outs.push(Output {
            target: Target::Skhd,
            new: skhd::render(&cfg, &r, &src("skhd"))?,
            path,
            old,
        });
    }

    if want(Target::Karabiner) {
        let path = expand(&cfg.karabiner.target_path);
        match read_opt(&path)? {
            Some(cur) => {
                let prof = cfg.karabiner.profile.as_deref();
                let pp = karabiner::path_prefix(&cfg.karabiner.paths);
                let ours = karabiner::rules(&r, &cfg.karabiner.rules, &pp, &src("karabiner"))?;
                // a karabiner.rules entry replaces Karabiner's own rule of the same name
                let foreign: Vec<_> = karabiner::foreign_rules(&cur, prof)?
                    .into_iter()
                    .filter(|f| {
                        !cfg.karabiner
                            .rules
                            .iter()
                            .any(|y| y["description"] == f["description"])
                    })
                    .collect();
                // hand-made Karabiner rules aren't ours to fix: warn only
                let yaml_claims = yaml_rule_claims(&cfg)?;
                for (d, combo) in karabiner::claims(&foreign) {
                    let mut also: Vec<String> = r
                        .bindings
                        .iter()
                        .filter(|b| b.combo.overlaps(&combo))
                        .map(|b| b.label())
                        .collect();
                    also.extend(
                        yaml_claims
                            .iter()
                            .filter(|(_, c)| c.overlaps(&combo))
                            .map(|(y, _)| format!("karabiner.rules \"{y}\"")),
                    );
                    for a in also {
                        warnings.push(format!(
                            "Karabiner rule \"{d}\" (not in hotkeys.yaml) grabs `{combo}`, also {a}"
                        ));
                    }
                }
                karabiner::lint(&ours)?;
                let new = karabiner::merge(&cur, ours, karabiner::settings(&cfg.karabiner)?, prof)?;
                outs.push(Output {
                    target: Target::Karabiner,
                    path,
                    new,
                    old: Some(cur),
                });
            }
            None => {
                if r.bindings.iter().any(|b| b.target == Target::Karabiner)
                    || !cfg.karabiner.rules.is_empty()
                {
                    bail!(
                        "{} not found; open Karabiner-Elements once to create it",
                        tilde(&path)
                    );
                }
            }
        }
    }

    if want(Target::Hammerspoon) {
        let path = expand(&cfg.hammerspoon.target_path);
        let old = read_opt(&path)?;
        if hammerspoon::has_bindings(&r) || old.is_some() {
            if let Some(o) = &old {
                match ours("--", hammerspoon::OLD_HEADER, o) {
                    None => bail!(
                        "{} exists and wasn't generated by hotkeys; set hammerspoon.target_path elsewhere",
                        tilde(&path)
                    ),
                    Some(true) => warnings.push(edited_warning(&path, &src("hammerspoon"))),
                    Some(false) => {}
                }
            }
            let module = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("hotkeys")
                .to_string();
            let init = path.with_file_name("init.lua");
            let required = read_opt(&init)?.is_some_and(|s| {
                s.contains(&format!("require(\"{module}\")"))
                    || s.contains(&format!("require('{module}')"))
            });
            if !required && hammerspoon::has_bindings(&r) {
                warnings.push(format!(
                    "add to {}:  hotkeys = require(\"{module}\")",
                    tilde(&init)
                ));
            }
            outs.push(Output {
                target: Target::Hammerspoon,
                new: hammerspoon::render(&r, &src("hammerspoon"))?,
                path,
                old,
            });
        }
    }
    let mut alfred_changes = vec![];
    if want(Target::Alfred) && !cfg.alfred.hotkeys.is_empty() {
        let (changes, ws) = alfred::plan(&cfg.alfred)?;
        warnings.extend(ws);
        alfred_changes = changes;
    }
    Ok(Gen {
        outs,
        r,
        warnings,
        alfred: alfred_changes,
        alfred_cfg: cfg.alfred.clone(),
    })
}

fn print_warnings(ws: &[String]) {
    for w in ws {
        eprintln!("warning: {w}");
    }
}

/// Write through symlinks, atomically, keeping one backup.
fn write(o: &Output) -> Result<()> {
    let real = std::fs::canonicalize(&o.path).unwrap_or_else(|_| o.path.clone());
    if let Some(dir) = real.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if o.old.is_some() {
        let mut bak = real.clone().into_os_string();
        bak.push(".hotkeys-bak");
        std::fs::copy(&real, &bak).with_context(|| format!("backing up {}", real.display()))?;
    }
    let mut tmp = real.clone().into_os_string();
    tmp.push(".hotkeys-tmp");
    std::fs::write(&tmp, &o.new)?;
    std::fs::rename(&tmp, &real).with_context(|| format!("writing {}", real.display()))?;
    Ok(())
}

fn diff(o: &Output, color: bool) -> Result<String> {
    let dir = std::env::temp_dir().join(format!("hotkeys-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let a = dir.join("old");
    let b = dir.join("new");
    std::fs::write(&a, o.old.as_deref().unwrap_or(""))?;
    std::fs::write(&b, &o.new)?;
    let name = tilde(&o.path);
    let mut c = Command::new("git");
    c.args(["diff", "--no-index", "--no-prefix"]);
    c.arg(if color {
        "--color=always"
    } else {
        "--color=never"
    });
    c.arg(&a).arg(&b);
    let out = c.output().context("running git diff")?;
    std::fs::remove_dir_all(&dir).ok();
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    // git prints the temp paths with or without their leading "/"
    for (p, label) in [(&a, "current"), (&b, "generated")] {
        let full = p.display().to_string();
        let to = format!("{name} ({label})");
        text = text
            .replace(&full, &to)
            .replace(full.trim_start_matches('/'), &to);
    }
    Ok(text)
}

fn summary(r: &Resolved) -> String {
    let n = |t| r.bindings.iter().filter(|b| b.target == t).count();
    format!(
        "{} bindings: skhd {}, karabiner {}, hammerspoon {}",
        r.bindings.len(),
        n(Target::Skhd),
        n(Target::Karabiner),
        n(Target::Hammerspoon)
    )
}

pub const SCHEMA: &str = include_str!("schema.json");

/// (file name, schema text) for the main file and each app's own file.
fn schemas() -> Result<Vec<(String, String)>> {
    let mut out = vec![("hotkeys.schema.json".to_string(), SCHEMA.to_string())];
    let full: serde_json::Value = serde_json::from_str(SCHEMA)?;
    for app in files::APPS {
        // same definitions, root = that app's section
        let mut v = serde_json::json!({
            "$schema": full["$schema"],
            "title": format!("{app}.yaml"),
            "$ref": format!("#/definitions/{app}"),
            "definitions": full["definitions"],
        });
        v["description"] = full["description"].clone();
        out.push((
            format!("{app}.schema.json"),
            serde_json::to_string_pretty(&v)? + "\n",
        ));
    }
    Ok(out)
}

/// Write every schema; add the modeline to each config file lacking one.
fn write_schemas(cfg: &Path, quiet: bool) -> Result<()> {
    for (name, text) in schemas()? {
        let p = cfg.with_file_name(&name);
        if read_opt(&p)?.as_deref() != Some(text.as_str()) {
            std::fs::write(&p, text)?;
            if !quiet {
                eprintln!("wrote {}", tilde(&p));
            }
        }
    }
    for f in files::all(cfg) {
        let stem = f
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("hotkeys")
            .to_string();
        let ml = import::modeline(&stem);
        let text = std::fs::read_to_string(&f)?;
        if !text.starts_with("# yaml-language-server:") {
            std::fs::write(&f, format!("{ml}{text}"))?;
            eprintln!("added the yaml-language-server modeline to {}", tilde(&f));
        }
    }
    Ok(())
}

fn build(cfg: &Path, dry_run: bool, only: &[Target]) -> Result<()> {
    // keep schemas in step with this binary, once they're in use
    if !dry_run && cfg.with_file_name("hotkeys.schema.json").exists() {
        write_schemas(cfg, true)?;
    }
    let g = generate(cfg, only)?;
    print_warnings(&g.warnings);
    for o in &g.outs {
        let status = match &o.old {
            Some(old) if *old == o.new => "unchanged",
            Some(_) => "updated",
            None => "created",
        };
        if status != "unchanged" && !dry_run {
            write(o)?;
        }
        let verb = if dry_run && status != "unchanged" {
            format!("would be {status}")
        } else {
            status.to_string()
        };
        println!("{:<12} {} {}", o.target, tilde(&o.path), verb);
    }
    for c in &g.alfred {
        if !dry_run {
            alfred::apply(&g.alfred_cfg, c)?;
        }
        println!(
            "{:<12} {} slot {}: {} -> {}{}",
            "alfred",
            c.workflow,
            &c.slot_uid[..8.min(c.slot_uid.len())],
            c.from.as_deref().unwrap_or("-"),
            c.to,
            if dry_run { " (would set)" } else { "" }
        );
    }
    println!("{}", g.summary());
    Ok(())
}

fn list(
    cfg: &Path,
    via: Option<Target>,
    mode: Option<String>,
    query: Option<String>,
    ai: bool,
) -> Result<()> {
    let c = config::load(cfg)?;
    let r = config::resolve(&c)?;
    let alfred_rows = c.alfred.hotkeys.iter().filter(|h| !h.off).map(|h| {
        [
            h.key.clone(),
            "default".into(),
            "alfred".into(),
            "alfred hotkeys".into(),
            format!(
                "workflow {}{}",
                h.workflow,
                h.desc
                    .as_ref()
                    .map(|d| format!(": {d}"))
                    .unwrap_or_default()
            ),
        ]
    });
    let mut rows: Vec<[String; 5]> = r
        .bindings
        .iter()
        .filter(|b| via.is_none_or(|v| b.target == v))
        .filter(|b| mode.as_ref().is_none_or(|m| &b.mode == m))
        .map(|b| {
            let mut key = b.combo.to_string();
            if !b.apps.is_empty() {
                let pre = if b.unless_apps { "except " } else { "" };
                key = format!("{key} [{pre}{}]", b.apps.join(","));
            }
            let tgt = b.target.to_string();
            let mut act = b.action.to_string();
            if act.chars().count() > 70 {
                act = act.chars().take(69).collect::<String>() + "…";
            }
            [key, b.mode.clone(), tgt, b.group.clone(), act]
        })
        .chain(alfred_rows.filter(|_| {
            via.is_none_or(|v| v == Target::Alfred) && mode.as_ref().is_none_or(|m| m == "default")
        }))
        .filter(|row| {
            ai || query.as_ref().is_none_or(|q| {
                row.iter()
                    .any(|c| c.to_lowercase().contains(&q.to_lowercase()))
            })
        })
        .collect();
    let mut answer = None;
    if ai {
        let q = query.as_deref().unwrap_or_default();
        // model sees key | tool | mode | group | action, like the TUI
        let cells: Vec<Vec<String>> = rows
            .iter()
            .map(|r| {
                vec![
                    r[0].clone(),
                    r[2].clone(),
                    r[1].clone(),
                    r[3].clone(),
                    r[4].clone(),
                ]
            })
            .collect();
        let a = ai::ask(&cells, q)?;
        rows = a.ids.iter().map(|&i| rows[i].clone()).collect();
        answer = Some(a.text);
    }
    let head = ["KEY", "MODE", "TARGET", "GROUP", "ACTION"].map(String::from);
    let w: Vec<usize> = (0..4)
        .map(|i| {
            rows.iter()
                .chain([&head])
                .map(|r| r[i].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    for r in std::iter::once(&head).chain(rows.iter()) {
        println!(
            "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {}",
            r[0],
            r[1],
            r[2],
            r[3],
            r[4],
            w0 = w[0],
            w1 = w[1],
            w2 = w[2],
            w3 = w[3]
        );
    }
    if let Some(a) = answer.filter(|a| !a.is_empty()) {
        println!("\n{a}");
    }
    Ok(())
}

fn rules_of(v: &serde_json::Value) -> Option<Vec<serde_json::Value>> {
    if let Some(a) = v.as_array() {
        return Some(a.clone());
    }
    v.get("karabiner")
        .and_then(|k| k.get("rules"))
        .or_else(|| v.get("rules"))
        .and_then(|r| r.as_array())
        .cloned()
}

fn convert(cfg_path: &Path, dir: ConvertDir) -> Result<()> {
    match dir {
        ConvertDir::ToJson { file } => {
            let path = file.unwrap_or_else(|| cfg_path.to_path_buf());
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            let v: serde_json::Value = serde_yaml_ng::from_str(&text)
                .with_context(|| format!("parsing {}", path.display()))?;
            let rules = rules_of(&v).unwrap_or_default();
            let pp = match config::load(cfg_path) {
                Ok(c) => karabiner::path_prefix(&c.karabiner.paths),
                Err(_) => String::new(),
            };
            let out: Result<Vec<_>> = rules
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    kbrules::expand_rule(r, &pp).with_context(|| format!("rule #{}", i + 1))
                })
                .collect();
            let doc = serde_json::json!({ "title": "hotkeys", "rules": out? });
            println!("{}", serde_json::to_string_pretty(&doc)?);
        }
        ConvertDir::ToYaml { file, only } => {
            let pp = config::load(cfg_path)
                .map(|c| karabiner::path_prefix(&c.karabiner.paths))
                .unwrap_or_default();
            let (path, prof) = match file {
                Some(f) => (f, None),
                None => {
                    let c = config::load(cfg_path)?;
                    (expand(&c.karabiner.target_path), c.karabiner.profile)
                }
            };
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            let v: serde_json::Value = serde_json::from_str(&text)
                .with_context(|| format!("parsing {}", path.display()))?;
            let rules = if v.get("profiles").is_some() {
                karabiner::foreign_rules(&text, prof.as_deref())?
            } else {
                rules_of(&v)
                    .ok_or_else(|| anyhow::anyhow!("no rules found in {}", path.display()))?
            };
            let rules: Vec<serde_json::Value> = rules
                .iter()
                .filter(|r| {
                    only.as_ref().is_none_or(|o| {
                        r["description"].as_str().unwrap_or("").contains(o.as_str())
                    })
                })
                .map(|r| kbrules::collapse_rule(r, &pp))
                .collect();
            print!(
                "  rules:\n{}",
                kbrules::to_yaml(&serde_json::Value::Array(rules), 4)
            );
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let cfg = config_path(&cli);
    match cli.cmd.unwrap_or(Cmd::Build {
        dry_run: false,
        only: vec![],
    }) {
        Cmd::Build { dry_run, only } => build(&cfg, dry_run, &only),
        Cmd::Diff { only } => {
            let g = generate(&cfg, &only)?;
            print_warnings(&g.warnings);
            let outs = g.outs;
            let color = std::io::IsTerminal::is_terminal(&std::io::stdout());
            let mut any = false;
            for o in outs
                .iter()
                .filter(|o| o.old.as_deref() != Some(o.new.as_str()))
            {
                print!("{}", diff(o, color)?);
                any = true;
            }
            for c in &g.alfred {
                println!(
                    "alfred: {} slot {}: {} -> {}",
                    c.workflow,
                    &c.slot_uid[..8.min(c.slot_uid.len())],
                    c.from.as_deref().unwrap_or("-"),
                    c.to
                );
                any = true;
            }
            if !any {
                eprintln!("no changes");
            }
            Ok(())
        }
        Cmd::Check => {
            let g = generate(&cfg, &[])?;
            print_warnings(&g.warnings);
            println!("ok: {}", g.summary());
            Ok(())
        }
        Cmd::List {
            via,
            mode,
            query,
            ai,
        } => list(&cfg, via, mode, query, ai),
        Cmd::Import {
            what: ImportWhat::Alfred { dry_run },
        } => alfred::import(&cfg, dry_run),
        Cmd::Import {
            what:
                ImportWhat::Karabiner {
                    source,
                    list,
                    pick,
                    rule,
                    dry_run,
                },
        } => kbimport::run(
            &cfg,
            kbimport::Opts {
                source,
                list,
                pick,
                rule,
                dry_run,
            },
        ),
        Cmd::Import {
            what:
                ImportWhat::Skhd {
                    skhd,
                    karabiner,
                    out,
                    force,
                },
        } => {
            let text = std::fs::read_to_string(expand(&skhd))
                .with_context(|| format!("reading {skhd}"))?;
            let bridges = read_opt(&expand(&karabiner))?
                .map(|s| import::karabiner_bridges(&s))
                .unwrap_or_default();
            let mut notes = vec![];
            let yaml_text = import::from_skhd(&text, &bridges, &mut notes)?;
            // must round-trip through our own resolver
            let parsed: config::Config = serde_yaml_ng::from_str(&yaml_text)
                .context("import produced invalid YAML (bug)")?;
            config::resolve(&parsed).context("imported config doesn't resolve")?;
            for n in &notes {
                eprintln!("note: {n}");
            }
            match out {
                Some(p) => {
                    if p.exists() && !force {
                        bail!("{} exists; pass --force to overwrite", p.display());
                    }
                    if let Some(d) = p.parent() {
                        std::fs::create_dir_all(d)?;
                    }
                    std::fs::write(&p, yaml_text)?;
                    eprintln!("wrote {}", tilde(&p));
                }
                None => print!("{yaml_text}"),
            }
            Ok(())
        }
        Cmd::Convert { dir } => convert(&cfg, dir),
        Cmd::Tidy { dry_run } => tidy::run(&cfg, dry_run),
        Cmd::Tui => tui::run(&cfg),
        Cmd::Split { dry_run } => {
            files::split(&cfg, dry_run)?;
            if !dry_run && cfg.with_file_name("hotkeys.schema.json").exists() {
                write_schemas(&cfg, false)?;
            }
            Ok(())
        }
        Cmd::Schema { print } => {
            if print {
                print!("{SCHEMA}");
                return Ok(());
            }
            write_schemas(&cfg, false)
        }
        Cmd::Edit => {
            let editor = std::env::var("VISUAL")
                .or_else(|_| std::env::var("EDITOR"))
                .unwrap_or_else(|_| "vi".into());
            let st = Command::new("sh")
                .arg("-c")
                .arg(format!("{editor} \"$@\""))
                .arg("sh")
                .args(files::all(&cfg))
                .status()?;
            if !st.success() {
                bail!("editor exited with {st}");
            }
            build(&cfg, false, &[])
        }
    }
}
