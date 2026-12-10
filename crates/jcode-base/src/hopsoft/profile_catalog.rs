//! HOPSOFT: Live-catalog picker routes for non-active named provider profiles.
//!
//! A `[providers.<name>]` profile with `model_catalog = true` and no curated
//! `models` is a gateway whose only model knowledge is its `/v1/models`
//! listing. Upstream fetches that listing only for the ACTIVE profile, and
//! offers a non-active profile only its static `models`/`default_model`. A
//! catalog-only gateway therefore contributes nothing to `/model`, so typing
//! its profile name (`/model local-rx`) finds no rows at all.
//!
//! This module closes both halves:
//!
//! - [`refresh_stale_profile_catalogs`] fetches the catalog of every
//!   `model_catalog` profile whose disk cache is missing or stale, writing the
//!   same namespaced cache the active-profile runtime writes.
//! - [`live_catalog_routes`] turns that cache into picker routes labeled with
//!   the profile, so the picker filter matches on the profile name.
//!
//! See docs/hopsoft/profile-catalog-search.md.

use crate::config::{NamedProviderAuth, NamedProviderConfig};
use crate::provider::ModelRoute;
use std::time::Duration;

const FETCH_TIMEOUT: Duration = Duration::from_secs(10);

fn api_method(profile_name: &str) -> String {
    format!("openai-compatible:{profile_name}")
}

fn route_detail(profile_config: &NamedProviderConfig) -> String {
    let base_url = profile_config.base_url.trim();
    if base_url.is_empty() {
        "configured provider profile".to_string()
    } else {
        base_url.to_string()
    }
}

/// Model ids from the profile's cached live catalog, or empty when the cache
/// is missing, stale, or was written by a different endpoint. The endpoint
/// check matches `named_provider_profile_route_for_model_in`, so the picker
/// never offers an id the router would refuse.
fn cached_model_ids(profile_name: &str, profile_config: &NamedProviderConfig) -> Vec<String> {
    let Some(cache) = jcode_provider_openrouter::load_disk_cache_entry_for_namespace(profile_name)
    else {
        return Vec::new();
    };
    let source_matches = cache
        .source_api_base
        .as_deref()
        .and_then(crate::provider_catalog::normalize_api_base)
        == crate::provider_catalog::normalize_api_base(&profile_config.base_url);
    if !source_matches {
        return Vec::new();
    }
    cache
        .models
        .into_iter()
        .map(|model| model.id.trim().to_string())
        .filter(|id| !id.is_empty())
        .collect()
}

/// Picker routes for a non-active `model_catalog` profile's cached live
/// catalog, skipping ids already present in `existing` (its static routes).
pub fn live_catalog_routes(
    profile_name: &str,
    profile_config: &NamedProviderConfig,
    existing: &[ModelRoute],
) -> Vec<ModelRoute> {
    if !profile_config.model_catalog {
        return Vec::new();
    }
    let api_method = api_method(profile_name);
    let detail = route_detail(profile_config);
    let mut routes: Vec<ModelRoute> = Vec::new();
    for model in cached_model_ids(profile_name, profile_config) {
        if !crate::provider::is_listable_model_name(&model)
            || existing.iter().any(|route| route.model == model)
            || routes.iter().any(|route| route.model == model)
        {
            continue;
        }
        routes.push(ModelRoute {
            model,
            provider: profile_name.to_string(),
            api_method: api_method.clone(),
            available: true,
            detail: detail.clone(),
            usage: None,
            cheapness: None,
        });
    }
    routes
}

/// The bearer/header credential for a profile, read from its `api_key_env`
/// or inline `api_key`. `None` for `auth = "none"`.
fn profile_credential(profile_config: &NamedProviderConfig) -> Option<String> {
    profile_config
        .api_key_env
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .and_then(|name| std::env::var(name).ok())
        .or_else(|| profile_config.api_key.clone())
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty())
}

/// Whether this profile's catalog should be fetched now: it opts into the
/// live catalog, has an endpoint, and has no fresh cache for that endpoint.
fn needs_refresh(profile_name: &str, profile_config: &NamedProviderConfig) -> bool {
    profile_config.model_catalog
        && !profile_config.base_url.trim().is_empty()
        && cached_model_ids(profile_name, profile_config).is_empty()
}

/// Parse an OpenAI-compatible `/models` body: `{data: [...]}`,
/// `{models: [...]}`, or a bare array, each item carrying `id` or `name`.
pub(crate) fn parse_catalog_ids(body: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let items = match &value {
        serde_json::Value::Array(items) => Some(items),
        serde_json::Value::Object(object) => object
            .get("data")
            .or_else(|| object.get("models"))
            .and_then(serde_json::Value::as_array),
        _ => None,
    };
    items
        .into_iter()
        .flatten()
        .filter_map(|item| {
            item.get("id")
                .or_else(|| item.get("name"))
                .and_then(serde_json::Value::as_str)
                .map(|id| id.trim().to_string())
        })
        .filter(|id| !id.is_empty())
        .collect()
}

async fn fetch_profile_catalog(
    client: &reqwest::Client,
    profile_name: &str,
    profile_config: &NamedProviderConfig,
) -> anyhow::Result<usize> {
    let base_url = profile_config.base_url.trim().trim_end_matches('/');
    let mut request = client.get(format!("{base_url}/models"));
    for (name, value) in &profile_config.headers {
        request = request.header(name, value);
    }
    match profile_config.auth {
        NamedProviderAuth::None => {}
        NamedProviderAuth::Bearer => {
            if let Some(key) = profile_credential(profile_config) {
                request = request.bearer_auth(key);
            }
        }
        NamedProviderAuth::Header => {
            if let Some(key) = profile_credential(profile_config) {
                let header = profile_config
                    .auth_header
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .unwrap_or("api-key");
                request = request.header(header, key);
            }
        }
    }
    let response = request.send().await?.error_for_status()?;
    let ids = parse_catalog_ids(&response.text().await?);
    if ids.is_empty() {
        anyhow::bail!("profile '{profile_name}' catalog listed no models");
    }
    let models: Vec<jcode_provider_openrouter::ModelInfo> = ids
        .into_iter()
        .map(|id| jcode_provider_openrouter::ModelInfo {
            id,
            ..Default::default()
        })
        .collect();
    jcode_provider_openrouter::save_disk_cache_with_source_for_namespace(
        profile_name,
        &models,
        Some(&profile_config.base_url),
    );
    Ok(models.len())
}

/// Fetch the live catalog of every `model_catalog` profile whose cache is
/// missing or stale. Failures are logged and skipped: an unreachable local
/// gateway must never fail the catalog refresh of the providers around it.
/// Returns the number of profiles refreshed.
pub async fn refresh_stale_profile_catalogs() -> usize {
    let stale: Vec<(String, NamedProviderConfig)> = crate::config::config()
        .providers
        .iter()
        .filter(|(name, cfg)| needs_refresh(name, cfg))
        .map(|(name, cfg)| (name.clone(), cfg.clone()))
        .collect();
    if stale.is_empty() {
        return 0;
    }
    let Ok(client) = reqwest::Client::builder().timeout(FETCH_TIMEOUT).build() else {
        return 0;
    };
    let fetches = stale.iter().map(|(name, cfg)| {
        let client = &client;
        async move { (name, fetch_profile_catalog(client, name, cfg).await) }
    });
    let mut refreshed = 0;
    for (name, result) in futures::future::join_all(fetches).await {
        match result {
            Ok(count) => {
                refreshed += 1;
                crate::logging::info(&format!(
                    "Fetched {count} models for provider profile '{name}'"
                ));
            }
            Err(error) => crate::logging::warn(&format!(
                "Provider profile '{name}' catalog refresh failed: {error}"
            )),
        }
    }
    refreshed
}

#[cfg(test)]
mod tests {
    use super::*;

    struct HomeGuard {
        prev: Option<std::ffi::OsString>,
        _temp: tempfile::TempDir,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl HomeGuard {
        fn new() -> Self {
            let lock = crate::storage::lock_test_env();
            let temp = tempfile::tempdir().expect("tempdir");
            let prev = std::env::var_os("JCODE_HOME");
            crate::env::set_var("JCODE_HOME", temp.path());
            Self {
                prev,
                _temp: temp,
                _lock: lock,
            }
        }
    }

    impl Drop for HomeGuard {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(value) => crate::env::set_var("JCODE_HOME", value),
                None => crate::env::remove_var("JCODE_HOME"),
            }
        }
    }

    fn gateway(base_url: &str) -> NamedProviderConfig {
        NamedProviderConfig {
            base_url: base_url.to_string(),
            model_catalog: true,
            auth: NamedProviderAuth::None,
            ..Default::default()
        }
    }

    fn save_cache(namespace: &str, base: &str, ids: &[&str]) {
        let models: Vec<_> = ids
            .iter()
            .map(|id| jcode_provider_openrouter::ModelInfo {
                id: id.to_string(),
                ..Default::default()
            })
            .collect();
        jcode_provider_openrouter::save_disk_cache_with_source_for_namespace(
            namespace,
            &models,
            Some(base),
        );
    }

    #[test]
    fn parses_openai_compatible_catalog_shapes() {
        assert_eq!(
            parse_catalog_ids(r#"{"object":"list","data":[{"id":"a/b"},{"id":" c "}]}"#),
            vec!["a/b", "c"]
        );
        assert_eq!(
            parse_catalog_ids(r#"{"models":[{"name":"llama3"}]}"#),
            vec!["llama3"]
        );
        assert_eq!(parse_catalog_ids(r#"[{"id":"x"},{"id":""}]"#), vec!["x"]);
        assert!(parse_catalog_ids("not json").is_empty());
    }

    #[test]
    fn catalog_only_gateway_contributes_profile_labeled_routes() {
        let _guard = HomeGuard::new();
        let base = "http://127.0.0.1/local-rx/v1";
        save_cache(
            "local-rx",
            base,
            &["mlx-community/gemma-4-31b-it-4bit", "ddalcu/Qwen3.8-27B"],
        );

        let routes = live_catalog_routes("local-rx", &gateway(base), &[]);
        assert_eq!(routes.len(), 2, "{routes:?}");
        for route in &routes {
            assert_eq!(route.provider, "local-rx");
            assert_eq!(route.api_method, "openai-compatible:local-rx");
            assert!(route.available);
        }
    }

    #[test]
    fn live_routes_skip_static_ids_and_foreign_endpoints() {
        let _guard = HomeGuard::new();
        let base = "http://127.0.0.1/local-rx/v1";
        save_cache("local-rx", base, &["static-model", "live-model"]);

        let existing = vec![ModelRoute {
            model: "static-model".to_string(),
            provider: "local-rx".to_string(),
            api_method: "openai-compatible:local-rx".to_string(),
            available: true,
            detail: String::new(),
            usage: None,
            cheapness: None,
        }];
        let routes = live_catalog_routes("local-rx", &gateway(base), &existing);
        let ids: Vec<_> = routes.iter().map(|r| r.model.as_str()).collect();
        assert_eq!(ids, vec!["live-model"]);

        assert!(
            live_catalog_routes("local-rx", &gateway("http://other:9/v1"), &[]).is_empty(),
            "a cache from another endpoint must not lend its models"
        );

        let mut static_only = gateway(base);
        static_only.model_catalog = false;
        assert!(live_catalog_routes("local-rx", &static_only, &[]).is_empty());
    }

    #[test]
    fn refresh_is_needed_only_without_a_fresh_cache() {
        let _guard = HomeGuard::new();
        let base = "http://127.0.0.1/local-rx/v1";
        assert!(needs_refresh("local-rx", &gateway(base)));
        save_cache("local-rx", base, &["m"]);
        assert!(!needs_refresh("local-rx", &gateway(base)));
        assert!(!needs_refresh("local-rx", &gateway("")));
    }
}
