//! Alfred workflow hotkeys, through the `alf` CLI: `alf hotkey list --json`
//! to read slots, `alf hotkey set` to write one (it edits only that slot's
//! key in info.plist and reloads the workflow). Alfred's file format lives
//! in alf; this module only plans and checks.

use crate::keys::{self, Combo};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Deserialize, Default, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct AlfredCfg {
    /// Alfred.alfredpreferences (passed to alf as ALFRED_PREFS); default:
    /// the one Alfred uses.
    pub target_path: Option<String>,
    /// The alf binary; default: `alf` on PATH, else ~/.local/bin/alf.
    pub cli: Option<String>,
    #[serde(default)]
    pub hotkeys: Vec<AlfredHotkey>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct AlfredHotkey {
    /// Workflow bundle id (or its exact name).
    pub workflow: String,
    pub key: String,
    /// Which hotkey trigger, if the workflow has several: uid prefix or note text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

/// One hotkey trigger slot, as `alf hotkey list --json` reports it.
#[derive(Deserialize, Clone, Debug)]
pub struct Slot {
    pub workflow: String,
    pub bundleid: String,
    pub uid: String,
    pub note: Option<String>,
    pub keys: Option<String>,
}

impl Slot {
    pub fn current(&self) -> Option<Combo> {
        self.keys.as_deref().and_then(|k| keys::parse(k).ok())
    }
}

/// A key to write into one slot.
#[derive(Clone, Debug)]
pub struct Change {
    pub workflow: String,
    /// bundle id, else name: what we hand to alf
    pub id: String,
    pub slot_uid: String,
    pub from: Option<String>,
    pub to: Combo,
}

/// Alfred's hotkeys have one bit per modifier: no left/right, no fn.
pub fn check_combo(c: &Combo) -> Result<()> {
    if c.mods.has_sided() || c.mods.fn_ {
        bail!("Alfred hotkeys can't use left/right-only modifiers or fn");
    }
    Ok(())
}

fn cli(cfg: &AlfredCfg) -> Result<Command> {
    let bin = match &cfg.cli {
        Some(p) => crate::config::expand(p),
        None => std::env::var_os("PATH")
            .into_iter()
            .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
            .map(|d| d.join("alf"))
            .find(|p| p.is_file())
            .unwrap_or_else(|| crate::config::expand("~/.local/bin/alf")),
    };
    if !bin.is_file() {
        bail!(
            "alfred.hotkeys needs the `alf` CLI ({} not found; set alfred.cli)",
            bin.display()
        );
    }
    let mut c = Command::new(bin);
    if let Some(p) = &cfg.target_path {
        c.env("ALFRED_PREFS", crate::config::expand(p));
    }
    Ok(c)
}

fn run(cfg: &AlfredCfg, args: &[&str]) -> Result<String> {
    let out = cli(cfg)?.args(args).output().context("running alf")?;
    if !out.status.success() {
        bail!(
            "alf {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Every hotkey slot of every workflow, empty ones included.
pub fn slots(cfg: &AlfredCfg) -> Result<Vec<Slot>> {
    serde_json::from_str(&run(cfg, &["hotkey", "list", "--all", "--json"])?)
        .context("reading `alf hotkey list --json`")
}

/// The slot an entry means. Errors say what to write when it's ambiguous.
pub fn find<'a>(all: &'a [Slot], h: &AlfredHotkey) -> Result<&'a Slot> {
    let wf: Vec<&Slot> = all
        .iter()
        .filter(|s| s.bundleid == h.workflow || s.workflow.eq_ignore_ascii_case(&h.workflow))
        .collect();
    if wf.is_empty() {
        bail!(
            "no workflow `{}` with a hotkey trigger (use its bundle id or exact name)",
            h.workflow
        );
    }
    let pick: Vec<&&Slot> = match &h.slot {
        None => wf.iter().collect(),
        Some(s) => wf
            .iter()
            .filter(|x| {
                x.uid.starts_with(s.as_str())
                    || x.note.as_deref().is_some_and(|n| n.contains(s.as_str()))
            })
            .collect(),
    };
    match pick.as_slice() {
        [one] => Ok(one),
        [] => bail!(
            "workflow `{}` has no hotkey slot matching `{}`",
            h.workflow,
            h.slot.as_deref().unwrap_or("")
        ),
        many => bail!(
            "workflow `{}` has {} hotkey slots; add `slot:` (see `alf hotkey list \"{}\" --all`)",
            h.workflow,
            many.len(),
            h.workflow
        ),
    }
}

/// Changes needed to make Alfred match `cfg.hotkeys`, plus warnings for
/// keys set in Alfred that aren't listed.
pub fn plan(cfg: &AlfredCfg) -> Result<(Vec<Change>, Vec<String>)> {
    let all = slots(cfg)?;
    let mut changes = vec![];
    let mut managed = vec![];
    for h in cfg.hotkeys.iter().filter(|h| !h.off) {
        let s = find(&all, h)?;
        managed.push(s.uid.clone());
        let to = keys::parse(&h.key)?;
        if s.current().as_ref() == Some(&to) {
            continue;
        }
        let id = if s.bundleid.is_empty() {
            s.workflow.clone()
        } else {
            s.bundleid.clone()
        };
        // let alf validate workflow / slot / key without writing
        run(
            cfg,
            &[
                "hotkey",
                "set",
                &id,
                &to.to_string(),
                "--slot",
                &s.uid,
                "--dry-run",
            ],
        )?;
        changes.push(Change {
            workflow: s.workflow.clone(),
            id,
            slot_uid: s.uid.clone(),
            from: s.keys.clone(),
            to,
        });
    }
    let warnings = all
        .iter()
        .filter(|s| s.keys.is_some() && !managed.contains(&s.uid))
        .map(|s| {
            format!(
                "Alfred workflow \"{}\" has `{}` set in Alfred but not in alfred.hotkeys (add it to manage it here)",
                s.workflow,
                s.keys.as_deref().unwrap_or("")
            )
        })
        .collect();
    Ok((changes, warnings))
}

pub fn apply(cfg: &AlfredCfg, c: &Change) -> Result<()> {
    run(
        cfg,
        &[
            "hotkey",
            "set",
            &c.id,
            &c.to.to_string(),
            "--slot",
            &c.slot_uid,
        ],
    )
    .map(drop)
}

/// `hotkeys import alfred`: alfred.yaml with every assigned workflow
/// hotkey, included from hotkeys.yaml.
pub fn import(cfg_path: &Path, dry_run: bool) -> Result<()> {
    let cfg = crate::config::load(cfg_path)?;
    let all = slots(&cfg.alfred)?;
    let mut items = String::new();
    for s in all.iter().filter(|s| s.keys.is_some()) {
        let multi = all
            .iter()
            .filter(|x| x.bundleid == s.bundleid && x.workflow == s.workflow)
            .count()
            > 1;
        let slot = if multi {
            format!(", slot: '{}'", &s.uid[..8.min(s.uid.len())])
        } else {
            String::new()
        };
        let id = if s.bundleid.is_empty() {
            &s.workflow
        } else {
            &s.bundleid
        };
        items.push_str(&format!(
            "  - {{ workflow: {}, key: {}{slot}, desc: {} }}\n",
            crate::kbrules::q(id),
            crate::kbrules::q(s.keys.as_deref().unwrap_or("")),
            crate::kbrules::q(&s.workflow)
        ));
    }
    if items.is_empty() {
        eprintln!("no Alfred workflow has a hotkey set");
        return Ok(());
    }
    let text = format!(
        "{}\nhotkeys:\n{items}",
        crate::import::doc_for("alfred", false)
    );
    if dry_run {
        print!("{text}");
        return Ok(());
    }
    let dest: PathBuf = cfg_path.with_file_name("alfred.yaml");
    if dest.exists() || crate::files::app_file(cfg_path, "alfred").is_some() {
        bail!(
            "{} already exists (or alfred is already included); edit it instead",
            dest.display()
        );
    }
    let main = std::fs::read_to_string(cfg_path)?;
    if serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&main)?
        .get("alfred")
        .is_some()
    {
        bail!(
            "`alfred:` is inline in {}; add hotkeys there instead",
            cfg_path.display()
        );
    }
    let mut new_main = main.clone();
    crate::yamledit::append_to_section(&mut new_main, "include", "  alfred: alfred.yaml\n");
    std::fs::write(&dest, &text)?;
    std::fs::write(cfg_path, new_main)?;
    eprintln!(
        "wrote {} and added it to include: in {}",
        dest.display(),
        cfg_path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_what_alfred_cant_store() {
        assert!(check_combo(&keys::parse("ctrl+cmd+c").unwrap()).is_ok());
        assert!(check_combo(&keys::parse("lcmd+c").unwrap()).is_err());
        assert!(check_combo(&keys::parse("fn+c").unwrap()).is_err());
    }
}
