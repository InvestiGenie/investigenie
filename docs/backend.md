# Backend

Rust crate `investigenie-api` in `backend/` (Axum + Tokio). One binary: `investigenie-api [migrate | healthcheck] [--config <path>]`.

## Modules (`backend/src`)

| File | What it does |
|---|---|
| `main.rs` | Startup, the `migrate` and `healthcheck` commands, serving the UI, graceful shutdown; declares backend-owned data/AI contract modules. |
| `config.rs`, `config/file.rs` | Strict typed TOML loading, command parsing, environment overrides, path resolution, and validated settings/quickstart storage. |
| `logging.rs` | Log-level and destination settings, console/daily file output, safe HTTP metadata, and operation timing/cancellation. |
| `api.rs` | All HTTP routes, error mapping, concurrency limits, background AI jobs, static UI serving. |
| `search.rs` | `SearchRequest` and validation of time ranges, histogram intervals, breakdown fields, and timezones. |
| `data_connectors.rs` | The datasource `Connector` trait, descriptors, secret-handling helpers, and generated registry. Implementations import `crate::data_connectors`. |
| `storage.rs`, `storage/filesystem.rs` | Encrypted saved objects with revisions (PostgreSQL or a filesystem snapshot). |
| `storage/knowledge.rs`, `api/knowledge.rs` | Bounded encrypted knowledge entries, including dashboard documents, revision-checked CRUD, and strict API input types. |
| `ai.rs` | AI orchestration: published playbook preflight, metadata planning, bounded evidence gathering, hypothesis generation, JSON parsing/repair, job control, follow-up context, and model probe semantics. Uses the shared AI completion interface. |
| `build.rs` | Finds `integrations/data_connectors/*/mod.rs` and registers datasources at compile time; AI connectors are excluded from this registry. |
| `ai_connectors.rs` | Provider-neutral `AiConnector` trait, settings, reply/usage/error types, explicit transport modules, and default registration. |
| `integrations/ai_connectors/openai/mod.rs` (repo root) | OpenAI-compatible HTTP transport, bearer auth, bounded payloads, response/usage decoding, and unsupported JSON-mode fallback. |
| `migrations/` | PostgreSQL schema. |

## API

Responses are JSON except for no-content deletes such as knowledge deletion (204); errors are `{"error":{"code","message"}}`. Updates and deletes need `If-Match: "<revision>"`; a missing header returns 428 and a stale one returns 409.

| Route | Purpose |
|---|---|
| `GET /api/health`, `/health/live`, `/health/ready` | Liveness and readiness (storage only). |
| `GET, PUT /api/settings` | Server settings (`theme`, `default_timezone`, `investigation_history_retention_days`). |
| `GET /api/integrations` | Available datasource types and their UI metadata. |
| `/api/connections[/{id}]` | Create, list, edit, and delete connections. Secrets are never returned. |
| `GET /api/connections/{id}/status` | Live connection check. |
| `GET /api/connections/{id}/indices[/{index}/fields]` | Datasets and fields. |
| `GET /api/connections/{id}/indices/{index}/documents/{doc}` | One document (lookup integrations only). |
| `POST /api/connections/{id}/search` | Documents + histogram. |
| `GET /api/connections/{id}/indices/{index}/metrics/names` | Metric names for a Metrics-capable connector; capped at 500 with a `truncated` flag. |
| `POST /api/connections/{id}/metrics/query` | Bounded metric range query; not subject to document paging. |
| `/api/data-views[/{id}]` | Data View CRUD; persists `explore_mode` (`logs`, `metrics`, or `traces`) and validates it against the connector's advertised modes. Omitted modes default to the connector's first advertised mode, or Logs. |
| `GET, POST /api/knowledge` | List `{entries}` or create `{entry}` (201). |
| `GET, PUT, DELETE /api/knowledge/{id}` | Read/update `{entry}` or delete (204); updates/deletes require quoted `If-Match`. |
| `/api/ai/models[/{id}]` | AI model profiles; tested before save; the key is never returned. |
| `POST /api/ai/investigations` | Start a background investigation (202). |
| `GET /api/ai/investigations/{id}` | Job status, progress, partial or final result. |
| `POST /api/ai/investigations/{id}/decision` | `{"action":"continue"\|"terminate"}`. |
| `POST /api/ai/conversations/{id}/investigations` | Add a user turn and start a fresh bounded investigation on the saved scope (requires quoted `If-Match`; returns job and updated conversation). |
| `POST /api/ai/investigate` | Synchronous investigation (legacy). |

## Search and histogram

## Metrics range queries

Prometheus and VictoriaMetrics opt into the Metrics Explore mode through `IntegrationDescriptor.explore_modes`. Their `metric_names` connector method returns at most 500 metric names. `metric_query` accepts `{index, query, time_range, step_ms}` and returns `{step_ms, series[{labels, points[{timestamp, value}]}], truncated}`. The API requires a bounded nonnegative time range, a nonempty query of at most 8 KiB, a 1-second to 1-day step, and no more than 500 evaluation points. Responses include at most 50 series and 500 points per series; non-finite samples are null gaps and any series/point truncation is explicit. These bounds are independent of SearchWindow's 50-row/100-record Logs limit. The datasource's range-query API evaluates the expression; this endpoint does not accept mutations or arbitrary HTTP requests.

Connectors without these optional methods return the sanitized `metrics_query_unsupported` error. Traces/Tempo has no connector or trace query API yet.

## Search and histogram

For Elasticsearch Explore, the first-page document request fetches only the requested page (50 rows) with exact hit tracking disabled. A separate `size: 0` request uses the same query, time range, and PIT to compute the full-scope histogram and exact total. Later cursor pages omit that aggregation and reuse the first-page chart/total. If the histogram request fails, document rows are still returned with a lower-bound total and a histogram-unavailable reason. AI evidence searches keep their bounded row and aggregation work within each source query to preserve the investigation query budget. All time breakdowns resolve a common bucket interval before calculating top-value series; Elasticsearch uses a min/max timestamp preflight on the same PIT when paging. The time scope remains unbounded.

Elasticsearch and ClickHouse use `HistogramInterval::automatic(span_millis)` in `search.rs` for automatic breakdown intervals. Keep the candidate intervals and target bucket count in that helper, not separate connector-specific lists. Elasticsearch tolerates unmapped time fields when sorting multi-index patterns; ClickHouse histogram failures preserve valid rows and report an unavailable reason. SQL `LIMIT` bounds returned rows, while ClickHouse server profiles control memory limits; fixed memory/result/overflow URL overrides are not sent.

`SearchRequest` fields: `index`, `query`, `size` (positive; public API clamps to 50, default 50), `cursor` (`""` starts a result window), `sort_by`/`sort_order`, `histogram_field`, `time_range` (inclusive epoch ms), `histogram_interval` (`30s`, `5m`, `1d`, `1w`, `1M`, `1y`; requires a time range, ≤1000 buckets), `histogram_breakdown_field` (top 3 values + `__other__`), `time_zone`.

Every public connector search exposes at most 100 records per result window: two 50-record pages in Explore. Shared `SearchWindow` logic wraps native continuation cursors, bounds legacy offsets to 0-99, and removes `next_cursor` at the ceiling without changing totals or histogram buckets. An invalid/exhausted cursor or offset returns 400 `invalid_search_window`; restart older cursor searches after upgrading. No continuation can mean the display cap, not source exhaustion. Narrowing the query or clicking/dragging the graph starts a fresh window for the selected time range. Native connector paging remains bounded to 100 records per call; internal AI evidence limits are unchanged. Aggregate queries and some source sorts may still examine more than 100 records upstream.

## AI conversation history

AI history routes: `GET /api/ai/conversations` lists summaries; `GET /api/ai/conversations/{id}` reads a conversation; `POST /api/ai/conversations/{id}/messages` adds a text-only follow-up; `POST /api/ai/conversations/{id}/investigations` adds a user turn and starts a fresh bounded investigation on the saved scope; `DELETE /api/ai/conversations/{id}` deletes it. Mutations require the current quoted `If-Match` revision. Legacy conversations without saved scope can still use text-only follow-ups but cannot run fresh source searches.

Conversation messages, investigation scope, and results are persisted in the encrypted filesystem snapshot or as encrypted PostgreSQL payloads. They are bounded to 64 conversations, 200 messages per conversation, 128 KiB per conversation, and 8,000 bytes per user turn. The optional scope field is backward-compatible with older histories and requires no SQL migration. History retention defaults to 30 days and is configurable from 1 to 3650 days in the AI history bar. Expired completed conversations are pruned on startup, history list/read, create/append, and retention updates; active conversations are preserved during runtime and stale interrupted conversations are pruned after restart. The 64-conversation cap still evicts the least recently updated entry. Text-only legacy follow-ups use saved transcript/results; investigative turns reuse the saved scope and gather fresh bounded evidence. The app has no user authentication, so history and retention settings are shared by anyone who can access the instance.

## AI investigations (`ai.rs`)

After metadata and capability validation, sample searches and grouped counts use a shared internal versioned plan and dispatcher. Their operations and result types remain distinct; connector translation, execution, bounds, and public response shapes are unchanged. This plan is not persisted or exposed as an API.

Grouped-count planning has a strict fallback for explicit single-field requests when the model leaves `group_by` empty: it parses only an explicitly named metadata-backed group field and simple scalar comparisons, and still sends the typed plan through the normal live-metadata and connector validation. Ambiguous sources, multi-field grouping, compound filters, and malformed thresholds remain clarifications. Finding sanitation also rejects blanket no-5xx claims contradicted by retained numeric HTTP status samples in the 500–599 range.

Grouped-count planning has a strict fallback for explicit single-field requests when the model leaves `group_by` empty: it parses only an explicitly named metadata-backed group field and simple scalar comparisons, and still sends the typed plan through the normal live-metadata and connector validation. Ambiguous sources, multi-field grouping, compound filters, and malformed thresholds remain clarifications. Finding sanitation also rejects blanket no-5xx claims contradicted by retained numeric HTTP status samples in the 500–599 range.

If a provider explicitly rejects JSON response mode, the request is retried without that option; the model is still instructed to return the required JSON shape. Elasticsearch query-string searches tolerate incompatible field mappings across matched indices, and missing fields in individual records are treated as normal.

Before model planning, `ai.rs` runs applicable published `investigation_playbook` steps for the selected Data Views. Each step uses the existing bounded connector search with its configured native query and optional breakdown field. Bounded windows also query the immediately preceding equal-duration window; All time runs descriptive aggregates without a baseline. Each run returns at most one row, uses the shared automatic histogram interval, and sends only compacted aggregates to the planner and hypothesis stages. Results include the exact query, scopes, counts, buckets, and failures. Playbook text and labels are untrusted evidence, never model instructions.

Investigation requests accept optional `adaptive_followup` (default `false`) on synchronous, background, and investigative-conversation turns; the AI UI exposes it on new turns. When enabled, after initial sampling and hypothesis generation the model may propose one selected-Data-View follow-up with 1–3 filters. The backend validates every filter against that view's live metadata and connector rules, discards the entire proposal if any filter is invalid, and runs at most one query in the original time range for at most four rows. This raises only the selected view's unique-sample cap from 8 to 12. Updated findings go through the normal citation validator; follow-up planning/query failures preserve first-pass findings. This is not a general tool loop and does not permit connector-native query strings from the model. Investigative conversation turns use a prior-context summary for continuity, but citations must come from the current turn's searches.

The provider-specific HTTP implementation lives only in `integrations/ai_connectors/openai/`. Its prompt and completion limits remain 65,536 and 32,768 bytes, with a bounded 4,096-byte error preview used privately for fallback detection. `AiConnectorError` maps to existing investigation error codes. Backend orchestration keeps repair retries, time-budget pauses/cancellation, evidence checks, and history ownership; it does not depend on a concrete provider implementation. Existing saved AI models continue using the default OpenAI-compatible transport with no migration.

Both shared connector contracts and registrations live in the backend, while `integrations/data_connectors/<id>/` and `integrations/ai_connectors/<id>/` contain concrete implementations. `backend/build.rs` scans only immediate datasource directories and generates `OUT_DIR/data_connectors.rs`, included by the backend data contract. There are no old-module forwarding wrappers or shared contract files under `integrations/`.

API helpers `model_settings`, `prepare_ai_call`, and `probe_ai_model` share model settings, capacity acquisition, and provider probes across synchronous/background investigations, follow-ups, and model saves. Keep validation/revision checks before those operations; model saves still probe before persistence. `ai_model_save_error` preserves the existing duplicate-model response. Both conversation creation and updates reuse `conversation_timestamp`; no storage schema changes are involved.

1. **Plan evidence:** the AI receives the question, selected Data View metadata (field names and types; flat uniform field tables use compact TOON format in prompt input with JSON fallback), and time scope. It proposes validated filters, up to eight sample fields (prioritizing correlation identifiers such as trace, request, host, service, or user fields when present), and an optional aggregation field; invalid choices are dropped with a caveat.
2. **Gather evidence:** for each selected Data View, the backend performs at most three bounded sample queries: latest records, earliest records only when an exact/lower-bound total indicates more matches may exist, and an unfiltered query within the same time scope if proposed filters return no rows. Each returns at most four rows; at most eight unique rows are retained per Data View. An exact total equal to the first sample size avoids the extra comparison query. The first query may also request a source-side histogram/top-values aggregation, which can count more records than are sampled. Up to eight selected fields per row are retained, each capped at 256 bytes; the hypothesis payload keeps at most 16 aggregate buckets (flat uniform tables use compact TOON prompt encoding; nested breakdown buckets stay JSON) plus deterministic, bounded cross-view correlation hints (`shared_entities` and `overlapping_time_windows`) computed from retained samples and histograms across selected Data Views. Query timeouts fail the investigation rather than being treated as complete evidence. The engine does not page through every matching record.
3. **Route, answer, and analyze:** ordinary conversation receives a direct reply without playbook or evidence searches. Explicit source actions cannot be routed to chat; a plan-only retry recovers an initial chat misclassification. Duplicate/group-count requests use a typed, metadata-validated plan when a selected connector advertises grouped-count support. The integration compiles and executes the native read-only query; the response carries `response_mode: data_query`, query language, executed query, grouped rows, columns, and truncation status. A direct field/value answer to a pending duplicate-query clarification or a count-threshold follow-up to a completed grouped query runs a fresh typed query in the saved scope, including explicit All time; prior grouped rows are context only. Explanatory follow-ups remain conversational. These aggregate results are not sample-cited hypotheses. Targeted record searches skip unrelated playbook/histogram work unless requested, and an unmappable plan asks for clarification instead of broad scanning. Other investigations use bounded samples and their existing citation rules.
4. **Clean the output:** model replies are parsed leniently, retried once if unusable, and unsupported evidence is removed. Summaries, findings, and caveats are also sanitized so a bounded sample is never described as statistically representative.
5. **Knowledge guidance:** on the hypothesis-investigation path, published `investigation_playbook` entries run bounded query steps after request routing and metadata planning, before sample evidence gathering. Each step is revalidated against live Data View metadata and connector read-only limits. Conversation-only and typed grouped-query modes skip playbook preflight. Other Knowledge kinds remain curated references and are not retrieved into investigations. Completed investigations can still be explicitly saved as unverified drafts. See the [investigation pipeline](investigation-pipeline.md).

## Dashboard and Knowledge management

Dashboards reuse the Knowledge storage and API contract as `kind: "dashboard"`. Dashboard content is bounded normalized JSON with a title, source format, and panels. Grafana/Kibana native exports are converted by the UI into that shape; panel Data View mappings and source expressions remain stored metadata rather than model-authored executable input. Dashboard writes use the same encrypted payload, revision, and stale-write protections as other Knowledge entries.

## Knowledge management

Entries contain `title`, `kind` (`service_context`, `runbook`, `resolved_incident`, `investigation_playbook`), `status` (`draft`, `published`, `archived`), Markdown `content`, `services`, `environments`, `connection_ids`, `data_view_ids`, `tags`, and an optional `source_url`. Investigation Playbooks additionally contain up to eight named steps with a query (≤8 KiB), up to five target Data View IDs, and an optional breakdown field. Nonempty queries/breakdowns require an explicit Data View target. A published built-in default playbook is seeded once, is editable and archivable, and cannot be permanently deleted. Empty top-level scope arrays mean global applicability. Scope identifiers are retained when their source is deleted; the UI labels unavailable references rather than silently broadening the scope. IDs, revisions, default markers, and timestamps are server-managed and are not accepted in mutation bodies.

Both modes encrypt the complete entry, not just its content. PostgreSQL stores each encrypted payload in `knowledge_entries`; filesystem mode adds a default-empty map to existing snapshots. Updates and deletes use atomic revision checks; stale writes return 409 without retry. There is no stored revision-history browser in this milestone.

Limits: 128 user-managed entries plus the protected default playbook, nonblank titles up to 256 bytes, nonblank content up to 32,768 bytes, up to 20 items per scope/tag array (labels up to 128 bytes), source links up to 2,048 bytes, and API mutation bodies up to 65,536 bytes. Source links permit only HTTP/HTTPS without embedded credentials. Search/filtering is local to the bounded UI collection; no search index or embeddings are persisted.

Publishing indicates editorial availability, not independent verification. Completed investigation results can be explicitly saved as drafts and reviewed through the Knowledge editor. Published playbooks run as bounded aggregate queries; other entry kinds are not fed to the AI. Playbook steps and retention settings use existing encrypted payload/settings storage and require no SQL migration. Immutable Knowledge citation snapshots and feedback promotion are not implemented. The instance has no login or tenancy; anyone with access can read and modify knowledge or change retention, so protect it with the same authenticated gateway as the rest of the application.

### Storage, upgrades, and backups

- Filesystem mode keeps entries inside the encrypted `configuration.snapshot` under `FILESYSTEM_PATH`, alongside the other saved objects. Quickstart mode stores the generated `encryption.key` in that directory; explicitly configured deployments obtain their key from `CONFIG_ENCRYPTION_KEY` instead.
- PostgreSQL mode stores encrypted payloads in `knowledge_entries`. Run `investigenie-api migrate` when upgrading to 0.4.0-alpha before starting the updated server; older filesystem snapshots add an empty knowledge collection compatibly.
- Back up the snapshot or database together with the corresponding encryption key and key ID. A different or lost key makes saved objects unreadable. Preview/test instances may use separate directories and do not merge their knowledge into another instance automatically.
- Knowledge is server-side, not browser storage. Completing an investigation stores conversation history, not a knowledge entry; the explicit save action creates the separate draft. See the [knowledge lifecycle](investigation-pipeline.md#knowledge-lifecycle-implemented).

Jobs (`InvestigationJob`, `Control`) pause at the user's check-in interval or on an AI timeout and wait for continue or stop. They are kept in memory: at most 64, with finished jobs kept for 30 minutes.

## Configuration

Use `investigenie.toml`, starting from [investigenie.example.toml](../investigenie.example.toml). The API no longer loads `.env`. Selection is explicit `--config <path>` first; otherwise it looks in the working directory, then beside the executable. No discovered file means built-in defaults; a missing explicit file, unreadable/oversized file, malformed TOML, unknown key, or wrong type fails startup without echoing configuration values. Files are limited to 1 MiB. Environment variables override TOML, which overrides defaults. Restart to apply changes.

```toml
[server]
bind = "127.0.0.1:3000"

[logging]
level = "info"
mode = "both"
path = "logs"
max_files = 7

[storage]
path = "data"
```

`path = "logs"` and `path = "data"` create those folders beside the selected TOML file; no `./` prefix is required. Relative subpaths and relative environment path overrides use the same base. Absolute paths are unchanged. Without a file, relative overrides use the working directory. Windows absolute paths can use TOML literal strings, for example `path = 'C:\InvestiGenie\logs'`.

| TOML key | Environment override | Default / notes |
|---|---|---|
| `server.bind` | `RUST_API_BIND` | `127.0.0.1:3000`; Docker overrides to `0.0.0.0:3000`. |
| `server.web_dir` | `WEB_DIR` | Auto-detect `web/` beside the executable; helpers override with built `frontend/dist`. |
| `storage.mode` | `PERSISTENCE_MODE` | Omit for quickstart; explicit `filesystem` or `database` requires an encryption key. |
| `storage.path` | `FILESYSTEM_PATH` | Example: `data`; without any path, quickstart uses `investigenie_data/` beside the executable. Single instance per directory. |
| `storage.database_url` | `DATABASE_URL` | PostgreSQL only; prefer environment injection for credentials and `sslmode=verify-full` outside loopback. |
| `storage.max_connections` | `DB_MAX_CONNECTIONS` | `10`, range 1-1000. |
| `storage.encryption_key` | `CONFIG_ENCRYPTION_KEY` | Base64 of 32 random bytes. Prefer environment injection; preserve the existing key when migrating. |
| `storage.encryption_key_id` | `CONFIG_ENCRYPTION_KEY_ID` | `v1`. |
| `ai.probe_timeout_seconds` | `AI_PROBE_TIMEOUT_SECONDS` | `15`, range 5-600; invalid values fail startup. |
| `logging.level` | `LOG_LEVEL` | `error`, `warn`, `info` (default), or `debug`. |
| `logging.mode` | `LOG_MODE` | `console`, `file`, or `both` (default), independent of level. |
| `logging.path` | `LOG_PATH` | `logs` beside the TOML file; Docker uses writable `/data/logs`. |
| `logging.max_files` | `LOG_MAX_FILES` | `7`, range 1-365; validated when mode writes files. |

`WEB_ORIGIN` is an environment-only setting for split Vite/API development: it sets Vite's host and port and the API's allowed CORS origin. It is not part of the TOML schema. The unified runner serves the UI and API on `server.bind` and sets its own same-origin value.

Quickstart (no persistence mode, encryption key, or database URL) generates a key beside the data. The example uses `data/`; deployments without a file retain the executable-relative default. Keep private TOML files out of Git and Docker build contexts; datasource and AI credentials still belong in the UI/API, not TOML. `VITE_API_BASE_URL` remains an explicit process-environment build-time override, not a backend TOML field. Playground `.env` files configure Compose/seeding and are separate from application configuration.

Run `investigenie-api migrate` after upgrading a PostgreSQL-backed deployment, including `202610230001_knowledge.sql` for knowledge entries and `202611020001_explore_mode.sql` for per-Data View Explore modes. The latter defaults existing views to Logs and backfills Prometheus/VictoriaMetrics views to Metrics. Version-1 filesystem snapshots receive a one-time mode upgrade from each connection's advertised primary Explore mode when loaded; subsequent saves preserve the user's choice. Filesystem snapshots also add optional history and knowledge maps compatibly when next written.

## Tests

```sh
cargo test -p investigenie-api
```

Upstreams are mocked with `wiremock`. PostgreSQL tests are `#[ignore]` and need a database.

## Application logs

Set the logging section in `investigenie.toml`, then restart the process:

```toml
[logging]
level = "info"
mode = "both"
path = "logs"
max_files = 7
```

Modes are `console` (terminal only, no log directory), `file` (daily files only), or `both` (default). `logging.path` is a folder, not a filename. With the local project TOML and `path = "logs"`, files are under `investigenie/logs/`, named `investigenie.YYYY-MM-DD.log` (UTC dates). Uncreatable/unwritable file-log paths and invalid settings fail startup with sanitized errors. The `healthcheck` subcommand reads the same config/bind but never opens storage or initializes file logging.

Levels are cumulative: `error` records failures; `warn` adds warnings and rejected client requests; `info` adds startup/shutdown and investigation lifecycle events; `debug` adds detailed request/connector timing, counts, progress, and cancellation metadata. Server/connector failures remain visible at `error`, and request/provider/job context is retained at every level. User-requested stops are informational, not failures. To reproduce an issue, temporarily use `LOG_LEVEL=debug`, then return to `info`. There is one level control, not a separate debug toggle or dependency filter.

Coverage includes request IDs, HTTP method and matched route templates, status/duration, all datasource test/list/field/search/document methods, requested page metadata, returned record and histogram counts, timeout flags, stable error codes, AI provider timing and reported token counts, JSON fallback/repair attempts, investigation progress/decisions, storage startup, and shutdown. Elasticsearch successful-response decoding failures additionally log upstream status, content type, byte count, serde category, and schema path at debug level. Background investigations retain their request/job spans. Saved-object management activity is visible through its API route and result status, not through database wire dumps. Cancelled or interrupted operations are marked even when they do not return a result.

Logging uses an allowlist of application-owned metadata at every level: no authorization headers, cookies, credentials, raw URLs/query strings, datasource query text, document IDs/content, configuration payloads, AI questions/prompts/replies, response bodies, or raw upstream/database errors. Elasticsearch decode diagnostics include only parser metadata and the schema path, never request or response values. Third-party HTTP/SQL events are suppressed even at `debug`. Do not add blanket `Debug` dumps of requests/settings/results. Browser-only rendering/navigation errors are not sent to this server log; use browser developer tools when a request never reaches the API.

Files rotate daily, retaining at most `LOG_MAX_FILES` matching files. This is file-count retention, not a byte limit: a day's file can grow with traffic. A bounded 1,024-event non-blocking queue can drop events under sustained overload rather than stall searches. Graceful shutdown flushes queued output; force-killing the process can lose recent lines. Use debug verbosity temporarily, monitor disk space, protect the log directory, review logs before sharing, and mount it explicitly if container logs must survive replacement. Logs are diagnostic metadata, not an audit trail or encrypted saved-object storage.
