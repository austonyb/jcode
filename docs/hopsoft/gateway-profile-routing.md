# Gateway profile routing

A hopsoft fork fix that routes models served by a live-catalog gateway to that
profile instead of falling through to OpenRouter's `auto` heuristic.

## Why

Upstream resolves a slash-style id such as `ollama/llama3` to a configured
`[providers.<name>]` profile ahead of its `contains('/')` OpenRouter branch,
but only when the profile declares the id in `models` or `default_model`.
A gateway with `model_catalog = true` and no curated `models` never matches,
so its ids are sent to OpenRouter, a provider the user never configured.

## How

One hook, marked `// HOPSOFT:`,
in `named_provider_profile_route_for_model_in` (`crates/jcode-base/src/provider/catalog_remote_routes.rs`),
decides profile membership.
A model belongs to a profile if it is one of the profile's statically declared `models` (or its `default_model`),
or if the profile's live `/v1/models` catalog lists it.
The catalog is cached under the profile name,
and its source base URL is matched before any entry is trusted.

The fork once also ran profile resolution ahead of the OpenRouter branch;
upstream now does that itself, so the fork's copy was dropped as subsumed.
