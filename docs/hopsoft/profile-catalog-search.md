# Profile catalog search

A hopsoft fork fix so `/model <profile>` lists a gateway profile's models,
including a catalog-only gateway that is not the active provider.

## Why

The picker filter already matches on a route's provider label,
so typing a profile name should list its rows.
It found nothing for a profile like:

```toml
[providers.local-rx]
type = "open-ai-compatible"
base_url = "http://127.0.0.1/local-rx/v1"
auth = "none"
model_catalog = true
```

Upstream fetches the `/v1/models` catalog only for the ACTIVE profile,
and a non-active profile contributes only its static `models`/`default_model`.
A profile with neither, which is the whole point of `model_catalog = true`,
contributed zero rows, so no query could match it.

## How

- `refresh_stale_profile_catalogs` runs alongside every runtime's `prefetch_models` (startup and `/refresh-model-list`).
  It fetches `/models` for each `model_catalog` profile with no fresh cache,
  writing the same `<profile>_models.json` namespaced cache the active runtime writes.
  A failing gateway is logged and skipped, never failing the refresh.
- `live_catalog_routes` turns that cache into picker routes labeled with the profile,
  guarded by the same endpoint check the router applies (`named_provider_profile_route_for_model_in`).
- The model filter text also carries the `<profile>:<model>` spec,
  so a query typed the way `/model` accepts it (`local-rx:qwen`) narrows as one token.
  `local-rx qwen` works too, since space-separated terms match independently.

## Code

- `crates/jcode-base/src/hopsoft/profile_catalog.rs`: fetch, cache, routes
- `crates/jcode-base/src/provider/catalog_routes.rs`: `// HOPSOFT:` route hook
- `crates/jcode-base/src/provider/catalog_refresh.rs`: `// HOPSOFT:` prefetch hook in upstream's catalog fanout
- `crates/jcode-tui/src/tui/mod.rs`: `// HOPSOFT:` filter-text spec
