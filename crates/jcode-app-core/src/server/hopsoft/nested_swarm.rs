//! HOPSOFT: server-side gate for opt-in nested swarm spawning.
//!
//! The policy, including the clamp and the refusal wording, lives in
//! `jcode_base::hopsoft::nested_swarm`. This module supplies the one thing
//! policy cannot know on its own: how deep in the spawn tree the requesting
//! session actually sits.
//!
//! Depth is read from the live `report_back_to_session_id` chain through the
//! existing [`swarm_ancestors`](super::super::swarm::swarm_ancestors), never from a
//! stored field. That matters for correctness: when a mid-tree member leaves,
//! its children are reparented onto their live grandparent, so their depth
//! changes. Evaluating the chain at spawn time means the gate sees the tree as
//! it is, and a reparented child gains exactly the spawn permission its new
//! position earns.
//!
//! Every member-creating path routes through this module. `spawn` and
//! `run_plan`/`launch` (which issue the same `CommSpawn`) consult
//! [`check_spawn_permission`]. The `assign_next`/`fill_slots` auto-spawn is
//! plan-coupled, so it consults [`check_plan_spawn_permission`], which also
//! requires a depth-0 requester: the coordinator slot it already requires can
//! be self-claimed or handed over through `assign_role`, so slot ownership
//! alone does not prove the requester is a root. Shared swarm-plan operations
//! stay root-only at every setting, because there is one `VersionedPlan` per
//! swarm and concurrent coordinators would make it incoherent.

use std::collections::HashMap;

use jcode_base::hopsoft::nested_swarm as policy;

use super::super::state::SwarmMember;
use super::super::swarm::swarm_ancestors;

/// Depth of `session_id` in the spawn tree, counted from the live report-back
/// chain: a root session (no spawner above it) is depth 0, a member the root
/// spawned is depth 1, and so on.
///
/// A session absent from `members` reads as depth 0, matching how the rest of
/// the server treats an unknown session as having no owner.
pub(crate) fn member_spawn_depth(members: &HashMap<String, SwarmMember>, session_id: &str) -> u32 {
    u32::try_from(swarm_ancestors(members, session_id).len()).unwrap_or(u32::MAX)
}

/// The configured depth limit as written, before clamping.
///
/// The decision functions clamp it themselves, so they can also report that a
/// clamp happened; [`effective_max_spawn_depth`] is the clamped view for
/// display. This is the one place the process config is read.
pub(crate) fn configured_max_spawn_depth() -> u32 {
    #[cfg(test)]
    if let Some(configured) = test_support::limit_override() {
        return configured;
    }
    jcode_base::config::config().agents.swarm_max_spawn_depth
}

/// The configured limit clamped to the hard ceiling: what is actually in force.
#[cfg(test)]
pub(crate) fn effective_max_spawn_depth() -> u32 {
    policy::effective_max_spawn_depth(configured_max_spawn_depth())
}

/// The spawn-tree context to inject into a newly created member's startup
/// context: the depth it will sit at (one past `req_session_id`'s own
/// depth) and whether it may spawn further members, under the live
/// configured limit. `None` at the default, so a depth-1 member's startup
/// message is unchanged from upstream.
pub(crate) fn new_member_spawn_context(
    members: &HashMap<String, SwarmMember>,
    req_session_id: &str,
) -> Option<String> {
    let configured = configured_max_spawn_depth();
    let new_member_depth = member_spawn_depth(members, req_session_id) + 1;
    policy::member_spawn_context(new_member_depth, configured)
}

/// The new member's prompt with its spawn-tree context appended. Returns the
/// prompt unchanged when there is no context, so the default stays upstream's.
pub(crate) fn prompt_with_spawn_context(
    members: &HashMap<String, SwarmMember>,
    req_session_id: &str,
    initial_message: Option<&str>,
) -> Option<String> {
    match (
        initial_message,
        new_member_spawn_context(members, req_session_id),
    ) {
        (Some(message), Some(context)) => Some(format!("{message}\n\n{context}")),
        (Some(message), None) => Some(message.to_string()),
        (None, context) => context,
    }
}

/// Test-only override of the configured limit, so the real server spawn paths
/// can be exercised at each setting without rewriting the process config.
#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::{Mutex, MutexGuard, OnceLock};

    /// `-1` means "no override; read the process config".
    static OVERRIDE: AtomicI64 = AtomicI64::new(-1);

    fn lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    pub(crate) fn limit_override() -> Option<u32> {
        let value = OVERRIDE.load(Ordering::SeqCst);
        (value >= 0).then(|| u32::try_from(value).unwrap_or(u32::MAX))
    }

    /// Holds the override for its lifetime and serializes tests that set it.
    pub(crate) struct LimitGuard(#[allow(dead_code)] MutexGuard<'static, ()>);

    impl Drop for LimitGuard {
        fn drop(&mut self) {
            OVERRIDE.store(-1, Ordering::SeqCst);
        }
    }

    /// Pin `agents.swarm_max_spawn_depth` to `configured` until the guard drops.
    pub(crate) fn with_max_spawn_depth(configured: u32) -> LimitGuard {
        let guard = lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        OVERRIDE.store(i64::from(configured), Ordering::SeqCst);
        LimitGuard(guard)
    }
}

/// Whether `session_id` may create a new swarm member under `configured_max_depth`,
/// given the tree as it currently stands.
///
/// HOPSOFT: part of the small API the prompt/tool-text work consumes, so each
/// member's own depth and spawn permission can be injected at spawn time.
#[allow(
    dead_code,
    reason = "consumed by the nested-swarm prompt/tool-text integration"
)]
pub(crate) fn may_member_spawn(
    members: &HashMap<String, SwarmMember>,
    session_id: &str,
    configured_max_depth: u32,
) -> bool {
    policy::may_spawn_at_depth(
        member_spawn_depth(members, session_id),
        configured_max_depth,
    )
}

/// The requester's root session: the last ancestor on the report-back chain,
/// or the session itself when it has no spawner.
pub(crate) fn root_session_id(members: &HashMap<String, SwarmMember>, session_id: &str) -> String {
    swarm_ancestors(members, session_id)
        .last()
        .cloned()
        .unwrap_or_else(|| session_id.to_string())
}

/// The gate every member-creating path consults.
///
/// `configured_max_depth` is the configured limit, normally
/// [`configured_max_spawn_depth`]; passing it in keeps the decision pure.
/// `Ok(depth)` carries the requester's depth; `Err(message)` is the policy
/// refusal to send back verbatim, naming the requester's depth, the effective
/// limit, and the config key.
pub(crate) fn check_spawn_permission(
    members: &HashMap<String, SwarmMember>,
    session_id: &str,
    configured_max_depth: u32,
) -> Result<u32, String> {
    let depth = member_spawn_depth(members, session_id);
    if policy::may_spawn_at_depth(depth, configured_max_depth) {
        Ok(depth)
    } else {
        Err(policy::spawn_refusal_message(
            depth,
            configured_max_depth,
            &root_session_id(members, session_id),
        ))
    }
}

/// The gate for a member created by a shared swarm-plan operation
/// (`assign_next`, and `fill_slots`, which loops over it).
///
/// Plan operations stay root-only at every `agents.swarm_max_spawn_depth`, so
/// this refuses any requester below depth 0 even when it holds the coordinator
/// slot, then applies the ordinary depth limit (so `0` still disables it).
pub(crate) fn check_plan_spawn_permission(
    members: &HashMap<String, SwarmMember>,
    session_id: &str,
    configured_max_depth: u32,
) -> Result<u32, String> {
    let depth = member_spawn_depth(members, session_id);
    if depth > 0 {
        return Err(format!(
            "Plan-driven spawning is root-only: this session is at spawn depth {depth}, and \
             members created by assign_next or fill_slots may only be requested by the root \
             session ({}). Use the spawn action to create workers in your own subtree, \
             subject to {}.",
            root_session_id(members, session_id),
            policy::CONFIG_KEY,
        ));
    }
    check_spawn_permission(members, session_id, configured_max_depth)
}

#[cfg(test)]
mod plan_spawn_tests {
    use std::collections::HashMap;

    use tokio::sync::mpsc;

    use super::*;

    fn member(session_id: &str, owner: Option<&str>) -> SwarmMember {
        let (event_tx, _rx) = mpsc::unbounded_channel();
        SwarmMember {
            session_id: session_id.to_string(),
            event_tx,
            event_txs: HashMap::new(),
            working_dir: None,
            swarm_id: Some("swarm-nested".to_string()),
            swarm_enabled: true,
            status: "ready".to_string(),
            detail: None,
            task_label: None,
            friendly_name: Some(session_id.to_string()),
            report_back_to_session_id: owner.map(str::to_string),
            latest_completion_report: None,
            role: "agent".to_string(),
            joined_at: std::time::Instant::now(),
            last_status_change: std::time::Instant::now(),
            is_headless: false,
            output_tail: None,
            todo_progress: None,
            todo_items: Vec::new(),
            runtime: crate::protocol::SwarmMemberRuntime::default(),
        }
    }

    fn tree() -> HashMap<String, SwarmMember> {
        HashMap::from([
            ("root".to_string(), member("root", None)),
            ("mid".to_string(), member("mid", Some("root"))),
        ])
    }

    #[test]
    fn the_root_may_plan_spawn_under_any_nonzero_limit() {
        for configured in [1_u32, 2, 9] {
            assert_eq!(
                check_plan_spawn_permission(&tree(), "root", configured),
                Ok(0)
            );
        }
    }

    #[test]
    fn a_nested_slot_holder_is_refused_even_where_it_may_spawn() {
        // `mid` may `spawn` at limit 2, yet a plan-driven spawn stays root-only,
        // whoever holds the coordinator slot.
        let members = tree();
        assert!(check_spawn_permission(&members, "mid", 2).is_ok());
        for configured in [1_u32, 2] {
            let refusal = check_plan_spawn_permission(&members, "mid", configured)
                .expect_err("plan-driven spawning is root-only");
            assert!(refusal.contains("root-only"));
            assert!(refusal.contains("spawn depth 1"));
            assert!(refusal.contains("(root)"));
            assert!(refusal.contains(policy::CONFIG_KEY));
        }
    }

    #[test]
    fn zero_disables_plan_driven_spawning_for_the_root_too() {
        let refusal =
            check_plan_spawn_permission(&tree(), "root", 0).expect_err("0 disables every spawn");
        assert!(refusal.contains("Swarm spawning is disabled"));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use jcode_base::hopsoft::nested_swarm as policy;
    use tokio::sync::mpsc;

    use super::*;
    use crate::server::state::SwarmMember;

    /// A member with no spawner: a root.
    fn root_member(session_id: &str) -> SwarmMember {
        let (event_tx, _rx) = mpsc::unbounded_channel();
        SwarmMember {
            session_id: session_id.to_string(),
            event_tx,
            event_txs: HashMap::new(),
            working_dir: None,
            swarm_id: Some("swarm-nested".to_string()),
            swarm_enabled: true,
            status: "ready".to_string(),
            detail: None,
            task_label: None,
            friendly_name: Some(session_id.to_string()),
            report_back_to_session_id: None,
            latest_completion_report: None,
            role: "coordinator".to_string(),
            joined_at: std::time::Instant::now(),
            last_status_change: std::time::Instant::now(),
            is_headless: false,
            output_tail: None,
            todo_progress: None,
            todo_items: Vec::new(),
            runtime: crate::protocol::SwarmMemberRuntime::default(),
        }
    }

    /// A member that reports back to `owner`, i.e. one `owner` spawned.
    fn spawned_member(session_id: &str, owner: &str) -> SwarmMember {
        let mut member = root_member(session_id);
        member.report_back_to_session_id = Some(owner.to_string());
        member.role = "agent".to_string();
        member
    }

    /// root -> mid -> leaf.
    fn three_level_tree() -> HashMap<String, SwarmMember> {
        HashMap::from([
            ("root".to_string(), root_member("root")),
            ("mid".to_string(), spawned_member("mid", "root")),
            ("leaf".to_string(), spawned_member("leaf", "mid")),
        ])
    }

    #[test]
    fn depth_counts_the_live_report_back_chain() {
        let members = three_level_tree();
        assert_eq!(member_spawn_depth(&members, "root"), 0);
        assert_eq!(member_spawn_depth(&members, "mid"), 1);
        assert_eq!(member_spawn_depth(&members, "leaf"), 2);
    }

    #[test]
    fn an_unknown_session_reads_as_a_root() {
        let members = three_level_tree();
        assert_eq!(member_spawn_depth(&members, "stranger"), 0);
    }

    #[test]
    fn a_reparented_child_carries_its_new_depth_and_permission() {
        // `mid` leaves and its child is reparented onto the live grandparent,
        // exactly as the server's cascade does. Depth is re-derived, so the
        // child becomes depth 1 and inherits a depth-1 member's permission.
        let mut members = three_level_tree();
        members.remove("mid");
        members
            .get_mut("leaf")
            .expect("leaf stays in the swarm")
            .report_back_to_session_id = Some("root".to_string());

        assert_eq!(member_spawn_depth(&members, "leaf"), 1);
        // Under the default it still may not spawn...
        assert!(!policy::may_spawn_at_depth(
            member_spawn_depth(&members, "leaf"),
            1
        ));
        // ...but with one nested level permitted, its new position allows it,
        // where at its old depth of 2 it would have been refused.
        assert!(policy::may_spawn_at_depth(
            member_spawn_depth(&members, "leaf"),
            2
        ));
    }

    #[test]
    fn a_cycle_in_the_chain_does_not_hang_the_depth_lookup() {
        let mut members = three_level_tree();
        members
            .get_mut("root")
            .expect("root is present")
            .report_back_to_session_id = Some("leaf".to_string());
        // `swarm_ancestors` guards cycles with a visited set, so this
        // terminates with a finite depth rather than looping.
        assert!(member_spawn_depth(&members, "leaf") <= 3);
    }

    #[test]
    fn the_gate_refuses_a_nested_requester_under_the_default() {
        let members = three_level_tree();
        // The default is 1, so only the root passes.
        assert!(policy::may_spawn_at_depth(
            member_spawn_depth(&members, "root"),
            1
        ));
        let refusal = policy::spawn_refusal_message(member_spawn_depth(&members, "mid"), 1, "root");
        assert!(refusal.contains("spawn depth 1"));
        assert!(refusal.contains(policy::CONFIG_KEY));
        // Upstream's sentence survives at the default.
        assert!(refusal.contains("Recursive swarm spawning is disabled"));
    }

    #[test]
    fn the_gate_permits_one_nested_level_at_depth_two() {
        let members = three_level_tree();
        assert!(policy::may_spawn_at_depth(
            member_spawn_depth(&members, "root"),
            2
        ));
        assert!(policy::may_spawn_at_depth(
            member_spawn_depth(&members, "mid"),
            2
        ));
        assert!(!policy::may_spawn_at_depth(
            member_spawn_depth(&members, "leaf"),
            2
        ));
        let refusal =
            policy::spawn_refusal_message(member_spawn_depth(&members, "leaf"), 2, "root");
        assert!(refusal.contains("spawn depth 2"));
        assert!(refusal.contains("agents.swarm_max_spawn_depth = 2"));
    }

    #[test]
    fn a_value_above_the_ceiling_still_stops_at_depth_two() {
        let members = three_level_tree();
        assert!(policy::may_spawn_at_depth(
            member_spawn_depth(&members, "mid"),
            64
        ));
        assert!(!policy::may_spawn_at_depth(
            member_spawn_depth(&members, "leaf"),
            64
        ));
    }

    #[test]
    fn the_gate_decides_from_the_limit_it_is_given() {
        let members = three_level_tree();

        // Default: root only.
        assert_eq!(check_spawn_permission(&members, "root", 1), Ok(0));
        let refusal = check_spawn_permission(&members, "mid", 1)
            .expect_err("a depth-1 member is refused under the default");
        assert!(refusal.contains("Recursive swarm spawning is disabled"));
        assert!(refusal.contains("spawn depth 1"));
        // The refusal names the requester's own root, found through the chain.
        assert!(refusal.contains("(root)"));

        // One nested level permitted.
        assert_eq!(check_spawn_permission(&members, "root", 2), Ok(0));
        assert_eq!(check_spawn_permission(&members, "mid", 2), Ok(1));
        let refusal = check_spawn_permission(&members, "leaf", 2)
            .expect_err("a depth-2 member is refused at the nested limit");
        assert!(refusal.contains("refused by policy"));
        assert!(refusal.contains("spawn depth 2"));

        // Above the ceiling, the clamp still stops depth 2.
        assert_eq!(check_spawn_permission(&members, "mid", 9), Ok(1));
        assert!(check_spawn_permission(&members, "leaf", 9).is_err());

        // Zero disables spawning for everyone, root included.
        let refusal =
            check_spawn_permission(&members, "root", 0).expect_err("zero refuses even the root");
        assert!(refusal.contains("Swarm spawning is disabled"));
    }

    #[test]
    fn the_permission_helper_matches_the_gate() {
        let members = three_level_tree();
        for (session, limit, expected) in [
            ("root", 1_u32, true),
            ("mid", 1, false),
            ("root", 2, true),
            ("mid", 2, true),
            ("leaf", 2, false),
            ("root", 0, false),
        ] {
            assert_eq!(
                may_member_spawn(&members, session, limit),
                expected,
                "{session} at limit {limit}"
            );
            assert_eq!(
                check_spawn_permission(&members, session, limit).is_ok(),
                expected,
                "{session} at limit {limit} must agree with the gate"
            );
        }
    }

    #[test]
    fn the_live_config_read_is_clamped() {
        // Whatever the machine's config says, what is in force never exceeds
        // the ceiling.
        assert!(effective_max_spawn_depth() <= policy::MAX_SPAWN_DEPTH_CEILING);
    }

    #[test]
    fn new_member_spawn_context_matches_the_depth_the_member_will_sit_at() {
        let members = three_level_tree();
        // At the default, a new root-spawned member's context is unset: its
        // startup message stays byte-for-byte unchanged from upstream.
        let _limit = test_support::with_max_spawn_depth(1);
        assert_eq!(new_member_spawn_context(&members, "root"), None);
    }

    #[test]
    fn new_member_spawn_context_tells_a_new_sub_coordinator_it_may_spawn() {
        let members = three_level_tree();
        let _limit = test_support::with_max_spawn_depth(2);
        // `root` spawning a new member creates it at depth 1, which may spawn.
        let context = new_member_spawn_context(&members, "root")
            .expect("nesting is enabled, so the new member gets a context");
        assert!(context.contains("spawn depth 1"));
        assert!(!context.contains("you may not"));
    }

    #[test]
    fn new_member_spawn_context_tells_a_new_leaf_worker_it_may_not_spawn() {
        let members = three_level_tree();
        let _limit = test_support::with_max_spawn_depth(2);
        // `mid` (depth 1) spawning a new member creates it at depth 2, the leaf.
        let context = new_member_spawn_context(&members, "mid")
            .expect("nesting is enabled, so the new member gets a context");
        assert!(context.contains("spawn depth 2"));
        assert!(context.contains("you may not spawn further workers"));
    }

    #[test]
    fn the_root_lookup_walks_the_chain_and_falls_back_to_self() {
        let members = three_level_tree();
        assert_eq!(root_session_id(&members, "leaf"), "root");
        assert_eq!(root_session_id(&members, "mid"), "root");
        assert_eq!(root_session_id(&members, "root"), "root");
        assert_eq!(root_session_id(&members, "stranger"), "stranger");
    }
}

/// End-to-end coverage of the real server spawn admission path, so the gate is
/// proven where it actually runs rather than only in isolation.
#[cfg(test)]
mod spawn_path_tests {
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;

    use tokio::sync::{RwLock, mpsc};

    use super::test_support::with_max_spawn_depth;
    use crate::protocol::ServerEvent;
    use crate::server::comm_session::ensure_spawn_coordinator_swarm;
    use crate::server::state::SwarmMember;
    use jcode_plan::VersionedPlan;

    const SWARM_ID: &str = "swarm-nested";

    fn member(session_id: &str, owner: Option<&str>) -> SwarmMember {
        let (event_tx, _rx) = mpsc::unbounded_channel();
        SwarmMember {
            session_id: session_id.to_string(),
            event_tx,
            event_txs: HashMap::new(),
            working_dir: None,
            swarm_id: Some(SWARM_ID.to_string()),
            swarm_enabled: true,
            status: "ready".to_string(),
            detail: None,
            task_label: None,
            friendly_name: Some(session_id.to_string()),
            report_back_to_session_id: owner.map(str::to_string),
            latest_completion_report: None,
            role: if owner.is_some() {
                "agent".to_string()
            } else {
                "coordinator".to_string()
            },
            joined_at: std::time::Instant::now(),
            last_status_change: std::time::Instant::now(),
            is_headless: false,
            output_tail: None,
            todo_progress: None,
            todo_items: Vec::new(),
            runtime: crate::protocol::SwarmMemberRuntime::default(),
        }
    }

    /// The server state a spawn admission check needs, holding root -> mid -> leaf.
    #[allow(clippy::type_complexity)]
    fn swarm_state() -> (
        Arc<RwLock<HashMap<String, SwarmMember>>>,
        Arc<RwLock<HashMap<String, HashSet<String>>>>,
        Arc<RwLock<HashMap<String, String>>>,
        Arc<RwLock<HashMap<String, VersionedPlan>>>,
    ) {
        let members = Arc::new(RwLock::new(HashMap::from([
            ("root".to_string(), member("root", None)),
            ("mid".to_string(), member("mid", Some("root"))),
            ("leaf".to_string(), member("leaf", Some("mid"))),
        ])));
        let swarms_by_id = Arc::new(RwLock::new(HashMap::from([(
            SWARM_ID.to_string(),
            HashSet::from(["root".to_string(), "mid".to_string(), "leaf".to_string()]),
        )])));
        let coordinators = Arc::new(RwLock::new(HashMap::from([(
            SWARM_ID.to_string(),
            "root".to_string(),
        )])));
        let plans = Arc::new(RwLock::new(HashMap::<String, VersionedPlan>::new()));
        (members, swarms_by_id, coordinators, plans)
    }

    /// Run the admission check the way `handle_comm_spawn` does, returning the
    /// admitted swarm id or the refusal message.
    async fn admit(requester: &str) -> Result<String, String> {
        let (members, swarms_by_id, coordinators, plans) = swarm_state();
        let (client_event_tx, mut client_event_rx) = mpsc::unbounded_channel();
        let admitted = ensure_spawn_coordinator_swarm(
            1,
            requester,
            &client_event_tx,
            &members,
            &swarms_by_id,
            &coordinators,
            &plans,
            32,
        )
        .await;
        match admitted {
            Some(swarm_id) => Ok(swarm_id),
            None => match client_event_rx.recv().await {
                Some(ServerEvent::Error { message, .. }) => Err(message),
                other => panic!("expected a refusal error, got {other:?}"),
            },
        }
    }

    #[tokio::test]
    async fn the_default_refuses_a_depth_one_member_as_today() {
        let _limit = with_max_spawn_depth(1);
        assert_eq!(admit("root").await.as_deref(), Ok(SWARM_ID));
        let refusal = admit("mid")
            .await
            .expect_err("depth 1 is refused by default");
        assert!(refusal.contains("Recursive swarm spawning is disabled"));
        assert!(refusal.contains("Only the root session (root) may spawn agents"));
        assert!(refusal.contains("agents.swarm_max_spawn_depth = 1"));
    }

    #[tokio::test]
    async fn depth_two_lets_a_sub_coordinator_spawn_but_not_its_worker() {
        let _limit = with_max_spawn_depth(2);
        assert_eq!(admit("root").await.as_deref(), Ok(SWARM_ID));
        assert_eq!(admit("mid").await.as_deref(), Ok(SWARM_ID));
        let refusal = admit("leaf")
            .await
            .expect_err("depth 2 may not create a third generation");
        assert!(refusal.contains("refused by policy"));
        assert!(refusal.contains("spawn depth 2"));
        assert!(refusal.contains("agents.swarm_max_spawn_depth = 2"));
    }

    #[tokio::test]
    async fn a_value_above_the_ceiling_clamps_on_the_real_path() {
        let _limit = with_max_spawn_depth(9);
        assert_eq!(admit("mid").await.as_deref(), Ok(SWARM_ID));
        let refusal = admit("leaf")
            .await
            .expect_err("the clamp still stops depth 2");
        assert!(refusal.contains("exceeds the hard maximum"));
    }

    #[tokio::test]
    async fn zero_refuses_every_spawn_including_the_roots() {
        let _limit = with_max_spawn_depth(0);
        for requester in ["root", "mid", "leaf"] {
            let refusal = admit(requester).await.unwrap_err();
            assert!(
                refusal.contains("Swarm spawning is disabled"),
                "{requester} should be refused at 0"
            );
        }
    }

    #[tokio::test]
    async fn a_reparented_child_gains_its_new_depths_permission() {
        // `mid` leaves; `leaf` is reparented onto `root` and becomes depth 1,
        // so at a limit of 2 its own spawn is now admitted where it was refused.
        let _limit = with_max_spawn_depth(2);
        let (members, swarms_by_id, coordinators, plans) = swarm_state();
        {
            let mut members = members.write().await;
            members.remove("mid");
            members
                .get_mut("leaf")
                .expect("leaf stays in the swarm")
                .report_back_to_session_id = Some("root".to_string());
        }
        swarms_by_id
            .write()
            .await
            .get_mut(SWARM_ID)
            .expect("the swarm exists")
            .remove("mid");

        let (client_event_tx, _rx) = mpsc::unbounded_channel();
        let admitted = ensure_spawn_coordinator_swarm(
            2,
            "leaf",
            &client_event_tx,
            &members,
            &swarms_by_id,
            &coordinators,
            &plans,
            32,
        )
        .await;
        assert_eq!(admitted.as_deref(), Some(SWARM_ID));
    }

    #[tokio::test]
    async fn member_caps_count_nested_members_across_depths() {
        // Two live spawned members (`mid`, `leaf`) fill a budget of 2, so even
        // a permitted nested spawn is refused by the shared live-agent cap.
        let _limit = with_max_spawn_depth(2);
        let (members, swarms_by_id, coordinators, plans) = swarm_state();
        let (client_event_tx, mut client_event_rx) = mpsc::unbounded_channel();
        let refused = ensure_spawn_coordinator_swarm(
            3,
            "mid",
            &client_event_tx,
            &members,
            &swarms_by_id,
            &coordinators,
            &plans,
            2,
        )
        .await;
        assert!(refused.is_none());
        match client_event_rx.recv().await {
            Some(ServerEvent::Error { message, .. }) => {
                assert!(message.contains("Swarm live-agent limit reached (max 2"));
                assert!(message.contains("agents.swarm_max_concurrent_agents"));
            }
            other => panic!("expected the cap refusal, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_nested_spawner_does_not_take_the_coordinator_slot() {
        // Plan operations stay root-only: an admitted depth-1 spawner must not
        // disturb the one shared coordinator slot.
        let _limit = with_max_spawn_depth(2);
        let (members, swarms_by_id, coordinators, plans) = swarm_state();
        let (client_event_tx, _rx) = mpsc::unbounded_channel();
        let admitted = ensure_spawn_coordinator_swarm(
            4,
            "mid",
            &client_event_tx,
            &members,
            &swarms_by_id,
            &coordinators,
            &plans,
            32,
        )
        .await;
        assert_eq!(admitted.as_deref(), Some(SWARM_ID));
        assert_eq!(
            coordinators.read().await.get(SWARM_ID).map(String::as_str),
            Some("root"),
            "the coordinator slot stays with the root"
        );
    }

    #[tokio::test]
    async fn shared_plan_operations_stay_root_only_at_every_depth() {
        use crate::server::comm_control::require_plan_driver_swarm;

        // `assign_task`, `assign_next`, `task_control`, `approve_plan`, and
        // `reject_plan` all admit through this one coordinator check, which is
        // deliberately untouched by the depth gate.
        for configured in [1_u32, 2] {
            let _limit = with_max_spawn_depth(configured);
            let (members, _swarms_by_id, coordinators, plans) = swarm_state();

            // The root holds the slot, so it drives the plan.
            let (client_event_tx, _rx) = mpsc::unbounded_channel();
            let allowed = require_plan_driver_swarm(
                5,
                "root",
                "Only the coordinator can assign tasks.",
                &client_event_tx,
                &members,
                &plans,
                &coordinators,
            )
            .await;
            assert_eq!(allowed.as_deref(), Some(SWARM_ID));

            // A depth-1 sub-coordinator is refused even where it may spawn.
            for requester in ["mid", "leaf"] {
                let (client_event_tx, mut client_event_rx) = mpsc::unbounded_channel();
                let refused = require_plan_driver_swarm(
                    6,
                    requester,
                    "Only the coordinator can assign tasks.",
                    &client_event_tx,
                    &members,
                    &plans,
                    &coordinators,
                )
                .await;
                assert!(
                    refused.is_none(),
                    "{requester} must not drive the shared plan at limit {configured}"
                );
                match client_event_rx.recv().await {
                    Some(ServerEvent::Error { message, .. }) => {
                        assert!(message.contains("Only the coordinator can assign tasks"));
                    }
                    other => panic!("expected the plan-permission refusal, got {other:?}"),
                }
            }
        }
    }
}
