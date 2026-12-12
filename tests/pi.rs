use agent_usage::{
    cli::Cli,
    model::{AgentKind, Source},
    monitor::Tracker,
    reader::Reader,
    report,
};
use chrono::{DateTime, Utc};
use chrono_tz::UTC;
use clap::Parser;
use serde_json::{json, Value};
use std::{fs, io::Write, path::Path, process::Command};
use tempfile::tempdir;

fn source(root: &Path) -> Source {
    Source {
        name: "pi".into(),
        agent: AgentKind::Pi,
        kind: "linux".into(),
        root: root.into(),
        enabled: true,
        pricing_provider: None,
    }
}

fn message(id: &str, output: u64) -> Value {
    json!({"type":"message","id":id,"timestamp":"2026-11-04T12:00:01Z","message":{
        "role":"assistant","provider":"openai","model":"gpt-5.4","durationMs":500,
        "usage":{"input":10,"cacheRead":3,"cacheWrite":0,"output":output,"reasoning":1,"cost":{"total":999}}
    }})
}

fn transcript(path: &Path, id: &str, parent: Option<&str>, output: u64) {
    let header =
        json!({"type":"session","version":3,"id":id,"cwd":"/project","parentSession":parent});
    fs::write(path, format!("{header}\n{}\n", message("a", output))).unwrap();
}

#[test]
fn discovers_agent_and_session_roots_and_prices_recorded_tokens() {
    let dir = tempdir().unwrap();
    let project = dir.path().join("sessions/--project--");
    fs::create_dir_all(&project).unwrap();
    transcript(&project.join("original.jsonl"), "s", None, 5);
    let custom = tempdir().unwrap();
    transcript(&custom.path().join("direct.jsonl"), "custom", None, 8);
    for (override_dir, session, total) in [(false, "pi:s", 18), (true, "pi:custom", 21)] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_agent-usage"));
        cmd.env("PI_CODING_AGENT_DIR", dir.path())
            .env_remove("PI_CODING_AGENT_SESSION_DIR");
        if override_dir {
            cmd.env("PI_CODING_AGENT_SESSION_DIR", custom.path());
        }
        let result = cmd
            .arg("--config")
            .arg(dir.path().join("config.toml"))
            .args(["sessions", "--agent", "pi", "--all", "--format", "json"])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["rows"][0]["dimensions"]["session"], session);
        assert_eq!(report["totals"]["total"], total);
        assert_eq!(report["totals"]["priced_tokens"], total);
        assert_eq!(report["totals"]["cached"], 3);
        assert_eq!(report["totals"]["reasoning"], 1);
    }
}

#[test]
fn counts_fork_history_once_and_keeps_unrelated_ids_separate() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let sources = [source(root)];
    let mut reader = Reader::new();
    let fork = root.join("fork.jsonl");
    transcript(&fork, "fork", Some("/old/parent.jsonl"), 5);
    writeln!(
        fs::OpenOptions::new().append(true).open(&fork).unwrap(),
        "{}",
        message("b", 6)
    )
    .unwrap();
    assert_eq!(reader.scan(&sources).unwrap().events.len(), 2);
    transcript(&root.join("parent.jsonl"), "original", None, 5);
    transcript(&root.join("other.jsonl"), "unrelated", None, 5);
    fs::copy(&fork, root.join("mirror.jsonl")).unwrap();
    let scan = reader.scan(&sources).unwrap();
    assert_eq!(scan.events.len(), 3);
    assert_eq!(scan.message_timings.len(), 3);
    assert_eq!(scan.coverage.duplicates, 3);
    assert_eq!(
        scan.events
            .iter()
            .find(|e| e.session.native_id == "fork")
            .unwrap()
            .usage
            .output,
        6
    );
    transcript(&root.join("conflict.jsonl"), "unrelated", None, 9);
    let scan = reader.scan(&sources).unwrap();
    assert_eq!(scan.events.len(), 2);
    assert_eq!(scan.coverage.conflicts, 1);
    assert_eq!(scan.coverage.excluded_usage, 1);
}

#[test]
fn monitor_counts_newly_completed_records_only_once() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("live.jsonl");
    transcript(&path, "s", None, 5);
    let sources = [source(dir.path())];
    let cli = Cli::parse_from(["agent-usage", "monitor", "--no-cost"]);
    let now: DateTime<Utc> = "2026-11-04T12:00:02Z".parse().unwrap();
    let mut reader = Reader::new();
    let mut collect = || {
        let scan = reader.scan(&sources).unwrap();
        let report = report::build(&cli, UTC, &scan, None, now).unwrap();
        (scan, report)
    };
    let (scan, report) = collect();
    let mut tracker = Tracker::new(&scan, &report, false);
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    let entry = message("b", 7).to_string();
    for (part, expected) in [(&entry[..10], 0), (&entry[10..], 7), ("\n", 0)] {
        file.write_all(part.as_bytes()).unwrap();
        let (scan, mut report) = collect();
        tracker.observe(&cli, &scan, &mut report, 0);
        let activity = &report.monitor.unwrap().agent_activity[0];
        assert_eq!(activity.agent, AgentKind::Pi);
        assert_eq!(activity.window_output_tokens, expected);
    }
}
