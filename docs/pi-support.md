# Pi session accounting

Pi counts usage across every branch in a session file. A fork can copy entries into another file, so summing Pi’s per-file totals can count the same work twice. The rules below follow [Pi’s session statistics][stats] and [fork implementation][fork] at revision `0bbc2c1f`.

## Finding local sessions

Pi defaults to `~/.pi/agent/sessions/--<encoded-cwd>--/<timestamp>_<session-id>.jsonl`. `PI_CODING_AGENT_DIR` changes the agent directory. A custom session directory takes precedence, in order of `--session-dir`, `PI_CODING_AGENT_SESSION_DIR`, then the `sessionDir` setting. Check for files directly in a custom directory. Runs with `--no-session` leave no persisted history. [Storage options][storage], [agent directory][config], [CLI precedence][cli], [session creation][create].

Read the initial `type = session` header for `id`, `cwd` and optional `parentSession` file path. IDs can be user-defined and directory encoding loses path separators. Version 1 has linear history and can omit the version field. Version 2 introduces entry IDs and parent links. Version 3 renames the extension message role. [Session format][format], [header definition][header].

## Counting tokens

Use the persisted entries below, including recorded usage on errors and aborts. The assistant’s `message.timestamp` is the request start in Unix milliseconds. The outer `timestamp` is an ISO 8601 entry time. Agent Usage uses the outer timestamp for usage reports and the recorded assistant duration for monitor timing. [Pi’s accounting loop][stats], [message fields][message], [model breakdown][breakdown].

| Entry | Counters | Model attribution |
| --- | --- | --- |
| `message` with role `assistant` | `message.usage` | `message.provider` and `message.responseModel ?? message.model` |
| `usage`, any `kind` | `usage` | Top-level `provider` and `model` |
| `message` with role `toolResult` | Optional `message.usage` | Pi groups these under `Tools/summaries` |
| `compaction` or `branch_summary` | Optional `usage` | Same group, no guaranteed model |

Normalize input as `input + cacheRead + cacheWrite`. Add `output` once for total tokens. For example, 100 fresh input, 20 cached reads, 5 cache writes and 30 output yield 125 input and 155 total. Optional `reasoning` and `imageOutput` are already in output, and `cacheWrite1h` is part of cache writes. Pi’s `cost.total` can be a catalog estimate. Only `cost.totalFromProvider = true` identifies a provider-reported charge. [Usage fields][usage], [total calculation][stats].

Compaction retains earlier entries. Its `tokensBefore` measures context size. Count only the summary’s own usage as new work. Context edits affect future prompts and leave historical usage intact. [Entry semantics][format].

## Pricing

The CLI selects one price for the whole event. A matching `--pricing-file` override wins if it covers the recorded usage. Next comes a positive `usage.cost.total` saved by Pi. When `totalFromProvider` is true, the amount goes only into the separate JSON field `provider_reported_usd`, including an explicit zero. The CLI still estimates the event's API-equivalent cost independently.

For missing or zero estimates, the CLI tries the exact provider and model in the curated rate table, then in [Pi's embedded snapshot](../data/pi-pricing.json). The snapshot prices fresh input, output, cache reads and cache writes separately per million tokens. A zero total from the snapshot cannot establish that usage was free.

As a last resort the CLI matches the same model across provider prefixes and dotted or dashed versions. It favors the recorded provider, then the original vendor when recognized, then the median whole-event estimate across providers. These guesses retain the original model and provider, display `*`, and fail `--strict`. Unresolved events show `n/a`. JSON `rate_ids` identifies saved estimates as `pi:recorded` and catalog rates as `pi@version:provider/model`.

`--pricing-date` restricts estimates to applicable dated or explicitly configured rates, bypassing saved estimates and the undated Pi catalog. `--no-cost` skips both estimates and provider charges.

The snapshot comes from `@earendil-works/pi-ai`. To refresh it, update the version and npm integrity digest in [the generator](../scripts/update-pi-pricing.mjs), run `node scripts/update-pi-pricing.mjs`, then run `cargo test --locked --test pi`. Normal builds and reports require no Pi installation, Node.js or pricing service.

## Reconciling copies

Pi’s `/tree` keeps branches together. A new branch file can preserve entry IDs and timestamps while changing `parentId` around labels. A full fork copies all non-header entries under a new session ID. Pi checks short entry IDs for uniqueness within a session. [Branch commands][branches], [branch writer][branch], [full fork][fork], [ID generator][ids].

For combined reports, match copied entries in related sessions by entry ID, timestamp and matching usage details. Prefer the original when present. Keep a lone fork’s history if the original is unavailable. A parent path alone does not prove an entry was copied. Preserve separate attempts with distinct identities even when counts match. The reader resolves a parent by its unique filename among selected files. Pi computes its own totals one file at a time. [Session header][header], [session statistics][stats].

[stats]: https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/coding-agent/src/core/agent-session.ts#L4428-L4475
[fork]: https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/coding-agent/src/core/session-manager.ts#L1852-L1907
[storage]: https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/coding-agent/docs/sessions.md#control-session-storage
[config]: https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/coding-agent/src/config.ts#L634-L647
[cli]: https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/coding-agent/src/main.ts#L745-L751
[create]: https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/coding-agent/src/core/session-manager.ts#L1026-L1033
[format]: https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/coding-agent/docs/session-format.md
[header]: https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/coding-agent/src/core/session-manager.ts#L41-L67
[message]: https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/ai/src/types.ts#L617-L647
[breakdown]: https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/coding-agent/src/core/usage-totals.ts#L68-L88
[usage]: https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/ai/src/types.ts#L485-L518
[branches]: https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/coding-agent/docs/sessions.md#L31-L48
[branch]: https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/coding-agent/src/core/session-manager.ts#L1671-L1722
[ids]: https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/coding-agent/src/core/session-manager.ts#L277-L284

## Verification

The CLI and an independent sum of the four counters agreed on both upstream legacy fixtures at the pinned revision. [before-compaction.jsonl](https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/coding-agent/test/fixtures/before-compaction.jsonl) yielded 56,570,579 tokens and [large-session.jsonl](https://github.com/earendil-works/pi/blob/0bbc2c1f32965693e1d740f629b93485fb652f4b/packages/coding-agent/test/fixtures/large-session.jsonl) yielded 47,609,906. Synthetic tests cover current tree entries, fork reconciliation, partial writes, pricing and conversation loading.

For the next verification phase, compare a live Pi v3 session with Pi’s own session statistics before and after a fork, then verify Windows profile discovery from WSL.
