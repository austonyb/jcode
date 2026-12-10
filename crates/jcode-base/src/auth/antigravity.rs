//! Antigravity authentication, which belongs exclusively to Google's official
//! `agy` CLI.
//!
//! Jcode deliberately implements **no** Antigravity OAuth of its own: no client
//! id or secret, no authorization URL, no loopback callback, no token exchange
//! or refresh, and no credential file. The only supported sign-in is
//! `agy acp --login`, which `agy` owns end to end, and the only thing jcode
//! stores about Antigravity is nothing at all. Chat runs over ACP against that
//! same `agy` session (see `jcode-provider-antigravity-runtime`).
//!
//! Anything that looks like a jcode-side Antigravity credential path is a
//! regression; `agy_is_the_only_oauth_path` below guards the invariant.

/// Resolve the official Antigravity CLI without inspecting OAuth credentials.
/// An explicit override is authoritative, including when it is invalid.
pub fn official_cli_path() -> Option<std::path::PathBuf> {
    if let Some(path) = jcode_env::var_os("JCODE_ANTIGRAVITY_CLI") {
        let path = std::path::PathBuf::from(path);
        return executable_file(&path).then_some(path);
    }
    jcode_env::var_os("PATH").and_then(|paths| {
        let candidates = super::commands::command_candidates("agy");
        std::env::split_paths(&paths)
            .flat_map(|dir| candidates.iter().map(move |name| dir.join(name)))
            .find(|path| executable_file(path))
    })
}

fn executable_file(path: &std::path::Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub fn official_cli_available() -> bool {
    official_cli_path().is_some()
}

/// The single error every Antigravity sign-in surface shows when `agy` is not
/// installed. Kept here so the CLI, the TUI and the scriptable flows cannot
/// drift into offering a jcode-side login instead.
pub fn missing_cli_error() -> anyhow::Error {
    anyhow::anyhow!(
        "Official Antigravity CLI not found. Antigravity sign-in is handled only by Google's `agy` CLI: install `agy` (or set JCODE_ANTIGRAVITY_CLI), then run `jcode login --provider antigravity` or `agy acp --login`."
    )
}

/// Let the official CLI own its interactive authentication and token storage.
pub async fn login_official_cli(no_browser: bool) -> anyhow::Result<()> {
    anyhow::ensure!(
        !no_browser,
        "Antigravity ACP does not support jcode --no-browser. Run `agy acp --login` directly using the official CLI's supported login options."
    );
    let executable = official_cli_path().ok_or_else(missing_cli_error)?;
    let status = jcode_env::tokio_command(executable)
        .args(["acp", "--login"])
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit())
        .status()
        .await?;
    anyhow::ensure!(
        status.success(),
        "Official Antigravity login failed ({status}). Run `agy acp --login` directly for diagnostics."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::lock_test_env;

    #[test]
    fn official_cli_override_is_authoritative_and_ignores_tokens() {
        let _guard = lock_test_env();
        let previous = jcode_env::var_os("JCODE_ANTIGRAVITY_CLI");
        let dir = tempfile::tempdir().unwrap();
        crate::env::set_var("JCODE_ANTIGRAVITY_CLI", dir.path().join("missing-agy"));
        assert!(!official_cli_available());
        crate::env::set_var("JCODE_ANTIGRAVITY_CLI", std::env::current_exe().unwrap());
        assert!(official_cli_available());
        crate::env::set_var("JCODE_ANTIGRAVITY_CLI", dir.path());
        assert!(!official_cli_available(), "a directory is not a CLI");
        match previous {
            Some(value) => crate::env::set_var("JCODE_ANTIGRAVITY_CLI", value),
            None => crate::env::remove_var("JCODE_ANTIGRAVITY_CLI"),
        }
    }

    #[tokio::test]
    async fn official_login_rejects_no_browser_before_launching() {
        let error = login_official_cli(true).await.unwrap_err().to_string();
        assert!(error.contains("--no-browser"));
        assert!(error.contains("agy acp --login"));
    }

    #[tokio::test]
    async fn missing_cli_points_only_at_agy() {
        let _guard = lock_test_env();
        let previous = jcode_env::var_os("JCODE_ANTIGRAVITY_CLI");
        let dir = tempfile::tempdir().unwrap();
        crate::env::set_var("JCODE_ANTIGRAVITY_CLI", dir.path().join("missing-agy"));
        let error = login_official_cli(false).await.unwrap_err().to_string();
        assert!(error.contains("agy"), "unexpected error: {error}");
        assert!(
            !error.to_lowercase().contains("paste"),
            "the missing-CLI error must not offer a jcode-side login: {error}"
        );
        match previous {
            Some(value) => crate::env::set_var("JCODE_ANTIGRAVITY_CLI", value),
            None => crate::env::remove_var("JCODE_ANTIGRAVITY_CLI"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn official_login_invokes_acp_login() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = lock_test_env();
        let dir = tempfile::tempdir().unwrap();
        let previous_cli = jcode_env::var_os("JCODE_ANTIGRAVITY_CLI");
        let previous_home = jcode_env::var_os("JCODE_HOME");
        crate::env::set_var("JCODE_HOME", dir.path());
        let cli = dir.path().join("agy");
        std::fs::write(
            &cli,
            "#!/bin/sh\n[ \"$#\" = 2 ] && [ \"$1\" = acp ] && [ \"$2\" = --login ]\n",
        )
        .unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        crate::env::set_var("JCODE_ANTIGRAVITY_CLI", &cli);
        login_official_cli(false).await.unwrap();
        // The official CLI owns credential storage: jcode must not have written
        // an Antigravity credential of its own anywhere in its home.
        let stored: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().to_lowercase())
            .filter(|name| name.contains("antigravity") && name.ends_with(".json"))
            .collect();
        assert!(
            stored.is_empty(),
            "jcode must not store Antigravity credentials: {stored:?}"
        );
        std::fs::write(&cli, "#!/bin/sh\nexit 7\n").unwrap();
        assert!(
            login_official_cli(false)
                .await
                .unwrap_err()
                .to_string()
                .contains("failed")
        );
        match previous_cli {
            Some(value) => crate::env::set_var("JCODE_ANTIGRAVITY_CLI", value),
            None => crate::env::remove_var("JCODE_ANTIGRAVITY_CLI"),
        }
        match previous_home {
            Some(value) => crate::env::set_var("JCODE_HOME", value),
            None => crate::env::remove_var("JCODE_HOME"),
        }
    }

    /// Antigravity OAuth is `agy`'s alone. This module is the only place a
    /// jcode-side Antigravity credential flow could live, so it must contain no
    /// OAuth client identity, no Google OAuth endpoint, and no token storage.
    #[test]
    fn agy_is_the_only_oauth_path() {
        let source = include_str!("antigravity.rs").to_lowercase();
        // Each needle is split so this assertion is not itself a match.
        for forbidden in [
            concat!("googleuser", "content.com"),
            concat!("gocspx", "-"),
            concat!("accounts.", "google.com"),
            concat!("oauth2.", "googleapis.com"),
            concat!("client", "_secret"),
            concat!("code", "_verifier"),
            concat!("refresh", "_token"),
            concat!("antigravity", "_oauth.json"),
            concat!("generate", "_pkce"),
            concat!("wait_for", "_callback"),
            concat!("load", "codeassist"),
        ] {
            assert!(
                !source.contains(forbidden),
                "jcode must not implement Antigravity OAuth itself; found {forbidden:?}"
            );
        }
        assert!(source.contains("agy acp --login"));
    }
}
