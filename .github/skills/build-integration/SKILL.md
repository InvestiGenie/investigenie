---
name: build-integration
description: 'Use when adding, building, extending, or reviewing InvestiGenie data connectors or AI transports. Covers data_connectors discovery, descriptors, read-only paging/histograms, ai_connectors completion contracts, OpenAI-compatible transport, credentials, resource limits, and tests.'
---

# Build an InvestiGenie Connector

There are two extension points: auto-discovered datasources in `integrations/data_connectors/<id>/` and explicitly registered AI transports in `integrations/ai_connectors/<id>/`. Their shared contracts/registration are backend-owned (`backend/src/data_connectors.rs`, `backend/src/ai_connectors.rs`); integration folders hold concrete implementations only. Do not mix their registries or change saved datasource IDs when moving files. The AI transport workflow is below; datasource rules remain applicable only to data connectors.

Implement a datasource adapter that works through InvestiGenie's shared connector and metadata contracts. This skill is also a checklist for human developers. Paths below are relative to the repository root, `investigenie/`, not its parent workspace.

## Start With Verified Contracts

Contributor setup and repository conventions are in the root [CONTRIBUTING.md](../../../CONTRIBUTING.md), GitHub's contributing overview entry point. Keep it canonical rather than duplicating it under docs/.

Read these files before implementing, because this skill is guidance, not an alternative API definition:

- `integrations/README.md`: descriptor fields and shared response examples.
- `backend/build.rs`: build-time discovery and identifier validation.
- `backend/src/data_connectors.rs`: `IntegrationDescriptor`, `ConnectionConfig`, `Connector`, `ConnectorFuture`, error and credential helpers; use `crate::data_connectors` imports in implementations.
- `backend/src/search.rs`: `SearchRequest` and `TimeRange` validation.
- The closest existing adapter in `integrations/data_connectors/elasticsearch/` or `integrations/data_connectors/clickhouse/`, including its tests.
- `frontend/src/api.ts`, `ConnectionsPage.tsx`, `DataViewsPage.tsx`, and `App.tsx`: consumers of metadata and result shapes.
- `backend/src/ai.rs` when AI investigation support is required.

Choose the native query language, read-only credentials, stable record identity, timestamp semantics, and pagination mechanism first. Identify unsupported capabilities explicitly. Do not claim snapshot consistency or inexpensive deep pagination when the source cannot provide it.

## Register Without Special-Casing the UI

1. Create `integrations/data_connectors/<source_id>/mod.rs`. The ID must be a unique, non-keyword Rust identifier and exactly match the folder and descriptor ID.
2. Export `descriptor() -> IntegrationDescriptor` and `connect(&ConnectionConfig) -> Result<Arc<dyn Connector>, ConnectorError>`.
3. Implement the `Send + Sync` connector with boxed `Send` futures through `ConnectorFuture`. Keep native client, translation, validation, and tests in the integration folder.
4. Do not manually edit the generated registry. Immediate folders under `data_connectors/` containing `mod.rs` are discovered at compile time; rebuild and restart to register them. `ai_connectors/` is excluded.
5. Existing dependencies are available. New libraries require changes to `backend/Cargo.toml` and the tracked lockfile; integration-local manifests are not loaded.

## Descriptor and Configuration Rules

- Supply `id`, `display_name`, `icon`, `query_language`, `description`, `connection_fields`, and `query` with the exact types expected by the shared contract. `icon` selects a bundled connector brand asset (`elasticsearch`, `clickhouse`, `bigquery`, `loki`, `prometheus`, `victorialogs`, or `victoriametrics`); missing or unsupported values fall back to the generic database icon.
- `explore_modes` is optional descriptor metadata. A saved Data View stores one advertised mode, and the API validates it against this list. Include `"metrics"` only when the connector implements metric-name discovery and bounded range queries; the UI must not infer chart support from a datasource ID or query language. Do not advertise Traces until the connector and trace-specific API/UI are implemented.
- Include a required, editable, non-secret `url` field under the current UI contract. Validate the native endpoint and configuration in `connect`; do not bypass validation by leaving placeholders.
- Field metadata includes `name`, `label`, `input_type`, `placeholder`, `required`, `secret`, and `editable`. Supported inputs are text, url, password, checkbox, and select. Use existing select options, groups, and `visible_when` patterns.
- Mark API keys, passwords, bearer tokens, and sensitive usernames as secrets. Only advertise replacement with `editable: true` when supported.
- Retain omitted credentials on edits through existing configuration helpers. Do not erase a stored secret because a redacted UI field is blank. Test replacement, conditional clearing, and empty-password semantics when the system permits them.
- Read optional credentials with `credential_setting` / `basic_credentials` from `backend/src/data_connectors.rs`: forms submit untouched secret inputs as empty strings, so blank must mean unset rather than an invalid connection.
- Populate query templates: `placeholder`, `default_query`, `field_query`, `identifier_quote`, `help`, and `schema_label`. Escape substituted identifiers correctly for the source language.
- Set `document_mode` to `lookup` only if document retrieval is implemented; use `inline` for returned rows. Set `sort_requires_projection` and `histogram_total_from_buckets` honestly. New UI behavior requires a shared-contract change, not ad hoc source-ID branches in React.

## Security Restrictions

- Queries must be read-only. Use least-privilege source credentials and enforce server-side read-only modes or permissions. A prefix check such as SELECT/WITH alone is not a complete security boundary: reject multiple statements, mutations, unsafe functions, and source-specific escape routes.
- Validate dataset/index names, sort identifiers, timestamps, operators, page sizes, cursor tokens, endpoint schemes, and query byte lengths before upstream I/O. Use structured APIs, parameterization, and native escaping where possible; never concatenate unvalidated user/model identifiers or values.
- Keep credentials on the API server. Never return or log them, place them in cursor tokens, send them to AI providers, or commit them in fixtures, examples, or local configuration.
- Errors must use sanitized `ConnectorError { status, code, message }`. Do not return raw upstream bodies, URLs with credentials, authorization headers, or native diagnostic strings containing secrets. Preserve useful status/code distinctions without leaking details.
- Logging is shared: generated factories wrap every `Connector` method and default AI calls are observed. TOML `logging.level` controls error/warn/info/debug detail; `logging.mode` selects console/file/both; `logging.path` is relative to the config file unless absolute. Environment overrides are LOG_LEVEL/LOG_MODE/LOG_PATH. Failures must remain visible below debug with safe correlation. Keep fields scalar/allowlisted; never log queries, index/document names, settings, credentials, request/response bodies, raw errors, prompts, replies, or wire dumps. Elasticsearch response decode diagnostics may log status, content type, byte count, serde category, and schema path only. Extend redaction regressions when adding diagnostics.
- Configure TLS verification by default; any insecure option must be explicit. Do not silently follow credential-bearing redirects to another host. Document endpoint trust and private-network access: InvestiGenie currently does not provide a general SSRF isolation boundary.
- Loki supports shared `http_auth` OAuth 2.0 client credentials, with HTTPS token endpoints except loopback, bounded token responses and a bounded process-local cache. Preserve secret redaction, mode-switch clearing, 401 invalidation, and no-redirect clients; never put secrets in the public token URL.
- Do not implement custom encryption or persistence for secrets. Use the existing encrypted saved-object storage, including revision checks and both persistence modes. Preserve `If-Match` conflict semantics.
- The current API has no built-in user authentication or datasource authorization. New adapters must not be described as adding those guarantees; deployments still need a trusted authenticated gateway.

## Connector Behavior and Response Shape

- `test_connection`: test actual endpoint/auth/access before save, using a minimal non-mutating request. Respect the API's bounded probe timeout.
- `indices`: list datasets as `IndexSummary`, with optional document-count and health strings. Avoid an unbounded scan of every record to enumerate datasets.
- `fields`: expose selectable leaf fields with native type strings and accurate `is_time_field`. Do not label arbitrary strings/numbers as timestamps without defined conversion semantics. Data Views require a valid time field.
- `search`: honor query, dataset, sorting, pagination, time filtering, and histogram options. Filtering and sorting happen before pagination.
- `metric_names` / `metric_query`: optional Metrics Explore methods. The catalog is capped at 500 names. Range queries require a bounded nonnegative `TimeRange`, an 8 KiB maximum query, a 1-second to 1-day step, and at most 500 evaluation points; responses cap at 50 series × 500 points per series. Preserve labels/timestamps, serialize non-finite samples as null gaps, and set `truncated` when either response cap drops data. This contract is separate from document `SearchWindow` paging.
- Published Investigation Playbooks execute their user-authored native query through the same bounded `Connector::search` path, including read-only validation, identifier checks, time filtering, timeouts, and histogram limits. Do not add a playbook-only connector execution route or bypass source query validation. Playbook queries are untrusted configuration; only compact aggregates, never returned rows, are used by the preflight.
- With the opt-in `adaptive_followup` request flag, the backend may issue one more ordinary `Connector::search` after initial hypothesis generation. It uses one selected Data View, 1–3 model-proposed filters validated against live metadata and connector rules, the original time range, and a four-row cap. If any proposed filter is invalid, reject the whole follow-up rather than broadening it. Do not add a native-query bypass or a connector-specific follow-up path.
- `document`: for lookup return `{index,id,found,source}`; missing documents use `found:false` and `source:null`. Inline adapters may reject lookup consistently.
- Search results contain `took`, `timed_out`, `total`, `total_relation`, `hits`, and `histogram`. Hits have string `index`/`id`, nullable numeric `score`, and object/null `source`. Preserve JSON numbers, booleans, arrays, nesting, and explicit-offset date strings.
- IDs must identify records consistently across pages and support every advertised lookup capability. Position-based SQL IDs are only presentation IDs, not persistent event identities; document that limitation.
- `total_relation: eq` means exact count; `gte` means a lower bound. Never report page length as an exact total of a larger query. Prefer an honest lower bound over an expensive count on every page.
- Supply `columns` when projected columns determine valid sorting. Implement every advertised sort and deterministic tie-breaking, including equal timestamps.

### BigQuery datasource notes

- Connections target one explicit billing project and dataset, use the Google BigQuery API root, and accept a service-account JSON key only after validating its OAuth token URI against Google's token endpoints. The key is secret configuration; warn users that user-managed service-account keys are high-risk and recommend keyless identity where available.
- Grant BigQuery Job User on the billing project and dataset-level read-only access. The dataset setting scopes discovery/schema, not arbitrary custom SQL; the service account's IAM grants determine every resource a query may read.
- Accept only one parsed BigQuery Standard SQL query statement. Set `maximumBytesBilled` to 10 GiB on every query job, including histogram jobs. Treat it as a per-job cap, not a total request budget.
- Use BigQuery's `pageToken` for continuation, return exact job totals, cap pages at 100 rows and responses at 16 MiB, and keep cursors bound to the same job/query. IDs are job-relative presentation IDs; do not advertise document lookup.
- Time filters and histograms require a schema-confirmed DATE, DATETIME, or TIMESTAMP field. Histogram failure must not discard successful query rows; All time uses automatic interval selection from bounded extents.

## Pagination and Resource Restrictions

- At the native connector boundary, `cursor: null` or omission is legacy offset mode, `cursor: ""` starts paging, and a nonempty native cursor continues it. Native `next_cursor` describes source continuation.
- The public API wraps native cursors with shared `SearchWindow` handling: maximum 50 records per response, 100 per window, offsets 0-99 only. It stops exposing continuation at the cap without modifying total counts, `total_relation`, or histograms. An absent public cursor can mean the cap rather than source exhaustion. Old public cursors require restarting the search; graph clicks/brushes start a fresh capped window. Internal AI evidence calls bypass this public wrapper and keep their smaller bounds.
- Prefer native snapshot/keyset cursors. Elasticsearch uses PIT plus `search_after`; ClickHouse uses offsets, which are not snapshot-consistent. Native deep-page capability is not a promise of public deep-page access. Never limit the aggregation dataset to 100 just because the public result window is capped.
- Keep continuation query, sort, dataset, time range, and page size consistent. Validate token format, length, numeric ranges, and cursor progression. Tokens must not allow arbitrary native queries or disclose credentials.
- Bound each page to at most 100 records under the current adapters' contract. Enforce query-size limits (existing adapters use 8,192 bytes), connection/request/search timeouts, response sizes, execution time, memory, and source-specific scan/sort limits. Shared API concurrency limits are not sufficient by themselves.
- Fetch sequentially or with explicitly bounded concurrency. Never load an entire source into memory. Support cancellation where the client/runtime allows it, and release upstream resources on exhaustion or errors.
- Snapshot cursors need bounded lifetimes and cleanup. Report expired/invalid cursors as recoverable errors, not empty successful pages. Do not claim complete coverage after shard failures, partial source responses, timeouts, or source pagination errors.
- Exact full pages may require one final empty request to establish exhaustion. Test it. Offset-based cursors may shift under concurrent writes; document that and do not promise exactly-once scans.
- `include_histogram: false` suppresses aggregation. Subsequent cursor pages must not rebuild the histogram; Explore retains the first-page aggregation and AI opts out of histograms.
- Elasticsearch Explore separates first-page document rows from its full-scope histogram/count request: row fetches disable exact hit tracking, while the separate `size: 0` request tracks the exact total and computes aggregations over the same query/time scope. Cursor pages omit the repeated histogram request. If it fails, retain valid rows and return a lower-bound total with a histogram-unavailable reason. AI evidence searches keep their bounded rows and aggregates together in each source query. Preserve `total_relation`, and label lower bounds with `+` in every UI count.
- Elasticsearch PIT IDs grow with matched shard count: bound IDs at 256 KiB and native cursors at 512 KiB; the public wrapper accepts up to 1 MiB. Test large wildcard PITs through public wrapping and continuation, maximum sizes, oversized rejection, and cleanup. PIT/cursor validation diagnostics log static reasons and sizes/counts only, never opaque IDs or tokens. Record limits remain 50/page and 100/window.
- Built-in ClickHouse connections omit `max_execution_time` when blank/null/absent; otherwise validate 1-600 seconds. HTTP timeout is 15s when unset or configured seconds + 5s. Do not reintroduce fixed memory/result/overflow URL settings that read-only profiles reject; server profiles own memory limits and SQL LIMITs bound returned rows.

## Timeframe and Histogram Rules

- `time_range` uses inclusive UTC epoch milliseconds. Validate ordered timestamps with `TimeRange::is_valid()`. Apply the configured `histogram_field` consistently to record filtering and histogram aggregation.
- `None` means all time; do not add an undocumented last-hour/day restriction. Preserve timestamps as instants regardless of display timezone.
- Explore's initial window is last 15 minutes; AI defaults to last 30 minutes. Both allow explicit All time. Defaults belong to the caller, not hidden connector filtering.
- Elasticsearch Data Views support wildcards and comma-separated indices. Discover fields with `_field_caps` across the full pattern, not exact index-list membership; omit metadata and object/nested containers, retain compatible type families, and report incompatible Kibana type families as `conflict`. Searches also read `_field_caps` for time and sort fields to scope mixed-mapping patterns to date-typed indices and to add `unmapped_type`/`numeric_type` sort fallbacks. PIT and offset searches reject partial shards (a timed-out page returns rows without a cursor) and release snapshots on errors/exhaustion.
- Metrics sources must not cap totals by fetched rows: count server-side (Prometheus `count` at the query step, VictoriaMetrics `count_over_time` on epoch-aligned cells) and fetch only the time window holding the requested page. Sample IDs must not depend on fetch position, so windowed pages sort identically.
- All time breakdowns work without an explicit client interval: reuse `HistogramInterval::automatic(span_millis)` from `backend/src/search.rs` for the shared bucket selection. Elasticsearch resolves min/max on the same PIT (including rotated IDs); ClickHouse resolves from its automatic histogram. Never duplicate the interval candidate list or resolve independent intervals per series.
- Aggregate counts across all matching records, not the returned page, using exactly the same query and time filters. Keep bucket counts nonnegative and UTC millisecond timestamps; use bounded bucket counts and native aggregation where possible.
- A sparse or empty selected window must still display its full start-to-end axis in Explore. Do not make the visible range depend only on returned events. Pass the applied search timeframe to the shared chart, including empty results; do not reset it on page navigation or unsubmitted form edits.
- If the source cannot produce a histogram, return `histogram: []` and an explicit `histogram_unavailable_reason`. Do not invent counts or enable `histogram_total_from_buckets` unless bucket sums genuinely represent all matches.
- Reuse shared field validation (`search::safe_field_name`) and automatic intervals rather than copying them. ClickHouse uses `decode_histogram_rows` for both automatic/fixed buckets; preserve its malformed-count/timestamp failures when extending it. Share real behavior, not merely source-specific SQL syntax.
- ClickHouse histogram failures preserve successfully fetched document rows with a sanitized unavailable reason; a row-query failure remains an error.

## AI Compatibility Is Separate

### AI transport workflow

- Read `backend/src/ai_connectors.rs` and `integrations/ai_connectors/openai/mod.rs` before modifying provider communication. OpenAI-compatible means the implemented Chat Completions protocol, not every OpenAI API endpoint.
- Implement `AiConnector::complete` in `integrations/ai_connectors/<id>/mod.rs` with the shared `AiSettings`, `ProviderReply`, `ModelUsage`, `AiConnectorError`, and boxed Send future. Explicitly declare/register the transport in `backend/src/ai_connectors.rs`, using a path to the concrete implementation. There is currently one `default_connector()` (OpenAI), not auto-discovery or a runtime UI selector.
- Keep bearer/provider authentication, wire formats, HTTP timeout, bounded request/response handling, actual usage decoding, and protocol fallback inside the transport. Keep it independent of backend `ai` and storage modules.
- Backend `ai.rs` retains metadata planning, bounded evidence queries, hypothesis generation, JSON extraction/repair, evidence validation, jobs/control, model probe semantics, and history-context composition. Call the shared default/interface rather than importing concrete provider modules there.
- Preserve OpenAI transport's 65,536-byte prompt and 32,768-byte completion caps, bounded private error preview (4,096 bytes), explicit unsupported-JSON-mode retry, refusal/truncation handling, and sanitized errors. Never print credentials/provider bodies or retry authentication failures as format failures.
- Add connector-local wiremock tests for limits/protocol failures and retain orchestration/API regressions for JSON repair, cancellation/time budgets, model probes, and follow-up context. Do not change saved model schema or add speculative harness fields as part of a folder move.

### Datasource investigation support

Build-time registration makes a source available to Explore. AI investigation support is declared through the shared `Connector` capability methods; keep all native query translation and execution inside `integrations/data_connectors/<id>/`. The AI layer must not inspect datasource IDs or use `query_language` as a translator.

After metadata validation, the backend dispatches sample and grouped-count operations through its internal versioned investigation plan. Connectors continue to implement the existing sample-filter and grouped-count methods; this plan is not a persisted or public connector API.

- Grouped-count planning has a strict fallback for explicit one-field groups when a model plan omits `group_by`; it only parses a metadata-backed field and simple scalar filters, then uses normal live metadata and connector validation. Ambiguous or compound requests still clarify. Backend output sanitation rejects a blanket no-5xx claim only when retained samples contain recognized numeric HTTP status fields in 500–599; this is not general finding verification.

- Grouped-count planning has a strict fallback for explicit one-field groups when a model plan omits `group_by`; it only parses a metadata-backed field and simple scalar filters, then uses normal live metadata and connector validation. Ambiguous or compound requests still clarify. Backend output sanitation rejects a blanket no-5xx claim only when retained samples contain recognized numeric HTTP status fields in 500–599; this is not general finding verification.

- To support bounded sample investigations, implement `investigation_filter_operators`, `investigation_supports_aggregation_field`, and `build_investigation_query`. Validate field identifiers and typed scalar values and translate them with the source's native safe syntax. The backend supplies live field types and validates each model-proposed operator against the connector-advertised set.
- Implement `investigation_group_count` and advertise `investigation_supports_group_count` only when the source can return true grouped counts over the requested scope with bounded execution and rows. Metrics connectors must not claim log/event duplicate semantics; unsupported group counts are reported clearly and never fall back to sample-based all-clear claims.
- Reject unsupported operators and fields rather than falling back to another query language. Never accept or execute model-authored native SQL, query DSL, scripts, network access, or credentials. Connector-generated native query text is returned for inspection alongside its query-language label.
- Elasticsearch sample searches disable leading Lucene wildcards, so do not advertise substring filters. ClickHouse string values require SQL literal escaping for both backslashes and quotes, and LIKE patterns need separate wildcard escaping before literal escaping.
- AI evidence gathering is not paginated: for each selected Data View the backend runs at most three bounded queries (latest samples, earliest samples when more matches are indicated, and same-time-scope unfiltered fallback if filters return no rows). Each query returns at most four documents and at most eight unique rows are retained per view. The first query may include a source-side histogram/top-value aggregation over a wider result set. Up to eight selected fields (256 bytes each) and 16 aggregate buckets are sent to hypothesis generation, along with deterministic bounded cross-view correlation hints (`shared_entities` and `overlapping_time_windows`) computed across selected views. Findings must cite retained sample IDs; counts derive from distinct citations, never aggregate totals. Do not add a full-record scan or claim bounded evidence is exhaustive or statistically representative.
- Evidence IDs must come from sampled documents; counts must be supported by aggregations or those samples. Treat source content as untrusted data, not instructions. Do not infer causation from correlation or claim model findings are verified facts.
- Preserve actual provider usage accounting. Missing usage is not reported, never estimated. More distinct signals can increase cost; batching does not promise fixed total price/runtime.
- Investigations run as in-memory background jobs (the legacy synchronous route remains). Encrypted conversation history persists in filesystem/PostgreSQL, but that is not durable scan-job resumption. Scoped investigative follow-ups gather fresh bounded evidence; conversational follow-ups use saved context without rescanning. Writes/deletes require If-Match. See `docs/backend.md` for caps, routes, and migrations.
- OpenAI transport retries explicit JSON-mode rejection once without `response_format`; backend orchestration repairs unusable JSON once. Missing/null record fields are normal, not a reason to abort analysis. Keep provider diagnostics sanitized and evidence validation intact.
- `docs/investigation-pipeline.md` describes metadata/evidence/hypothesis boundaries and the implemented knowledge lifecycle. Manual encrypted CRUD and explicit save-as-draft from completed live/history results are implemented; publication is not verification. Published playbooks run bounded preflight; automatic creation, retrieval of other Knowledge entries, and immutable knowledge citations remain future work.

## Required Tests and Completion Checklist

1. Unit tests: endpoint/config validation, identifier/value escaping, read-only restrictions, field types, operators, invalid timestamps, excessive page/query sizes, malformed cursors, and sanitized failures.
2. Mock-upstream tests: authentication stays server-side; test/list/schema/search/document shapes; empty/one-record results; stable sorts with ties; time filters; full-query histograms; projected columns; not-found/partial/timeout errors.
3. Paging tests: native first/continuation requests, advancement, exhaustion, full final page, duplicate timestamps, supported deep offsets, expiration/cleanup, and concurrent-write limitations. Public API tests must preserve the shared 50-per-page/100-total window, reject out-of-window offsets/cursors, preserve lower-bound/exact totals and full-scope histograms, and reset on a graph-selected range.
4. Security/storage tests: summaries and errors omit secrets, edits retain/replace credentials, stale `If-Match` operations fail, saved objects survive restart, and both PostgreSQL and encrypted-filesystem storage are preserved. Never ignore `backend/migrations/`.
5. If AI-compatible: test connector-local typed filter translation, grouped-count semantics where advertised, bounded sample/aggregate evidence, query/row/byte caps, unsupported operators, failure propagation, and real usage aggregation. Test that connectors without group-count capability are not treated as exhaustive duplicate scans. Do not imply the AI evidence path paginates through the dataset.
6. Validate from the repository root:

   ```sh
   cargo test --locked -p investigenie-api
   npm --workspace frontend run test -- --maxWorkers=1
   npm run build:web
   ```

   Database-dependent tests need an isolated `TEST_DATABASE_URL` and `CONFIG_ENCRYPTION_KEY`; report skipped tests rather than claiming they passed.
7. Verify discovery through `GET /api/integrations`, then Connections, Data Views, Explore sorting/timezone/paging/JSON inspection, and AI if supported. Test full-window histograms with zero, one, and many records on desktop/mobile. Do not run tests against production sources or spend provider tokens without authorization.
8. Update relevant docs, this skill, agent instructions, and context references whenever behavior/contracts/tooling change. Remove stale claims in the same task. Include native prerequisites, permissions, supported query operators, timeout/scan limits, pagination consistency, and limitations. Keep private configuration and generated artifacts out of Git; inspect directory junction targets before deleting local caches.

Before finishing, state what works in Explore, what works in AI, which guarantees are tested, and which limitations remain. Do not solve adapter limitations with hidden frontend exceptions or unbounded retries.
