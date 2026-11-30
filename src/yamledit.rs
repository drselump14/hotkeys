//! Small, comment-preserving edits to hotkeys.yaml: append to a root
//! section or to its `rules:` list. Callers re-parse the result.

/// Byte range of root section `key:` (its header line through the line
/// before the next root-level line).
fn section(text: &str, key: &str) -> Option<(usize, usize)> {
    let mut pos = 0;
    let mut start = None;
    for line in text.split_inclusive('\n') {
        let root = !line.starts_with([' ', '\t', '\n', '\r']) && !line.is_empty();
        if let Some(s) = start {
            if root {
                return Some((s, pos));
            }
        } else if root && line.trim_end() == format!("{key}:") {
            start = Some(pos);
        }
        pos += line.len();
    }
    start.map(|s| (s, text.len()))
}

/// Position after the last non-blank line in text[start..end].
fn trim_end_pos(text: &str, start: usize, end: usize) -> usize {
    let body = &text[start..end];
    let trimmed = body.trim_end_matches(['\n', ' ', '\t', '\r']);
    start + trimmed.len() + usize::from(trimmed.len() < body.len())
}

fn ensure_section(text: &mut String, key: &str) -> (usize, usize) {
    if let Some(r) = section(text, key) {
        return r;
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&format!("\n{key}:\n"));
    section(text, key).unwrap()
}

/// Does root section `sec` have a direct child `key`?
pub fn has_key(text: &str, sec: &str, key: &str) -> bool {
    section(text, sec).is_some_and(|(s, e)| {
        text[s..e]
            .lines()
            .any(|l| l.starts_with(&format!("  {key}:")))
    })
}

/// Append `block` (already indented for the section) at the end of `sec`.
pub fn append_to_section(text: &mut String, sec: &str, block: &str) {
    let (s, e) = ensure_section(text, sec);
    let at = trim_end_pos(text, s, e);
    text.insert_str(at, block);
}

/// Append list items (indented 4) to `sec.list_key`, creating it if needed.
pub fn append_to_list(text: &mut String, sec: &str, list_key: &str, items: &str) {
    let (s, e) = ensure_section(text, sec);
    let head = format!("  {list_key}:");
    let mut pos = s;
    let mut found = None;
    for line in text[s..e].split_inclusive('\n') {
        if line.trim_end() == head || line.trim_end() == format!("{head} []") {
            found = Some((pos, line.len(), line.trim_end().ends_with("[]")));
        }
        pos += line.len();
    }
    let Some((ls, llen, empty)) = found else {
        append_to_section(text, sec, &format!("{head}\n{items}"));
        return;
    };
    if empty {
        text.replace_range(ls..ls + llen, &format!("{head}\n{items}"));
        return;
    }
    // list ends at the first line indented <= 2 (or the section end)
    let mut end = e;
    let mut p = ls + llen;
    for line in text[ls + llen..e].split_inclusive('\n') {
        let ind = line.len() - line.trim_start_matches(' ').len();
        if !line.trim().is_empty() && ind <= 2 {
            end = p;
            break;
        }
        p += line.len();
    }
    let at = trim_end_pos(text, ls, end);
    text.insert_str(at, items);
}

/// Replace the whole `sec.list_key:` block (header line + items) with
/// `list_key:` + `items`. False if the block isn't there.
pub fn replace_list(text: &mut String, sec: &str, list_key: &str, items: &str) -> bool {
    let Some((s, e)) = section(text, sec) else {
        return false;
    };
    let head = format!("  {list_key}:");
    let mut pos = s;
    let mut found = None;
    for line in text[s..e].split_inclusive('\n') {
        if line.trim_end() == head || line.trim_end() == format!("{head} []") {
            found = Some((pos, line.len()));
        }
        pos += line.len();
    }
    let Some((ls, llen)) = found else {
        return false;
    };
    let mut end = e;
    let mut p = ls + llen;
    for line in text[ls + llen..e].split_inclusive('\n') {
        let ind = line.len() - line.trim_start_matches(' ').len();
        if !line.trim().is_empty() && ind <= 2 {
            end = p;
            break;
        }
        p += line.len();
    }
    let end = trim_end_pos(text, ls, end);
    text.replace_range(ls..end, &format!("{head}\n{items}"));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends() {
        let mut t = "# c\nkarabiner:\n  paths: []\n  rules:\n    - a: 1\n  profile: x\n\nskhd:\n  shell: sh\n".to_string();
        append_to_list(&mut t, "karabiner", "rules", "    - b: 2\n");
        assert_eq!(t, "# c\nkarabiner:\n  paths: []\n  rules:\n    - a: 1\n    - b: 2\n  profile: x\n\nskhd:\n  shell: sh\n");
        append_to_section(&mut t, "skhd", "  paths: []\n");
        assert!(t.ends_with("  shell: sh\n  paths: []\n"), "{t}");
        let mut u = "karabiner:\n  rules: []\n\nskhd: {}\n".to_string();
        append_to_list(&mut u, "karabiner", "rules", "    - x\n");
        assert_eq!(u, "karabiner:\n  rules:\n    - x\n\nskhd: {}\n");
        assert!(has_key(&u, "karabiner", "rules") && !has_key(&u, "karabiner", "devices"));
        let mut v = "skhd:\n  groups:\n    - a\n    - b\n\n  shell: x\nz: 1\n".to_string();
        assert!(replace_list(&mut v, "skhd", "groups", "    - c\n"));
        assert_eq!(v, "skhd:\n  groups:\n    - c\n\n  shell: x\nz: 1\n");
    }
}
