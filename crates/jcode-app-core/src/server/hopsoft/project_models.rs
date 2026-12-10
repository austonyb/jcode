//! HOPSOFT: apply a project's `.ai.models.toml` `primary` model to new sessions.
//!
//! The server's own default comes from whichever process started it, so a new
//! session whose `.ai.models.toml` names a `primary` model is switched to it
//! at subscribe time. Resumed and target-attached sessions keep their model.

use std::sync::Arc;

use tokio::sync::Mutex;

use crate::agent::Agent;

/// Switch a brand-new session to its project's default model, if one is set and
/// differs from the current one. Failures are logged and leave the server default.
pub(in crate::server) async fn apply_project_default_model(agent: &Arc<Mutex<Agent>>) {
    let mut guard = agent.lock().await;
    let working_dir = guard.working_dir().map(std::path::PathBuf::from);
    let project = crate::hopsoft::project_models::for_dir(working_dir.as_deref());
    let Some(model) = project.default_model() else {
        return;
    };
    if guard.provider_model() == model {
        return;
    }
    match guard.set_model(model) {
        Ok(()) => {
            guard.reset_provider_session();
            crate::logging::info(&format!(
                "Applied project default model {model} from .ai.models.toml for {}",
                working_dir
                    .as_deref()
                    .map(|dir| dir.display().to_string())
                    .unwrap_or_default()
            ));
        }
        Err(error) => crate::logging::warn(&format!(
            "Project default model {model} from .ai.models.toml could not be selected: {error:#}"
        )),
    }
}
