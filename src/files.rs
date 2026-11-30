//! Config split per app. hotkeys.yaml lists the other files explicitly:
//!
//!   include:
//!     skhd: skhd.yaml               # relative to hotkeys.yaml, or ~/...
//!     karabiner: karabiner.yaml
//!     hammerspoon: hammerspoon.yaml
//!
//! An included file holds that section's body at its top level. A section
//! lives in exactly one place: included, or inline in hotkeys.yaml.

use crate::config::{expand, Config, HsCfg, KarabinerCfg, SkhdCfg};
use anyhow::{bail, Context, Result};
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};

pub const APPS: [&str; 4] = ["karabiner", "hammerspoon", "skhd", "alfred"];

/// Where a section lives. `own`: an included file (body at indent 0).
#[derive(Clone, Debug)]
pub struct Loc {
    pub path: PathBuf,
    pub own: bool,
}

fn resolve_path(cfg: &Path, p: &str) -> PathBuf {
    if p.starts_with("~/") || p.starts_with('/') {
        expand(p)
    } else {
        cfg.with_file_name(p)
    }
}

/// `include:` of hotkeys.yaml text: (app, path).
pub fn includes_in(cfg: &Path, main_text: &str) -> Result<Vec<(String, PathBuf)>> {
    let v: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(main_text).with_context(|| format!("parsing {}", cfg.display()))?;
    let Some(inc) = v.get("include") else {
        return Ok(vec![]);
    };
    let m = inc
        .as_mapping()
        .with_context(|| format!("{}: include must map app -> file", cfg.display()))?;
    let mut out = vec![];
    for (k, f) in m {
        let (Some(app), Some(f)) = (k.as_str(), f.as_str()) else {
            bail!(
                "{}: include entries look like `skhd: skhd.yaml`",
                cfg.display()
            );
        };
        if !APPS.contains(&app) {
            bail!(
                "{}: include `{app}` isn't one of skhd / karabiner / hammerspoon",
                cfg.display()
            );
        }
        out.push((app.to_string(), resolve_path(cfg, f)));
    }
    Ok(out)
}

fn includes(cfg: &Path) -> Vec<(String, PathBuf)> {
    std::fs::read_to_string(cfg)
        .ok()
        .and_then(|t| includes_in(cfg, &t).ok())
        .unwrap_or_default()
}

pub fn app_file(cfg: &Path, app: &str) -> Option<PathBuf> {
    includes(cfg)
        .into_iter()
        .find(|(a, _)| a == app)
        .map(|(_, p)| p)
}

pub fn locate(cfg: &Path, app: &str) -> Loc {
    match app_file(cfg, app) {
        Some(path) => Loc { path, own: true },
        None => Loc {
            path: cfg.to_path_buf(),
            own: false,
        },
    }
}

/// Every config file: main first, then included ones.
pub fn all(cfg: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = cfg
        .exists()
        .then(|| cfg.to_path_buf())
        .into_iter()
        .collect();
    v.extend(
        includes(cfg)
            .into_iter()
            .map(|(_, p)| p)
            .filter(|p| p.exists()),
    );
    v
}

/// <app>.yaml files sitting next to hotkeys.yaml that nothing includes.
pub fn unlisted(cfg: &Path) -> Vec<PathBuf> {
    let inc: Vec<PathBuf> = includes(cfg).into_iter().map(|(_, p)| p).collect();
    APPS.iter()
        .map(|a| cfg.with_file_name(format!("{a}.yaml")))
        .filter(|p| p.exists() && !inc.contains(p))
        .collect()
}

fn read(p: &Path) -> Result<String> {
    std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))
}

/// YAML that's only comments / empty parses as null; treat as empty.
fn parse_or_default<T: DeserializeOwned + Default>(text: &str, p: &Path) -> Result<T> {
    let v: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(text).with_context(|| format!("parsing {}", p.display()))?;
    if v.is_null() {
        return Ok(T::default());
    }
    serde_yaml_ng::from_str(text).with_context(|| format!("parsing {}", p.display()))
}

/// Load main + per-app files. `overrides`: (path, text) used instead of disk.
pub fn load_with(cfg: &Path, overrides: &[(PathBuf, String)]) -> Result<Config> {
    let text_of = |p: &Path| -> Result<Option<String>> {
        if let Some((_, t)) = overrides.iter().find(|(q, _)| q == p) {
            return Ok(Some(t.clone()));
        }
        if p.exists() {
            return Ok(Some(read(p)?));
        }
        Ok(None)
    };
    let main_text = text_of(cfg)?;
    let mut c: Config = match &main_text {
        Some(t) => parse_or_default(t, cfg)?,
        None => Config::default(),
    };
    let main_keys: Vec<String> = match &main_text {
        Some(t) => match serde_yaml_ng::from_str::<serde_yaml_ng::Value>(t)? {
            serde_yaml_ng::Value::Mapping(m) => m
                .keys()
                .filter_map(|k| k.as_str().map(String::from))
                .collect(),
            _ => vec![],
        },
        None => vec![],
    };
    let inc = match &main_text {
        Some(t) => includes_in(cfg, t)?,
        None => vec![],
    };
    for (app, p) in &inc {
        if main_keys.iter().any(|k| k == app) {
            bail!(
                "`{app}:` is inline in {} and included from {}; keep one",
                cfg.display(),
                p.display()
            );
        }
        let t = text_of(p)?.with_context(|| {
            format!(
                "{} includes {}, which doesn't exist",
                cfg.display(),
                p.display()
            )
        })?;
        match app.as_str() {
            "skhd" => c.skhd = parse_or_default::<SkhdCfg>(&t, p)?,
            "karabiner" => c.karabiner = parse_or_default::<KarabinerCfg>(&t, p)?,
            "alfred" => c.alfred = parse_or_default::<crate::alfred::AlfredCfg>(&t, p)?,
            _ => c.hammerspoon = parse_or_default::<HsCfg>(&t, p)?,
        }
    }
    if main_text.is_none() {
        bail!("no config: {}", cfg.display());
    }
    Ok(c)
}

pub fn load(cfg: &Path) -> Result<Config> {
    load_with(cfg, &[])
}

fn indent(t: &str) -> String {
    t.split_inclusive('\n')
        .map(|l| {
            if l.trim().is_empty() {
                l.to_string()
            } else {
                format!("  {l}")
            }
        })
        .collect()
}

fn dedent(t: &str) -> String {
    t.split_inclusive('\n')
        .map(|l| l.strip_prefix("  ").unwrap_or(l).to_string())
        .collect()
}

/// Run a yamledit-style edit on section `app` (whose file text is `text`)
/// as if it were `app:` in one file; returns the file's new text.
pub fn edit_text(
    app: &str,
    own: bool,
    text: &str,
    f: impl FnOnce(&mut String) -> Result<()>,
) -> Result<String> {
    if !own {
        let mut t = text.to_string();
        f(&mut t)?;
        return Ok(t);
    }
    // own file: keep leading top-level comments (modeline, docs) aside,
    // wrap the body as `app:` so the same edits apply, then unwrap
    let head_len: usize = text
        .split_inclusive('\n')
        .take_while(|l| l.starts_with('#') || l.trim().is_empty())
        .map(str::len)
        .sum();
    let (head, body) = text.split_at(head_len);
    let mut t = format!("{app}:\n{}", indent(body));
    f(&mut t)?;
    let body = t
        .strip_prefix(&format!("{app}:\n"))
        .context("edit removed the section header (bug)")?;
    Ok(format!("{head}{}", dedent(body)))
}

/// Edits to several sections, possibly in the same file; nothing hits the
/// disk until `write`.
#[derive(Default)]
pub struct Pending(pub Vec<(PathBuf, String)>);

impl Pending {
    fn text(&self, p: &Path) -> Result<String> {
        match self.0.iter().find(|(q, _)| q == p) {
            Some((_, t)) => Ok(t.clone()),
            None if p.exists() => read(p),
            None => Ok(String::new()),
        }
    }

    pub fn edit(
        &mut self,
        cfg: &Path,
        app: &str,
        f: impl FnOnce(&mut String) -> Result<()>,
    ) -> Result<PathBuf> {
        let loc = locate(cfg, app);
        let new = edit_text(app, loc.own, &self.text(&loc.path)?, f)?;
        match self.0.iter_mut().find(|(q, _)| *q == loc.path) {
            Some((_, t)) => *t = new,
            None => self.0.push((loc.path.clone(), new)),
        }
        Ok(loc.path)
    }

    /// Changed files only, each with a .bak of the old one. Returns them.
    pub fn write(&self) -> Result<Vec<PathBuf>> {
        let mut done = vec![];
        for (p, t) in &self.0 {
            if p.exists() {
                if read(p)? == *t {
                    continue;
                }
                let mut bak = p.as_os_str().to_owned();
                bak.push(".bak");
                std::fs::copy(p, &bak)?;
            }
            std::fs::write(p, t)?;
            done.push(p.clone());
        }
        Ok(done)
    }
}

/// One-section convenience: (file, its new text); writes nothing.
pub fn edit_section(
    cfg: &Path,
    app: &str,
    f: impl FnOnce(&mut String) -> Result<()>,
) -> Result<(PathBuf, String)> {
    let mut p = Pending::default();
    let path = p.edit(cfg, app, f)?;
    let text = p.0.pop().map(|(_, t)| t).unwrap_or_default();
    Ok((path, text))
}

/// Everything the config produces, for before/after comparisons.
pub fn outputs(c: &Config) -> Result<Vec<String>> {
    let r = crate::config::resolve(c)?;
    let pp = crate::karabiner::path_prefix(&c.karabiner.paths);
    let kb = serde_json::json!({
        "rules": crate::karabiner::rules(&r, &c.karabiner.rules, &pp, "")?,
        "settings": crate::karabiner::settings(&c.karabiner)?,
        "target": c.karabiner.target_path,
        "profile": c.karabiner.profile,
    });
    Ok(vec![
        crate::skhd::render(c, &r, "")?,
        crate::hammerspoon::render(&r, "")?,
        crate::kbrules::canonical(&kb).to_string(),
        format!("{} {}", c.skhd.target_path, c.hammerspoon.target_path),
        format!("{:?}", c.alfred),
    ])
}

/// Root-level block `app:` in text: (start, end) byte range, end before
/// trailing blank lines.
fn root_block(text: &str, app: &str) -> Option<(usize, usize)> {
    let mut pos = 0;
    let mut start = None;
    let mut last_content_end = 0;
    for line in text.split_inclusive('\n') {
        let root = !line.starts_with([' ', '\t', '\n', '\r']);
        if let Some(st) = start {
            if root {
                return Some((st, last_content_end));
            }
            if !line.trim().is_empty() {
                last_content_end = pos + line.len();
            }
        } else if root && line.trim_end() == format!("{app}:") {
            start = Some(pos);
            last_content_end = pos + line.len();
        }
        pos += line.len();
    }
    start.map(|s| (s, last_content_end))
}

/// `hotkeys split`: move each section of hotkeys.yaml into <app>.yaml.
pub fn split(cfg: &Path, dry_run: bool) -> Result<()> {
    let main = read(cfg)?;
    let before = load(cfg)?;
    let mut rest = main.clone();
    let mut new_files: Vec<(PathBuf, String)> = vec![];
    for app in APPS {
        let Some((a, b)) = root_block(&rest, app) else {
            continue;
        };
        let target = cfg.with_file_name(format!("{app}.yaml"));
        if app_file(cfg, app).is_some() || target.exists() {
            bail!(
                "{} already exists; move `{app}:` by hand or delete it",
                target.display()
            );
        }
        let block = rest[a..b].to_string();
        let body = dedent(block.split_once('\n').map(|x| x.1).unwrap_or(""));
        let text = format!("{}\n{body}", crate::import::doc_for(app, false));
        new_files.push((cfg.with_file_name(format!("{app}.yaml")), text));
        rest.replace_range(a..b, "");
    }
    if new_files.is_empty() {
        eprintln!(
            "nothing to split: no skhd: / karabiner: / hammerspoon: in {}",
            cfg.display()
        );
        return Ok(());
    }
    // main keeps its non-section content under the new overview header
    let head_len: usize = rest
        .split_inclusive('\n')
        .take_while(|l| l.starts_with('#') || l.trim().is_empty())
        .map(str::len)
        .sum();
    let mut main_new = crate::import::doc_for("hotkeys", false);
    // explicit include list: what was included before + what we just split
    let mut inc: Vec<(String, String)> = includes_in(cfg, &main)?
        .into_iter()
        .map(|(a, p)| {
            (
                a,
                p.file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            )
        })
        .collect();
    for (p, _) in &new_files {
        let app = p.file_stem().unwrap().to_string_lossy().into_owned();
        inc.push((app, p.file_name().unwrap().to_string_lossy().into_owned()));
    }
    if let Some((a, b)) = root_block(&rest[head_len..], "include") {
        rest.replace_range(head_len + a..head_len + b, "");
    }
    main_new.push_str("\ninclude:\n");
    for (a, f) in &inc {
        main_new.push_str(&format!("  {a}: {f}\n"));
    }
    let tail = rest[head_len..].trim();
    if !tail.is_empty() {
        main_new.push('\n');
        main_new.push_str(tail);
        main_new.push('\n');
    }

    let mut all_new = new_files.clone();
    all_new.push((cfg.to_path_buf(), main_new.clone()));
    let after =
        load_with(cfg, &all_new).context("split config doesn't load (bug); nothing written")?;
    if outputs(&before)? != outputs(&after)? {
        bail!("split would change the generated files (bug); nothing written");
    }
    if dry_run {
        for (p, t) in &all_new {
            println!("# ==== {}\n{t}", p.display());
        }
        return Ok(());
    }
    let mut bak = cfg.as_os_str().to_owned();
    bak.push(".bak");
    std::fs::copy(cfg, &bak)?;
    for (p, t) in &new_files {
        std::fs::write(p, t)?;
        eprintln!("wrote {} ({} lines)", p.display(), t.lines().count());
    }
    std::fs::write(cfg, &main_new)?;
    eprintln!(
        "{} is now the overview ({} lines); old one in .bak. Same generated output.",
        cfg.display(),
        main_new.lines().count()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_own_file_roundtrip() {
        let dir = std::env::temp_dir().join(format!("hk-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("hotkeys.yaml");
        std::fs::write(&cfg, "# overview\ninclude:\n  karabiner: karabiner.yaml\n").unwrap();
        std::fs::write(
            dir.join("karabiner.yaml"),
            "# head\npaths: []\nrules:\n  - { description: a, manipulators: [] }\n",
        )
        .unwrap();
        let (p, t) = edit_section(&cfg, "karabiner", |t| {
            crate::yamledit::append_to_list(
                t,
                "karabiner",
                "rules",
                "    - { description: b, manipulators: [] }\n",
            );
            Ok(())
        })
        .unwrap();
        assert!(p.ends_with("karabiner.yaml"));
        assert_eq!(t, "# head\npaths: []\nrules:\n  - { description: a, manipulators: [] }\n  - { description: b, manipulators: [] }\n");
        std::fs::write(&p, &t).unwrap();
        let c = load(&cfg).unwrap();
        assert_eq!(c.karabiner.rules.len(), 2);
        std::fs::write(
            &cfg,
            "include: { karabiner: karabiner.yaml }\nkarabiner: {}\n",
        )
        .unwrap();
        assert!(load(&cfg).is_err(), "section in both places");
        // not included = ignored (and reported by `unlisted`)
        std::fs::write(&cfg, "# nothing included\n").unwrap();
        assert_eq!(load(&cfg).unwrap().karabiner.rules.len(), 0);
        assert_eq!(unlisted(&cfg), [dir.join("karabiner.yaml")]);
        std::fs::write(&cfg, "include: { karabiner: nope.yaml }\n").unwrap();
        assert!(load(&cfg).is_err(), "missing include");
        std::fs::remove_dir_all(&dir).ok();
    }
}
