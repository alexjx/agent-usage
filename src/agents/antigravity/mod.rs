//! Read-only accounting for Antigravity's per-conversation SQLite files.
mod proto;
mod sqlite;

pub(crate) use sqlite::{
    apply_session_metadata, discover, read, read_session_metadata, summary_path, SessionMetadata,
};

use super::{note, AgentScan, ParsedFileSnapshot};
use crate::{
    cancel,
    model::{
        encode_component, AgentKind, CacheWriteBreakdown, Coverage, EventKey, SessionInfo,
        SessionKey, Usage, UsageEvent, UsageMode,
    },
};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use proto::Counters;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::AtomicBool,
};

const AGENT: AgentKind = AgentKind::Antigravity;

#[derive(Clone)]
pub(crate) struct Snapshot {
    pub coverage: Coverage,
    session: SessionInfo,
    records: Vec<Record>,
    step_times: BTreeMap<u64, RecordedTime>,
}

// Prefer a recorded completion time when a generation and its step disagree.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TimeKind {
    StepCreated,
    Generation,
    StepCompleted,
}

type RecordedTime = (TimeKind, DateTime<Utc>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Table {
    Generation,
    Step,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Identity {
    Slot(Table, u64, Option<usize>),
    Response(String),
    ProviderMessage(String),
    Message(String),
}

impl Identity {
    fn key(&self, session: &SessionKey) -> EventKey {
        let suffix = match self {
            Self::Slot(table, index, attempt) => {
                let table = match table {
                    Table::Generation => "generation",
                    Table::Step => "step",
                };
                match attempt {
                    Some(attempt) => format!("{table}:{index}:retry:{attempt}"),
                    None => format!("{table}:{index}"),
                }
            }
            Self::Response(id) => format!("response:{}", encode_component(id)),
            Self::ProviderMessage(id) => format!("provider-message:{}", encode_component(id)),
            Self::Message(id) => format!("message:{}", encode_component(id)),
        };
        EventKey::new(
            AGENT,
            format!("{}:{suffix}", encode_component(&session.native_id)),
        )
    }
}

#[derive(Clone)]
struct Record {
    slot: Identity,
    links: Vec<u64>,
    time: Option<RecordedTime>,
    model: Option<String>,
    model_id: Option<u64>,
    provider: Option<u64>,
    usage: Counters,
}

impl Counters {
    fn has_usage(&self) -> bool {
        [
            self.fresh,
            self.output,
            self.writes,
            self.cached,
            self.reasoning,
            self.visible,
        ]
        .into_iter()
        .flatten()
        .any(|tokens| tokens > 0)
    }

    fn ids(&self) -> impl Iterator<Item = Identity> + '_ {
        [
            clean(self.response.as_deref()).map(|id| Identity::Response(id.to_owned())),
            clean(self.provider_message.as_deref())
                .map(|id| Identity::ProviderMessage(id.to_owned())),
            clean(self.message.as_deref()).map(|id| Identity::Message(id.to_owned())),
        ]
        .into_iter()
        .flatten()
    }

    fn mirrors(&self, primary: &Self) -> bool {
        self.model_id.unwrap_or(0) == primary.model_id.unwrap_or(0)
            && [
                self.fresh,
                self.output,
                self.writes,
                self.cached,
                self.reasoning,
                self.visible,
            ]
            .into_iter()
            .zip([
                primary.fresh,
                primary.output,
                primary.writes,
                primary.cached,
                primary.reasoning,
                primary.visible,
            ])
            .all(|(left, right)| left.unwrap_or(0) == right.unwrap_or(0))
            && self
                .ids()
                .all(|id| primary.ids().any(|primary_id| id == primary_id))
    }

    fn add_known(&mut self, other: &Self) -> bool {
        let mut consistent = true;
        for (known, incoming) in [
            (&mut self.fresh, other.fresh),
            (&mut self.output, other.output),
            (&mut self.writes, other.writes),
            (&mut self.cached, other.cached),
            (&mut self.reasoning, other.reasoning),
            (&mut self.visible, other.visible),
        ] {
            if let Some(incoming) = incoming {
                if known.is_some_and(|known| known != incoming) {
                    consistent = false;
                }
                known.get_or_insert(incoming);
            }
        }
        consistent
    }

    fn normalize(&self) -> Result<Usage> {
        let input = self
            .fresh
            .unwrap_or(0)
            .checked_add(self.cached.unwrap_or(0))
            .and_then(|input| input.checked_add(self.writes.unwrap_or(0)))
            .context("input token count overflow")?;
        let output_parts = self
            .visible
            .unwrap_or(0)
            .checked_add(self.reasoning.unwrap_or(0))
            .context("output token count overflow")?;
        let output = match self.output {
            Some(total) if total >= output_parts => total,
            Some(_) => bail!("recorded output parts exceed the total"),
            None => output_parts,
        };
        let usage = Usage {
            input,
            cached: self.cached,
            cache_write: self.writes,
            output,
            reasoning: self.reasoning,
        };
        usage.validate()?;
        Ok(usage)
    }
}

fn clean(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|value| !value.is_empty())
}

fn model_alias(id: u64) -> Option<&'static str> {
    match id {
        246 => Some("gemini-2.5-pro"),
        312 => Some("gemini-2.5-flash"),
        330 => Some("gemini-2.5-flash-lite"),
        1526 => Some("gemini-4-hydrogen"),
        _ => None,
    }
}

fn model_name(record: &Record) -> (u8, String) {
    let usage_id = record.usage.model_id.filter(|id| *id != 0);
    let row_id = record.model_id.filter(|id| *id != 0);
    let id = usage_id.or(row_id);
    if let Some(alias) = id.and_then(model_alias) {
        return (3, alias.into());
    }
    if usage_id.is_none() || row_id.is_none() || usage_id == row_id {
        if let Some(name) = clean(record.model.as_deref()) {
            return match name.to_ascii_lowercase().as_str() {
                "gemini 2.5 pro" => (3, "gemini-2.5-pro".into()),
                "gemini 2.5 flash" => (3, "gemini-2.5-flash".into()),
                "gemini 2.5 flash-lite" | "gemini 2.5 flash lite" => {
                    (3, "gemini-2.5-flash-lite".into())
                }
                "model_placeholder_m526" => (3, "gemini-4-hydrogen".into()),
                _ if name.to_ascii_lowercase().starts_with("model_placeholder_") => {
                    (1, name.to_owned())
                }
                _ => (2, name.to_owned()),
            };
        }
    }
    id.map_or((0, "unknown".into()), |id| {
        (1, format!("antigravity-model-{id}"))
    })
}

fn provider_name(id: u64) -> Option<&'static str> {
    match id {
        3 => Some("vertex"),
        24 => Some("google"),
        _ => None,
    }
}

fn recorded_provider(record: &Record) -> Option<&'static str> {
    record
        .usage
        .provider
        .filter(|id| *id != 0)
        .or(record.provider)
        .and_then(provider_name)
}

fn primary_step(slot: &Identity) -> Option<u64> {
    match *slot {
        Identity::Slot(Table::Step, index, None) => Some(index),
        _ => None,
    }
}

// A generation can list model, tool, and bookkeeping steps. Only the matching
// model step supplies an alias or completion time for its primary usage.
fn linked_step(
    record: &Record,
    steps: &BTreeMap<u64, Vec<&Record>>,
    times: &BTreeMap<u64, RecordedTime>,
) -> Option<u64> {
    let candidates: Vec<_> = record
        .links
        .iter()
        .copied()
        .filter(|idx| steps.contains_key(idx))
        .collect();
    let matches: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|idx| {
            steps[idx].iter().any(|step| {
                compatible_native_ids(&record.usage, &step.usage)
                    && record
                        .usage
                        .ids()
                        .any(|id| step.usage.ids().any(|other| id == other))
            })
        })
        .collect();
    if let [idx] = matches.as_slice() {
        return Some(*idx);
    }
    match (
        matches.as_slice(),
        candidates.as_slice(),
        record.links.as_slice(),
    ) {
        ([], [idx], _)
            if steps[idx]
                .iter()
                .all(|step| compatible_native_ids(&record.usage, &step.usage)) =>
        {
            Some(*idx)
        }
        ([], [], [idx]) => Some(*idx),
        ([], [], _) => {
            let mut timed = record
                .links
                .iter()
                .copied()
                .filter(|idx| times.contains_key(idx));
            timed.next().filter(|_| timed.next().is_none())
        }
        _ => None,
    }
}

fn compatible_native_ids(a: &Counters, b: &Counters) -> bool {
    for (left, right) in [
        (&a.response, &b.response),
        (&a.provider_message, &b.provider_message),
        (&a.message, &b.message),
    ] {
        if let (Some(left), Some(right)) = (clean(left.as_deref()), clean(right.as_deref())) {
            return left == right;
        }
    }
    true
}

struct Union {
    parent: usize,
    responses: BTreeSet<String>,
    provider_messages: BTreeSet<String>,
}

fn root(unions: &mut [Union], mut index: usize) -> usize {
    while unions[index].parent != index {
        let parent = unions[index].parent;
        unions[index].parent = unions[parent].parent;
        index = unions[index].parent;
    }
    index
}

fn join_alias(unions: &mut [Union], identity: &Identity, members: &[usize]) {
    let roots: BTreeSet<_> = members.iter().map(|&index| root(unions, index)).collect();
    let Some(&target) = roots.first() else {
        return;
    };
    // Weak IDs can be copied across retries. Keep separate attempts when the
    // shared alias also points to distinct, stronger native IDs.
    let distinct_responses = || {
        roots
            .iter()
            .flat_map(|&i| &unions[i].responses)
            .collect::<BTreeSet<_>>()
            .len()
    };
    let distinct_provider_messages = || {
        roots
            .iter()
            .flat_map(|&i| &unions[i].provider_messages)
            .collect::<BTreeSet<_>>()
            .len()
    };
    if matches!(
        identity,
        Identity::ProviderMessage(_) | Identity::Message(_)
    ) && distinct_responses() > 1
    {
        return;
    }
    if matches!(identity, Identity::Message(_)) && distinct_provider_messages() > 1 {
        return;
    }
    for index in roots.into_iter().filter(|&index| index != target) {
        let responses = std::mem::take(&mut unions[index].responses);
        let provider_messages = std::mem::take(&mut unions[index].provider_messages);
        unions[index].parent = target;
        unions[target].responses.extend(responses);
        unions[target].provider_messages.extend(provider_messages);
    }
}

fn newest_time(times: impl Iterator<Item = RecordedTime>) -> Option<RecordedTime> {
    times.max_by_key(|&(kind, time)| (kind, std::cmp::Reverse(time)))
}

fn reconcile_session(
    session: &SessionInfo,
    snapshots: &[&Snapshot],
    scan: &mut AgentScan,
    stopped: &AtomicBool,
) -> Result<()> {
    let records: Vec<_> = snapshots
        .iter()
        .flat_map(|snapshot| {
            let source = &snapshot.session.files[0].source;
            snapshot.records.iter().map(move |record| (record, source))
        })
        .collect();
    let mut step_records = BTreeMap::<u64, Vec<_>>::new();
    let mut step_times = BTreeMap::<u64, RecordedTime>::new();
    for snapshot in snapshots {
        cancel::check(stopped)?;
        for record in &snapshot.records {
            if let Some(step) = primary_step(&record.slot) {
                step_records.entry(step).or_default().push(record);
            }
        }
        for (&idx, &time) in &snapshot.step_times {
            let entry = step_times.entry(idx).or_insert(time);
            *entry = newest_time([*entry, time].into_iter()).expect("known step time");
        }
    }
    let mut aliases = BTreeMap::<Identity, Vec<usize>>::new();
    let mut times = Vec::with_capacity(records.len());
    let mut unions = Vec::with_capacity(records.len());
    let primary_links: BTreeMap<_, _> = records
        .iter()
        .filter_map(|(record, source)| {
            let Identity::Slot(Table::Generation, idx, None) = record.slot else {
                return None;
            };
            Some((
                (*source, idx),
                linked_step(record, &step_records, &step_times),
            ))
        })
        .collect();
    for (index, (record, source)) in records.iter().enumerate() {
        cancel::check(stopped)?;
        let linked = match record.slot {
            Identity::Slot(Table::Generation, idx, _) => primary_links
                .get(&(*source, idx))
                .copied()
                .flatten()
                .or_else(|| linked_step(record, &step_records, &step_times)),
            Identity::Slot(Table::Step, ..) => None,
            _ => unreachable!(),
        };
        times.push(
            record
                .time
                .or_else(|| linked.and_then(|idx| step_times.get(&idx).copied())),
        );
        aliases.entry(record.slot.clone()).or_default().push(index);
        if matches!(record.slot, Identity::Slot(_, _, None)) {
            if let Some(linked) = linked {
                aliases
                    .entry(Identity::Slot(Table::Step, linked, None))
                    .or_default()
                    .push(index);
            }
        }
        for identity in record.usage.ids() {
            aliases.entry(identity).or_default().push(index);
        }
        unions.push(Union {
            parent: index,
            responses: clean(record.usage.response.as_deref())
                .map(str::to_owned)
                .into_iter()
                .collect(),
            provider_messages: clean(record.usage.provider_message.as_deref())
                .map(str::to_owned)
                .into_iter()
                .collect(),
        });
    }
    for (alias, members) in &aliases {
        cancel::check(stopped)?;
        join_alias(&mut unions, alias, members);
    }
    let mut group_aliases = BTreeMap::<usize, Vec<Identity>>::new();
    for (alias, members) in aliases {
        let representative = root(&mut unions, members[0]);
        if members
            .iter()
            .all(|&member| root(&mut unions, member) == representative)
        {
            group_aliases.entry(representative).or_default().push(alias);
        }
    }
    let mut groups = BTreeMap::<usize, Vec<usize>>::new();
    for index in 0..records.len() {
        groups
            .entry(root(&mut unions, index))
            .or_default()
            .push(index);
    }
    for (representative, members) in groups {
        cancel::check(stopped)?;
        let aliases = &group_aliases[&representative];
        let id = aliases[0].key(&session.key);
        let keys: BTreeSet<_> = aliases
            .iter()
            .map(|alias| alias.key(&session.key))
            .collect();
        scan.observed_event_ids.extend(keys.iter().cloned());
        scan.event_aliases.insert(id.clone(), keys);
        let origins: BTreeSet<_> = members
            .iter()
            .map(|&member| records[member].1.clone())
            .collect();
        if members.len() > 1 {
            scan.coverage.duplicates += members.len() - 1;
        }
        let mut counters = Counters::default();
        let mut consistent = true;
        let mut model = (0, "unknown".to_owned());
        let mut providers = BTreeSet::new();
        for &member in &members {
            let record = records[member].0;
            consistent &= counters.add_known(&record.usage);
            model = model.max(model_name(record));
            providers.extend(recorded_provider(record));
        }
        if !consistent {
            exclude(
                scan,
                &origins,
                true,
                "Conflicting Antigravity usage records",
            );
            continue;
        }
        let Some((_, timestamp)) = newest_time(members.iter().filter_map(|&member| times[member]))
        else {
            exclude(
                scan,
                &origins,
                false,
                "Antigravity usage has no recorded generation or linked step timestamp",
            );
            continue;
        };
        let usage = match counters.normalize() {
            Ok(usage) => usage,
            Err(_) => {
                exclude(scan, &origins, false, "Invalid Antigravity token counts");
                continue;
            }
        };
        let provider = if providers.len() == 1 {
            providers.first().copied().unwrap_or("unknown")
        } else {
            "unknown"
        };
        scan.events.push(UsageEvent {
            id,
            session: session.key.clone(),
            timestamp,
            model: model.1,
            provider: provider.into(),
            tier: None,
            mode: UsageMode::Unknown,
            project: session.project.clone(),
            pi_cost: None,
            cache_writes: usage
                .cache_write
                .filter(|&tokens| tokens > 0)
                .map(CacheWriteBreakdown::unknown),
            usage,
            source: origins.first().expect("usage origin").clone(),
            origins,
            context_tokens: None,
        });
    }
    Ok(())
}

fn exclude(scan: &mut AgentScan, origins: &BTreeSet<String>, conflict: bool, message: &str) {
    let record = |coverage: &mut Coverage| {
        coverage.excluded_usage += 1;
        coverage.conflicts += usize::from(conflict);
        note(coverage, message);
    };
    record(&mut scan.coverage);
    for origin in origins {
        record(scan.source_coverage.entry(origin.clone()).or_default());
    }
}

pub(super) fn reconcile(
    snapshots: &[ParsedFileSnapshot],
    stopped: &AtomicBool,
) -> Result<AgentScan> {
    let mut groups = BTreeMap::<SessionKey, Vec<_>>::new();
    let mut scan = AgentScan {
        events: Vec::new(),
        message_timings: Vec::new(),
        observed_event_ids: BTreeSet::new(),
        event_aliases: BTreeMap::new(),
        sessions: BTreeMap::new(),
        coverage: Coverage::default(),
        source_coverage: BTreeMap::new(),
    };
    for snapshot in snapshots {
        cancel::check(stopped)?;
        let ParsedFileSnapshot::Antigravity(snapshot) = snapshot else {
            continue;
        };
        let key = &snapshot.session.key;
        groups
            .entry(key.clone())
            .or_default()
            .push(snapshot.as_ref());
    }
    for (key, snapshots) in groups {
        cancel::check(stopped)?;
        let mut session = SessionInfo::new(key.clone());
        for snapshot in &snapshots {
            session.merge(&snapshot.session);
        }
        reconcile_session(&session, &snapshots, &mut scan, stopped)?;
        scan.sessions.insert(key, session);
    }
    Ok(scan)
}

#[cfg(test)]
mod tests;
