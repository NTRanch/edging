//! XDG path resolution (DESIGN §2): variable-form only, never a hard-coded
//! home path baked into logic. `$XDG_CONFIG_HOME` etc. are read from the
//! environment; the fallback follows the XDG basedir spec relative to
//! `$HOME`, which is itself read from the environment.

use std::path::PathBuf;

fn env_or_home(var: &str, suffix: &str) -> PathBuf {
    if let Ok(v) = std::env::var(var) {
        if !v.is_empty() {
            return PathBuf::from(v).join("edging");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(suffix).join("edging")
}

pub fn config_dir() -> PathBuf {
    env_or_home("XDG_CONFIG_HOME", ".config")
}
pub fn state_dir() -> PathBuf {
    env_or_home("XDG_STATE_HOME", ".local/state")
}
pub fn data_dir() -> PathBuf {
    env_or_home("XDG_DATA_HOME", ".local/share")
}
pub fn cache_dir() -> PathBuf {
    env_or_home("XDG_CACHE_HOME", ".cache")
}

pub fn config_file() -> PathBuf {
    config_dir().join("config.toml")
}
pub fn registry_file() -> PathBuf {
    config_dir().join("registry.toml")
}
pub fn candidates_file() -> PathBuf {
    data_dir().join("candidates.jsonl")
}

/// Expand a variable-form path template such as
/// `$XDG_CONFIG_HOME/edging/config.toml` using the live environment.
/// Unknown variables are left untouched (explicit, no hidden behaviour).
pub fn expand_template(template: &str) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(idx) = rest.find('$') {
        out.push_str(&rest[..idx]);
        let tail = &rest[idx + 1..];
        let name_len = tail
            .find(|c: char| !(c.is_ascii_uppercase() || c == '_'))
            .unwrap_or(tail.len());
        let name = &tail[..name_len];
        match std::env::var(name) {
            Ok(v) if !v.is_empty() => out.push_str(&v),
            _ => {
                out.push('$');
                out.push_str(name);
            }
        }
        rest = &tail[name_len..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn template_expansion_uses_env() {
        // SAFETY: single-threaded test binary section; var is restored.
        unsafe { std::env::set_var("XDG_CONFIG_HOME", "/tmp/xdg-test") };
        assert_eq!(
            expand_template("$XDG_CONFIG_HOME/edging/config.toml"),
            "/tmp/xdg-test/edging/config.toml"
        );
        unsafe { std::env::remove_var("XDG_CONFIG_HOME") };
    }
    #[test]
    fn unknown_variable_is_left_explicit() {
        assert_eq!(expand_template("$NOPE_VAR_XYZ/a"), "$NOPE_VAR_XYZ/a");
    }
}
