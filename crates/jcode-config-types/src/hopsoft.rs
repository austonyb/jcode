//! HOPSOFT: fork-owned config-type helpers.
//!
//! Shared files keep only marked integration points (`// HOPSOFT:`).

/// Whether one `agents.swarm_model_allowlist` entry permits `model`.
///
/// An entry is an exact model/route id, `*` for any model, or a prefix ending
/// in `*` (`ollama-cloud:*`, `local-rx:qwen*`). Patterns let a gateway with
/// thousands of models be allowed without listing every id.
pub fn swarm_allowlist_entry_matches(entry: &str, model: &str) -> bool {
    let entry = entry.trim();
    let model = model.trim();
    if model.is_empty() || entry.is_empty() {
        return false;
    }
    match entry.strip_suffix('*') {
        Some(prefix) => model.starts_with(prefix),
        None => entry == model,
    }
}

/// Whether any allowlist entry is a pattern rather than an exact id.
pub fn swarm_allowlist_has_patterns(allowlist: &[String]) -> bool {
    allowlist.iter().any(|entry| entry.trim().ends_with('*'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_entries_match_only_themselves() {
        assert!(swarm_allowlist_entry_matches(
            "openai:gpt-5.5",
            "openai:gpt-5.5"
        ));
        assert!(!swarm_allowlist_entry_matches(
            "openai:gpt-5.5",
            "openai:gpt-5.5-mini"
        ));
        assert!(!swarm_allowlist_entry_matches("gpt-5.5", "openai:gpt-5.5"));
    }

    #[test]
    fn star_matches_any_nonempty_model() {
        assert!(swarm_allowlist_entry_matches("*", "anything:goes"));
        assert!(!swarm_allowlist_entry_matches("*", "  "));
    }

    #[test]
    fn prefix_patterns_match_a_gateway_profile() {
        assert!(swarm_allowlist_entry_matches(
            "ollama-cloud:*",
            "ollama-cloud:deepseek-v4.1-flash"
        ));
        assert!(swarm_allowlist_entry_matches(
            "local-rx:qwen*",
            "local-rx:qwen3.6-35b-a3b-8bit"
        ));
        assert!(!swarm_allowlist_entry_matches(
            "ollama-cloud:*",
            "fireworks-gw:deepseek"
        ));
        assert!(!swarm_allowlist_entry_matches(
            "ollama-cloud:*",
            "ollama-cloud"
        ));
    }

    #[test]
    fn pattern_detection() {
        assert!(swarm_allowlist_has_patterns(&["a:b".into(), "c:*".into()]));
        assert!(!swarm_allowlist_has_patterns(&["a:b".into()]));
    }
}

/// Legacy route prefixes and the `<provider>-<channel>` names that replace them.
const LEGACY_ROUTE_PREFIXES: &[(&str, &str)] = &[
    ("ollama-cloud", "ollama-proxy"),
    ("hf", "huggingface-proxy"),
    ("vultr", "vultr-proxy"),
    ("local-rx", "local-rx-proxy"),
    ("openrouter-gw", "openrouter-proxy"),
    ("deepinfra-gw", "deepinfra-proxy"),
    ("fireworks-gw", "fireworks-proxy"),
    ("grok-build", "grok-oauth"),
];

/// Fold a legacy route prefix to its canonical `<provider>-<channel>` name.
///
/// Accepts a bare prefix (`ollama-cloud`), a `prefix:model` spec, or a
/// `prefix:pattern*` allowlist entry. Anything else is returned unchanged.
pub fn fold_legacy_route_prefix(entry: &str) -> String {
    let entry = entry.trim();
    let (prefix, rest) = match entry.split_once(':') {
        Some((prefix, rest)) => (prefix, Some(rest)),
        None => (entry, None),
    };
    match LEGACY_ROUTE_PREFIXES.iter().find(|(old, _)| *old == prefix) {
        Some((_, new)) => match rest {
            Some(rest) => format!("{new}:{rest}"),
            None => (*new).to_string(),
        },
        None => entry.to_string(),
    }
}

#[cfg(test)]
mod legacy_fold_tests {
    use super::*;

    #[test]
    fn folds_every_legacy_prefix_bare_and_with_model() {
        for (old, new) in LEGACY_ROUTE_PREFIXES {
            assert_eq!(fold_legacy_route_prefix(old), *new);
            assert_eq!(
                fold_legacy_route_prefix(&format!("{old}:m*")),
                format!("{new}:m*")
            );
        }
    }

    #[test]
    fn leaves_current_and_unknown_specs_alone() {
        for spec in [
            "ollama-proxy:m",
            "claude-oauth:opus",
            "grok-oauth:g",
            "*",
            "gpt-5",
            "hfx:m",
        ] {
            assert_eq!(fold_legacy_route_prefix(spec), spec);
        }
    }
}
