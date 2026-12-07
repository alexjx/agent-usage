# Google Antigravity support

Discover native Antigravity sources alongside Codex and Claude Code. Use local conversation databases for historical token reports and live activity. Add account quota as a separate, on-demand read through Google's CLI. The first release covers supported SQLite layouts from the Antigravity CLI (`agy`), desktop app, and IDE. Verify each surface with a versioned fixture before listing it as supported.

## User experience

An empty source configuration includes accessible native CLI, app, and IDE roots by default. `agent-usage sources --agent antigravity` lists them under names such as `antigravity-cli`. When sources are saved, enable a discovered candidate to add it to the combined reports. `--agent agy` is equivalent to `--agent antigravity` across all commands. Use the existing `--root` and `sources set` interface for backups, custom paths, and mounted Windows profiles. An explicit Antigravity root can be the product data directory or its `conversations/` directory. [Google's documented product data directories](https://antigravity.google/docs/hooks/#common-input-fields), [ccusage's observed database locations](https://ccusage.com/guide/antigravity/#data-source).

```sh
agent-usage sources --agent antigravity
agent-usage daily --agent agy --last 7 --no-cost
agent-usage sessions --agent antigravity --root ~/.gemini/antigravity-cli --all
agent-usage monitor --agent codex --agent antigravity
```

Support `daily`, `monthly`, `models`, `sessions`, `session antigravity:<id>`, `doctor`, and `monitor` through the existing commands and output formats. Default daily reports use seven calendar days whenever Antigravity is selected, including mixed reports. Codex-only reports keep their quota-relative date selection. Explicit date filters keep their current meaning. The monitor uses the existing logged-output rate for Antigravity until reliable request timing is available. The first release supports usage drill-down by session. Give an explicit unavailable message if a user opens full conversation text for an Antigravity session. Full conversation viewing can follow using Antigravity's JSONL transcripts.

## Historical usage

**Use SQLite as the source of record for accounting.** Google's CLI changelog records the move to SQLite, and ccusage's Rust adapter reads one database per conversation. Its implementation observes model usage in Protobuf blobs in `gen_metadata` and `steps`, including retries and links between the two tables. CLI captures show token counts in recent transcripts and give no coverage guarantee for earlier versions or separate reasoning counts. Reading both for accounting would require proving which records describe the same model call. Keep JSONL for a future conversation view. Google documents the data directories and transcript path. The database schema comes from observed builds, so keep it private to the adapter and check it against fixtures. [Google's CLI changelog](https://antigravity.google/docs/changelog/), [ccusage's SQLite reader](https://github.com/ccusage/ccusage/blob/main/rust/adapters/antigravity/src/parser/sqlite.rs), [rimz's CLI captures](https://github.com/rimio-ai/rimz/blob/main/docs/externals/agent-adapter/antigravity-reference.md#transcripts-and-local-state).

### Reader and adapter

- Add `AgentKind::Antigravity` with the canonical ID `antigravity` and a clap value alias `agy`. Use the canonical ID in saved configuration, session selectors, and exports. Reuse the existing source, session, report, and export types. Use one canonical parser for agent IDs wherever session selectors and monitor rows convert strings back to `AgentKind`.
- In `src/reader.rs`, dispatch the per-source read to the existing JSONL path or the Antigravity database adapter. Return the same source snapshot and reconcile Antigravity snapshots through the closed enum in `src/agents/mod.rs`. Put database discovery, SQL, Protobuf decoding, and native identities in `src/agents/antigravity/`.
- Open only conversation databases with read-only SQLite connections. Read the accounting tables in a short transaction so every row in a snapshot comes from the same committed view. Use a bounded busy timeout and cancellation between databases and rows. A bundled `rusqlite` build is the proposed dependency so the distributed binary can read SQLite without an external executable.
- Cache each complete database snapshot in memory using the source and path. For monitor refreshes, track changes in both the database and its write-ahead log (WAL), since a commit can leave the main file untouched. Re-read changed databases as snapshots because rows can be revised, and leave unchanged databases on the fast path. On a transient read failure, retain the last good snapshot with coverage diagnostics. On deletion, remove the contribution. Report SQLite lock and WAL access errors through source diagnostics. Filter by event time after decoding. Leave SQLite outside the JSONL modification-time cutoff until a date index can be verified. [SQLite WAL behavior](https://sqlite.org/wal.html#read_only_databases).

### Accounting rules

| Field | Mapping |
| --- | --- |
| Session | `antigravity:<conversation-id>` from verified database identity. Preserve native child conversations as separate sessions and record the parent only when the source establishes it. |
| Model and provider | Resolve verified model names and aliases. Retain unknown identifiers and leave the provider unknown when the database does not identify it. Use `mode = unknown` unless a field identifies a supported service mode. |
| Input | Add fresh input, cache reads, and cache writes when the decoded layout records those counts separately. Keep reads and writes as subsets of normalized input. Preserve unavailable breakdowns as unknown. |
| Output | Use the total output field verified by the fixture, including reasoning. Record reasoning as a subset where available. Verify both fields together so thinking is counted once. |
| Date and project | Prefer recorded generation or step time, then time from a confidently linked copy of the same call. Mark undated calls as excluded. Use a workspace path from verified session metadata when present. |

For example, a verified row with 100 fresh input, 20 cache reads, 5 cache writes, and 30 total output including 8 reasoning tokens maps to 125 input, 30 output, and 155 total. Use checked arithmetic and `Usage::validate()`. [ccusage's observed token layout](https://github.com/ccusage/ccusage/blob/main/rust/adapters/antigravity/src/parser.rs).

Reconcile copies using native response or message IDs and verified generation-to-step links. For records without a response ID, use a verified conversation-scoped row identity. Keep distinct retry attempts and collapse retry entries that the fixture establishes as mirrors of the primary call. If strong copies disagree on accounting, mark a conflict and exclude the unresolved event with the existing coverage counters. Preserve origin sources and recognized event identities so repairs update totals without creating a new monitor activity spike. [ccusage's mirror and retry regression](https://github.com/ccusage/ccusage/pull/2027).

Treat unrelated SQLite files as skipped. A recognizable conversation database with an unsupported schema or undecodable usage should appear in `doctor` and trigger existing incomplete-data behavior in `--strict`. A valid empty conversation contributes zero events.

## Cost estimates

Use the existing API-equivalent pricing path. Add published rates for exact model and provider mappings once fixtures establish those mappings, including relevant long-context bands and cached input rates. Unknown model aliases, unknown providers without a pricing scenario, and unverified cache-write rates remain unpriced. Keep token reporting usable with `--no-cost`. Antigravity plan usage and AI credits are accounted for separately by Google. [Gemini Developer API pricing](https://ai.google.dev/gemini-api/docs/pricing), [Antigravity plans](https://antigravity.google/docs/plans/).

## Account quota follow-up

Add an explicit `agent-usage quota --agent antigravity` read backed by `agy usage --json`, available from CLI 1.5.22. Run it with a timeout and return a clear unavailable status for a missing CLI, missing sign-in, or unsupported payload. Show the CLI account's model groups, windows, remaining percentage, reset time, and observation time. Use the group names and windows reported by the command. Carry any absent percentage or reset time as unknown. Quota is shown once for the current CLI account, independently of selected filesystem roots. [Google's CLI 1.5.22 release](https://github.com/google-antigravity/antigravity-cli/releases/tag/1.5.22), [Google's model quota documentation](https://antigravity.google/docs/cli/commands/usage/).

Keep this read independent of the log reader and Codex's recorded quota and forecast logic. Google's quota command can contact its backend. Historical reports and the default monitor continue to use local files, and the account quota display reports the measured percentage and reset without a token-exhaustion forecast.

## Implementation and verification

1. Build the adapter against small, scrubbed fixtures for the CLI, desktop app, and IDE. Record product version, schema, and expected events. Cover fresh input, cache reads and writes, reasoning, model changes, timestamps across midnight, mirrored records and roots, distinct retries, missing data, and unsupported schema.
2. Connect source discovery, CLI selection, and report grouping. Verify that `--agent agy` selects the same sources and emits the same canonical IDs as `--agent antigravity`. Verify qualified sessions, mixed-agent dates, `doctor`, table and JSON/CSV output, pricing status, and Codex and Claude regressions through the normal CLI entry points.
3. Verify monitor refresh using a SQLite writer that commits to a WAL while the main database remains unchanged. Cover an unchanged scan, a new call, correction without a second activity spike, source deletion, and recovery from a temporary read failure. Verify both sides of local midnight. Run `cargo test --locked` on Linux and Windows, and verify a mounted Windows root from WSL before advertising live monitor support for that setup.
4. Add quota with saved CLI JSON fixtures that cover multiple groups, missing authentication, unavailable quota, unknown fields, and timeouts. Keep the quota tests independent of a live Google account.

The main implementation risk is version drift in the private SQLite and Protobuf layouts. Public adapter code establishes feasibility. The release fixtures establish which Antigravity builds this project can account for accurately.
