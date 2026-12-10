//! HOPSOFT: `swarm-prompt-overlay.md` support.
//!
//! Overlay files (`./.jcode/swarm-prompt-overlay.md`, then
//! `~/.jcode/swarm-prompt-overlay.md`) ALWAYS append to the swarm prompt that
//! `crate::prompt::load_swarm_prompt` resolves; they never replace it.
//! Missing, empty, or whitespace-only overlays are skipped. Appended sections
//! are trimmed and joined to the base with a blank line, with no header
//! labels: the swarm prompt is one block inside a token-capped tool
//! description, so it stays lean.

use std::path::Path;

/// Append any swarm-prompt overlays to the resolved base prompt, project
/// overlay first, then global.
pub fn append_overlays(base: String, working_dir: Option<&Path>) -> String {
    let read_nonblank_trimmed = |path: std::path::PathBuf| -> Option<String> {
        let content = std::fs::read_to_string(path).ok()?;
        let trimmed = content.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    };

    let project_dir = working_dir.unwrap_or(Path::new("."));
    let mut prompt = base;
    for overlay in [
        Some(project_dir.join(".jcode").join("swarm-prompt-overlay.md")),
        crate::storage::jcode_dir()
            .ok()
            .map(|dir| dir.join("swarm-prompt-overlay.md")),
    ]
    .into_iter()
    .flatten()
    .filter_map(&read_nonblank_trimmed)
    {
        prompt.push_str("\n\n");
        prompt.push_str(&overlay);
    }
    prompt
}

#[cfg(test)]
mod tests {
    use crate::prompt::{DEFAULT_SWARM_PROMPT, load_swarm_prompt};

    #[test]
    fn overlay_appends_to_default() {
        let _guard = crate::storage::lock_test_env();
        let prev_home = std::env::var_os("JCODE_HOME");
        let temp = tempfile::TempDir::new().unwrap();
        crate::env::set_var("JCODE_HOME", temp.path());
        std::fs::create_dir_all(temp.path()).unwrap();

        let project_dir = tempfile::TempDir::new().unwrap();

        // A global overlay appends to the built-in default when no swarm-prompt.md exists.
        std::fs::write(
            temp.path().join("swarm-prompt-overlay.md"),
            "global overlay routing notes",
        )
        .unwrap();
        let prompt = load_swarm_prompt(Some(project_dir.path()));
        assert_eq!(
            prompt,
            format!(
                "{}\n\nglobal overlay routing notes",
                DEFAULT_SWARM_PROMPT.trim()
            )
        );

        // A project overlay appends ahead of the global overlay.
        std::fs::create_dir_all(project_dir.path().join(".jcode")).unwrap();
        std::fs::write(
            project_dir.path().join(".jcode/swarm-prompt-overlay.md"),
            "project overlay routing notes",
        )
        .unwrap();
        let prompt = load_swarm_prompt(Some(project_dir.path()));
        assert_eq!(
            prompt,
            format!(
                "{}\n\nproject overlay routing notes\n\nglobal overlay routing notes",
                DEFAULT_SWARM_PROMPT.trim()
            )
        );

        if let Some(prev_home) = prev_home {
            crate::env::set_var("JCODE_HOME", prev_home);
        } else {
            crate::env::remove_var("JCODE_HOME");
        }
    }

    #[test]
    fn project_replacement_wins_and_global_overlay_appends() {
        let _guard = crate::storage::lock_test_env();
        let prev_home = std::env::var_os("JCODE_HOME");
        let temp = tempfile::TempDir::new().unwrap();
        crate::env::set_var("JCODE_HOME", temp.path());
        std::fs::create_dir_all(temp.path()).unwrap();
        std::fs::write(temp.path().join("swarm-prompt.md"), "global swarm routing").unwrap();
        std::fs::write(
            temp.path().join("swarm-prompt-overlay.md"),
            "global overlay routing notes",
        )
        .unwrap();

        let project_dir = tempfile::TempDir::new().unwrap();
        std::fs::create_dir_all(project_dir.path().join(".jcode")).unwrap();
        std::fs::write(
            project_dir.path().join(".jcode/swarm-prompt.md"),
            "project swarm routing",
        )
        .unwrap();

        // The project swarm-prompt.md still fully replaces the base, and the
        // global overlay appends after it.
        let prompt = load_swarm_prompt(Some(project_dir.path()));
        assert_eq!(
            prompt,
            "project swarm routing\n\nglobal overlay routing notes"
        );

        if let Some(prev_home) = prev_home {
            crate::env::set_var("JCODE_HOME", prev_home);
        } else {
            crate::env::remove_var("JCODE_HOME");
        }
    }

    #[test]
    fn project_and_global_overlays_both_append() {
        let _guard = crate::storage::lock_test_env();
        let prev_home = std::env::var_os("JCODE_HOME");
        let temp = tempfile::TempDir::new().unwrap();
        crate::env::set_var("JCODE_HOME", temp.path());
        std::fs::create_dir_all(temp.path()).unwrap();
        std::fs::write(
            temp.path().join("swarm-prompt-overlay.md"),
            "global overlay routing notes",
        )
        .unwrap();

        let project_dir = tempfile::TempDir::new().unwrap();
        std::fs::create_dir_all(project_dir.path().join(".jcode")).unwrap();
        std::fs::write(
            project_dir.path().join(".jcode/swarm-prompt-overlay.md"),
            "project overlay routing notes",
        )
        .unwrap();

        // Both overlays append to the base, project first then global.
        let prompt = load_swarm_prompt(Some(project_dir.path()));
        assert_eq!(
            prompt,
            format!(
                "{}\n\nproject overlay routing notes\n\nglobal overlay routing notes",
                DEFAULT_SWARM_PROMPT.trim()
            )
        );

        if let Some(prev_home) = prev_home {
            crate::env::set_var("JCODE_HOME", prev_home);
        } else {
            crate::env::remove_var("JCODE_HOME");
        }
    }

    #[test]
    fn whitespace_only_overlay_is_ignored() {
        let _guard = crate::storage::lock_test_env();
        let prev_home = std::env::var_os("JCODE_HOME");
        let temp = tempfile::TempDir::new().unwrap();
        crate::env::set_var("JCODE_HOME", temp.path());
        std::fs::create_dir_all(temp.path()).unwrap();
        std::fs::write(temp.path().join("swarm-prompt-overlay.md"), "  \n\t\n").unwrap();

        let project_dir = tempfile::TempDir::new().unwrap();
        std::fs::create_dir_all(project_dir.path().join(".jcode")).unwrap();
        std::fs::write(
            project_dir.path().join(".jcode/swarm-prompt-overlay.md"),
            "\n   \n",
        )
        .unwrap();

        // Whitespace-only overlays append nothing, so the built-in default stands alone.
        let prompt = load_swarm_prompt(Some(project_dir.path()));
        assert_eq!(prompt, DEFAULT_SWARM_PROMPT.trim());

        if let Some(prev_home) = prev_home {
            crate::env::set_var("JCODE_HOME", prev_home);
        } else {
            crate::env::remove_var("JCODE_HOME");
        }
    }

    #[test]
    fn overlay_is_trimmed_and_blank_base_falls_through() {
        let _guard = crate::storage::lock_test_env();
        let prev_home = std::env::var_os("JCODE_HOME");
        let temp = tempfile::TempDir::new().unwrap();
        crate::env::set_var("JCODE_HOME", temp.path());
        std::fs::create_dir_all(temp.path()).unwrap();
        // Global base is the fallback when the project base is whitespace-only.
        std::fs::write(temp.path().join("swarm-prompt.md"), "global swarm routing").unwrap();

        let project_dir = tempfile::TempDir::new().unwrap();
        std::fs::create_dir_all(project_dir.path().join(".jcode")).unwrap();
        std::fs::write(project_dir.path().join(".jcode/swarm-prompt.md"), "  \n").unwrap();
        // Overlay padding is trimmed before appending.
        std::fs::write(
            project_dir.path().join(".jcode/swarm-prompt-overlay.md"),
            "\n  padded overlay  \n\n",
        )
        .unwrap();

        let prompt = load_swarm_prompt(Some(project_dir.path()));
        assert_eq!(prompt, "global swarm routing\n\npadded overlay");

        if let Some(prev_home) = prev_home {
            crate::env::set_var("JCODE_HOME", prev_home);
        } else {
            crate::env::remove_var("JCODE_HOME");
        }
    }
}
