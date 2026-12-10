//! HOPSOFT: opt-in nested swarm spawning policy.
//!
//! Upstream jcode is root-only fan-out: every spawn from a non-root session is
//! refused unconditionally. This module turns the permitted spawn depth into a
//! configuration value, `agents.swarm_max_spawn_depth`, while keeping the
//! default behavior byte-for-byte identical to upstream.
//!
//! The key is the deepest spawn-tree depth at which a NEW member may be
//! created, where the root session that first spawns is depth 0:
//!
//! - `0` disables spawning entirely, for every session including the root.
//!   Rather than failing at config load, a `0` is honored as written and every
//!   spawn is refused with a message naming the key, so a user can switch
//!   swarming off without editing prompts or tooling.
//! - `1` (the default) permits only the root to spawn: a depth-0 requester
//!   creates depth-1 members, which may not spawn. This is upstream behavior.
//! - `2` permits one nested level: depth-1 sub-coordinators create depth-2
//!   workers, which may not spawn.
//!
//! Values above [`MAX_SPAWN_DEPTH_CEILING`] are clamped, so no configuration
//! can enable unbounded recursion. The clamp is surfaced rather than silent:
//! [`clamp_report`] describes it for callers that log or display the value.
//!
//! Depth itself is evaluated from the live report-back chain at spawn time, so
//! reparenting after a mid-tree member leaves keeps the gate correct. That
//! lookup needs the server's swarm state and lives in
//! `jcode-app-core/src/server/hopsoft/nested_swarm.rs`; everything here is
//! pure policy over a depth that the caller already resolved.

/// Config key this policy reads, named in every refusal so an agent can tell a
/// policy refusal from a bug.
pub const CONFIG_KEY: &str = "agents.swarm_max_spawn_depth";

/// Hard maximum for `agents.swarm_max_spawn_depth`. One nested level is the
/// most the fork permits: deeper trees multiply worker count and token spend
/// without a coordination story for the shared swarm plan, which stays
/// root-only at every setting.
pub const MAX_SPAWN_DEPTH_CEILING: u32 = 2;

/// The configured depth limit clamped to [`MAX_SPAWN_DEPTH_CEILING`].
///
/// This is the only value the gate consults; callers never compare against the
/// raw config field.
#[must_use]
pub fn effective_max_spawn_depth(configured: u32) -> u32 {
    configured.min(MAX_SPAWN_DEPTH_CEILING)
}

/// A human-readable note when `configured` exceeded the ceiling, for logging
/// or display. `None` when the configured value was already in range, so the
/// common case adds no noise.
#[must_use]
pub fn clamp_report(configured: u32) -> Option<String> {
    (configured > MAX_SPAWN_DEPTH_CEILING).then(|| {
        format!(
            "{CONFIG_KEY} = {configured} exceeds the hard maximum of \
             {MAX_SPAWN_DEPTH_CEILING}; using {MAX_SPAWN_DEPTH_CEILING}."
        )
    })
}

/// Whether a requester at `requester_depth` may create a new member under the
/// configured limit.
///
/// A requester at depth `d` creates members at depth `d + 1`, so the spawn is
/// permitted exactly when `d + 1 <= effective_max_spawn_depth`.
#[must_use]
pub fn may_spawn_at_depth(requester_depth: u32, configured_max_depth: u32) -> bool {
    requester_depth.saturating_add(1) <= effective_max_spawn_depth(configured_max_depth)
}

/// The refusal message for a requester that may not spawn.
///
/// It names the requester's depth, the effective limit, and the config key, so
/// the receiving agent can tell this is policy rather than a defect, and a user
/// knows exactly which value to change.
///
/// `root_session_id` is the requester's root, used only to keep the default
/// setting's wording identical to upstream's: at `1` this fork must refuse
/// exactly as unmodified jcode does, down to the sentence, so shared upstream
/// tests and any agent trained on that text still read it the same way.
#[must_use]
pub fn spawn_refusal_message(
    requester_depth: u32,
    configured_max_depth: u32,
    root_session_id: &str,
) -> String {
    let effective = effective_max_spawn_depth(configured_max_depth);
    if effective == 0 {
        return format!(
            "Swarm spawning is disabled: {CONFIG_KEY} = 0. No session may create swarm \
             members, including the root. Set {CONFIG_KEY} = 1 for root-only fan-out, or 2 \
             to also allow one nested level."
        );
    }
    let clamp_note = clamp_report(configured_max_depth)
        .map(|note| format!(" ({note})"))
        .unwrap_or_default();
    // At the default limit the swarm is root-only, which is upstream's own
    // refusal; keep its wording and append the policy detail.
    if effective == 1 {
        return format!(
            "Recursive swarm spawning is disabled. Only the root session \
             ({root_session_id}) may spawn agents. You are at spawn depth \
             {requester_depth}, and {CONFIG_KEY} = {effective} permits creating members \
             only up to depth {effective}. This is a policy refusal, not a bug: report \
             your result to your spawner, or ask the user to set {CONFIG_KEY} = 2 to \
             allow one nested level."
        );
    }
    format!(
        "Swarm spawning refused by policy: you are at spawn depth {requester_depth}, and \
         {CONFIG_KEY} = {effective} permits creating members only up to depth {effective}\
         {clamp_note}. Report your result to your spawner instead of creating another \
         generation, or ask the user to raise {CONFIG_KEY} (hard maximum \
         {MAX_SPAWN_DEPTH_CEILING})."
    )
}

/// Whether nesting is enabled at all under `configured_max_depth`: `true` when
/// some non-root session may spawn.
///
/// Prompt and tool text uses this to stay accurate under both settings without
/// restating the depth arithmetic.
#[must_use]
pub fn nesting_enabled(configured_max_depth: u32) -> bool {
    effective_max_spawn_depth(configured_max_depth) > 1
}

/// Context to hand a newly created member about its own position in the
/// spawn tree, injected at spawn time rather than stated as a static
/// sentence in a shared prompt.
///
/// `member_depth` is the depth the NEW member will sit at (one past its
/// spawner's depth). Returns `None` at the default configuration, so a
/// depth-1 member's context is byte-for-byte unchanged from today: nesting
/// is off, and upstream's own prompts and refusal text already describe
/// root-only fan-out accurately. Once nesting is enabled, every member gets
/// an accurate, generic note naming its own depth and whether it may create
/// further members, so a depth-1 sub-coordinator and a depth-2 worker each
/// read the truth for their own position without the wording depending on
/// which setting is in force.
#[must_use]
pub fn member_spawn_context(member_depth: u32, configured_max_depth: u32) -> Option<String> {
    if !nesting_enabled(configured_max_depth) {
        return None;
    }
    let effective = effective_max_spawn_depth(configured_max_depth);
    Some(if may_spawn_at_depth(member_depth, configured_max_depth) {
        format!(
            "You are at swarm spawn depth {member_depth} ({CONFIG_KEY} = {effective}): you may \
             spawn your own workers."
        )
    } else {
        format!(
            "You are at swarm spawn depth {member_depth}, the deepest level {CONFIG_KEY} = \
             {effective} permits: you may not spawn further workers. Complete your assigned \
             work directly and report back to your spawner."
        )
    })
}

/// The built-in swarm prompt's root-only sentence, exactly as upstream ships it
/// in `prompt/swarm_prompt.md`.
const ROOT_ONLY_SENTENCE: &str = "Only the root session may spawn agents. Workers report back.";

/// Make the resolved swarm prompt agree with the configured spawn depth.
///
/// At the default (nesting off) the prompt is returned unchanged, byte for
/// byte. With nesting enabled, the built-in root-only sentence is replaced by
/// a generic one that defers to each member's own injected spawn context
/// ([`member_spawn_context`]). A user-authored prompt that does not contain the
/// exact built-in sentence is left alone.
#[must_use]
pub fn adapt_swarm_prompt(prompt: String, configured_max_depth: u32) -> String {
    if !nesting_enabled(configured_max_depth) || !prompt.contains(ROOT_ONLY_SENTENCE) {
        return prompt;
    }
    let effective = effective_max_spawn_depth(configured_max_depth);
    prompt.replace(
        ROOT_ONLY_SENTENCE,
        &format!(
            "Spawning is limited by `{CONFIG_KEY}` (in effect: {effective}). Each spawned \
             member is told its own depth and whether it may spawn; members that may not \
             must complete their task directly and report back."
        ),
    )
}

#[cfg(test)]
mod adapt_swarm_prompt_tests {
    use super::*;
    use crate::prompt::DEFAULT_SWARM_PROMPT;

    #[test]
    fn the_built_in_prompt_still_carries_the_sentence_it_rewrites() {
        // Guards against upstream rewording the sentence, which would silently
        // turn the adapter into a no-op.
        assert!(DEFAULT_SWARM_PROMPT.contains(ROOT_ONLY_SENTENCE));
    }

    #[test]
    fn the_default_leaves_the_prompt_byte_identical() {
        let prompt = DEFAULT_SWARM_PROMPT.to_string();
        assert_eq!(adapt_swarm_prompt(prompt.clone(), 1), prompt);
        assert_eq!(adapt_swarm_prompt(prompt.clone(), 0), prompt);
    }

    #[test]
    fn nesting_replaces_the_root_only_sentence() {
        for configured in [2_u32, 9] {
            let adapted = adapt_swarm_prompt(DEFAULT_SWARM_PROMPT.to_string(), configured);
            assert!(!adapted.contains("Only the root session may spawn agents"));
            assert!(adapted.contains(&format!("`{CONFIG_KEY}` (in effect: 2)")));
            assert!(adapted.contains("told its own depth and whether it may spawn"));
        }
    }

    #[test]
    fn a_user_prompt_without_the_sentence_is_untouched() {
        let custom = "my own swarm guidance".to_string();
        assert_eq!(adapt_swarm_prompt(custom.clone(), 2), custom);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn member_spawn_context_is_unset_at_the_default() {
        // Byte-for-byte unchanged at the default: no context is injected.
        assert_eq!(member_spawn_context(0, 1), None);
        assert_eq!(member_spawn_context(1, 1), None);
    }

    #[test]
    fn member_spawn_context_tells_a_sub_coordinator_it_may_spawn() {
        let note = member_spawn_context(1, 2).expect("nesting is enabled at depth 2");
        assert!(note.contains("spawn depth 1"));
        assert!(note.contains("you may"));
        assert!(!note.contains("you may not"));
        assert!(note.contains(CONFIG_KEY));
    }

    #[test]
    fn member_spawn_context_tells_a_leaf_worker_it_may_not_spawn() {
        let note = member_spawn_context(2, 2).expect("nesting is enabled at depth 2");
        assert!(note.contains("spawn depth 2"));
        assert!(note.contains("you may not spawn further workers"));
        assert!(note.contains("report back to your spawner"));
    }

    #[test]
    fn member_spawn_context_reports_the_effective_clamped_limit() {
        let note = member_spawn_context(1, 9).expect("nesting is enabled above the ceiling");
        assert!(note.contains(&format!("{CONFIG_KEY} = {MAX_SPAWN_DEPTH_CEILING}")));
    }

    #[test]
    fn default_permits_only_the_root_to_spawn() {
        // The shipped default is 1, which is upstream's root-only fan-out.
        assert!(may_spawn_at_depth(0, 1));
        assert!(!may_spawn_at_depth(1, 1));
        assert!(!may_spawn_at_depth(2, 1));
        assert!(!nesting_enabled(1));
    }

    #[test]
    fn depth_two_permits_exactly_one_nested_level() {
        assert!(may_spawn_at_depth(0, 2));
        assert!(may_spawn_at_depth(1, 2));
        assert!(!may_spawn_at_depth(2, 2));
        assert!(nesting_enabled(2));
    }

    #[test]
    fn values_above_two_clamp_to_two() {
        assert_eq!(effective_max_spawn_depth(3), 2);
        assert_eq!(effective_max_spawn_depth(u32::MAX), 2);
        // Clamping is what stops a large value from enabling deeper recursion.
        assert!(may_spawn_at_depth(1, 9));
        assert!(!may_spawn_at_depth(2, 9));
    }

    #[test]
    fn in_range_values_are_unchanged_and_report_no_clamp() {
        for configured in 0..=MAX_SPAWN_DEPTH_CEILING {
            assert_eq!(effective_max_spawn_depth(configured), configured);
            assert!(clamp_report(configured).is_none());
        }
    }

    #[test]
    fn clamp_is_surfaced_rather_than_silent() {
        let report = clamp_report(7).expect("a value above the ceiling reports its clamp");
        assert!(report.contains(CONFIG_KEY));
        assert!(report.contains('7'));
        assert!(report.contains("hard maximum of 2"));
    }

    #[test]
    fn zero_disables_spawning_for_every_depth() {
        assert!(!may_spawn_at_depth(0, 0));
        assert!(!may_spawn_at_depth(1, 0));
        assert!(!nesting_enabled(0));
        let message = spawn_refusal_message(0, 0, "root-1");
        assert!(message.contains("Swarm spawning is disabled"));
        assert!(message.contains(CONFIG_KEY));
    }

    #[test]
    fn the_default_refusal_keeps_upstreams_wording() {
        // Shared upstream tests assert these sentences; at the default this
        // fork must be indistinguishable from unmodified jcode.
        let message = spawn_refusal_message(1, 1, "root-1");
        assert!(message.contains("Recursive swarm spawning is disabled"));
        assert!(message.contains("Only the root session (root-1) may spawn agents"));
    }

    #[test]
    fn refusal_names_the_depth_the_limit_and_the_key() {
        let message = spawn_refusal_message(1, 1, "root-1");
        assert!(message.contains("spawn depth 1"));
        assert!(message.contains("agents.swarm_max_spawn_depth = 1"));
        assert!(message.contains("policy refusal"));
    }

    #[test]
    fn refusal_at_the_nested_leaf_names_the_effective_limit() {
        let message = spawn_refusal_message(2, 2, "root-1");
        assert!(message.contains("spawn depth 2"));
        assert!(message.contains("agents.swarm_max_spawn_depth = 2"));
        assert!(message.contains("refused by policy"));
    }

    #[test]
    fn refusal_under_a_clamped_value_reports_the_effective_limit() {
        let message = spawn_refusal_message(2, 9, "root-1");
        // The agent is told the value actually in force, plus why it differs.
        assert!(message.contains("agents.swarm_max_spawn_depth = 2"));
        assert!(message.contains("exceeds the hard maximum"));
    }

    #[test]
    fn config_key_defaults_to_root_only_fan_out() {
        // With nothing configured, behavior is exactly upstream's.
        let defaults = crate::config::Config::default().agents;
        assert_eq!(defaults.swarm_max_spawn_depth, 1);
        assert!(may_spawn_at_depth(0, defaults.swarm_max_spawn_depth));
        assert!(!may_spawn_at_depth(1, defaults.swarm_max_spawn_depth));
    }

    #[test]
    fn config_key_defaults_when_the_agents_table_omits_it() {
        let cfg: crate::config::Config =
            toml::from_str("[agents]\nswarm_max_concurrent_agents = 8\n")
                .expect("an agents table without the key should parse");
        assert_eq!(cfg.agents.swarm_max_spawn_depth, 1);
    }

    #[test]
    fn config_key_parses_each_meaningful_value() {
        for configured in [0_u32, 1, 2, 7] {
            let cfg: crate::config::Config =
                toml::from_str(&format!("[agents]\nswarm_max_spawn_depth = {configured}\n"))
                    .expect("swarm_max_spawn_depth should parse");
            assert_eq!(cfg.agents.swarm_max_spawn_depth, configured);
        }
    }

    #[test]
    fn config_key_rejects_a_non_integer_value() {
        let result =
            toml::from_str::<crate::config::Config>("[agents]\nswarm_max_spawn_depth = \"deep\"\n");
        assert!(result.is_err(), "a non-integer depth should not parse");
    }

    #[test]
    fn the_shipped_default_config_file_documents_the_key() {
        let default_file = crate::config::Config::default_config_file_contents();
        assert!(default_file.contains("swarm_max_spawn_depth = 1"));
        assert!(default_file.contains("JCODE_SWARM_MAX_SPAWN_DEPTH"));
    }

    #[test]
    fn env_override_sets_the_depth() {
        let _guard = crate::storage::lock_test_env();
        let previous = std::env::var_os("JCODE_SWARM_MAX_SPAWN_DEPTH");
        crate::env::set_var("JCODE_SWARM_MAX_SPAWN_DEPTH", "2");

        let mut cfg = crate::config::Config::default();
        cfg.apply_env_overrides();
        assert_eq!(cfg.agents.swarm_max_spawn_depth, 2);

        // A non-numeric override leaves the configured value alone.
        crate::env::set_var("JCODE_SWARM_MAX_SPAWN_DEPTH", "deep");
        let mut cfg = crate::config::Config::default();
        cfg.apply_env_overrides();
        assert_eq!(cfg.agents.swarm_max_spawn_depth, 1);

        match previous {
            Some(previous) => crate::env::set_var("JCODE_SWARM_MAX_SPAWN_DEPTH", previous),
            None => crate::env::remove_var("JCODE_SWARM_MAX_SPAWN_DEPTH"),
        }
    }

    #[test]
    fn config_display_shows_the_effective_depth() {
        let mut cfg = crate::config::Config::default();
        let display = cfg.display_string();
        assert!(display.contains("Swarm max spawn depth: 1"));

        // A value above the ceiling displays what is actually in force.
        cfg.agents.swarm_max_spawn_depth = 9;
        assert!(cfg.display_string().contains("Swarm max spawn depth: 2"));
    }
}
