# Adding a Supported Model or Provider

Load this file when adding or updating model metadata in the registry, or when adding a provider.

## How the registry is layered

The model registry has three layers (`crates/cowork-config/src/models_dev.rs`, `crates/cowork-config/src/models.rs`):

1. **models.dev catalog**: `config/models-dev.json` is a trimmed, embedded snapshot of [models.dev](https://models.dev) for the providers named by `modelsDev.provider` in `config/providers.json`. It provides display names, knowledge cutoffs, image/PDF input, reasoning effort ladders, output limits, temperature support and prices. Refresh it with `bun run models:sync`; `bun run models:check` verifies it is canonical. The server binary also refreshes it about once a day into `~/.cowork/cache/models-dev.json`. A refresh is accepted only when it is newer, lists every mapped provider, and keeps at least half the bundled model count. Set `COWORK_MODELS_DEV_REFRESH=0` to turn the download off.
2. **Local overlays**: `config/models/<provider>/<model>.json`. Only `id` and `provider` are required. Omitted fields come from models.dev, and present fields always win. Overlays curate which models are enabled by default and carry what models.dev lacks: `promptTemplate`, `providerOptionsDefaults`, `isDefault`, and corrections (`displayName`, `knowledgeCutoff`, `supportsImageInput`, `supportedReasoningEfforts`). Use `modelsDevId` when the models.dev id differs from ours. Unknown fields are rejected.
3. **models.dev-only models**: for providers with `modelsDev.listModels: true`, every current, tool-capable, text-output models.dev model without an overlay also joins the registry. Each one gets placeholder metadata filled from models.dev, the prompt template of the newest curated model in the same models.dev `family`, and the provider default's `providerOptionsDefaults` reduced to what the model supports. These models resolve in config and appear in live discovery, but only the newest successor of a curated family is enabled by default (`default_enabled_model_ids`). Agent CLIs (`codex-cli`, `claude-sdk`, `antigravity-acp`) and `firepass` use `listModels: false`: models.dev only fills their overlays.

Transports read capabilities through `cowork_config::models_dev::model_capabilities`: OpenAI effort ladders, Anthropic/Bedrock output limits, `xhigh` and temperature support, and Gemini thinking levels. Their hardcoded tables remain as fallbacks for ids models.dev does not list. `PricingEngine` prices API-billed models missing from its table from models.dev.

## Rules

- Add a model by adding an overlay under `config/models/<provider>/` only when it should be curated (enabled by default, a provider default, or in need of a prompt template, option defaults or a correction). Keep overlays thin: do not repeat values models.dev already has right.
- An overlay without a models.dev entry must spell out `displayName`, `knowledgeCutoff` and `supportsImageInput`, since the conservative fallbacks (the id, `Unknown`, `false`) are rarely right.
- Import every new model file into `RAW_MODEL_REGISTRY_ENTRIES` in `src/models/registry.ts` (the shared client catalog); `test/models.registry.test.ts` fails when a `config/models` file is not imported. The Rust server reads the directory directly.
- Verify the resolved metadata (models.dev plus overlay) against current vendor docs before landing it. When models.dev is wrong, correct it in the overlay. If an exact cutoff or capability is not published, use an explicit conservative value like `Unknown` instead of guessing.
- Keep prompt/runtime behavior aligned with the registry entry. `supportsImageInput` must match both prompt instructions and runtime/tool payload handling.
- Changing a provider's default model means moving `isDefault: true` and updating that provider's `defaultModel` in `config/providers.json` together; `bun run docs:check` fails when they disagree.
- Update any related pricing/catalog tests and docs when model metadata changes.
- Do not add passthroughs for model IDs that neither models.dev nor an overlay knows. Models known to models.dev are selectable without an overlay. Anything else goes through the user's custom-model store, not the registry.

## Adding a provider

`config/providers.json` is the single source of truth for static provider metadata: id, display name, wire `transport`, `userFacing`, `discovery` (`api` | `static` | `local`), `apiKeyEnvVars`, `inferenceBaseUrl` / `discoveryBaseUrl`, `defaultModel` / `titleModel`, and static `authMethods`. Array order is the canonical provider order everywhere. Rust loads it in `crates/cowork-config/src/provider_specs.rs` (including the native Rune desktop app in `crates/cowork-desktop/`); TypeScript consumes the generated `src/generated/providerSpecs.ts` (`PROVIDER_NAMES`, `PROVIDER_SPECS`, `MODEL_REGISTRY_PROVIDER_NAMES`), which feeds `src/types.ts`, `src/providers/catalog.ts`, `src/shared/customModels.ts`, and `src/models/registry.ts`.

### OpenAI-compatible (Chat Completions) provider

1. Add an entry to `config/providers.json` with `"transport": "chat-completions"` at the position you want in provider order.
2. Add the `ProviderName` variant to `crates/cowork-config/src/providers.rs` in the same position, and append it to `ProviderName::ALL` (ids, serde, and display names come from the JSON; the `provider_specs` tests fail when the enum and JSON disagree).
3. Map the provider to models.dev with `"modelsDev": { "provider": "<models.dev id>", "listModels": true }` when models.dev lists it, then run `bun run models:sync`. Add `config/models/<provider>/*.json` with exactly one `isDefault: true` model matching `defaultModel` (and a `titleModel` that exists there), and import the files in `src/models/registry.ts`.
4. Optional: the endpoint and API-key env vars come from the JSON entry and every behavioral flag defaults to plain OpenAI Chat Completions; override wire-format quirks (max-tokens field, thinking format, developer role, schema budgets) in `ProviderQuirks::for_provider` in `crates/cowork-providers/src/chat_completions/quirks.rs`, and narrow `/models` discovery results in `should_include_openai_compat_model` (`crates/cowork-providers/src/catalog.rs`) when the endpoint lists non-chat models.
5. Add the id to every provider `enum` in `crates/cowork-protocol/src/ws_jsonrpc_schema.json` (`bun run providers:check` verifies they match `config/providers.json`).
6. Run `bun run providers:generate` to rewrite `src/generated/providerSpecs.ts`.
7. Audit provider-gated branches in `crates/cowork-tools/src/catalog.rs` (`create_builtin_tools`).
8. Verify: `cargo test -p cowork-config -p cowork-providers`, `bun run docs:check` (fails on a stale generated module, schema enum drift, or a `defaultModel` / `isDefault` mismatch), `bun run typecheck`, and `bun run test -- test/models.registry.test.ts`.

### New wire protocol

Everything above, plus:

1. Add the protocol to `ProviderWireProtocol` in `crates/cowork-config/src/provider_specs.rs` and use its kebab-case name as the JSON `transport`.
2. Implement `ProviderTransport` (`crates/cowork-providers/src/transport.rs`) in a new module under `crates/cowork-providers/src/`, using `crates/cowork-providers/src/anthropic_messages.rs` or `crates/cowork-providers/src/google_interactions.rs` as the model, and export it from `crates/cowork-providers/src/lib.rs`.
3. Return it from `select_provider_transport` in `crates/cowork-providers/src/connection.rs`, the single place where provider transports are selected (server turns and the harness both go through `resolve_provider_connection`).
4. If the protocol carries provider-specific replay state (signatures, encrypted reasoning, native tool blocks), teach `crates/cowork-inference/src/legacy_messages.rs` to migrate legacy stored messages into it.

## References

- [Astra migration constraints](astra.md#api-migration-requirements) — Responses-only tools, reasoning, sampling, caching, and transport requirements for `gpt-6-astra`; documentation alone does not register the model
- Example entry: `config/models/google/gemini-3.5-flash.json`
- Existing provider dirs: `config/models/` (`anthropic`, `antigravity-acp`, `baseten`, `bedrock`, `claude-sdk`, `codex-cli`, `firepass`, `fireworks`, `google`, `minimax`, `nvidia`, `openai`, `opencode-go`, `opencode-zen`, `together`; `lmstudio` is dynamic)
- Registry consumers: `crates/cowork-inference/src/registry.rs` (server model registry and pricing) and `src/models/registry.ts` (shared client catalog consumer)
- Provider generator and checks: `packages/harness/src/generate_provider_specs.ts` (`bun run providers:generate`, `bun run providers:check`; also run by `bun run docs:check`)
