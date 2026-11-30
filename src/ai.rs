//! Natural-language search over the bindings via `aichat`.
//!
//! Every binding goes to the model as one numbered line; it answers with
//! the ids of the relevant ones (most relevant first) plus a short answer.
//! Model: `$HOTKEYS_AI_MODEL` if set, else aichat's default.

use anyhow::{bail, Context, Result};
use std::io::Write;
use std::process::{Command, Stdio};

pub struct Answer {
    /// Indices into the rows passed to [`ask`], most relevant first.
    pub ids: Vec<usize>,
    pub text: String,
}

/// `rows`: one cell list per binding (key, tool, mode, group, action, ...).
pub fn ask(rows: &[Vec<String>], question: &str) -> Result<Answer> {
    let out = run_aichat(&prompt(rows, question))?;
    parse(&out, rows.len())
}

fn prompt(rows: &[Vec<String>], question: &str) -> String {
    let mut p = String::from(
        "You search a macOS keyboard-shortcut setup (skhd, Karabiner-Elements, \
         Hammerspoon, Alfred). hyper = cmd+alt+ctrl+shift, meh = alt+ctrl+shift. \
         Each line below is one binding: `id | key | tool | mode | group | action`.\n\n",
    );
    for (i, r) in rows.iter().enumerate() {
        p.push_str(&format!("{i} | {}\n", r.join(" | ").replace('\n', " ")));
    }
    p.push_str(&format!(
        "\nQuestion: {question}\n\n\
         Reply with only a JSON object, no code fence:\n\
         {{\"ids\": [ids of the bindings that answer the question, most relevant first; [] if none],\n \
         \"answer\": \"one or two sentences answering the question; name keys, never ids\"}}\n"
    ));
    p
}

fn run_aichat(input: &str) -> Result<String> {
    let mut cmd = Command::new("aichat");
    cmd.arg("-S");
    if let Ok(m) = std::env::var("HOTKEYS_AI_MODEL") {
        if !m.is_empty() {
            cmd.args(["-m", &m]);
        }
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("running aichat (is it installed and on PATH?)")?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(input.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!(
            "aichat failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn parse(out: &str, n: usize) -> Result<Answer> {
    let (Some(a), Some(b)) = (out.find('{'), out.rfind('}')) else {
        bail!("aichat gave no JSON: {}", out.trim());
    };
    let v: serde_json::Value = serde_json::from_str(&out[a..=b])
        .with_context(|| format!("aichat gave bad JSON: {}", out.trim()))?;
    let mut ids: Vec<usize> = vec![];
    for id in v["ids"].as_array().into_iter().flatten() {
        let id = id
            .as_u64()
            .or_else(|| id.as_str().and_then(|s| s.trim().parse().ok()));
        if let Some(i) = id.map(|i| i as usize) {
            if i < n && !ids.contains(&i) {
                ids.push(i);
            }
        }
    }
    Ok(Answer {
        ids,
        text: v["answer"].as_str().unwrap_or("").trim().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_reply_and_drops_bad_ids() {
        let out = "```json\n{\"ids\": [2, \"0\", 9, 2], \"answer\": \" kitty: hyper+t \"}\n```";
        let a = parse(out, 3).unwrap();
        assert_eq!(a.ids, vec![2, 0]);
        assert_eq!(a.text, "kitty: hyper+t");
    }

    #[test]
    fn prompt_numbers_rows() {
        let rows = vec![vec!["hyper+t".into(), "skhd".into()]];
        let p = prompt(&rows, "terminal?");
        assert!(p.contains("0 | hyper+t | skhd\n"));
        assert!(p.contains("Question: terminal?"));
    }
}
