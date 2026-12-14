//! HOPSOFT: project model policy read from `.ai.models.toml`.
//!
//! jcode reads `~/.jcode/config.toml` once per server process, and `JCODE_MODEL`
//! reaches a session only when the same launch also spawned the server. A client
//! that joins an already-running server gets the server's frozen default, so a
//! project's model choice was silently ignored.
//!
//! The server now reads the `[jcode]` section of `.ai.models.toml`, the
//! cross-harness model file `ai models` writes, per session and keyed by the
//! session's working directory, so it applies whichever client started the server:
//!
//! ```toml
//! [jcode]
//! primary    = "ollama-proxy:deepseek-v4-pro"   # new sessions
//! background = "ollama-proxy:deepseek-v4-flash" # memory sidecar
//! swarm      = ["ollama-proxy", "local-rx-proxy:qwen*"] # swarm allowlist, enforced
//! ```
//!
//! Lookup, first hit wins: the nearest `.ai.models.toml` at or above the working
//! directory (stopping below `$HOME`), then the main checkout's file when the
//! directory is a linked git worktree, then `~/.ai.models.toml` as the
//! machine-wide default. With no file anywhere, or no `[jcode]` section, or a
//! file that does not parse, jcode behaves exactly as it does without this module.
//!
//! Every key is optional and overrides the global config only when present.
//! The schema matches `ai models` (`~/.config/nushell/modules/ai/models.nu`):
//! `primary` and `background` name one model (an older list form is read as its first
//! entry), `swarm` is a list where an entry without a `:` means every model under that
//! prefix, and the older keys `main` (for `primary`) and `providers` (for `swarm`) still read.
//! See docs/hopsoft/project-models.md.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::Deserialize;

use crate::config::AgentsConfig;

pub use jcode_config_types::hopsoft::{
    fold_legacy_route_prefix, swarm_allowlist_entry_matches, swarm_allowlist_has_patterns,
};

/// The file name `ai models` writes, at a project root or in `$HOME`.
pub const MODELS_FILE: &str = ".ai.models.toml";

/// A role value: `ai models` writes lists, and hand edits often use a string.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(untagged)]
enum RoleValue {
    One(String),
    Many(Vec<String>),
    /// Anything else (a number, a table) degrades to no value, never a parse error.
    Other(toml::Value),
}

impl RoleValue {
    fn entries(&self) -> Vec<String> {
        let raw = match self {
            Self::One(value) => vec![value.clone()],
            Self::Many(values) => values.clone(),
            Self::Other(_) => Vec::new(),
        };
        raw.into_iter()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .collect()
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
struct JcodeSection {
    primary: Option<RoleValue>,
    /// Legacy name for `primary`, still present in older files.
    main: Option<RoleValue>,
    background: Option<RoleValue>,
    swarm: Option<RoleValue>,
    /// Legacy name for `swarm`, still present in older files.
    providers: Option<RoleValue>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
struct ModelsFile {
    jcode: Option<JcodeSection>,
}

/// The jcode model policy from one `.ai.models.toml`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectModels {
    primary: Option<String>,
    background: Option<String>,
    allowlist: Option<Vec<String>>,
}

impl ProjectModels {
    fn from_section(section: &JcodeSection) -> Self {
        // Legacy prefixes (`ollama-cloud`, `grok-build`, ...) fold to the
        // `<provider>-<channel>` names jcode routes on.
        let first = |role: &Option<RoleValue>| {
            role.as_ref()
                .and_then(|value| value.entries().into_iter().next())
                .map(|entry| fold_legacy_route_prefix(&entry))
        };
        let primary = first(&section.primary).or_else(|| first(&section.main));
        // `swarm` wins over the legacy `providers` when a file has both.
        let swarm = section.swarm.as_ref().or(section.providers.as_ref());
        let allowlist = swarm.map(|value| {
            let mut entries: Vec<String> = Vec::new();
            for entry in value.entries() {
                let entry = fold_legacy_route_prefix(&entry);
                let entry = if entry.contains(':') {
                    entry
                } else {
                    format!("{entry}:*")
                };
                if !entries.contains(&entry) {
                    entries.push(entry);
                }
            }
            entries
        });
        Self {
            primary,
            background: first(&section.background),
            // An empty `swarm` list states no constraint, same as `ai models`.
            allowlist: allowlist.filter(|entries| !entries.is_empty()),
        }
    }

    /// The model for new sessions (`primary`, first entry), if any.
    pub fn default_model(&self) -> Option<&str> {
        self.primary.as_deref()
    }

    /// The memory sidecar model (`background`, first entry), if any.
    pub fn memory_model(&self) -> Option<&str> {
        self.background.as_deref()
    }

    /// `global` with this file's policy layered on top. A `swarm` list turns
    /// agent model selection on and becomes the allowlist; with none, the global
    /// `[agents]` policy stands unchanged.
    pub fn apply_agents(&self, global: &AgentsConfig) -> AgentsConfig {
        let mut agents = global.clone();
        if let Some(allowlist) = &self.allowlist {
            agents.swarm_model_selection = true;
            agents.swarm_model_allowlist = allowlist.clone();
        }
        if let Some(memory) = &self.background {
            agents.memory_model = Some(memory.clone());
        }
        agents
    }
}

/// The `.ai.models.toml` that applies to `working_dir`, if one exists.
pub fn models_file_path(working_dir: &Path) -> Option<PathBuf> {
    models_file_path_with_home(working_dir, dirs::home_dir().as_deref())
}

fn models_file_path_with_home(working_dir: &Path, home: Option<&Path>) -> Option<PathBuf> {
    for dir in working_dir.ancestors() {
        // `$HOME`'s file is the machine-wide default, consulted last.
        if home == Some(dir) {
            break;
        }
        let candidate = dir.join(MODELS_FILE);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(main) = main_checkout_of_worktree(working_dir).filter(|main| main != working_dir) {
        let candidate = main.join(MODELS_FILE);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    home.map(|home| home.join(MODELS_FILE))
        .filter(|candidate| candidate.is_file())
}

/// The main checkout of the linked git worktree containing `dir`, read from the
/// worktree's `.git` file (`gitdir: <main>/.git/worktrees/<name>`), so no git
/// process is spawned on the session-start path.
fn main_checkout_of_worktree(dir: &Path) -> Option<PathBuf> {
    let root = dir.ancestors().find(|d| d.join(".git").exists())?;
    let git = root.join(".git");
    if !git.is_file() {
        return None;
    }
    let content = std::fs::read_to_string(&git).ok()?;
    let gitdir = PathBuf::from(content.trim().strip_prefix("gitdir:")?.trim());
    // <main>/.git/worktrees/<name> -> <main>
    let dot_git = gitdir.parent()?.parent()?;
    (dot_git.file_name()? == ".git").then(|| dot_git.parent().map(Path::to_path_buf))?
}

type CacheEntry = (PathBuf, Option<SystemTime>, ProjectModels);

fn cache() -> &'static Mutex<Vec<CacheEntry>> {
    static CACHE: std::sync::OnceLock<Mutex<Vec<CacheEntry>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn parse(path: &Path) -> ProjectModels {
    let Ok(text) = std::fs::read_to_string(path) else {
        return ProjectModels::default();
    };
    match toml::from_str::<ModelsFile>(&text) {
        Ok(file) => file
            .jcode
            .as_ref()
            .map(ProjectModels::from_section)
            .unwrap_or_default(),
        Err(error) => {
            crate::logging::warn(&format!("Ignoring malformed {}: {error}", path.display()));
            ProjectModels::default()
        }
    }
}

fn for_path(path: PathBuf) -> ProjectModels {
    let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    let mut cache = cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((_, cached_mtime, models)) = cache.iter().find(|(p, _, _)| *p == path)
        && *cached_mtime == mtime
    {
        return models.clone();
    }
    let models = parse(&path);
    cache.retain(|(p, _, _)| *p != path);
    cache.push((path, mtime, models.clone()));
    models
}

/// The jcode model policy for `working_dir`, re-read when its file changes.
/// Empty when no `.ai.models.toml` applies.
pub fn for_dir(working_dir: Option<&Path>) -> ProjectModels {
    working_dir
        .and_then(models_file_path)
        .map(for_path)
        .unwrap_or_default()
}

/// The effective `[agents]` policy for a session working in `working_dir`.
pub fn agents_for_dir(working_dir: Option<&Path>) -> AgentsConfig {
    for_dir(working_dir).apply_agents(&crate::config::config().agents)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, body: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(MODELS_FILE), body).unwrap();
    }

    fn models(body: &str) -> ProjectModels {
        let file: ModelsFile = toml::from_str(body).unwrap();
        file.jcode
            .as_ref()
            .map(ProjectModels::from_section)
            .unwrap_or_default()
    }

    #[test]
    fn reads_the_schema_ai_models_writes() {
        let m = models(
            "[jcode]\nprimary = \"ollama-cloud:pro\"\nbackground = \"ollama-cloud:flash\"\nswarm = [\"ollama-cloud\", \"claude-oauth\"]\n",
        );
        assert_eq!(m.default_model(), Some("ollama-proxy:pro"));
        assert_eq!(m.memory_model(), Some("ollama-proxy:flash"));
        let agents = m.apply_agents(&AgentsConfig::default());
        assert!(agents.swarm_model_selection);
        assert_eq!(
            agents.swarm_model_allowlist,
            vec!["ollama-proxy:*".to_string(), "claude-oauth:*".to_string()]
        );
        // Both the legacy and the canonical spelling of a request match.
        for request in ["ollama-cloud:any", "ollama-proxy:any"] {
            assert!(
                agents.validate_swarm_model_request(Some(request)).is_ok(),
                "{request}"
            );
        }
        assert!(
            agents
                .validate_swarm_model_request(Some("fireworks-gw:x"))
                .is_err()
        );
        assert_eq!(agents.memory_model.as_deref(), Some("ollama-proxy:flash"));
    }

    #[test]
    fn older_shapes_still_read() {
        // List-valued roles (first entry wins) and the legacy `providers` key.
        let m = models(
            "[jcode]\nprimary = [\"ollama-cloud:pro\", \"vultr:pro\"]\nbackground = [\"ollama-cloud:flash\"]\nproviders = [\"ollama-cloud\"]\n",
        );
        assert_eq!(m.default_model(), Some("ollama-proxy:pro"));
        assert_eq!(m.memory_model(), Some("ollama-proxy:flash"));
        assert_eq!(
            m.apply_agents(&AgentsConfig::default())
                .swarm_model_allowlist,
            vec!["ollama-proxy:*".to_string()]
        );
    }

    #[test]
    fn legacy_prefixes_fold_in_every_role() {
        let m = models(
            "[jcode]\nprimary = \"grok-build:g\"\nbackground = \"hf\"\nswarm = [\"vultr:m*\", \"fireworks-gw:x\"]\n",
        );
        assert_eq!(m.default_model(), Some("grok-oauth:g"));
        assert_eq!(m.memory_model(), Some("huggingface-proxy"));
        let agents = m.apply_agents(&AgentsConfig::default());
        assert_eq!(
            agents.swarm_model_allowlist,
            vec![
                "vultr-proxy:m*".to_string(),
                "fireworks-proxy:x".to_string()
            ]
        );
        assert!(
            agents
                .validate_swarm_model_request(Some("vultr:model"))
                .is_ok()
        );
    }

    #[test]
    fn swarm_wins_over_legacy_providers() {
        let m = models("[jcode]\nswarm = [\"local-rx\"]\nproviders = [\"ollama-cloud\"]\n");
        assert_eq!(
            m.apply_agents(&AgentsConfig::default())
                .swarm_model_allowlist,
            vec!["local-rx-proxy:*".to_string()]
        );
    }

    #[test]
    fn hand_edit_shapes_degrade_instead_of_failing() {
        // A bare string, a legacy `main`, a pinned entry, and a pattern.
        let m = models(
            "[jcode]\nmain = \"legacy:m\"\nswarm = [\"claude-oauth:claude-fable-5\", \"local-rx:qwen*\", \"local-rx:qwen*\"]\n",
        );
        assert_eq!(m.default_model(), Some("legacy:m"));
        let agents = m.apply_agents(&AgentsConfig::default());
        assert_eq!(
            agents.swarm_model_allowlist,
            vec![
                "claude-oauth:claude-fable-5".to_string(),
                "local-rx-proxy:qwen*".to_string()
            ]
        );
        // `primary` wins over legacy `main`.
        let both = models("[jcode]\nprimary = \"new\"\nmain = \"old\"\n");
        assert_eq!(both.default_model(), Some("new"));
        // A wrong type yields no value rather than a parse error.
        let odd = models("[jcode]\nprimary = 42\nswarm = \"ollama-cloud\"\n");
        assert_eq!(odd.default_model(), None);
        assert_eq!(
            odd.apply_agents(&AgentsConfig::default())
                .swarm_model_allowlist,
            vec!["ollama-proxy:*".to_string()]
        );
    }

    #[test]
    fn absent_or_empty_policy_leaves_global_config_untouched() {
        let global = AgentsConfig {
            swarm_model: Some("global:model".into()),
            memory_model: Some("global:memory".into()),
            ..AgentsConfig::default()
        };
        for body in [
            "",
            "[claude]\nprimary = \"opus\"\n",
            "[jcode]\nswarm = []\n",
            "[jcode]\nproviders = []\n",
        ] {
            let merged = models(body).apply_agents(&global);
            assert!(!merged.swarm_model_selection, "{body}");
            assert!(merged.swarm_model_allowlist.is_empty(), "{body}");
            assert_eq!(merged.swarm_model.as_deref(), Some("global:model"));
            assert_eq!(merged.memory_model.as_deref(), Some("global:memory"));
        }
    }

    #[test]
    fn project_overrides_home_and_home_is_the_fallback() {
        let home = tempfile::TempDir::new().unwrap();
        let project = home.path().join("code/proj");
        let sub = project.join("src");
        std::fs::create_dir_all(&sub).unwrap();

        // No file anywhere: nothing applies.
        assert_eq!(models_file_path_with_home(&sub, Some(home.path())), None);

        // Only $HOME's file: it is the machine-wide default.
        write(home.path(), "[jcode]\nprimary = \"home:m\"\n");
        assert_eq!(
            models_file_path_with_home(&sub, Some(home.path())),
            Some(home.path().join(MODELS_FILE))
        );

        // A project file overrides it, found from a subdirectory.
        write(&project, "[jcode]\nprimary = \"proj:m\"\n");
        assert_eq!(
            models_file_path_with_home(&sub, Some(home.path())),
            Some(project.join(MODELS_FILE))
        );
    }

    #[test]
    fn edits_are_picked_up_without_restart() {
        let root = tempfile::TempDir::new().unwrap();
        let path = root.path().join(MODELS_FILE);
        write(root.path(), "[jcode]\nprimary = \"m1\"\n");
        assert_eq!(for_path(path.clone()).default_model(), Some("m1"));
        // Force a distinct mtime even on coarse filesystems.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        write(root.path(), "[jcode]\nprimary = \"m2\"\n");
        assert_eq!(for_path(path).default_model(), Some("m2"));
    }

    #[test]
    fn malformed_file_degrades_to_default() {
        let root = tempfile::TempDir::new().unwrap();
        write(root.path(), "[jcode\nnot toml");
        assert_eq!(
            for_path(root.path().join(MODELS_FILE)),
            ProjectModels::default()
        );
    }

    #[test]
    fn linked_worktree_falls_back_to_main_checkout() {
        let base = tempfile::TempDir::new().unwrap();
        let main = base.path().join("proj");
        let wt = base.path().join("proj-feature");
        std::fs::create_dir_all(main.join(".git/worktrees/proj-feature")).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(
            wt.join(".git"),
            format!(
                "gitdir: {}\n",
                main.join(".git/worktrees/proj-feature").display()
            ),
        )
        .unwrap();
        write(&main, "[jcode]\nprimary = \"main:model\"\n");
        assert_eq!(
            models_file_path_with_home(&wt, None),
            Some(main.join(MODELS_FILE))
        );

        write(&wt, "[jcode]\nprimary = \"wt:model\"\n");
        assert_eq!(
            models_file_path_with_home(&wt, None),
            Some(wt.join(MODELS_FILE))
        );
    }
}
