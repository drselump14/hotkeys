//! Brace ranges: one bind line -> several binds.
//!
//!   { key: 'alt+{1..9}', run: 'yabai -m space --focus {}' }
//!   { key: 'lcmd+{h,j,k,l}', run: 'yabai -m window --focus {west,south,north,east}' }
//!
//! The key holds exactly one group: `{a,b,c}`, `{1..9}` or `{a..e}`. In the
//! other fields `{}` is the key's value, and a group of the same length is
//! zipped with it. Other braces (shell `{ ...; }`, awk) are left alone:
//! a group has no spaces and contains `,` or `..`.

use anyhow::{bail, Result};

/// Values of a `{...}` body, if it is a group.
fn values(inner: &str) -> Option<Vec<String>> {
    if inner.is_empty() || inner.contains([' ', '{', '}', '\t']) {
        return None;
    }
    if let Some((a, b)) = inner.split_once("..") {
        if let (Ok(x), Ok(y)) = (a.parse::<i64>(), b.parse::<i64>()) {
            let v: Vec<String> = if x <= y {
                (x..=y).map(|n| n.to_string()).collect()
            } else {
                (y..=x).rev().map(|n| n.to_string()).collect()
            };
            return Some(v);
        }
        let (ca, cb) = (a.chars().collect::<Vec<_>>(), b.chars().collect::<Vec<_>>());
        if let ([x], [y]) = (ca.as_slice(), cb.as_slice()) {
            if x.is_ascii_alphabetic() && y.is_ascii_alphabetic() && x <= y {
                return Some((*x..=*y).map(String::from).collect());
            }
        }
        return None;
    }
    inner
        .contains(',')
        .then(|| inner.split(',').map(String::from).collect())
}

/// Every group in `s`: (start, end, values), `end` exclusive.
fn groups(s: &str) -> Vec<(usize, usize, Vec<String>)> {
    let mut out = vec![];
    let mut i = 0;
    while let Some(o) = s[i..].find('{') {
        let start = i + o;
        let Some(c) = s[start + 1..].find('}') else {
            break;
        };
        let end = start + 1 + c + 1;
        if let Some(v) = values(&s[start + 1..end - 1]) {
            out.push((start, end, v));
        }
        i = start + 1;
    }
    out
}

/// The key's values, if it holds a group (exactly one allowed).
pub fn key_values(key: &str) -> Result<Option<Vec<String>>> {
    let g = groups(key);
    match g.len() {
        0 => Ok(None),
        1 => Ok(Some(g.into_iter().next().unwrap().2)),
        _ => bail!("only one {{...}} group per key"),
    }
}

/// Instance `i` of `s`: `{}` -> key value, same-length groups -> i-th item.
pub fn subst(s: &str, i: usize, key_val: &str, n: usize) -> Result<String> {
    let mut out = String::new();
    let mut last = 0;
    for (a, b, v) in groups(s) {
        if v.len() != n {
            bail!("`{}` has {} items but the key has {n}", &s[a..b], v.len());
        }
        out.push_str(&s[last..a]);
        out.push_str(&v[i]);
        last = b;
    }
    out.push_str(&s[last..]);
    Ok(out.replace("{}", key_val))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands() {
        let v = key_values("alt+{1..3}").unwrap().unwrap();
        assert_eq!(v, ["1", "2", "3"]);
        assert_eq!(subst("alt+{1..3}", 1, "2", 3).unwrap(), "alt+2");
        assert_eq!(subst("focus {}", 2, "3", 3).unwrap(), "focus 3");
        assert_eq!(subst("go {w,s,n}; x", 1, "j", 3).unwrap(), "go s; x");
        assert!(subst("go {w,s}", 0, "h", 3).is_err());
        // shell braces are not groups
        assert_eq!(
            subst("f() { a; }; awk '{print $1}'", 0, "k", 3).unwrap(),
            "f() { a; }; awk '{print $1}'"
        );
        assert_eq!(
            key_values("lcmd+{h,j,k,l}").unwrap().unwrap(),
            ["h", "j", "k", "l"]
        );
        assert!(key_values("lcmd+h").unwrap().is_none());
    }
}
