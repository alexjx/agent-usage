//! Pi's session tree records charges on all branches, including non-message entries.
use super::{
    note, string, timestamp, AgentScan, DiscoveredFile, FileHint, ParsedFileSnapshot,
    RecordLocation,
};
use crate::{
    cancel,
    model::{
        AgentKind, CacheWriteBreakdown, Coverage, EventKey, MessageTiming, PiCost, SessionFile,
        SessionInfo, SessionKey, TimingBasis, Usage, UsageEvent, UsageMode,
    },
};
use anyhow::{Context, Result};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    sync::atomic::AtomicBool,
};
use walkdir::WalkDir;

pub(super) fn discover(root: &Path, stopped: &AtomicBool) -> Result<Vec<DiscoveredFile>> {
    cancel::check(stopped)?;
    fs::read_dir(root).with_context(|| format!("Cannot read source {}", root.display()))?;
    let sessions = root.join("sessions");
    let directory = if sessions.is_dir() {
        sessions.as_path()
    } else {
        root
    };
    let mut files = Vec::new();
    // Standard sessions are one project directory deep. --session-dir is flat.
    for entry in WalkDir::new(directory).max_depth(2).sort_by_file_name() {
        cancel::check(stopped)?;
        let entry = entry.with_context(|| format!("Cannot enumerate {}", directory.display()))?;
        if entry.file_type().is_file() && entry.path().extension().is_some_and(|ext| ext == "jsonl")
        {
            files.push(DiscoveredFile {
                path: entry.into_path(),
                hint: FileHint::Pi,
            });
        }
    }
    Ok(files)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Counters {
    input: u64,
    output: u64,
    #[serde(default)]
    cache_read: u64,
    #[serde(default)]
    cache_write: u64,
    cache_write1h: Option<u64>,
    reasoning: Option<u64>,
}

impl Counters {
    fn normalize(self) -> Option<(Usage, CacheWriteBreakdown)> {
        let usage = Usage {
            input: self
                .input
                .checked_add(self.cache_read)?
                .checked_add(self.cache_write)?,
            cached: Some(self.cache_read),
            cache_write: Some(self.cache_write),
            output: self.output,
            reasoning: self.reasoning,
        };
        usage.validate().ok()?;
        let writes = match self.cache_write1h {
            Some(hour) => CacheWriteBreakdown {
                by_ttl_seconds: [(300, self.cache_write.checked_sub(hour)?), (3600, hour)].into(),
                unknown_ttl: 0,
            },
            None => CacheWriteBreakdown::unknown(self.cache_write),
        };
        Some((usage, writes))
    }
}

// Optional cost metadata must never invalidate usable token counters.
fn recorded_cost(cost: &Value) -> Option<PiCost> {
    let total = cost["total"]
        .as_number()?
        .to_string()
        .parse::<Decimal>()
        .ok()?;
    (total >= Decimal::ZERO).then_some(PiCost {
        total,
        from_provider: cost["totalFromProvider"] == true,
    })
}

#[derive(Clone)]
struct Entry {
    event: UsageEvent,
    duration_ms: Option<u64>,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    session: Option<SessionInfo>,
    parent_path: Option<String>,
    legacy: bool,
    entries: Vec<Entry>,
}

#[derive(Clone)]
pub struct Parser {
    source: String,
    extra_header: bool,
    pub(super) coverage: Coverage,
    pub(super) snapshot: Snapshot,
}

impl Parser {
    pub(super) fn new(source: &str) -> Self {
        Self {
            source: source.into(),
            extra_header: false,
            coverage: Coverage::default(),
            snapshot: Snapshot::default(),
        }
    }

    fn malformed(&mut self, at: RecordLocation<'_>, reason: &str) {
        self.coverage.malformed += 1;
        note(
            &mut self.coverage,
            format!("{}:{}: {reason}", at.path.display(), at.line),
        );
    }

    pub(super) fn malformed_final(&mut self, at: RecordLocation<'_>) {
        self.malformed(at, "Malformed final JSON record");
    }

    pub(super) fn ingest(&mut self, bytes: &[u8], at: RecordLocation<'_>) {
        if self.extra_header || bytes.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        let Ok(record) = serde_json::from_slice::<Value>(bytes) else {
            return self.malformed(at, "Malformed Pi JSON record");
        };
        let kind = record["type"].as_str();
        if kind == Some("session") {
            if self.snapshot.session.is_some() {
                self.extra_header = true;
                return self.malformed(at, "Ignored records after a second Pi session header");
            }
            let Some(id) = string(&record, "id").filter(|s| !s.is_empty()) else {
                return self.malformed(at, "Missing Pi session ID");
            };
            let mut info = SessionInfo::new(SessionKey::main(AgentKind::Pi, id));
            info.project = string(&record, "cwd");
            info.origins.insert(self.source.clone());
            info.files.push(SessionFile {
                source: self.source.clone(),
                path: at.path.into(),
                layout: "pi".into(),
            });
            self.snapshot.session = Some(info);
            self.snapshot.parent_path = string(&record, "parentSession");
            self.snapshot.legacy = record["version"].as_u64().unwrap_or(1) == 1;
            return;
        }
        let message = &record["message"];
        let assistant = kind == Some("message") && message["role"] == "assistant";
        let payload = match kind {
            Some("message")
                if assistant
                    || (message["role"] == "toolResult" && message.get("usage").is_some()) =>
            {
                message
            }
            Some("usage") => &record,
            Some("branch_summary" | "compaction") if record.get("usage").is_some() => &record,
            None => return self.malformed(at, "Missing Pi entry type"),
            _ => return,
        };
        let parse = || {
            let info = self.snapshot.session.as_ref()?;
            let id = string(&record, "id")
                .filter(|id| !id.is_empty())
                .or_else(|| self.snapshot.legacy.then(|| format!("line-{}", at.line)))?;
            let (usage, writes) = Counters::deserialize(&payload["usage"]).ok()?.normalize()?;
            let model = string(payload, "responseModel")
                .or_else(|| string(payload, "model"))
                .unwrap_or_else(|| "unknown".into());
            let event = UsageEvent {
                id: EventKey::new(AgentKind::Pi, id),
                session: info.key.clone(),
                timestamp: timestamp(&record)?,
                provider: string(payload, "provider").unwrap_or_else(|| "unknown".into()),
                model,
                tier: None,
                mode: UsageMode::Unknown,
                project: info.project.clone(),
                usage,
                pi_cost: recorded_cost(&payload["usage"]["cost"]),
                cache_writes: Some(writes),
                source: self.source.clone(),
                origins: info.origins.clone(),
                context_tokens: None,
            };
            let duration_ms = message["durationMs"]
                .as_i64()
                .filter(|ms| assistant && *ms > 0)
                .and_then(chrono::TimeDelta::try_milliseconds)
                .filter(|duration| event.timestamp.checked_sub_signed(*duration).is_some())
                .map(|duration| duration.num_milliseconds() as u64);
            Some(Entry { event, duration_ms })
        };
        match parse() {
            Some(entry) if entry.event.usage.total() > 0 => self.snapshot.entries.push(entry),
            Some(_) => (),
            None => {
                self.coverage.excluded_usage += 1;
                self.malformed(at, "Invalid Pi usage, timestamp or session/entry ID");
            }
        }
    }
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

pub(super) fn reconcile(
    snapshots: &[ParsedFileSnapshot],
    stopped: &AtomicBool,
) -> Result<AgentScan> {
    let mut scan = AgentScan {
        events: Vec::new(),
        message_timings: Vec::new(),
        observed_event_ids: BTreeSet::new(),
        event_aliases: BTreeMap::new(),
        sessions: BTreeMap::new(),
        coverage: Coverage::default(),
        source_coverage: BTreeMap::new(),
    };
    let files = snapshots.iter().filter_map(|snapshot| match snapshot {
        ParsedFileSnapshot::Pi(file) => Some(file.as_ref()),
        _ => None,
    });
    let mut names = BTreeMap::new();
    let mut entries = BTreeMap::new();
    for file in files.clone() {
        cancel::check(stopped)?;
        let Some(info) = &file.session else { continue };
        scan.sessions
            .entry(info.key.clone())
            .or_insert_with(|| SessionInfo::new(info.key.clone()))
            .merge(info);
        if let Some(name) = info.files[0].path.file_name().and_then(|s| s.to_str()) {
            names
                .entry(name)
                .and_modify(|key| {
                    if *key != Some(&info.key) {
                        *key = None
                    }
                })
                .or_insert(Some(&info.key));
        }
        for entry in &file.entries {
            cancel::check(stopped)?;
            entries
                .entry((&info.key, entry.event.id.native_id.as_str()))
                .or_insert_with(Vec::new)
                .push(entry);
        }
    }
    // A relocated transcript may retain an absolute path from another machine.
    // Resolve only unambiguous names among the selected files, never open that path.
    for file in files {
        let (Some(info), Some(path)) = (&file.session, &file.parent_path) else {
            continue;
        };
        if let Some(Some(parent)) = names.get(basename(path)) {
            if **parent != info.key {
                scan.sessions.get_mut(&info.key).unwrap().parent = Some((*parent).clone());
            }
        }
    }
    let mut groups = BTreeMap::new();
    for (&(session, id), copies) in &entries {
        cancel::check(stopped)?;
        let mut owner = session;
        let mut seen = BTreeSet::from([session]);
        while let Some(parent) = scan.sessions[owner].parent.as_ref() {
            if !seen.insert(parent) {
                break;
            }
            let Some(originals) = entries.get(&(parent, id)) else {
                break;
            };
            if originals[0].event.timestamp != copies[0].event.timestamp {
                break;
            }
            owner = parent;
        }
        groups
            .entry((owner, id))
            .or_insert_with(Vec::new)
            .extend(copies.iter().copied());
    }
    for ((owner, id), copies) in groups {
        cancel::check(stopped)?;
        let original = copies
            .iter()
            .find(|entry| &entry.event.session == owner)
            .unwrap();
        let mut event = original.event.clone();
        event.id = EventKey::new(
            AgentKind::Pi,
            format!(
                "{}:{}",
                crate::model::encode_component(&owner.native_id),
                id
            ),
        );
        scan.observed_event_ids.insert(event.id.clone());
        event.origins = copies
            .iter()
            .map(|copy| copy.event.source.clone())
            .collect();
        let conflict = copies.iter().any(|copy| {
            let other = &copy.event;
            other.timestamp != event.timestamp
                || other.usage != event.usage
                || other.cache_writes != event.cache_writes
                || other.model != event.model
                || other.provider != event.provider
        });
        if copies.len() > 1 {
            let mut diagnostics = Coverage::default();
            if conflict {
                diagnostics.conflicts = 1;
                diagnostics.excluded_usage = 1;
                note(
                    &mut diagnostics,
                    format!("Conflicting Pi records for {}", event.id),
                );
            } else {
                diagnostics.duplicates = copies.len() - 1;
            }
            super::add_coverage(&mut scan.coverage, &diagnostics);
            for source in &event.origins {
                super::add_coverage(
                    scan.source_coverage.entry(source.clone()).or_default(),
                    &diagnostics,
                );
            }
        }
        if conflict {
            continue;
        }
        if let Some(duration_ms) = original.duration_ms.filter(|_| event.usage.output > 0) {
            scan.message_timings.push(MessageTiming {
                id: Some(event.id.native_id.clone()),
                basis: TimingBasis::Request,
                session: event.session.clone(),
                completed_at: event.timestamp,
                duration_ms,
                content_tokens: event.usage.output,
                model: event.model.clone(),
                mode: event.mode,
                project: event.project.clone(),
                source: event.source.clone(),
            });
        }
        scan.events.push(event);
    }
    Ok(scan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(records: &[Value]) -> Parser {
        let mut parser = Parser::new("pi");
        for (i, record) in records.iter().enumerate() {
            parser.ingest(
                record.to_string().as_bytes(),
                RecordLocation {
                    path: Path::new("test.jsonl"),
                    line: i as u64 + 1,
                },
            );
        }
        parser
    }

    #[test]
    fn stops_at_a_second_header_to_keep_sessions_separate() {
        let parser = parse(&[
            json!({"type":"session","id":"first"}),
            json!({"type":"session","id":"second"}),
            json!({"type":"usage","timestamp":"2026-11-04T00:00:00Z","usage":{"input":2,"output":1}}),
        ]);
        assert_eq!(parser.coverage.malformed, 1);
        assert!(parser.snapshot.entries.is_empty());
    }

    #[test]
    fn counts_only_billable_entries_across_branches() {
        let usage = json!({"input":10,"cacheRead":4,"cacheWrite":5,"cacheWrite1h":3,"output":8,"reasoning":2,"totalTokens":27,"cost":{"total":0.125,"totalFromProvider":true}});
        let time = "2026-11-04T00:00:00Z";
        let parser = parse(&[
            json!({"type":"session","version":3,"id":"s","cwd":"/work"}),
            json!({"type":"message","id":"a","timestamp":time,"message":{"role":"assistant","model":"alias","responseModel":"actual","provider":"anthropic","durationMs":135,"usage":usage}}),
            json!({"type":"message","id":"b","timestamp":time,"message":{"role":"toolResult","usage":usage}}),
            json!({"type":"usage","id":"c","timestamp":time,"kind":"cache_warm","model":"m","provider":"p","usage":usage}),
            json!({"type":"branch_summary","id":"d","timestamp":time,"usage":usage}),
            json!({"type":"compaction","id":"e","timestamp":time,"tokensBefore":500,"usage":usage}),
            json!({"type":"compaction","tokensBefore":400}),
            json!({"type":"message","message":{"role":"user","usage":usage}}),
        ]);
        assert!(!parser.coverage.incomplete());
        let entries = parser.snapshot.entries;
        assert_eq!(entries.len(), 5);
        assert!(entries.iter().all(|entry| entry.event.pi_cost
            == Some(PiCost {
                total: Decimal::new(125, 3),
                from_provider: true,
            })));
        let e = &entries[0].event;
        assert_eq!(e.model, "actual");
        assert_eq!(e.usage.input, 19);
        assert_eq!(e.usage.total(), 27);
        assert_eq!(e.usage.reasoning, Some(2));
        assert_eq!(
            e.cache_writes.as_ref().unwrap().by_ttl_seconds,
            [(300, 2), (3600, 3)].into()
        );
        assert_eq!(entries[1].event.model, "unknown");
        assert_eq!(entries[2].event.provider, "p");
    }

    #[test]
    fn preserves_cost_provenance_without_requiring_valid_cost_for_usage() {
        let mut records = vec![json!({"type":"session","id":"s"})];
        for cost in [
            json!({"total":0,"totalFromProvider":true}),
            json!({"total":1.2e-7}),
            json!({"total":0,"totalFromProvider":false}),
            json!({"total":-1}),
            json!({"total":"0.25","totalFromProvider":true}),
            json!({"input":0.25}),
            json!(null),
        ] {
            records.push(json!({"type":"usage","timestamp":"2026-11-04T00:00:00Z",
                "usage":{"input":1,"output":0,"cost":cost}}));
        }
        let parser = parse(&records);
        assert!(!parser.coverage.incomplete());
        let costs: Vec<_> = parser
            .snapshot
            .entries
            .iter()
            .map(|entry| entry.event.pi_cost.map(|c| (c.total, c.from_provider)))
            .collect();
        assert_eq!(
            costs,
            [
                Some((Decimal::ZERO, true)),
                Some((Decimal::new(12, 8), false)),
                Some((Decimal::ZERO, false)),
                None,
                None,
                None,
                None,
            ]
        );
    }

    #[test]
    fn excludes_invalid_counters_without_losing_legacy_entries() {
        let mut records = vec![json!({"type":"session","id":"s"})];
        for usage in [
            json!({"input":1,"output":1,"cacheWrite":2}),
            json!({"input":u64::MAX,"output":1}),
            json!({"input":0,"output":-1}),
            json!({"input":2,"output":0,"cacheWrite1h":2}),
            json!({"input":1,"output":1,"reasoning":2}),
        ] {
            records.push(json!({"type":"usage","timestamp":"2026-11-04T00:00:00Z","usage":usage}));
        }
        let parser = parse(&records);
        assert_eq!(parser.coverage.excluded_usage, 4);
        assert_eq!(parser.snapshot.entries.len(), 1);
        assert_eq!(
            parser.snapshot.entries[0]
                .event
                .cache_writes
                .as_ref()
                .unwrap()
                .unknown_ttl,
            2
        );
    }
}
