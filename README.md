# Agent Usage

A Rust CLI for reporting local Codex CLI, Claude Code, Google Antigravity, and Pi usage. See token usage and estimated API-equivalent cost by agent, provider, model, and service mode, or watch each agent's activity independently in a live terminal monitor.

Usage reports and the live monitor read local session data offline. The separate Antigravity quota command uses your existing Antigravity CLI sign-in.

![Agent Usage live terminal monitor with separate Codex and Claude Code activity charts, token counts, and estimated costs](docs/monitor.png)

The live monitor (`agent-usage monitor`) shown with synthetic session data.

## Install

With Rust and native C/C++ build tools installed:

```sh
git clone https://github.com/alexjx/codex-usage.git
cd codex-usage
cargo install --path . --locked
```

Or build and run locally:

```sh
cargo build --release --locked
./target/release/agent-usage --help
```

On Windows PowerShell, the local executable is `.\target\release\agent-usage.exe`.

## Quick start

```sh
agent-usage models --today                 # today's usage by agent, provider, model, and mode
agent-usage daily --last 7                 # daily totals for the past seven calendar days
agent-usage monitor                        # live view with independent agent activity
agent-usage sources                        # inspect configured and discoverable sources
agent-usage daily --agent claude-code      # Claude Code only
agent-usage daily --agent agy --no-cost    # Antigravity only
agent-usage models --agent pi --all        # Pi usage across all retained sessions
```

When no sources are configured, Agent Usage includes available native Codex, Claude Code, Antigravity, and Pi sources. Codex uses `CODEX_HOME` or `~/.codex`. Claude Code uses `CLAUDE_CONFIG_DIR` or `~/.claude`. Explicit environment roots are retained when temporarily unreadable. Missing conventional directories are skipped.

## Agents and sources

Each source declares one agent (`codex`, `claude-code`, `antigravity`, or `pi`) and a data root. All four share reporting, pricing, monitoring, and exports. Session and event identities are scoped to their agent. `--agent agy` is an alias for `--agent antigravity`. Configuration and exports use `antigravity`.

Pi reads JSONL sessions under `~/.pi/agent/sessions/`. Set `PI_CODING_AGENT_DIR` to change the agent directory. `PI_CODING_AGENT_SESSION_DIR` takes precedence and points directly to sessions. For a custom Pi `--session-dir` or `sessionDir` setting, pass that directory as `--root`. If you already have saved sources, run `agent-usage sources --agent pi` and enable the listed name.

```sh
agent-usage sessions --agent pi --all
agent-usage daily --agent pi --root ~/pi-sessions --last 7
agent-usage monitor --agent pi
```

Pi reports count all retained branches. When both a fork and its parent are present, copied entries count once under the parent. The explorer displays retained messages in file order. Pi costs use saved estimates and offline pricing fallbacks. See [Pi session accounting](docs/pi-support.md) for the pricing rules and session format.

Native Antigravity roots are `~/.gemini/antigravity`, `~/.gemini/antigravity-cli`, and `~/.gemini/antigravity-ide`. Roots with a `conversations/` directory are included by default with an empty source config. When sources are saved, enable a discovered root by the name shown by `agent-usage sources --agent agy` to add it to default reports. An explicit root can be the product data directory or its `conversations/` directory.

```sh
agent-usage sources --agent agy
agent-usage sources enable antigravity-cli
agent-usage sessions --agent agy --root ~/.gemini/antigravity-cli --all
```

The reader supports the SQLite conversation layout verified with Antigravity CLI 1.5.25 and an App 2.19.1 fixture. The IDE candidate uses the same adapter when its data uses that layout. Run `agent-usage doctor --agent agy --no-cost` for format and coverage diagnostics.

Configuration uses version 2:

```toml
version = 2
timezone = "Asia/Shanghai"

[[sources]]
name = "codex-linux"
agent = "codex"
kind = "linux"
root = "/home/example/.codex"
enabled = true

[[sources]]
name = "claude-linux"
agent = "claude-code"
kind = "linux"
root = "/home/example/.claude"
enabled = true
# pricing_provider = "anthropic" # only when the transcript cannot identify the backend
```

Unknown config fields are errors. Relative roots resolve against the config file. Source names are unique; the same directory is allowed once per agent.

Run `agent-usage sources` for the configured list and accessible candidates. A discovered Windows source starts disabled; enable it by its listed name:

```sh
agent-usage sources enable windows-USER-codex
agent-usage sources enable windows-USER-claude-code
```

For explicit paths, use the examples for the system where you run this tool.

**From WSL:**

```sh
agent-usage sources set codex --agent codex --kind wsl --root "$HOME/.codex"
agent-usage sources set claude --agent claude-code --kind wsl --root "$HOME/.claude"
agent-usage sources set windows-codex --agent codex --kind windows --root /mnt/c/Users/YOUR_USER/.codex
```

**From Windows PowerShell:**

```powershell
agent-usage sources set codex --agent codex --kind windows --root "$env:USERPROFILE\.codex"
agent-usage sources set claude --agent claude-code --kind windows --root "$env:USERPROFILE\.claude"
```

Replace the user names and WSL distribution name. Paths must be accessible from the system running the tool; the source kind does not translate paths or start a WSL distribution.

```sh
agent-usage sources disable windows-codex
agent-usage sources enable windows-codex
agent-usage daily --last 7 --source windows-codex
agent-usage monitor --source codex --source claude
```

Without `--source`, all enabled sources are included. Explicit `--source` includes those names even if disabled by default. New sources start enabled; updating a source preserves its enabled state. Identifiable copies of the same usage across mirrored roots are counted once.

For a one-off path, bypass configured sources with `--root`. An explicit `--agent` is required because the transcript layout is not inferred from the directory name:

```sh
agent-usage models --agent codex --root /path/to/.codex --today
agent-usage models --agent claude-code --root /path/to/.claude --all
```

`--agent` is repeatable and filters every usage command. On `sources set` it selects exactly one agent; on `enable`/`disable` an incompatible supplied agent is an error.

## Reports

Terminal reports group models by agent. Pi rows show `provider/model` and other agents show plain model names. Daily, weekly, and monthly reports nest these groups within each period and retain one subtotal per period. Structured exports keep provider and model separate.

| Command | Shows |
| --- | --- |
| `models` | Usage by agent, provider, model, and recorded service mode |
| `daily` | Dates with agent/provider/model/mode rows underneath |
| `weekly` | Usage by ISO week (Monday through Sunday), agent, provider, model, and mode |
| `monthly` | Usage by month, agent, provider, model, and mode |
| `sessions` | Each session's agent/provider/model/mode breakdown |
| `session SELECTOR` | One session's usage |

Each time-based table opens with a **total tokens** area chart. The outline connects consecutive period totals to show the trend. The vertical scale starts about 10% below the lowest subtotal to make small differences visible. Days, weeks, or months with matching usage run from left to right. When multiple periods share a screen column, the chart shows the highest subtotal in that column. Use `--exact` for full counts in the table or `--ascii` for a plain-text chart.

```sh
agent-usage daily --last 7
agent-usage weekly --last 28
agent-usage monthly --all
```

`weekly` defaults to the current month through today. Week labels use the ISO week-year in the report timezone. Only dates inside the selected range contribute to each weekly total, so the first and last weeks can be partial.

Bare `agent-usage` and `daily` report **since the most recent Codex quota reset** when every selected source is Codex. `~` marks an estimated reset. Without usable reset data—or when selected sources disagree—they fall back to the last 7 days, including today.

Selecting Claude Code, Antigravity, or Pi changes the default to the **last seven calendar days**, even if that agent has no events. A mixed selection reports the basis `last_7_days_multi_agent`. Selecting just one of those three agents reports `last_7_days_no_quota_capability` for local reset history.

```sh
agent-usage daily --last 7 --mode fast
agent-usage daily --agent claude-code --last 7
agent-usage models --group-by agent,provider,model --all
agent-usage                           # same default daily period
```

`--last N` selects a date window for that run. Source paths, enabled sources, and configured timezone remain persistent settings.

### Sessions and conversations

The session dimension is a qualified selector:

```text
<agent>:<percent-encoded-session>[:<percent-encoded-execution>]
codex:session-123
claude-code:session-123
claude-code:session-123:agent-456
antigravity:session-123
```

Only `A-Z a-z 0-9 _ - . ~` remain unescaped. A bare native ID resolves only when it identifies exactly one session; otherwise the error lists the qualified candidates. Claude subagents are separate execution rows with a `(subagent)` parent indicator. A qualified selector matches exactly and never rolls up descendants.

```sh
agent-usage sessions --last 7
agent-usage session claude-code:session-123 --conversation
agent-usage session claude-code:session-123:agent-456 --conversation --format json
```

For Codex, Claude Code, and Pi, select a row with arrows or `j`/`k` in the sessions viewer and press **Enter** to read its retained conversation. `Esc` returns to the same row and `q` quits. `--pager never` keeps normal linear output. Antigravity supports session usage reports, with conversation text unavailable.

The reader shows user and assistant messages, with a turn outline on wide terminals. Tools and long output start collapsed. Use `Tab` to focus a block and Enter to expand it, `t` to show tools, `[`/`]` to jump turns, **m/M** to move between turns matching the selected model/mode, `/` to search text or model labels, `n`/`N` for matches, and `i` for session/source details. `r` reloads changed logs. Ctrl+C cancels loading and restores the terminal.

Claude conversations merge copied records by UUID and execution, join tool calls and results by call ID, keep thinking/redacted blocks visible as collapsed notices, label attachments, and report missing parents or results rather than inventing text. Conversations never change usage totals.

Piped output and `--pager never` produce the full conversation. JSON wraps `conversation` and the filtered `usage` report. CSV is for usage reports and is rejected for conversations.

### Quota status and forecasts

Reports and monitor show quota status from Codex's recorded snapshots. Local Claude Code, Antigravity, and Pi sources report `unsupported` for recorded quota. Codex snapshots stay separate by source because the logs lack account identity.

To see current Antigravity account quota, use a signed-in `agy` version 1.5.22 or later. The command shows the account's model groups, quota windows, remaining percentages, and reset times.

```sh
agent-usage quota --agent agy
agent-usage quota --agent agy --format json
```

A forecast is source-local: an unrelated Claude parser error or unreadable Claude source does not disable a complete Codex forecast. It does affect global `--strict` status. Forecasts use at most 60 minutes of loaded snapshots, require at least 2 minutes and 2 percentage points of quota consumption, and are unavailable for stale snapshots (over 5 minutes), large gaps, conflicting/partial contributing data, or a changing workload.

When recent observations are sufficient, `~6.6M tok left` estimates additional **input + output tokens** at the observed workload mix, and `exhaust ~` predicts when quota may run out. These are not guaranteed token allowances. If the reset arrives first, the display says `resets first`.

Quota processing never expands file discovery: default daily keeps its seven-day initial range with the existing two-day modification-time grace; monitor keeps today plus its 12-hour grace. Reset-relative daily periods use exact timestamps. JSON/JSONL include `quotas` and the period's `basis`; CSV remains usage rows only.

### Dates and filters

| Option | Meaning |
| --- | --- |
| `--today` | Today in the selected timezone |
| `--last N` | N calendar days including today; `--last 1` means today |
| `--since DATE --until DATE` | Inclusive date bounds, in `YYYY-MM-DD` format |
| `--all` | All retained usage |
| `--timezone ZONE` | Date boundaries, e.g. `Asia/Shanghai`; defaults to config or host timezone |
| `--agent NAME` | `codex`, `claude-code`, `antigravity` (`agy`), or `pi`. Repeat to combine. |
| `--model ID` | Exact recorded model ID; repeat to include several |
| `--mode fast` | Recorded mode: `regular`, `fast`, `flex`, `ultrafast`, `batch`, or `unknown` |
| `--session SELECTOR` | Qualified session selector or unique bare ID; repeat for several |
| `--project NAME_OR_PATH` | Recorded working directory or its final directory name |

Choose one date style: `--today`, `--last`, `--all`, or `--since`/`--until`.

Antigravity records match `--mode unknown` and use a blank Mode cell in terminal output.

```sh
agent-usage daily --since 2026-11-01 --until 2026-11-04
agent-usage monthly --all
agent-usage sessions --last 7 --project my-project
agent-usage models --today --mode fast
agent-usage models --all --group-by agent,provider,model
```

Daily reports show each date once. Every table ends with a **Total** for the full selection. Each day, week, or month ends with a **Subtotal**. Session counts are unique within each period. JSON exposes subtotals in a separate array; CSV keeps only data rows so aggregates are not counted twice.

The `Reqs` column in usage reports and monitor counts deduplicated request usage records in the selection. Older Codex logs can combine multiple requests in a single usage record.

Custom grouping may deliberately combine agents or providers; the row's `agents` and `providers` membership sets make that unambiguous in JSON and CSV.

### Display and navigation

| Key | Action |
| --- | --- |
| Arrow keys or `j` / `k` | Scroll |
| Page Up / Page Down | Move a page |
| Home / End | Go to the first / last rows |
| `?` | Show help and accounting details |
| `c` | Toggle the monitor charts when space allows |
| `q` or Ctrl+C | Exit the viewer or monitor |

Use `--wide` for extra token breakdowns, `--exact` for full counts, and `--pager never` to print all rows into normal scrollback. Color adapts to the terminal; `--theme light`, `--theme dark`, `--color never`, and `--ascii` provide alternatives. `NO_COLOR` disables automatic color styling.

When Claude is selected, terminal views hide quota/reset information and default daily reports show Last 7 days. Codex-only views retain reset-relative defaults and quota details. Explicit date selections still take precedence.

## Live monitor

```sh
agent-usage monitor
agent-usage monitor --interval 5s
agent-usage monitor --agent claude-code
```

Monitor always summarizes **today**, in the selected timezone. It measures each selected agent separately:

- Each selected agent gets its own estimated output-speed chart and token delta.
- The model table separates agents and providers. On narrow terminals, the monitor reduces column spacing and shortens model names in the middle before dropping Input, Cached, and Output. JSONL retains the full names.
- Monitor request counts use up to four characters, such as `5.8K`, `12K`, or `1.2M`. Use `--exact` for full counts. JSONL always includes exact counts.
- The per-session 60-second average remains independent.

When space allows, each model row shows projected totals for the next local midnight in `EOD tokens` and `EOD USD`. Each projection uses that row's average since local midnight, including idle time, and accounts for daylight saving changes. Wider terminals also show `Tokens/h` and `USD/h`. For partially priced models, the dollar projection covers only the priced subtotal and carries a `*`.

The screen places today's summary and live rates at the top, then the agent charts, then model sections grouped by agent. Monitor and usage tables show agents with matching usage records in the selected period. JSONL uses the same rule for `monitor.agent_activity`. Model names appear as recorded or normalized by the adapter. The `Interval (2s)` section shows per-agent token and cost deltas at the configured refresh cadence. Interval token counts use K/M/G abbreviations from 1,000 tokens (for example, `+1.2K` or `-3.4M`). `--exact` shows full counts. The full-selection total and controls stay at the bottom. Charts shrink or hide on small terminals, and scrolling keeps updates running.

| Indicator | What it measures |
| --- | --- |
| `Today 00:00:00–HH:MM:SS` | Tokens and estimated cost from local midnight through the latest snapshot |
| `2s: +… tokens / +… output / +… USD` | Net changes in total tokens, output tokens, and estimated cost since the previous refresh; `2s` follows `--interval` |
| `Codex output tok/s` | Estimated output tokens per second, timed from a logged turn start, matched tool results, or recorded inter-agent input to recorded response usage. The chart uses visible-text timing when only a message's duration is available. |
| `Claude output tok/s` | Estimated output tokens per second, timed from the matching API request to its last recorded assistant block, including first-output latency |
| `Antigravity logged output tok/s` | Output tokens per second calculated from recent recorded usage |
| `Pi output tok/s` | Assistant output divided by Pi’s recorded request duration. Older messages use logged throughput |

The interval token count includes input (including cached input) and output. All agent charts measure output only. `last` is the most recent positive rate in the visible chart.

Charts show up to **180 time bins** reconstructed from today's records, about six minutes at the default 2s interval. The horizontal labels show elapsed time up to `now` for the bins visible at the current terminal width. A completed output fills the bins it overlaps at the rate estimated from its own duration. Each bin averages concurrent outputs by their active time. When the visible range has no timed estimates, the chart shows `logged output tok/s` from a trailing window of 10 seconds or one bin, whichever is longer. Newly completed outputs can fill earlier bins. Bars sit above a continuous zero line. Midnight resets totals and chart history.

JSONL exposes the timing-based rates, fallback throughput, and logged counts in `monitor.agent_activity[].estimated_output_speed_history`, `fallback_output_speed_history`, and `logged_output_tokens_history`. A `null` rate means that series has no value for the bin. `monitor.window_seconds` is the bin width and `window_output_tokens` gives each agent's signed output delta. The Codex `last_message_speed` field gives the latest visible-text estimate and completion timestamp.

The default refresh is `2s`; `--interval` accepts seconds or milliseconds from `1s` to `3600s`. Historical date options such as `--last` belong to reports and are rejected by monitor.

## Cost estimates and token counts

Costs are **API-equivalent token estimates in USD**. By default, Pi prefers estimates saved in the session. Other agents use current bundled prices for all session dates. Tool fees, taxes, subscriptions and negotiated discounts are outside the scope of these estimates. Inspect the curated snapshot with:

```sh
agent-usage pricing
agent-usage models --all --no-cost
```

For Pi, a complete custom rate takes precedence over a saved estimate. If the estimate is missing or zero, the CLI checks the curated rates and then the embedded Pi catalog. A `*` flags assumptions such as borrowing a price from another provider for the same model. JSON includes the source in `rate_ids` and sums charges explicitly reported by providers separately in `provider_reported_usd`. That sum covers only events that reported a charge. See [Pi pricing](docs/pi-support.md#pricing) for details.

The curated bundle includes verified OpenAI, Google, and Anthropic rates plus common third-party Anthropic-compatible models used through Claude Code:

| Provider | Models |
| --- | --- |
| `google` | Gemini 4 Hydrogen, Neon, and Carbon, and Gemini 3.1 Pro Preview |
| `anthropic` | Claude Fable 5.2/5.1/5, Opus 5.5/5/4.8/4.7/4.6, Sonnet 5.5/5/4.6, Haiku 5.5/4.5 |
| `deepseek` | DeepSeek Flash / V4.1 Flash, V4 Pro |
| `zhipu` | GLM 5.3/5.2/5.1/5, GLM 5.3 Flash, GLM 4.7/4.6/4.5 |
| `moonshot` | Kimi K3, K2.6, K2.7 Code |
| `minimax` | MiniMax M3, M3.1 Flash |

Claude transcripts do not record the backend provider, so a `claude*`, `deepseek*`, `glm*`, `kimi*`/`moonshot*`, or `minimax*` model namespace resolves the pricing scenario and marks it as an assumption. Set a source's `pricing_provider` to override that for unknown-provider events. A context hint such as `[1m]` is stripped only when the exact ID has no rate. Unknown aliases remain unpriced.

Input includes cached input; output includes reasoning. **Total = input + output**. Do not add the cached or reasoning columns again. Claude cache reads and cache writes are normalized into the inclusive input exactly once, with 5-minute and 1-hour write buckets priced separately. An unrecorded write duration remains unpriced unless an explicit unknown-duration rate exists.

Unknown prices show `n/a`. An asterisk (`*`) marks estimates with incomplete coverage or assumptions; `?` in the viewer and JSON exports provide details. Unpriced usage is not treated as free. `--strict` fails on incomplete data or, when pricing is enabled, missing prices and pricing assumptions. `--no-cost` skips pricing.

To override rates, create a TOML file. Values are decimal strings in USD per million tokens; this example uses fictional prices:

```toml
[[rates]]
model = "my-model"
provider = "openai"
tier = "standard"
input = "3"
cached = "1"
output = "10"
cache_write_mode = "subset"
[rates.cache_write_rates]
"1800" = "3.75"
"43200" = "6"
```

```sh
agent-usage models --all --pricing-file ./rates.toml
```

TTL keys are positive integer seconds. `cache_write_unknown` prices writes whose duration was not recorded. Custom entries override bundled rates; unmatched usage still uses the bundle.

## Export

```sh
agent-usage daily --all --format json > usage.json
agent-usage daily --all --format csv > usage.csv
agent-usage monitor --format jsonl --frames 5 > live.jsonl
```

Reports and conversations use `schema_version = 2`. Source records include `agent`, quota `capability`, and local `coverage`. Rows include the requested dimensions and qualified session selectors. Counts include `agents` and `providers` membership sets; token meanings are unchanged. Structural monitor data uses `{ "session": { "agent", "native_id", "execution_id" }, … }` records rather than object keys, and `agent_activity` carries each agent's independent history.

CSV v2 prepends `schema_version`, `agent`, and `provider`, and adds JSON-encoded `agents` and `providers` columns. A grouped value is empty when the row aggregates across that dimension. Totals, subtotals, and diagnostics never appear as CSV data rows.

CSV exports request counts as `reqs`. JSON and JSONL expose the same count as `events`.

Redirected monitoring defaults to JSONL. Each line is a **complete snapshot**, so do not sum snapshots together. `--frames N` stops after N snapshots, including startup. Diagnostics go to stderr.

## Configuration and troubleshooting

On Linux/WSL, configuration normally lives at `~/.config/agent-usage/config.toml` (subject to XDG settings). Use `--config PATH` or `AGENT_USAGE_CONFIG` for another location. Command options are never saved. The configuration must declare version 2 and an agent on every source.

```sh
agent-usage sources
agent-usage doctor --no-cost
agent-usage doctor --source claude-linux --format json
agent-usage doctor --all --strict --no-cost
agent-usage monitor --help
```

- **A source is disabled:** enable its exact listed name, or select it explicitly with `--source`.
- **A Windows/WSL path is unavailable:** check the path from the system running this tool and make sure the distribution is accessible.
- **A price is missing:** inspect `pricing`, provide an override, set `pricing_provider`, or use `--no-cost`.
- **Claude quota is unsupported:** this is intentional; local Claude logs do not contain a reliable allowance snapshot.
- **Data is partial:** inspect `doctor` and per-source coverage. Deleted logs, incomplete writes, unsupported records, conflicting copies, and unreadable sources can limit coverage. Excluded usage is counted separately.
- **Imported logs seem missing:** date-limited Codex, Claude Code, and Pi reports filter file modification times before parsing. Reports allow a 48-hour buffer, and monitor allows 12 hours before today's midnight. Use an all-time report to inspect imported logs whose old modification times fall outside the filter. Antigravity date filters use recorded event times directly.

Session files are read-only. Reports reconstruct retained local data rather than querying an account.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets --locked
```

Tests use temporary synthetic session logs; one optional local-log smoke test is ignored by default. Native Windows console appearance has not been separately checked.

## License

[MIT](LICENSE).
