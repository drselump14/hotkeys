//! "Generated, don't edit" banner for skhdrc / hotkeys.lua, with a checksum
//! of the body so a later build can tell the file was edited by hand.

const BORDER: &str = "==========================================================================";
pub const MARK: &str = "GENERATED FILE - DO NOT EDIT";

/// FNV-1a 64: small, stable, no dependency.
fn checksum(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// Banner (lines start with `c`, the comment marker) + body.
pub fn wrap(c: &str, src: &str, body: &str) -> String {
    format!(
        "{c} {BORDER}\n\
         {c} {MARK}\n\
         {c} Source: {src}\n\
         {c} Edit the source, then run `hotkeys` (hyper+, opens it and rebuilds\n\
         {c} on quit). Changes made here are overwritten on the next build.\n\
         {c} checksum: {}\n\
         {c} {BORDER}\n\n{body}",
        checksum(body)
    )
}

/// Is `text` one of ours? Then Some(edited-by-hand since it was written).
pub fn edited(c: &str, text: &str) -> Option<bool> {
    if !text.lines().nth(1)?.contains(MARK) {
        return None;
    }
    let sum = text
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{c} checksum: ")))?
        .trim()
        .to_string();
    // the blank line only follows the closing border
    let end = format!("{c} {BORDER}\n\n");
    let body = &text[text.find(&end)? + end.len()..];
    Some(checksum(body) != sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_hand_edits() {
        let t = wrap("#", "~/x.yaml", "a : b\n");
        assert_eq!(edited("#", &t), Some(false));
        assert_eq!(edited("#", &format!("{t}c : d\n")), Some(true));
        assert_eq!(edited("#", "hand written\n"), None);
        let l = wrap("--", "~/h.yaml", "return M\n");
        assert_eq!(edited("--", &l), Some(false));
    }
}
