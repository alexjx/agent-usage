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
    let cli = Cli::parse_from(["agent-usage", "models", "--all"]);
    let prices = agent_usage::pricing::Pricer::load_current(None).unwrap();
    let report = report::build(&cli, UTC, &scan, Some(&prices), Utc::now()).unwrap();
    assert_eq!(report.totals.cost_usd, Some(2997.into()));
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

fn pi_report(entry: Value, args: &[&str]) -> std::process::Output {
    let dir = tempdir().unwrap();
    let header = json!({"type":"session","version":3,"id":"s","cwd":"/project"});
    fs::write(dir.path().join("s.jsonl"), format!("{header}\n{entry}\n")).unwrap();
    Command::new(env!("CARGO_BIN_EXE_agent-usage"))
        .arg("--config")
        .arg(dir.path().join("config.toml"))
        .args([
            "models", "--agent", "pi", "--all", "--format", "json", "--root",
        ])
        .arg(dir.path())
        .args(args)
        .output()
        .unwrap()
}

fn totals(entry: &Value, args: &[&str]) -> Value {
    let result = pi_report(entry.clone(), args);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice::<Value>(&result.stdout).unwrap()["totals"].take()
}

#[test]
fn pi_cost_precedence_and_explicit_repricing() {
    let entry = message("a", 5);
    let recorded = totals(&entry, &["--strict"]);
    assert_eq!(recorded["cost_usd"], "999");
    assert_eq!(recorded["rate_ids"], json!(["pi:recorded"]));
    let dir = tempdir().unwrap();
    let rates = dir.path().join("rates.toml");
    fs::write(
        &rates,
        r#"[[rates]]
provider="openai"
model="gpt-5.4"
input="1"
output="2"
cached="1"
"#,
    )
    .unwrap();
    let args = ["--pricing-file", rates.to_str().unwrap()];
    assert_eq!(totals(&entry, &args)["cost_usd"], "0.000023");
    let mut writes = entry.clone();
    writes["message"]["usage"]["cacheWrite"] = json!(1);
    assert_eq!(totals(&writes, &args)["cost_usd"], "999");
    let dated = totals(&entry, &["--pricing-date", "2026-11-04"]);
    assert_eq!(dated["cost_usd"], "0.00010075");
    assert_eq!(
        totals(&entry, &["--pricing-date", "2000-01-01"])["pricing_status"],
        "unpriced"
    );
}

#[test]
fn pi_catalog_prices_all_four_buckets_and_separates_provider_charges() {
    let mut entry = message("a", 5);
    let msg = &mut entry["message"];
    msg["provider"] = json!("openrouter");
    msg["model"] = json!("anthropic/claude-3-haiku");
    msg["usage"]["cost"] = json!({"total":0.42,"totalFromProvider":true});
    msg["usage"]["cacheWrite"] = json!(2);
    let t = totals(&entry, &[]);
    // 10 * .25 + 5 * 1.25 + 3 * .03 + 2 * .3 per million.
    assert_eq!(t["cost_usd"], "0.00000944");
    assert_eq!(t["provider_reported_usd"], "0.42");
    assert!(t["rate_ids"][0]
        .as_str()
        .unwrap()
        .ends_with(":openrouter/anthropic/claude-3-haiku"));
    let disabled = totals(&entry, &["--no-cost"]);
    assert_eq!(disabled["pricing_status"], "disabled");
    assert!(disabled.get("provider_reported_usd").is_none());
    entry["message"]["model"] = json!("unknown-model");
    let t = totals(&entry, &[]);
    assert_eq!(t["provider_reported_usd"], "0.42");
    assert_eq!(t["pricing_status"], "unpriced");
}

#[test]
fn pi_zero_falls_back_to_vendor_without_changing_provider_or_version() {
    let mut entry = message("a", 5);
    entry["message"]["provider"] = json!("github-copilot");
    entry["message"]["usage"]["cost"]["total"] = json!(0);
    let t = totals(&entry, &[]);
    assert_eq!(t["providers"], json!(["github-copilot"]));
    assert_eq!(t["cost_usd"], "0.00010075");
    assert_eq!(t["pricing_status"], "assumed");
    assert!(t["rate_ids"][0].as_str().unwrap().starts_with("openai-"));
    let strict = pi_report(entry.clone(), &["--strict"]);
    assert!(!strict.status.success());
    assert!(String::from_utf8_lossy(&strict.stderr).contains("unpriced or assumed"));
    entry["message"]["model"] = json!("openai/gpt-5-4");
    assert_eq!(totals(&entry, &[])["cost_usd"], "0.00010075");
    entry["message"]["model"] = json!("openai/gpt-5-999");
    assert_eq!(totals(&entry, &[])["pricing_status"], "unpriced");
}
