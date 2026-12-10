use super::*;

pub(super) fn apply_swarm_model_policy(schema: &mut Value, agents: &crate::config::AgentsConfig) {
    let Some(properties) = schema["properties"].as_object_mut() else {
        crate::logging::error(
            "Cannot apply swarm model policy: schema properties are not an object",
        );
        return;
    };
    if !agents.swarm_model_selection || agents.swarm_model_allowlist.is_empty() {
        properties.remove("model");
    } else if crate::hopsoft::project_models::swarm_allowlist_has_patterns(
        &agents.swarm_model_allowlist,
    ) {
        // HOPSOFT: a pattern allowlist (`ollama-cloud:*`) can cover thousands of
        // models, so describe it instead of enumerating every id.
        properties.insert("model".to_string(), json!({
            "type": "string",
            "description": format!(
                "Optional worker model. Must match an allowlisted route ({}); `*` matches any suffix. A project's .ai.models.toml swarm list may narrow this. Omit to use the configured default.",
                agents.swarm_model_allowlist.join(", ")
            )
        }));
    } else {
        properties.insert(
            "model".to_string(),
            json!({
                "type": "string",
                "enum": agents.swarm_model_allowlist,
                "description": "Exact user-allowlisted route; omit for configured default."
            }),
        );
    }
}

// HOPSOFT: pattern-allowlist schema test.
#[cfg(test)]
mod hopsoft_tests {
    use super::*;

    #[test]
    fn pattern_allowlist_describes_instead_of_enumerating() {
        let agents = crate::config::AgentsConfig {
            swarm_model_selection: true,
            swarm_model_allowlist: vec!["ollama-cloud:*".into(), "local-rx:*".into()],
            ..Default::default()
        };
        let mut schema = json!({"properties": {}});
        apply_swarm_model_policy(&mut schema, &agents);
        let model = &schema["properties"]["model"];
        assert!(model.get("enum").is_none(), "{model}");
        assert!(
            model["description"]
                .as_str()
                .unwrap()
                .contains("ollama-cloud:*")
        );
    }
}
