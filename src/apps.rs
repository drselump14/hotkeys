//! `apps = [...]` accepts app names ("Firefox") or bundle ids
//! ("org.mozilla.firefox"). skhd matches process names, Karabiner matches
//! bundle ids, so each side converts what it needs via Launch Services.

use anyhow::{bail, Result};
use std::cell::RefCell;
use std::collections::HashMap;
use std::process::Command;

pub fn is_bundle_id(s: &str) -> bool {
    s.contains('.') && !s.contains(' ')
}

thread_local! {
    static CACHE: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

fn osa(script: &str) -> Option<String> {
    let out = Command::new("osascript")
        .args(["-e", script])
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !s.is_empty()).then_some(s)
}

fn cached(key: String, f: impl FnOnce() -> Option<String>) -> Option<String> {
    if let Some(v) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return Some(v);
    }
    let v = f()?;
    CACHE.with(|c| c.borrow_mut().insert(key, v.clone()));
    Some(v)
}

pub fn bundle_id(app: &str) -> Result<String> {
    if is_bundle_id(app) {
        return Ok(app.to_string());
    }
    let esc = app.replace('"', "\\\"");
    match cached(format!("id:{app}"), || {
        osa(&format!("id of application \"{esc}\""))
    }) {
        Some(id) => Ok(id),
        None => bail!("can't find bundle id for app \"{app}\" (installed? or write the bundle id)"),
    }
}

/// Name skhd matches against (process name, lowercase).
pub fn process_name(app: &str) -> Result<String> {
    if !is_bundle_id(app) {
        return Ok(app.to_lowercase());
    }
    match cached(format!("name:{app}"), || {
        osa(&format!("name of application id \"{app}\""))
    }) {
        Some(n) => Ok(n.to_lowercase()),
        None => {
            bail!("can't find app name for bundle id \"{app}\" (installed? or write the app name)")
        }
    }
}
