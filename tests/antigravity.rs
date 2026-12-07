//! Integration fixtures use the observed SQLite user_version=1 wire layout.
//! Synthetic field numbers are cross-checked against ccusage's Antigravity parser.
use agent_usage::{
    cli::Cli,
    model::{AgentKind, Source},
    monitor::Tracker,
    reader::Reader,
    report,
};
use chrono::{DateTime, Duration, Utc};
use chrono_tz::UTC;
use clap::Parser;
use prost::Message;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::{tempdir, TempDir};

#[derive(Clone, PartialEq, Message)]
struct Usage {
    #[prost(uint64, tag = "2")]
    input: u64,
    #[prost(uint64, tag = "3")]
    output: u64,
    #[prost(uint64, tag = "4")]
    cache_write: u64,
    #[prost(uint64, tag = "5")]
    cached: u64,
    #[prost(uint64, tag = "9")]
    reasoning: u64,
    #[prost(string, tag = "11")]
    response: String,
}

#[derive(Clone, PartialEq, Message)]
struct Timestamp {
    #[prost(int64, tag = "1")]
    seconds: i64,
}

#[derive(Clone, PartialEq, Message)]
struct GenerationInfo {
    #[prost(message, required, tag = "4")]
    time: Timestamp,
}

#[derive(Clone, PartialEq, Message)]
struct Retry {
    #[prost(message, required, tag = "2")]
    usage: Usage,
}

#[derive(Clone, PartialEq, Message)]
struct ChatModel {
    #[prost(message, required, tag = "4")]
    usage: Usage,
    #[prost(message, required, tag = "9")]
    info: GenerationInfo,
    #[prost(message, repeated, tag = "17")]
    retries: Vec<Retry>,
    #[prost(string, tag = "19")]
    model: String,
}

#[derive(Clone, PartialEq, Message)]
struct Generation {
    #[prost(message, required, tag = "1")]
    chat: ChatModel,
    #[prost(int64, repeated, tag = "2")]
    steps: Vec<i64>,
}

#[derive(Clone, PartialEq, Message)]
struct Step {
    #[prost(message, required, tag = "8")]
    time: Timestamp,
    #[prost(message, required, tag = "9")]
    usage: Usage,
}

#[derive(Clone, PartialEq, Message)]
struct StepCreatedAt {
    #[prost(message, required, tag = "1")]
    time: Timestamp,
}

struct Fixture {
    dir: TempDir,
    root: PathBuf,
    db: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempdir().unwrap();
        let root = dir.path().join(".gemini/antigravity-cli");
        let conversations = root.join("conversations");
        fs::create_dir_all(&conversations).unwrap();
        let db = conversations.join("fixture-conversation.db");
        create_database(&db);
        Self { dir, root, db }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_agent-usage"));
        command
            .arg("--config")
            .arg(self.dir.path().join("config.toml"));
        command
    }

    fn report(&self, alias: &str, args: &[&str]) -> Value {
        let output = self
            .command()
            .args(args)
            .args(["--agent", alias, "--root"])
            .arg(&self.root)
            .args(["--no-cost", "--format", "json"])
            .output()
            .unwrap();
        parse_json(&output)
    }
}

fn create_database(path: &Path) {
    Connection::open(path)
        .unwrap()
        .execute_batch(
            "PRAGMA user_version = 1;
         CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB NOT NULL, size INTEGER);
         CREATE TABLE steps (idx INTEGER PRIMARY KEY, metadata BLOB);",
        )
        .unwrap();
}

fn generation(timestamp: DateTime<Utc>, usage: Usage) -> Generation {
    Generation {
        chat: ChatModel {
            usage,
            info: GenerationInfo {
                time: Timestamp {
                    seconds: timestamp.timestamp(),
                },
            },
            retries: Vec::new(),
            model: "gemini-fixture".into(),
        },
        steps: Vec::new(),
    }
}

fn put_generation(db: &Connection, index: i64, row: &Generation) {
    let blob = row.encode_to_vec();
    db.execute(
        "INSERT OR REPLACE INTO gen_metadata (idx, data, size) VALUES (?1, ?2, length(?2))",
        params![index, blob],
    )
    .unwrap();
}

fn parse_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn timestamp(iso: &str) -> DateTime<Utc> {
    iso.parse().unwrap()
}

#[cfg(unix)]
#[test]
fn default_discovery_includes_native_antigravity_and_respects_explicit_selection() {
    let fixture = Fixture::new();
    let home = fixture.dir.path();
    fs::create_dir_all(home.join(".codex/sessions")).unwrap();
    fs::create_dir_all(home.join(".claude/projects")).unwrap();
    put_generation(
        &Connection::open(&fixture.db).unwrap(),
        1,
        &generation(
            Utc::now() - Duration::seconds(2),
            Usage {
                input: 15,
                output: 5,
                ..Usage::default()
            },
        ),
    );

    let run = |args: &[&str]| {
        fixture
            .command()
            .env("HOME", home)
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .args(args)
            .output()
            .unwrap()
    };
    let report = parse_json(&run(&["--no-cost", "--format", "json"]));
    let sources = report["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 3);
    assert!(sources.iter().any(|s| s["agent"] == "antigravity"));
    assert_eq!(report["totals"]["total"], 20);
    assert_eq!(report["period"]["basis"], "last_7_days_multi_agent");

    let catalog = parse_json(&run(&["sources", "--agent", "agy", "--format", "json"]));
    assert_eq!(catalog["sources"][0]["name"], "antigravity-cli");
    assert_eq!(catalog["sources"][0]["enabled"], true);
    assert!(catalog["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .all(|source| source["name"] != "antigravity-cli"));

    let codex = parse_json(&run(&["--agent", "codex", "--no-cost", "--format", "json"]));
    assert_eq!(codex["sources"].as_array().unwrap().len(), 1);
    assert_eq!(codex["sources"][0]["agent"], "codex");

    let disabled = run(&["sources", "disable", "antigravity-cli"]);
    assert!(disabled.status.success(), "{disabled:?}");
    let report = parse_json(&run(&["--no-cost", "--format", "json"]));
    assert_eq!(report["sources"].as_array().unwrap().len(), 2);
    assert_eq!(report["totals"]["total"], 0);
}

#[cfg(unix)]
#[test]
fn quota_alias_uses_the_cli_account_without_loading_sources() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = tempdir().unwrap();
    let agy = fixture.path().join("agy");
    fs::write(
        &agy,
        r#"#!/bin/sh
if [ "$#" -ne 2 ] || [ "$1" != usage ] || [ "$2" != --json ]; then
    exit 2
fi
printf '%s\n' '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini","buckets":[{"id":"five-hour","window":"5h","remaining_fraction":0.25}]}]}}}'
"#,
    )
    .unwrap();
    fs::set_permissions(&agy, fs::Permissions::from_mode(0o700)).unwrap();
    let config = fixture.path().join("unreadable-config.toml");
    fs::write(&config, "deliberately invalid TOML").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_agent-usage"))
        .env("PATH", fixture.path())
        .arg("--config")
        .arg(config)
        .args(["quota", "--agent", "agy", "--format", "json"])
        .output()
        .unwrap();
    let report = parse_json(&output);
    assert_eq!(report["agent"], "antigravity");
    assert_eq!(report["status"], "current");
    assert_eq!(report["groups"][0]["buckets"][0]["remaining_percent"], 25.0);
}

#[test]
fn a_late_generation_link_does_not_replay_existing_step_activity() {
    let f = Fixture::new();
    let time = timestamp("2026-11-04T10:00:00Z");
    let usage = Usage {
        input: 100,
        output: 20,
        ..Usage::default()
    };
    let db = Connection::open(&f.db).unwrap();
    let step = Step {
        time: Timestamp {
            seconds: time.timestamp(),
        },
        usage: usage.clone(),
    };
    db.execute(
        "INSERT INTO steps (idx, metadata) VALUES (12, ?1)",
        [step.encode_to_vec()],
    )
    .unwrap();
    drop(db);
    let sources = [Source {
        name: "antigravity-cli".into(),
        agent: AgentKind::Antigravity,
        kind: "linux".into(),
        root: f.root.clone(),
        enabled: true,
        pricing_provider: None,
    }];
    let cli = Cli::parse_from(["agent-usage", "monitor", "--no-cost"]);
    let mut reader = Reader::new();
    let initial = reader.scan(&sources).unwrap();
    let baseline = report::build(&cli, UTC, &initial, None, time).unwrap();
    let mut tracker = Tracker::new(&initial, &baseline, false);

    let mut row = generation(time, usage);
    row.steps.push(12);
    put_generation(&Connection::open(&f.db).unwrap(), 1, &row);
    let after = reader.scan(&sources).unwrap();
    assert_eq!(after.events.len(), 1);
    assert_ne!(initial.events[0].id, after.events[0].id);
    let mut report = report::build(&cli, UTC, &after, None, time + Duration::seconds(1)).unwrap();
    tracker.observe(&cli, &after, &mut report, 0);
    let activity = &report.monitor.unwrap().agent_activity[0];
    assert_eq!(activity.window_tokens, 0);
    assert_eq!(activity.output_tokens_per_second, 0.0);
}

#[test]
fn alias_reports_canonical_sessions_and_counts_mirrored_calls_once() {
    let f = Fixture::new();
    let time = timestamp("2026-11-04T15:59:59Z");
    let primary = Usage {
        input: 100,
        cached: 20,
        cache_write: 5,
        output: 30,
        reasoning: 8,
        ..Usage::default()
    };
    let retry = Usage {
        input: 7,
        output: 2,
        response: "independent-retry".into(),
        ..Usage::default()
    };
    let mut row = generation(time, primary.clone());
    row.steps.push(12);
    row.chat.retries = vec![
        Retry {
            usage: primary.clone(),
        },
        Retry { usage: retry },
    ];
    let db = Connection::open(&f.db).unwrap();
    put_generation(&db, 1, &row);
    let step = Step {
        time: Timestamp {
            seconds: time.timestamp(),
        },
        usage: primary,
    };
    db.execute(
        "INSERT INTO steps (idx, metadata) VALUES (12, ?1)",
        [step.encode_to_vec()],
    )
    .unwrap();
    drop(db);

    let desktop = f.dir.path().join(".gemini/antigravity/conversations");
    let ide = f.dir.path().join(".gemini/antigravity-ide/conversations");
    for mirror in [&desktop, &ide] {
        fs::create_dir_all(mirror).unwrap();
        fs::copy(&f.db, mirror.join(f.db.file_name().unwrap())).unwrap();
    }
    let selector = "antigravity:fixture-conversation";
    let get = |agent| {
        parse_json(
            &f.command()
                .args(["session", selector, "--agent", agent, "--root"])
                .arg(&f.root)
                .arg("--root")
                .arg(&desktop)
                .arg("--root")
                .arg(ide.parent().unwrap())
                .args(["--all", "--no-cost", "--format", "json", "--strict"])
                .output()
                .unwrap(),
        )
    };

    let alias = get("agy");
    let canonical = get("antigravity");
    assert_eq!(alias["rows"], canonical["rows"]);
    assert_eq!(alias["totals"], canonical["totals"]);
    assert_eq!(alias["totals"]["agents"], json!(["antigravity"]));
    assert_eq!(alias["totals"]["events"], 2);
    assert_eq!(alias["totals"]["sessions"], 1);
    assert_eq!(alias["totals"]["input"], 132);
    assert_eq!(alias["totals"]["cached"], 20);
    assert_eq!(alias["totals"]["cache_write"], 5);
    assert_eq!(alias["totals"]["output"], 32);
    assert_eq!(alias["totals"]["reasoning"], 8);
    assert_eq!(alias["totals"]["total"], 164);
    assert_eq!(alias["sources"].as_array().unwrap().len(), 3);
    assert!(alias["sources"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["agent"] == "antigravity"));
    assert!(alias["coverage"]["duplicates"].as_u64().unwrap() > 0);
    let sessions = f.report("agy", &["sessions", "--all"]);
    assert_eq!(sessions["rows"][0]["dimensions"]["session"], selector);

    let csv = f
        .command()
        .args(["sessions", "--agent", "agy", "--root"])
        .arg(&f.root)
        .args(["--all", "--no-cost", "--format", "csv"])
        .output()
        .unwrap();
    assert!(csv.status.success());
    assert!(String::from_utf8(csv.stdout).unwrap().contains(selector));
}

#[test]
fn observed_desktop_generations_use_timestamps_from_linked_steps() {
    let f = Fixture::new();
    let desktop = f.dir.path().join(".gemini/antigravity");
    fs::create_dir_all(desktop.join("conversations")).unwrap();
    let db_path = desktop.join("conversations/desktop-conversation.db");
    create_database(&db_path);
    let db = Connection::open(db_path).unwrap();
    let fixture: Value = serde_json::from_str(include_str!(
        "fixtures/antigravity/desktop-2.19.1-gen-metadata.json"
    ))
    .unwrap();
    for row in fixture["rows"].as_array().unwrap() {
        let index = row["idx"].as_i64().unwrap();
        let hex = row["hex"].as_str().unwrap();
        let blob = (0..hex.len())
            .step_by(2)
            .map(|offset| u8::from_str_radix(&hex[offset..offset + 2], 16).unwrap())
            .collect::<Vec<_>>();
        db.execute(
            "INSERT INTO gen_metadata (idx, data, size) VALUES (?1, ?2, length(?2))",
            params![index, blob],
        )
        .unwrap();
        // The fixture preserves the first linked index (1, 3, ... 21) for each generation.
        let step = StepCreatedAt {
            time: Timestamp {
                seconds: timestamp("2026-10-07T12:00:00Z").timestamp() + index,
            },
        };
        db.execute(
            "INSERT INTO steps (idx, metadata) VALUES (?1, ?2)",
            params![2 * index + 1, step.encode_to_vec()],
        )
        .unwrap();
    }
    drop(db);
    let report = parse_json(
        &f.command()
            .args([
                "daily",
                "--agent",
                "agy",
                "--strict",
                "--no-cost",
                "--format",
                "json",
                "--timezone",
                "UTC",
                "--since",
                "2026-10-07",
                "--until",
                "2026-10-07",
                "--root",
            ])
            .arg(desktop)
            .output()
            .unwrap(),
    );
    assert_eq!(report["totals"]["events"], 11);
    assert_eq!(report["totals"]["input"], 173240);
    assert_eq!(report["totals"]["cached"], 117202);
    assert_eq!(report["totals"]["reasoning"], 1106);
    assert_eq!(report["totals"]["output"], 2264);
    assert_eq!(report["totals"]["total"], 175504);
}

#[test]
fn daily_boundaries_use_event_time_and_mixed_selection_uses_seven_days() {
    let f = Fixture::new();
    let db = Connection::open(&f.db).unwrap();
    for (index, iso, input) in [
        (1, "2026-11-04T15:59:59Z", 5),
        (2, "2026-11-04T16:00:00Z", 7),
    ] {
        put_generation(
            &db,
            index,
            &generation(
                timestamp(iso),
                Usage {
                    input,
                    ..Usage::default()
                },
            ),
        );
    }
    let daily = f.report(
        "agy",
        &[
            "daily",
            "--timezone",
            "Asia/Shanghai",
            "--since",
            "2026-11-05",
            "--until",
            "2026-11-05",
        ],
    );
    assert_eq!(daily["totals"]["total"], 7);
    let antigravity = f.report("agy", &["daily", "--timezone", "UTC"]);
    assert_eq!(
        antigravity["period"]["basis"],
        "last_7_days_no_quota_capability"
    );

    let codex = f.dir.path().join("codex");
    fs::create_dir_all(codex.join("sessions")).unwrap();
    for (agent, root) in [("codex", &codex), ("agy", &f.root)] {
        let output = f
            .command()
            .args([
                "sources", "set", agent, "--kind", "linux", "--agent", agent, "--root",
            ])
            .arg(root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let loaded = parse_json(
        &f.command()
            .args(["sources", "--agent", "agy", "--format", "json"])
            .output()
            .unwrap(),
    );
    assert_eq!(loaded["sources"][0]["agent"], "antigravity");
    let mixed = parse_json(
        &f.command()
            .args([
                "daily",
                "--timezone",
                "UTC",
                "--no-cost",
                "--format",
                "json",
            ])
            .output()
            .unwrap(),
    );
    assert_eq!(mixed["period"]["basis"], "last_7_days_multi_agent");
    assert_eq!(mixed["sources"].as_array().unwrap().len(), 2);
}

#[test]
fn unrelated_database_is_ignored_and_unsupported_conversations_are_diagnosed() {
    let f = Fixture::new();
    let dir = f.db.parent().unwrap();
    Connection::open(dir.join("unrelated.db"))
        .unwrap()
        .execute_batch("CREATE TABLE settings (value TEXT)")
        .unwrap();
    let good = f.report("agy", &["doctor", "--all", "--strict"]);
    assert_eq!(good["totals"]["total"], 0);
    let unsupported = dir.join("unsupported-conversation.db");
    Connection::open(&unsupported)
        .unwrap()
        .execute_batch("CREATE TABLE gen_metadata (unexpected BLOB)")
        .unwrap();
    let doctor = f.report("agy", &["doctor", "--all"]);
    assert!(doctor["coverage"]["messages"]
        .to_string()
        .contains("unsupported-conversation.db"));
    let strict = f
        .command()
        .args([
            "models",
            "--all",
            "--strict",
            "--no-cost",
            "--agent",
            "agy",
            "--root",
        ])
        .arg(&f.root)
        .output()
        .unwrap();
    assert!(!strict.status.success());
    assert!(String::from_utf8_lossy(&strict.stderr).contains("incomplete local data"));
}

#[test]
fn monitor_sees_wal_commits_and_a_repair_only_changes_totals() {
    let f = Fixture::new();
    let db = Connection::open(&f.db).unwrap();
    db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0")
        .unwrap();
    let now = timestamp("2035-01-02T00:00:02Z");
    let mut base = generation(
        now - Duration::seconds(1),
        Usage {
            input: 8,
            output: 3,
            ..Usage::default()
        },
    );
    put_generation(&db, 1, &base);
    put_generation(
        &db,
        2,
        &generation(
            now - Duration::seconds(3),
            Usage {
                input: 100,
                ..Usage::default()
            },
        ),
    );
    let before_wal_write = fs::read(&f.db).unwrap();
    let sources = [Source {
        name: "agy-fixture".into(),
        agent: AgentKind::Antigravity,
        kind: "linux".into(),
        root: f.root.clone(),
        enabled: true,
        pricing_provider: None,
    }];
    let cli = Cli::parse_from(["agent-usage", "monitor", "--no-cost"]);
    let mut reader = Reader::new();
    let mut collect = |offset| {
        let scan = reader
            .scan_modified_since(&sources, Some(now - Duration::hours(12)))
            .unwrap();
        let report =
            report::build(&cli, UTC, &scan, None, now + Duration::seconds(offset)).unwrap();
        (scan, report)
    };
    let (initial_scan, initial) = collect(0);
    assert_eq!(initial.totals.total, 11);
    let mut tracker = Tracker::new(&initial_scan, &initial, false);
    let (unchanged_scan, mut unchanged) = collect(1);
    tracker.observe(&cli, &unchanged_scan, &mut unchanged, 0);
    assert_eq!(unchanged.monitor.unwrap().window_tokens, 0);

    put_generation(
        &db,
        3,
        &generation(
            now + Duration::seconds(1),
            Usage {
                input: 10,
                output: 5,
                ..Usage::default()
            },
        ),
    );
    assert_eq!(fs::read(&f.db).unwrap(), before_wal_write);
    let (added_scan, mut added) = collect(2);
    tracker.observe(&cli, &added_scan, &mut added, 0);
    assert_eq!(added.totals.total, 26);
    let activity = &added.monitor.unwrap().agent_activity[0];
    assert_eq!(activity.agent, AgentKind::Antigravity);
    assert_eq!(activity.window_output_tokens, 5);
    assert!(activity.output_tokens_per_second > 0.0);

    base.chat.usage.output = 4;
    base.chat.usage.response = "recorded-after-completion".into();
    put_generation(&db, 1, &base);
    let (corrected_scan, mut corrected) = collect(3);
    tracker.observe(&cli, &corrected_scan, &mut corrected, 0);
    assert_eq!(corrected.totals.total, 27);
    let activity = &corrected.monitor.unwrap().agent_activity[0];
    assert_eq!(activity.window_tokens, 1);
    assert_eq!(activity.output_tokens_per_second, 0.0);

    drop(db);
    let backup = f.db.with_extension("copy");
    fs::rename(&f.db, &backup).unwrap();
    fs::write(
        &f.db,
        b"invalid database while the source is being replaced",
    )
    .unwrap();
    let (stale, _) = collect(4);
    assert!(stale.coverage.incomplete());
    assert_eq!(stale.events.len(), 3);
    fs::remove_file(&f.db).unwrap();
    fs::rename(backup, &f.db).unwrap();
    let (recovered, report) = collect(5);
    assert!(!recovered.coverage.incomplete());
    assert_eq!(report.totals.total, 27);
    fs::remove_file(&f.db).unwrap();
    let (deleted, report) = collect(6);
    assert!(deleted.events.is_empty());
    assert_eq!(report.totals.total, 0);
}
