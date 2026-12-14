# Fireworks session affinity

jcode sends its session id as a request header,
so a provider can route every turn of one session to the replica holding its prompt cache.

## Why

Fireworks keeps a prompt's KV cache on one replica and routes by `x-session-affinity`.
Upstream's OpenAI-compatible provider dropped the session id the agent binds each turn,
so every session landed in one shared bucket and lost its cache between turns.

## Behavior

- Requests to `api.fireworks.ai` carry `x-session-affinity: <session id>` with no configuration.
- A profile's `session_affinity_header` overrides that:
  a header name enables affinity on any host, such as a gateway in front of Fireworks,
  and an empty string turns it off, even for Fireworks.
- An invalid header name is ignored with a logged warning.
- Other hosts get no header.
  OpenRouter pins conversations itself, and elsewhere it would only be noise.
- Before a session id is bound, the provider's stable conversation id is used.
- A forked provider starts unbound, so a child session never shares its parent's cache key.

## Configuration

```toml
[providers.fireworks-gw]
base_url = "http://127.0.0.1/fireworks/v1"
session_affinity_header = "x-session-affinity"   # or "" to opt out
```

`session-affinity-header` is accepted as an alias.

## Body field

Some providers key their prompt cache by a request-body field rather than a header,
and a gateway such as Caddy cannot copy a header into a JSON body.
DeepInfra is one: it routes by `prompt_cache_key`, scoped per model and per account.
`session_affinity_body_field` names that field, and jcode sets it to the same id the header would carry:

```toml
[providers.deepinfra-gw]
base_url = "http://127.0.0.1/deepinfra/v1"
session_affinity_body_field = "prompt_cache_key"
```

- It is independent of `session_affinity_header`: setting one does not enable the other.
- It is set after `extra_body`, so it replaces a fixed key of the same name there.
- Unset or `""` sends nothing. `session-affinity-body-field` is accepted as an alias.
- It covers the chat/completions and OpenCode Responses paths, not Azure Responses.

## Code

- `crates/jcode-provider-openrouter-runtime/src/request_headers.rs`:
  `resolve_session_affinity_header` and `apply_session_affinity_header`.
- `OpenRouterProvider`: `bound_session_id`, `set_session_id`, `fork_concrete`, `session_affinity`,
  threaded through `openrouter_sse_stream.rs`.
- `crates/jcode-config-types/src/lib.rs`: `NamedProviderConfig.session_affinity_header`.
- Tests: `openrouter_wire_tests.rs`, `jcode-base/src/provider/tests/session_binding.rs`.

An upstream candidate: an inline feature rather than an isolated `hopsoft/` module.
