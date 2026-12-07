use super::{
    proto::{ChatModel, Counters, Generation, Retry, Step, StepModel},
    Identity, Record, RecordedTime, Snapshot, Table, TimeKind, AGENT,
};
use crate::{
    agents::note,
    cancel,
    model::{SessionFile, SessionInfo, SessionKey},
};
use anyhow::{bail, Context, Result};
use prost::Message;
use rusqlite::{types::ValueRef, Connection, OpenFlags};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Duration,
};

pub(crate) fn discover(root: &Path, stopped: &AtomicBool) -> Result<Vec<PathBuf>> {
    cancel::check(stopped)?;
    let conversations = root.join("conversations");
    let directory = if conversations.is_dir() {
        &conversations
    } else {
        root
    };
    let entries = fs::read_dir(directory)
        .with_context(|| format!("Cannot read Antigravity directory {}", directory.display()))?;
    let mut databases = Vec::new();
    for entry in entries {
        cancel::check(stopped)?;
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_file()
            && path.extension().is_some_and(|ext| ext == "db")
            && !path
                .file_name()
                .is_some_and(|name| name == "conversation_summaries.db")
        {
            databases.push(path);
        }
    }
    databases.sort();
    Ok(databases)
}

fn open(path: &Path) -> Result<Connection> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("Cannot open Antigravity database {}", path.display()))?;
    connection.busy_timeout(Duration::from_millis(150))?;
    connection.pragma_update(None, "trusted_schema", false)?;
    Ok(connection)
}

fn tables(connection: &Connection) -> Result<BTreeSet<String>> {
    let mut statement =
        connection.prepare("SELECT name FROM sqlite_schema WHERE type = 'table'")?;
    let rows = statement.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn read(path: &Path, source: &str, stopped: &AtomicBool) -> Result<Option<Snapshot>> {
    read_conversation(path, source, stopped)
        .with_context(|| format!("Cannot read Antigravity conversation {}", path.display()))
}

fn read_conversation(path: &Path, source: &str, stopped: &AtomicBool) -> Result<Option<Snapshot>> {
    cancel::check(stopped)?;
    let mut connection = open(path)?;
    let transaction = connection.transaction()?;
    let tables = tables(&transaction)?;
    if !tables.contains("gen_metadata") {
        if tables.contains("trajectory_meta")
            || tables.contains("trajectory_metadata_blob")
            || tables.contains("steps")
        {
            bail!("unsupported Antigravity schema (missing gen_metadata table)");
        }
        return Ok(None);
    }
    let version: u32 = transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > 1 {
        bail!("unsupported Antigravity schema version {version}");
    }
    let mut native_id = None;
    if tables.contains("trajectory_meta") {
        let mut statement = transaction.prepare(
            "SELECT DISTINCT cascade_id FROM trajectory_meta WHERE cascade_id IS NOT NULL",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            cancel::check(stopped)?;
            let id: String = row.get(0)?;
            if id.is_empty() {
                continue;
            }
            if native_id.replace(id).is_some() {
                bail!("multiple Antigravity conversation identifiers in one database");
            }
        }
    }
    if native_id.is_none() {
        native_id = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .filter(|stem| !stem.is_empty())
            .map(str::to_owned);
    }
    let session = SessionKey::main(
        AGENT,
        native_id.context("invalid Antigravity conversation identifier")?,
    );
    let mut info = SessionInfo::new(session);
    info.origins.insert(source.to_owned());
    info.files.push(SessionFile {
        source: source.to_owned(),
        path: path.to_owned(),
        layout: "antigravity-sqlite".into(),
    });
    let mut snapshot = Snapshot {
        coverage: Default::default(),
        session: info,
        records: Vec::new(),
        step_times: BTreeMap::new(),
    };
    read_rows(
        &transaction,
        "SELECT idx, data FROM gen_metadata ORDER BY idx",
        path,
        stopped,
        &mut snapshot,
        add_generation,
    )?;
    if tables.contains("steps") {
        read_rows(
            &transaction,
            "SELECT idx, metadata FROM steps WHERE metadata IS NOT NULL ORDER BY idx",
            path,
            stopped,
            &mut snapshot,
            add_step,
        )?;
    }
    transaction.commit()?;
    Ok(Some(snapshot))
}

fn read_rows(
    connection: &Connection,
    sql: &str,
    path: &Path,
    stopped: &AtomicBool,
    snapshot: &mut Snapshot,
    mut decode: impl FnMut(&mut Snapshot, u64, &[u8]) -> Result<()>,
) -> Result<()> {
    let mut statement = connection
        .prepare(sql)
        .context("unsupported Antigravity metadata columns")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        cancel::check(stopped)?;
        let row_result = (|| {
            let index = u64::try_from(row.get::<_, i64>(0)?)?;
            let ValueRef::Blob(blob) = row.get_ref(1)? else {
                bail!("record is not a metadata blob");
            };
            decode(snapshot, index, blob)
        })();
        if let Err(error) = row_result {
            snapshot.coverage.malformed += 1;
            snapshot.coverage.excluded_usage += 1;
            note(
                &mut snapshot.coverage,
                format!(
                    "Invalid Antigravity metadata in {}: {error}",
                    path.display()
                ),
            );
        }
    }
    Ok(())
}

fn add_generation(snapshot: &mut Snapshot, index: u64, blob: &[u8]) -> Result<()> {
    let Generation { chat, mut steps } =
        Generation::decode(blob).context("generation metadata does not decode")?;
    let ChatModel {
        model_id,
        usage,
        info,
        retries,
        model,
        alternate_model,
    } = chat.context("missing generation model metadata")?;
    steps.sort_unstable();
    steps.dedup();
    let time = info
        .and_then(|info| info.timestamp)
        .and_then(|time| time.datetime())
        .map(|time| (TimeKind::Generation, time));
    MetadataRow {
        table: Table::Generation,
        index,
        usage,
        retries,
        links: steps,
        time,
        model: model
            .filter(|name| !name.trim().is_empty())
            .or(alternate_model),
        model_id,
        provider: None,
    }
    .append_to(snapshot);
    Ok(())
}

fn add_step(snapshot: &mut Snapshot, index: u64, blob: &[u8]) -> Result<()> {
    let Step {
        created,
        completed,
        usage,
        model_id: step_model_id,
        model,
        retries,
    } = Step::decode(blob).context("step metadata does not decode")?;
    let time = completed
        .and_then(|time| time.datetime())
        .map(|time| (TimeKind::StepCompleted, time))
        .or_else(|| {
            created
                .and_then(|time| time.datetime())
                .map(|time| (TimeKind::StepCreated, time))
        });
    if let Some(time) = time {
        snapshot.step_times.insert(index, time);
    }
    let StepModel {
        model_id,
        provider,
        model,
        alternate_model,
    } = model.unwrap_or_default();
    MetadataRow {
        table: Table::Step,
        index,
        usage,
        retries,
        links: Vec::new(),
        time,
        model: model
            .filter(|name| !name.trim().is_empty())
            .or(alternate_model),
        model_id: model_id.or(step_model_id),
        provider,
    }
    .append_to(snapshot);
    Ok(())
}

struct MetadataRow {
    table: Table,
    index: u64,
    usage: Option<Counters>,
    retries: Vec<Retry>,
    links: Vec<u64>,
    time: Option<RecordedTime>,
    model: Option<String>,
    model_id: Option<u64>,
    provider: Option<u64>,
}

impl MetadataRow {
    fn append_to(self, snapshot: &mut Snapshot) {
        // Some builds repeat the selected attempt in the retry list. Identify the
        // mirror before extracting token-bearing attempts and keep retry ordinals.
        let mirror = self.usage.as_ref().and_then(|primary| {
            self.retries.iter().position(|retry| {
                retry
                    .usage
                    .as_ref()
                    .is_some_and(|usage| usage.mirrors(primary))
            })
        });
        let mut add = |usage: Counters, attempt| {
            if usage.has_usage() {
                snapshot.records.push(Record {
                    slot: Identity::Slot(self.table, self.index, attempt),
                    links: self.links.clone(),
                    time: self.time,
                    model: self.model.clone(),
                    model_id: self.model_id,
                    provider: self.provider,
                    usage,
                });
            }
        };
        if let Some(usage) = self.usage {
            add(usage, None);
        }
        for (index, retry) in self.retries.into_iter().enumerate() {
            if Some(index) != mirror {
                if let Some(usage) = retry.usage {
                    add(usage, Some(index));
                }
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct SessionMetadata {
    sessions: BTreeMap<String, LocalSession>,
}

#[derive(Default)]
struct LocalSession {
    project: Option<String>,
    parent: Option<String>,
}

pub(crate) fn summary_path(root: &Path) -> PathBuf {
    let directory = if root.file_name().is_some_and(|name| name == "conversations") {
        root.parent().unwrap_or(root)
    } else {
        root
    };
    directory.join("conversation_summaries.db")
}

pub(crate) fn read_session_metadata(path: &Path, stopped: &AtomicBool) -> Result<SessionMetadata> {
    cancel::check(stopped)?;
    let connection = open(path)?;
    let mut statement = connection.prepare(
        "SELECT conversation_id, workspace_uris, parent_conversation_id FROM conversation_summaries"
    )?;
    let mut rows = statement.query([])?;
    let mut metadata = SessionMetadata::default();
    while let Some(row) = rows.next()? {
        cancel::check(stopped)?;
        let Some(id) = row.get::<_, Option<String>>(0)?.filter(|id| !id.is_empty()) else {
            continue;
        };
        let project = row
            .get::<_, Option<String>>(1)?
            .and_then(|workspaces| serde_json::from_str::<Vec<String>>(&workspaces).ok())
            .and_then(|workspaces| match workspaces.as_slice() {
                [workspace] => local_file_path(workspace),
                _ => None,
            });
        let parent = row
            .get::<_, Option<String>>(2)?
            .filter(|parent| !parent.is_empty() && parent != &id);
        metadata
            .sessions
            .insert(id, LocalSession { project, parent });
    }
    Ok(metadata)
}

pub(crate) fn apply_session_metadata(
    metadata: &SessionMetadata,
    source: &str,
    sessions: &mut BTreeMap<SessionKey, SessionInfo>,
) {
    for (id, local) in &metadata.sessions {
        let Some(session) = sessions.get_mut(&SessionKey::main(AGENT, id)) else {
            continue;
        };
        if !session.origins.contains(source) {
            continue;
        }
        if session.project.is_none() {
            session.project.clone_from(&local.project);
        }
        if session.parent.is_none() {
            session.parent = local
                .parent
                .as_ref()
                .map(|parent| SessionKey::main(AGENT, parent));
        }
    }
}

fn local_file_path(uri: &str) -> Option<String> {
    let path = uri.strip_prefix("file://")?;
    let path = path.strip_prefix("localhost").unwrap_or(path);
    if !path.starts_with('/') || path.contains(['?', '#']) {
        return None;
    }
    let mut bytes = path.as_bytes().iter().copied();
    let mut decoded = Vec::with_capacity(path.len());
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = (bytes.next()? as char).to_digit(16)? as u8;
            let low = (bytes.next()? as char).to_digit(16)? as u8;
            decoded.push((high << 4) | low);
        } else {
            decoded.push(byte);
        }
    }
    if decoded.contains(&0) {
        return None;
    }
    let decoded = String::from_utf8(decoded).ok()?;
    // File URIs spell Windows drive letters as /C:/ even on a non-Windows reader.
    if decoded.as_bytes().get(2) == Some(&b':') && decoded.as_bytes()[1].is_ascii_alphabetic() {
        return Some(decoded[1..].to_owned());
    }
    Some(decoded)
}
