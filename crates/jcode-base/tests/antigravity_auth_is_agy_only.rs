//! Workspace invariant: Google Antigravity authentication is allowed **only**
//! through the official `agy` CLI.
//!
//! Jcode used to implement a full Antigravity OAuth client (embedded Google
//! desktop client id and secret, loopback callback, token exchange and refresh,
//! an `antigravity_oauth.json` credential file, and credentialed calls to
//! private Cloud Code endpoints). All of that is gone: `agy acp --login` owns
//! sign-in and keeps its own credentials, and chat runs over ACP against that
//! same `agy` process.
//!
//! This test scans the workspace's own sources so the removed paths cannot
//! quietly return through any surface (CLI, TUI, SDK, provider runtimes).

use std::path::{Path, PathBuf};

/// Workspace root, two levels up from this crate.
fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

/// Every first-party Rust/TypeScript source file, excluding build output and
/// this test (which necessarily names the patterns it forbids).
fn sources(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.join("crates"), root.join("src"), root.join("sdk")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if path.is_dir() {
                if !matches!(name.as_str(), "target" | "node_modules" | "dist" | ".git") {
                    stack.push(path);
                }
                continue;
            }
            if path == Path::new(file!()) || name == "antigravity_auth_is_agy_only.rs" {
                continue;
            }
            if matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("rs" | "ts")
            ) {
                found.push(path);
            }
        }
    }
    assert!(
        found.len() > 100,
        "source scan found too few files: {}",
        found.len()
    );
    found
}

/// Hits for `needle`, as `path:line` locations.
fn hits(files: &[PathBuf], needle: &str) -> Vec<String> {
    let mut found = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        for (index, line) in text.lines().enumerate() {
            if line.contains(needle) {
                found.push(format!("{}:{}", path.display(), index + 1));
            }
        }
    }
    found
}

#[test]
fn no_embedded_antigravity_oauth_client_credentials() {
    let files = sources(&workspace_root());
    // The Antigravity desktop OAuth client jcode used to impersonate, and the
    // env overrides that selected a different one.
    for needle in [
        "1071006060591-tmhssin2h21lcre235vtolojh4g403ep",
        concat!("GOCSPX", "-K58FWR486LdLJ1mLB8sXC4z6qDAf"),
        "JCODE_ANTIGRAVITY_CLIENT_ID",
        "JCODE_ANTIGRAVITY_CLIENT_SECRET",
    ] {
        let found = hits(&files, needle);
        assert!(
            found.is_empty(),
            "Antigravity OAuth belongs to `agy`; {needle} must not appear in jcode: {found:?}"
        );
    }
}

#[test]
fn no_jcode_side_antigravity_credential_store() {
    let files = sources(&workspace_root());
    for needle in [
        "antigravity_oauth.json",
        "AntigravityTokens",
        "load_antigravity_oauth_tokens",
    ] {
        let found = hits(&files, needle);
        assert!(
            found.is_empty(),
            "jcode must not read or write an Antigravity credential; {needle}: {found:?}"
        );
    }
}

#[test]
fn no_credentialed_antigravity_private_api_calls() {
    let files = sources(&workspace_root());
    // `loadCodeAssist` resolved a Cloud Code project with a jcode-held Google
    // access token, and the catalog fetch used the same token. Both are now the
    // ACP session's job. Gemini keeps its own Code Assist flow, so the project
    // lookup is only forbidden in Antigravity's own files.
    let antigravity_files: Vec<_> = files
        .iter()
        .filter(|path| path.to_string_lossy().contains("antigravity"))
        .cloned()
        .collect();
    assert!(
        !antigravity_files.is_empty(),
        "no Antigravity sources found"
    );
    let found = hits(&antigravity_files, "loadCodeAssist");
    assert!(
        found.is_empty(),
        "Antigravity project lookup needs `agy`'s session, not a jcode token: {found:?}"
    );
    for needle in [
        "fetch_catalog_snapshot(",
        "antigravity_headers",
        "ANTIGRAVITY_SCOPES",
    ] {
        let found = hits(&files, needle);
        assert!(
            found.is_empty(),
            "credentialed Antigravity call surface must stay removed; {needle}: {found:?}"
        );
    }
}

#[test]
fn antigravity_login_entry_points_run_only_agy() {
    let root = workspace_root();
    let auth = std::fs::read_to_string(root.join("crates/jcode-base/src/auth/antigravity.rs"))
        .expect("read antigravity auth module");
    assert!(
        auth.contains("acp\", \"--login"),
        "the only Antigravity login must invoke `agy acp --login`"
    );
    // The module exposes CLI discovery plus the CLI login, and nothing else
    // that could authenticate.
    let exported: Vec<&str> = auth
        .lines()
        .filter(|line| line.trim_start().starts_with("pub fn") || line.contains("pub async fn"))
        .collect();
    assert_eq!(
        exported.len(),
        4,
        "unexpected public surface in Antigravity auth: {exported:?}"
    );

    let tui =
        std::fs::read_to_string(root.join("crates/jcode-tui/src/tui/app/auth_antigravity_cli.rs"))
            .expect("read TUI Antigravity login");
    assert!(
        tui.contains("missing_cli_error"),
        "the TUI must report the missing CLI instead of falling back to its own OAuth"
    );
}

/// Structural backstop for the rule above: the Antigravity crates carry no
/// HTTP client, so no amount of later editing inside them can reach Google's
/// private Cloud Code endpoints at all. Chat and catalog data arrive over ACP
/// on `agy`'s stdio, which is the supported integration. A dependency added
/// here would reopen exactly the path that required a jcode-held Google token.
#[test]
fn antigravity_crates_have_no_http_client() {
    let root = workspace_root();
    for crate_dir in [
        "crates/jcode-provider-antigravity",
        "crates/jcode-provider-antigravity-runtime",
    ] {
        let manifest = std::fs::read_to_string(root.join(crate_dir).join("Cargo.toml"))
            .unwrap_or_else(|error| panic!("read {crate_dir}/Cargo.toml: {error}"));
        for client in ["reqwest", "hyper", "ureq", "isahc", "curl"] {
            assert!(
                !manifest.contains(client),
                "{crate_dir} must not depend on {client}: Antigravity traffic belongs to \
                 `agy` over ACP, never to a jcode HTTP call against a private endpoint"
            );
        }
    }
}

/// The pieces needed to *shape* a private Cloud Code request stay inside the
/// pure protocol crate that defines them, unexported and uncalled. These are
/// the headers that made jcode's traffic look like the official Antigravity
/// IDE, plus the `fetchAvailableModels` response parser. A user anywhere else
/// means something is assembling that request again.
#[test]
fn private_api_request_shaping_has_no_users() {
    let files = sources(&workspace_root());
    let users: Vec<_> = files
        .iter()
        .filter(|path| !path.ends_with("crates/jcode-provider-antigravity/src/lib.rs"))
        .cloned()
        .collect();
    for needle in [
        "X_GOOG_API_CLIENT",
        "antigravity_user_agent",
        "client_metadata_header",
        "parse_fetch_available_models_response",
        "FetchAvailableModelsResponse",
    ] {
        let found = hits(&users, needle);
        assert!(
            found.is_empty(),
            "{needle} shapes a private Antigravity API request and must stay unused: {found:?}"
        );
    }
}

/// The private Cloud Code RPC URLs stay confined to the pure protocol crate
/// that defines them. A call site anywhere else would mean jcode is addressing
/// Google's internal Antigravity backend directly again.
#[test]
fn private_cloud_code_rpc_urls_have_no_callers() {
    let files = sources(&workspace_root());
    let callers: Vec<_> = files
        .iter()
        .filter(|path| !path.ends_with("crates/jcode-provider-antigravity/src/lib.rs"))
        .cloned()
        .collect();
    for needle in [
        "fetch_models_api_url",
        "generate_content_api_url",
        "stream_generate_content_api_url",
    ] {
        let found = hits(&callers, needle);
        assert!(
            found.is_empty(),
            "{needle} addresses a private Antigravity endpoint and must have no callers: {found:?}"
        );
    }
}
