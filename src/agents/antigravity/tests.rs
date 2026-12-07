use super::{
    proto::{ChatModel, Counters, Generation, GenerationInfo, Retry, Step, Timestamp},
    *,
};
use crate::model::Usage;
use prost::Message;
use rusqlite::{params, Connection};
use std::{path::Path, sync::Arc};

fn fake_usage() -> Counters {
    Counters {
        fresh: Some(100),
        cached: Some(20),
        writes: Some(5),
        output: Some(30),
        visible: Some(22),
        reasoning: Some(8),
        ..Default::default()
    }
}

#[test]
fn normalizes_subsets_and_keeps_unavailable_breakdowns() {
    assert_eq!(
        fake_usage().normalize().unwrap(),
        Usage {
            input: 125,
            cached: Some(20),
            cache_write: Some(5),
            output: 30,
            reasoning: Some(8)
        }
    );
    let usage = Counters {
        output: Some(1),
        ..Default::default()
    }
    .normalize()
    .unwrap();
    assert_eq!(usage.reasoning, None);
    assert_eq!(usage.cached, None);
    let mut bad = fake_usage();
    bad.output = Some(20);
    assert!(bad.normalize().is_err());
    bad.cached = Some(u64::MAX);
    assert!(bad.normalize().is_err());
}

fn build_database(path: &Path, conflict: bool) {
    let connection = Connection::open(path).unwrap();
    connection.execute_batch("CREATE TABLE gen_metadata(idx INTEGER PRIMARY KEY, data BLOB); CREATE TABLE steps(idx INTEGER PRIMARY KEY, metadata BLOB)").unwrap();
    let mut primary = fake_usage();
    primary.model_id = Some(1526);
    primary.provider = Some(24);
    let mut retry = primary.clone();
    retry.fresh = Some(50);
    retry.response = Some("retry-response".into());
    let generation = Generation {
        chat: Some(ChatModel {
            usage: Some(primary.clone()),
            retries: vec![
                Retry {
                    usage: Some(primary.clone()),
                },
                Retry { usage: Some(retry) },
            ],
            ..Default::default()
        }),
        steps: vec![4, 6],
    };
    if conflict {
        primary.fresh = Some(999);
    }
    let step = Step {
        usage: Some(primary),
        completed: Some(Timestamp {
            seconds: 1_788_000_111,
            nanos: 120,
        }),
        ..Default::default()
    };
    connection
        .execute(
            "INSERT INTO gen_metadata VALUES (2, ?)",
            [generation.encode_to_vec()],
        )
        .unwrap();
    connection
        .execute("INSERT INTO steps VALUES (4, ?)", [step.encode_to_vec()])
        .unwrap();
    let undated = Generation {
        chat: Some(ChatModel {
            usage: Some(Counters {
                fresh: Some(1),
                output: Some(1),
                ..Default::default()
            }),
            // An invalid time must be excluded even when a file has other timed events.
            info: Some(GenerationInfo {
                timestamp: Some(Timestamp {
                    seconds: -1,
                    nanos: 0,
                }),
            }),
            ..Default::default()
        }),
        steps: Vec::new(),
    };
    connection
        .execute(
            "INSERT INTO gen_metadata VALUES (9, ?)",
            [undated.encode_to_vec()],
        )
        .unwrap();
}

#[test]
fn merges_cross_table_and_cross_root_mirrors_and_keeps_distinct_retries() {
    let root = tempfile::tempdir().unwrap();
    let left = root.path().join("one").join("same.db");
    let right = root.path().join("two").join("same.db");
    std::fs::create_dir_all(left.parent().unwrap()).unwrap();
    std::fs::create_dir_all(right.parent().unwrap()).unwrap();
    build_database(&left, false);
    std::fs::copy(&left, &right).unwrap();
    let stopped = AtomicBool::new(false);
    let snapshots = [(&left, "one"), (&right, "two")].map(|(path, source)| {
        ParsedFileSnapshot::Antigravity(Arc::new(read(path, source, &stopped).unwrap().unwrap()))
    });
    let scan = reconcile(&snapshots, &stopped).unwrap();
    assert_eq!(scan.events.len(), 2);
    assert_eq!(scan.coverage.excluded_usage, 1);
    assert_eq!(scan.coverage.duplicates, 5);
    assert_eq!(
        scan.events
            .iter()
            .map(|event| event.usage.total())
            .sum::<u64>(),
        260
    );
    assert!(scan.events.iter().all(|event| event.origins.len() == 2
        && event.provider == "google"
        && event.model == "gemini-4-hydrogen"));
    let primary = scan
        .events
        .iter()
        .find(|event| event.usage.input == 125)
        .unwrap();
    assert_eq!(scan.event_aliases[&primary.id].len(), 2);
    assert!(scan
        .observed_event_ids
        .iter()
        .any(|key| key.native_id.ends_with(":generation:9")));
}

#[test]
fn excludes_conflicting_mirror_and_does_not_guess_a_date() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("session.db");
    build_database(&path, true);
    let stopped = AtomicBool::new(false);
    let snapshot =
        ParsedFileSnapshot::Antigravity(Arc::new(read(&path, "local", &stopped).unwrap().unwrap()));
    let scan = reconcile(&[snapshot], &stopped).unwrap();
    assert_eq!(scan.events.len(), 1); // Only the distinct retry can be counted.
    assert_eq!(scan.coverage.conflicts, 1);
    assert_eq!(scan.coverage.excluded_usage, 2);
    assert_eq!(scan.source_coverage["local"].excluded_usage, 2);
}

#[test]
fn enriches_only_matching_sources_from_the_verified_summary_schema() {
    let root = tempfile::tempdir().unwrap();
    let path = summary_path(&root.path().join("conversations"));
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch("CREATE TABLE conversation_summaries(conversation_id TEXT PRIMARY KEY, workspace_uris TEXT, parent_conversation_id TEXT)").unwrap();
    connection
        .execute(
            "INSERT INTO conversation_summaries VALUES (?, ?, ?)",
            params!["child", r#"["file:///C:/project%20one"]"#, "parent"],
        )
        .unwrap();
    let metadata = read_session_metadata(&path, &AtomicBool::new(false)).unwrap();
    let key = SessionKey::main(AGENT, "child");
    let mut session = SessionInfo::new(key.clone());
    session.origins.insert("native".into());
    let mut sessions = BTreeMap::from([(key.clone(), session)]);
    apply_session_metadata(&metadata, "other", &mut sessions);
    assert!(sessions[&key].project.is_none());
    apply_session_metadata(&metadata, "native", &mut sessions);
    assert_eq!(sessions[&key].project.as_deref(), Some("C:/project one"));
    assert_eq!(
        sessions[&key].parent,
        Some(SessionKey::main(AGENT, "parent"))
    );
}

#[test]
fn shared_weak_ids_do_not_merge_distinct_responses() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("session.db");
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch("CREATE TABLE gen_metadata(idx INTEGER PRIMARY KEY, data BLOB)")
        .unwrap();
    let primary = Counters {
        response: Some("primary-response".into()),
        provider_message: Some("shared-provider-message".into()),
        message: Some("shared-message".into()),
        ..fake_usage()
    };
    let mut retry = primary.clone();
    retry.response = Some("retry-response".into());
    retry.fresh = Some(50);
    let generation = Generation {
        chat: Some(ChatModel {
            usage: Some(primary),
            retries: vec![Retry { usage: Some(retry) }],
            info: Some(GenerationInfo {
                timestamp: Some(Timestamp {
                    seconds: 1_788_000_111,
                    nanos: 0,
                }),
            }),
            ..Default::default()
        }),
        steps: Vec::new(),
    };
    connection
        .execute(
            "INSERT INTO gen_metadata VALUES (2, ?)",
            [generation.encode_to_vec()],
        )
        .unwrap();
    let stopped = AtomicBool::new(false);
    let snapshot = Arc::new(read(&path, "local", &stopped).unwrap().unwrap());
    let scan = reconcile(&[ParsedFileSnapshot::Antigravity(snapshot)], &stopped).unwrap();
    assert_eq!(scan.events.len(), 2);
    assert_eq!(scan.coverage.conflicts, 0);
    assert!(scan
        .observed_event_ids
        .iter()
        .all(|id| !id.native_id.contains("shared-")));
}

#[test]
fn rejects_a_new_conversation_schema_version() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("session.db");
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch(
        "PRAGMA user_version = 2; CREATE TABLE gen_metadata(idx INTEGER PRIMARY KEY, data BLOB)",
    ).unwrap();
    let error = read(&path, "local", &AtomicBool::new(false)).err().unwrap();
    assert!(format!("{error:#}").contains("unsupported Antigravity schema version 2"));
}
