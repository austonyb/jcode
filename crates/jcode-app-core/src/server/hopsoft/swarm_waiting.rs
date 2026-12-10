//! HOPSOFT: the `waiting` member status for nested swarms.
//!
//! `await_members` is always background, so a sub-coordinator waits on its
//! workers by ending its turn. Upstream marks every successful turn end
//! `ready` and forwards that turn's last text to the spawner as a completion
//! report, and `ready` is in `await_members`' default done set. In a nested
//! swarm that resolved the root's wait the first time a sub-coordinator
//! paused, with an interim status line as its "final" report.
//!
//! At a successful turn end this module checks the member's report-back
//! subtree first. When any descendant is still unfinished the member becomes
//! `waiting` instead of `ready`:
//!
//! - `waiting` is not in the default done set, so the parent's await keeps
//!   waiting;
//! - no completion notification goes to the spawner (only a transition from
//!   `running` to `ready`/`failed`/`stopped` sends one);
//! - the turn's text lands in `detail`, and `latest_completion_report` keeps
//!   the last real report.
//!
//! A turn that ends with no unfinished descendants sets `ready` and forwards
//! the real report exactly as upstream does. A depth-1 worker in a flat swarm
//! has no descendants, so flat swarms never see `waiting`.
//!
//! A sub-coordinator that ended its turn without awaiting would otherwise sit
//! in `waiting` forever once its workers finish, since a child's completion
//! report reaches the parent's screen but never its model. The settle sweep
//! wakes such a member once, after a grace period, so its next turn can end
//! `ready` with a real report. See `docs/hopsoft/nested-swarm.md`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::{Duration, Instant};

use jcode_swarm_core::truncate_detail;
use tokio::sync::{RwLock, broadcast};

use super::super::SessionAgents;
use super::super::await_members_state::pending_await_members_for_session;
use super::super::live_turn::{LiveTurnSwarmContext, run_live_turn_if_idle};
use super::super::state::{SwarmEvent, SwarmMember};
use super::super::swarm::{
    swarm_ancestors, update_member_status, update_member_status_with_report,
};

/// Status of a member whose turn ended while its spawned subtree still works.
pub(in crate::server) const WAITING_STATUS: &str = "waiting";

/// How long a member must sit in `waiting` with a finished subtree before the
/// settle sweep wakes it. Its own `await_members` normally wakes it first;
/// the grace keeps the sweep from racing that wake.
const SETTLE_GRACE: Duration = Duration::from_secs(30);
const SETTLE_SWEEP_INTERVAL: Duration = Duration::from_secs(15);
const DETAIL_MAX_CHARS: usize = 160;

const SETTLE_MESSAGE: &str = "[swarm] Every member you spawned has finished. Read their results \
(swarm await_members with their session ids, or summary), then finish your task and end your turn \
with your final report.";
const SETTLE_REMINDER: &str = "You ended a turn while your spawned members were still working, \
and they have all finished since. Your parent is still waiting on your final report.";

/// Waiting members already woken by the settle sweep, keyed by session and
/// stamped with the status change that began the waiting episode, so each
/// episode is woken at most once.
static SETTLED: LazyLock<StdMutex<HashMap<String, Instant>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

/// Whether a descendant in `status` is still working on behalf of its
/// ancestors. `blocked` counts as finished: a blocked worker needs its
/// coordinator's attention, and holding the coordinator in `waiting` for it
/// would hide that from the root.
fn status_is_unfinished(status: &str) -> bool {
    matches!(
        status,
        "running"
            | "running_stale"
            | "queued"
            | "spawned"
            | "streaming"
            | "thinking"
            | "waiting_network"
            | "waiting"
    )
}

/// Whether a member that left `old_status` still owed its parent a report.
/// Upstream notifies the spawner only on a change out of an active status
/// (`running`, `streaming`, `thinking`, `running_stale`); a `waiting` member
/// owes the same report, so leaving `waiting` for `ready`, `failed`,
/// `stopped`, or `crashed` must notify too.
pub(in crate::server) fn status_owes_report(old_status: &str) -> bool {
    matches!(
        old_status,
        "running" | "streaming" | "thinking" | "running_stale"
    ) || old_status == WAITING_STATUS
}

/// Whether `old_status` is `waiting` (for the crash-notification matcher).
pub(in crate::server) fn is_waiting(old_status: &str) -> bool {
    old_status == WAITING_STATUS
}

/// Map a persisted `waiting` member to `ready` before reload recovery, so it
/// follows the same rule as an idle member: no client or headless process
/// survives a restart, and a ghost `waiting` member would never be collected.
pub(in crate::server) fn recover_as_ready(
    status: jcode_swarm_core::SwarmLifecycleStatus,
) -> jcode_swarm_core::SwarmLifecycleStatus {
    match status {
        jcode_swarm_core::SwarmLifecycleStatus::Other(ref value) if value == WAITING_STATUS => {
            jcode_swarm_core::SwarmLifecycleStatus::Ready
        }
        other => other,
    }
}

/// Whether a client attach may reset this member to `ready`. Upstream skips
/// only `running`; resetting a `waiting` member would resolve its parent's
/// await with an interim report.
pub(in crate::server) fn attach_may_mark_ready(status: &str) -> bool {
    status != "running" && status != WAITING_STATUS
}

/// Spawned members whose parent is waiting on them. The root has no parent,
/// so it never enters `waiting`.
fn has_parent(member: &SwarmMember) -> bool {
    member
        .report_back_to_session_id
        .as_deref()
        .is_some_and(|parent| parent != member.session_id)
}

/// Members spawned by `session_id`, directly or transitively, sorted.
/// Fork-owned since upstream dropped its copy with the coordinator-interrupt
/// cascade (598bc8eda).
fn swarm_descendants(members: &HashMap<String, SwarmMember>, session_id: &str) -> Vec<String> {
    let mut descendants: Vec<String> = members
        .keys()
        .filter(|candidate| {
            candidate.as_str() != session_id
                && swarm_ancestors(members, candidate)
                    .iter()
                    .any(|ancestor| ancestor == session_id)
        })
        .cloned()
        .collect();
    descendants.sort();
    descendants
}

/// Members spawned (directly or transitively) by `session_id` that are still
/// unfinished, sorted by session id.
pub(in crate::server) fn unfinished_descendants(
    members: &HashMap<String, SwarmMember>,
    session_id: &str,
) -> Vec<String> {
    swarm_descendants(members, session_id)
        .into_iter()
        .filter(|id| {
            members
                .get(id)
                .is_some_and(|member| status_is_unfinished(&member.status))
        })
        .collect()
}

/// The `detail` a waiting member carries: who it waits on, then the interim
/// text of the turn that just ended.
fn waiting_detail(
    members: &HashMap<String, SwarmMember>,
    unfinished: &[String],
    interim: Option<&str>,
) -> String {
    let names: Vec<String> = unfinished
        .iter()
        .map(|id| {
            members
                .get(id)
                .and_then(|member| member.friendly_name.clone())
                .unwrap_or_else(|| id.chars().take(8).collect())
        })
        .collect();
    let count = names.len();
    let head = format!(
        "waiting on {count} member{}: {}",
        if count == 1 { "" } else { "s" },
        names.join(", ")
    );
    match interim.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => truncate_detail(&format!("{head} | {text}"), DETAIL_MAX_CHARS),
        None => truncate_detail(&head, DETAIL_MAX_CHARS),
    }
}

/// Whether `session_id` holds a pending background await that will wake it
/// and that watches only members of its own subtree. An await with no
/// explicit ids watches the whole swarm, ancestors included, so it is never
/// counted: a sub-coordinator awaiting its root would otherwise wait on a
/// parent that waits on it.
fn has_pending_subtree_await(session_id: &str, descendants: &[String]) -> bool {
    let descendants: HashSet<&str> = descendants.iter().map(String::as_str).collect();
    pending_await_members_for_session(session_id)
        .iter()
        .any(|state| {
            state.background
                && state.wake
                && !state.requested_ids.is_empty()
                && state
                    .requested_ids
                    .iter()
                    .all(|id| descendants.contains(id.as_str()))
        })
}

fn pending_await_detail(interim: Option<&str>) -> String {
    let head = "waiting on its await";
    match interim.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => truncate_detail(&format!("{head} | {text}"), DETAIL_MAX_CHARS),
        None => head.to_string(),
    }
}

/// Turn-end replacement for `update_member_status_with_report`: identical,
/// except that a `ready` for a member with unfinished descendants records
/// `waiting` with the turn's text as detail, and leaves the stored completion
/// report untouched.
///
/// The subtree check and the status write take the member lock separately.
/// A worker that finishes in between leaves this member `waiting` with a
/// finished subtree; its own await, or the settle sweep, then wakes it.
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors update_member_status_with_report so call sites swap only the function name"
)]
pub(in crate::server) async fn update_turn_end_status_with_report(
    session_id: &str,
    status: &str,
    detail: Option<String>,
    completion_report: Option<String>,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    event_history: Option<&Arc<RwLock<VecDeque<SwarmEvent>>>>,
    event_counter: Option<&Arc<AtomicU64>>,
    swarm_event_tx: Option<&broadcast::Sender<SwarmEvent>>,
) {
    if status == "ready" {
        let (waiting, descendants) = {
            let members = swarm_members.read().await;
            if members.get(session_id).is_some_and(has_parent) {
                let unfinished = unfinished_descendants(&members, session_id);
                let waiting = (!unfinished.is_empty())
                    .then(|| waiting_detail(&members, &unfinished, completion_report.as_deref()));
                (waiting, swarm_descendants(&members, session_id))
            } else {
                (None, Vec::new())
            }
        };
        // Race guard: a worker that finished just before this check leaves
        // nothing unfinished, yet the turn that ended was a pause, since its
        // own await on that worker is still about to resolve and wake it. A
        // pending background await aimed only inside this member's subtree
        // means the same thing as an unfinished descendant. Checked outside
        // the member lock (it reads await state from disk), and only for a
        // member that has spawned, so flat workers never pay for it.
        let waiting = waiting.or_else(|| {
            (!descendants.is_empty() && has_pending_subtree_await(session_id, &descendants))
                .then(|| pending_await_detail(completion_report.as_deref()))
        });
        if let Some(waiting_detail) = waiting {
            update_member_status(
                session_id,
                WAITING_STATUS,
                Some(waiting_detail),
                swarm_members,
                swarms_by_id,
                event_history,
                event_counter,
                swarm_event_tx,
            )
            .await;
            return;
        }
    }
    update_member_status_with_report(
        session_id,
        status,
        detail,
        completion_report,
        swarm_members,
        swarms_by_id,
        event_history,
        event_counter,
        swarm_event_tx,
    )
    .await;
}

/// Waiting members the settle sweep should wake now: waiting for at least
/// `grace`, no turn in flight, and nothing left unfinished beneath them.
/// Returns each with the status-change instant that began its episode.
pub(in crate::server) fn settle_candidates(
    members: &HashMap<String, SwarmMember>,
    grace: Duration,
    has_active_turn: impl Fn(&str) -> bool,
) -> Vec<(String, Instant)> {
    let mut candidates: Vec<(String, Instant)> = members
        .values()
        .filter(|member| member.status == WAITING_STATUS)
        .filter(|member| has_parent(member))
        .filter(|member| member.last_status_change.elapsed() >= grace)
        .filter(|member| !has_active_turn(&member.session_id))
        .filter(|member| unfinished_descendants(members, &member.session_id).is_empty())
        .map(|member| (member.session_id.clone(), member.last_status_change))
        .collect();
    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    candidates
}

/// Claim the wake for one waiting episode. False when this episode was
/// already woken. Entries for members no longer waiting are pruned.
fn claim_settle(session_id: &str, episode: Instant, waiting_ids: &HashSet<String>) -> bool {
    let Ok(mut settled) = SETTLED.lock() else {
        return false;
    };
    settled.retain(|id, _| waiting_ids.contains(id));
    if settled.get(session_id) == Some(&episode) {
        return false;
    }
    settled.insert(session_id.to_string(), episode);
    true
}

/// One settle pass: wake each waiting member whose subtree has finished.
pub(in crate::server) async fn sweep_settled_waiters(
    sessions: &SessionAgents,
    swarm: &LiveTurnSwarmContext,
) {
    let (candidates, waiting_ids) = {
        let members = swarm.members.read().await;
        let waiting_ids: HashSet<String> = members
            .values()
            .filter(|member| member.status == WAITING_STATUS)
            .map(|member| member.session_id.clone())
            .collect();
        let candidates = settle_candidates(
            &members,
            SETTLE_GRACE,
            crate::turn_cancel_registry::has_active_turn,
        );
        (candidates, waiting_ids)
    };
    for (session_id, episode) in candidates {
        if !claim_settle(&session_id, episode, &waiting_ids) {
            continue;
        }
        let woke = run_live_turn_if_idle(
            &session_id,
            SETTLE_MESSAGE,
            Some(SETTLE_REMINDER.to_string()),
            sessions,
            swarm.clone(),
        )
        .await;
        crate::logging::info(&format!(
            "Swarm settle: waiting member {session_id} has a finished subtree; wake started={woke}"
        ));
    }
}

/// Run the settle sweep for the life of the server.
pub(in crate::server) fn spawn_settle_sweep(sessions: SessionAgents, swarm: LiveTurnSwarmContext) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(SETTLE_SWEEP_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            sweep_settled_waiters(&sessions, &swarm).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::default_comm_await_target_statuses;
    use crate::protocol::{NotificationType, ServerEvent};
    use crate::server::comm_await::awaited_member_statuses;
    use crate::server::swarm_watchdog::{StallInputs, evaluate_stall};
    use tokio::sync::mpsc;

    const SWARM_ID: &str = "swarm-waiting";

    fn member(
        session_id: &str,
        owner: Option<&str>,
        status: &str,
    ) -> (SwarmMember, mpsc::UnboundedReceiver<ServerEvent>) {
        let (event_tx, rx) = mpsc::unbounded_channel();
        let member = SwarmMember {
            session_id: session_id.to_string(),
            event_tx,
            event_txs: HashMap::new(),
            working_dir: None,
            swarm_id: Some(SWARM_ID.to_string()),
            swarm_enabled: true,
            status: status.to_string(),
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
            joined_at: Instant::now(),
            last_status_change: Instant::now(),
            is_headless: true,
            output_tail: None,
            todo_progress: None,
            todo_items: Vec::new(),
            runtime: crate::protocol::SwarmMemberRuntime::default(),
        };
        (member, rx)
    }

    struct Tree {
        members: Arc<RwLock<HashMap<String, SwarmMember>>>,
        swarms_by_id: Arc<RwLock<HashMap<String, HashSet<String>>>>,
        root_rx: mpsc::UnboundedReceiver<ServerEvent>,
        mid_rx: mpsc::UnboundedReceiver<ServerEvent>,
        // Await state is read from disk at turn end; keep it in a temp dir.
        _runtime: RuntimeDir,
    }

    /// root -> mid (a running sub-coordinator) -> leaf (a running worker).
    fn tree() -> Tree {
        let (root, root_rx) = member("root", None, "ready");
        let (mid, mid_rx) = member("mid", Some("root"), "running");
        let (leaf, _leaf_rx) = member("leaf", Some("mid"), "running");
        let members = HashMap::from([
            ("root".to_string(), root),
            ("mid".to_string(), mid),
            ("leaf".to_string(), leaf),
        ]);
        let ids: HashSet<String> = members.keys().cloned().collect();
        Tree {
            members: Arc::new(RwLock::new(members)),
            swarms_by_id: Arc::new(RwLock::new(HashMap::from([(SWARM_ID.to_string(), ids)]))),
            root_rx,
            mid_rx,
            _runtime: RuntimeDir::new(),
        }
    }

    async fn turn_end(tree: &Tree, session_id: &str, report: &str) {
        update_turn_end_status_with_report(
            session_id,
            "ready",
            None,
            Some(report.to_string()),
            &tree.members,
            &tree.swarms_by_id,
            None,
            None,
            None,
        )
        .await;
    }

    async fn set_status(tree: &Tree, session_id: &str, status: &str) {
        update_member_status(
            session_id,
            status,
            None,
            &tree.members,
            &tree.swarms_by_id,
            None,
            None,
            None,
        )
        .await;
    }

    fn notifications(rx: &mut mpsc::UnboundedReceiver<ServerEvent>) -> Vec<String> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|event| match event {
                ServerEvent::Notification {
                    notification_type: NotificationType::Message { .. },
                    message,
                    ..
                } => Some(message),
                _ => None,
            })
            .collect()
    }

    async fn root_await_on_mid_is_done(tree: &Tree) -> bool {
        let statuses = awaited_member_statuses(
            "root",
            SWARM_ID,
            &["mid".to_string()],
            &default_comm_await_target_statuses(),
            &tree.members,
            &tree.swarms_by_id,
        )
        .await;
        statuses[0].done
    }

    #[test]
    fn waiting_is_not_in_the_default_done_set() {
        assert!(!default_comm_await_target_statuses().contains(&WAITING_STATUS.to_string()));
    }

    #[test]
    fn only_unfinished_descendants_count_and_grandchildren_do() {
        let (root, _) = member("root", None, "ready");
        let (mid, _) = member("mid", Some("root"), "running");
        let (done, _) = member("done", Some("mid"), "ready");
        let (dead, _) = member("dead", Some("mid"), "crashed");
        let (blocked, _) = member("blocked", Some("mid"), "blocked");
        let (deep, _) = member("deep", Some("done"), "running");
        let members = HashMap::from([
            ("root".to_string(), root),
            ("mid".to_string(), mid),
            ("done".to_string(), done),
            ("dead".to_string(), dead),
            ("blocked".to_string(), blocked),
            ("deep".to_string(), deep),
        ]);
        assert_eq!(unfinished_descendants(&members, "mid"), vec!["deep"]);
        assert_eq!(
            unfinished_descendants(&members, "root"),
            vec!["deep", "mid"]
        );
        assert!(unfinished_descendants(&members, "dead").is_empty());
    }

    #[tokio::test]
    async fn a_sub_coordinator_with_a_running_worker_ends_its_turn_waiting() {
        let mut tree = tree();
        tree.members
            .write()
            .await
            .get_mut("mid")
            .unwrap()
            .latest_completion_report = Some("earlier real report".to_string());

        turn_end(&tree, "mid", "Spawned leaf; waiting on it.").await;

        {
            let members = tree.members.read().await;
            let mid = &members["mid"];
            assert_eq!(mid.status, WAITING_STATUS);
            let detail = mid.detail.as_deref().unwrap();
            assert!(detail.contains("waiting on 1 member: leaf"), "{detail}");
            assert!(detail.contains("Spawned leaf"), "{detail}");
            assert_eq!(
                mid.latest_completion_report.as_deref(),
                Some("earlier real report"),
                "interim text must not replace the stored report"
            );
        }
        assert!(notifications(&mut tree.root_rx).is_empty());
        assert!(!root_await_on_mid_is_done(&tree).await);
    }

    #[tokio::test]
    async fn the_last_turn_ends_ready_and_forwards_the_real_report() {
        let mut tree = tree();
        turn_end(&tree, "mid", "interim").await;
        assert_eq!(tree.members.read().await["mid"].status, WAITING_STATUS);

        // The worker finishes and reports to its sub-coordinator.
        turn_end(&tree, "leaf", "leaf result").await;
        assert_eq!(tree.members.read().await["leaf"].status, "ready");
        let to_mid = notifications(&mut tree.mid_rx);
        assert!(
            to_mid.iter().any(|m| m.contains("leaf result")),
            "{to_mid:?}"
        );
        // Still waiting: a finished subtree alone does not finish mid.
        assert!(!root_await_on_mid_is_done(&tree).await);
        assert!(notifications(&mut tree.root_rx).is_empty());

        // Its await wakes it, and its last turn ends with nothing unfinished.
        set_status(&tree, "mid", "running").await;
        turn_end(&tree, "mid", "FINAL: everything merged").await;

        let members = tree.members.read().await;
        assert_eq!(members["mid"].status, "ready");
        assert_eq!(
            members["mid"].latest_completion_report.as_deref(),
            Some("FINAL: everything merged")
        );
        drop(members);
        let to_root = notifications(&mut tree.root_rx);
        assert_eq!(to_root.len(), 1, "{to_root:?}");
        assert!(
            to_root[0].contains("FINAL: everything merged"),
            "{}",
            to_root[0]
        );
        assert!(root_await_on_mid_is_done(&tree).await);
    }

    #[tokio::test]
    async fn a_crashing_worker_still_notifies_its_waiting_sub_coordinator() {
        let mut tree = tree();
        turn_end(&tree, "mid", "interim").await;
        set_status(&tree, "leaf", "crashed").await;

        let to_mid = notifications(&mut tree.mid_rx);
        assert!(to_mid.iter().any(|m| m.contains("crashed")), "{to_mid:?}");
        assert!(notifications(&mut tree.root_rx).is_empty());
        assert_eq!(tree.members.read().await["mid"].status, WAITING_STATUS);
    }

    #[tokio::test]
    async fn a_waiting_sub_coordinator_that_crashes_notifies_its_parent() {
        let mut tree = tree();
        turn_end(&tree, "mid", "interim").await;
        set_status(&tree, "mid", "crashed").await;
        let to_root = notifications(&mut tree.root_rx);
        assert!(to_root.iter().any(|m| m.contains("crashed")), "{to_root:?}");
    }

    #[tokio::test]
    async fn a_flat_worker_ends_ready_and_notifies_exactly_as_upstream() {
        let _runtime = RuntimeDir::new();
        let (root, mut root_rx) = member("root", None, "ready");
        let (worker, _) = member("worker", Some("root"), "running");
        let members = Arc::new(RwLock::new(HashMap::from([
            ("root".to_string(), root),
            ("worker".to_string(), worker),
        ])));
        let swarms_by_id = Arc::new(RwLock::new(HashMap::from([(
            SWARM_ID.to_string(),
            HashSet::from(["root".to_string(), "worker".to_string()]),
        )])));
        update_turn_end_status_with_report(
            "worker",
            "ready",
            None,
            Some("done".to_string()),
            &members,
            &swarms_by_id,
            None,
            None,
            None,
        )
        .await;
        assert_eq!(members.read().await["worker"].status, "ready");
        let to_root = notifications(&mut root_rx);
        assert_eq!(to_root.len(), 1);
        assert!(to_root[0].contains("finished their work"), "{}", to_root[0]);
    }

    #[tokio::test]
    async fn the_root_ends_its_turn_ready_while_its_workers_run() {
        let tree = tree();
        set_status(&tree, "root", "running").await;
        turn_end(&tree, "root", "spawned mid").await;
        assert_eq!(tree.members.read().await["root"].status, "ready");
    }

    #[test]
    fn a_persisted_waiting_member_recovers_as_an_idle_one() {
        use jcode_swarm_core::SwarmLifecycleStatus;
        assert_eq!(
            recover_as_ready(SwarmLifecycleStatus::from(WAITING_STATUS.to_string())),
            SwarmLifecycleStatus::Ready
        );
        assert_eq!(
            recover_as_ready(SwarmLifecycleStatus::Running),
            SwarmLifecycleStatus::Running
        );
    }

    #[test]
    fn a_client_attach_never_resets_a_waiting_member() {
        assert!(!attach_may_mark_ready(WAITING_STATUS));
        assert!(!attach_may_mark_ready("running"));
        assert!(attach_may_mark_ready("stopped"));
    }

    #[tokio::test]
    async fn a_waiting_sub_coordinator_that_is_stopped_notifies_its_parent() {
        let mut tree = tree();
        turn_end(&tree, "mid", "interim").await;
        set_status(&tree, "mid", "stopped").await;
        let to_root = notifications(&mut tree.root_rx);
        assert_eq!(to_root.len(), 1, "{to_root:?}");
    }

    #[tokio::test]
    async fn a_failed_turn_is_never_diverted_to_waiting() {
        let tree = tree();
        update_turn_end_status_with_report(
            "mid",
            "failed",
            Some("provider error".to_string()),
            None,
            &tree.members,
            &tree.swarms_by_id,
            None,
            None,
            None,
        )
        .await;
        assert_eq!(tree.members.read().await["mid"].status, "failed");
    }

    #[tokio::test]
    async fn reparenting_away_the_last_worker_lets_the_sub_coordinator_settle() {
        let tree = tree();
        turn_end(&tree, "mid", "interim").await;
        // The worker is reparented onto the root: it no longer holds mid open.
        tree.members
            .write()
            .await
            .get_mut("leaf")
            .unwrap()
            .report_back_to_session_id = Some("root".to_string());
        let members = tree.members.read().await;
        assert!(unfinished_descendants(&members, "mid").is_empty());
        assert_eq!(
            settle_candidates(&members, Duration::ZERO, |_| false)
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>(),
            vec!["mid"]
        );
    }

    #[test]
    fn the_stall_watchdog_never_flags_a_waiting_member() {
        let inputs = StallInputs {
            status: WAITING_STATUS,
            role: "agent",
            activity_age_secs: Some(10_000),
            status_age_secs: 10_000,
            tool_running: false,
        };
        assert_eq!(evaluate_stall(inputs, Duration::from_secs(1)), None);
    }

    #[tokio::test]
    async fn settle_candidates_need_a_finished_subtree_the_grace_and_no_turn() {
        let tree = tree();
        turn_end(&tree, "mid", "interim").await;
        {
            let members = tree.members.read().await;
            // leaf still running: not a candidate.
            assert!(settle_candidates(&members, Duration::ZERO, |_| false).is_empty());
        }
        set_status(&tree, "leaf", "ready").await;
        let members = tree.members.read().await;
        assert_eq!(
            settle_candidates(&members, Duration::ZERO, |_| false).len(),
            1
        );
        assert!(settle_candidates(&members, Duration::from_secs(3600), |_| false).is_empty());
        assert!(settle_candidates(&members, Duration::ZERO, |id| id == "mid").is_empty());
    }

    /// Points await-state storage at a temp dir for one test.
    struct RuntimeDir {
        _guard: std::sync::MutexGuard<'static, ()>,
        prev: Option<std::ffi::OsString>,
        _dir: tempfile::TempDir,
    }

    impl RuntimeDir {
        fn new() -> Self {
            let guard = crate::storage::lock_test_env();
            let dir = tempfile::TempDir::new().expect("runtime dir");
            let prev = std::env::var_os("JCODE_RUNTIME_DIR");
            crate::env::set_var("JCODE_RUNTIME_DIR", dir.path());
            Self {
                _guard: guard,
                prev,
                _dir: dir,
            }
        }
    }

    impl Drop for RuntimeDir {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(prev) => crate::env::set_var("JCODE_RUNTIME_DIR", prev),
                None => crate::env::remove_var("JCODE_RUNTIME_DIR"),
            }
        }
    }

    fn save_pending_await(requester: &str, requested_ids: &[&str]) {
        use crate::server::await_members_state::{PersistedAwaitMembersState, save_state};
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let requested_ids: Vec<String> = requested_ids.iter().map(|id| id.to_string()).collect();
        save_state(&PersistedAwaitMembersState {
            key: format!("{requester}-{}", requested_ids.join("-")),
            session_id: requester.to_string(),
            swarm_id: SWARM_ID.to_string(),
            target_status: default_comm_await_target_statuses(),
            requested_ids,
            mode: None,
            created_at_unix_ms: now_ms,
            deadline_unix_ms: now_ms + 600_000,
            background: true,
            notify: true,
            wake: true,
            final_response: None,
        });
    }

    #[tokio::test]
    async fn a_worker_finishing_just_before_the_turn_end_still_leaves_it_waiting() {
        let mut tree = tree();
        // The worker finished an instant before mid's turn ended, but mid's
        // own await on it has not resolved yet.
        set_status(&tree, "leaf", "ready").await;
        save_pending_await("mid", &["leaf"]);
        turn_end(&tree, "mid", "interim").await;

        let members = tree.members.read().await;
        assert_eq!(members["mid"].status, WAITING_STATUS);
        assert!(
            members["mid"]
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("waiting on its await")),
            "{:?}",
            members["mid"].detail
        );
        drop(members);
        assert!(notifications(&mut tree.root_rx).is_empty());
    }

    #[tokio::test]
    async fn an_await_outside_the_subtree_does_not_hold_a_member_waiting() {
        let tree = tree();
        set_status(&tree, "leaf", "ready").await;
        // Awaiting the root (an ancestor), or the whole swarm, is no subtree wait.
        save_pending_await("mid", &["root"]);
        save_pending_await("mid", &[]);
        turn_end(&tree, "mid", "done").await;
        assert_eq!(tree.members.read().await["mid"].status, "ready");
    }

    #[test]
    fn each_waiting_episode_is_woken_once() {
        let episode = Instant::now();
        let waiting = HashSet::from(["settle-once".to_string()]);
        assert!(claim_settle("settle-once", episode, &waiting));
        assert!(!claim_settle("settle-once", episode, &waiting));
        // A new waiting episode (a later status change) may be woken again.
        assert!(claim_settle(
            "settle-once",
            episode + Duration::from_millis(1),
            &waiting
        ));
        // Leaving `waiting` prunes the claim.
        assert!(claim_settle("other", episode, &HashSet::new()));
        assert!(SETTLED.lock().unwrap().get("settle-once").is_none());
    }
}
