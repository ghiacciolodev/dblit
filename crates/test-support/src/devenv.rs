//! Creates `.env` from `.env.example`, replacing every `change-me` with a random password.

use std::path::Path;

use anyhow::Context;

const PLACEHOLDER: &str = "change-me";
/// Letters and digits only: the passwords end up in shell scripts and connection strings, where
/// quotes or `$` would need escaping.
const ALPHABET: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const PASSWORD_LEN: usize = 24;

/// Returns false, writing nothing, when `.env` already exists: regenerating it would lock the
/// existing containers out with new passwords.
///
/// # Errors
///
/// Fails when the example cannot be read, randomness is unavailable or `.env` cannot be written.
pub fn create(example: &Path, target: &Path) -> anyhow::Result<bool> {
    if target.exists() {
        return Ok(false);
    }
    let template = std::fs::read_to_string(example)
        .with_context(|| format!("cannot read {}", example.display()))?;
    let mut out = String::with_capacity(template.len() + 256);
    for line in template.lines() {
        match line.strip_suffix(PLACEHOLDER) {
            Some(key) if !line.trim_start().starts_with('#') => {
                out.push_str(key);
                out.push_str(&password()?);
            }
            _ => out.push_str(line),
        }
        out.push('\n');
    }
    std::fs::write(target, out).with_context(|| format!("cannot write {}", target.display()))?;
    Ok(true)
}

fn password() -> anyhow::Result<String> {
    let mut bytes = [0u8; PASSWORD_LEN];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no system randomness: {e}"))?;
    Ok(bytes
        .iter()
        .map(|b| char::from(ALPHABET[usize::from(*b) % ALPHABET.len()]))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_become_distinct_passwords_and_comments_stay() {
        let dir = std::env::temp_dir().join(format!("dblit-env-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let example = dir.join(".env.example");
        let target = dir.join(".env");
        std::fs::write(
            &example,
            "# keep change-me\nA=change-me\nB=change-me\nPORT=1\n",
        )
        .unwrap();

        assert!(create(&example, &target).unwrap());
        let text = std::fs::read_to_string(&target).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "# keep change-me");
        assert_ne!(lines[1], "A=change-me");
        assert_ne!(lines[1][2..], lines[2][2..]);
        assert_eq!(lines[3], "PORT=1");

        assert!(
            !create(&example, &target).unwrap(),
            "an existing .env is kept"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
