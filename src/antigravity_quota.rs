//! Account quota from the installed Antigravity CLI.
use crate::{cancel, cli::Format, conversation::sanitize};
use anyhow::{bail, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    io::{self, Read, Write},
    process::{Child, Command, Stdio},
    sync::{
        atomic::AtomicBool,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const STDOUT_LIMIT: u64 = 256 * 1024;
const STDERR_LIMIT: u64 = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Unavailable {
    CliMissing,
    CliUnsupported,
    SignInRequired,
    NoQuota,
    UnsupportedPayload,
    TimedOut,
    OutputTooLarge,
    CommandFailed,
}

impl Unavailable {
    fn message(self) -> &'static str {
        match self {
            Self::CliMissing => "Install Antigravity CLI 1.5.22 or newer and add agy to PATH.",
            Self::CliUnsupported => "Update Antigravity CLI to 1.5.22 or newer.",
            Self::SignInRequired => "Sign in to Antigravity CLI with your Google account.",
            Self::NoQuota => "The Antigravity CLI returned no account quota readings.",
            Self::UnsupportedPayload => {
                "The Antigravity CLI returned an unsupported quota response."
            }
            Self::TimedOut => "The Antigravity CLI quota check timed out.",
            Self::OutputTooLarge => "The Antigravity CLI quota response exceeded the output limit.",
            Self::CommandFailed => "The Antigravity CLI could not read account quota.",
        }
    }
}

#[derive(Serialize)]
struct Report {
    agent: &'static str,
    observed_at: DateTime<Utc>,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<Unavailable>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'static str>,
    groups: Vec<Group>,
}

#[derive(Serialize)]
struct Group {
    name: Option<String>,
    buckets: Vec<Bucket>,
}

#[derive(Serialize)]
struct Bucket {
    id: String,
    name: Option<String>,
    window: Option<String>,
    remaining_percent: Option<f64>,
    resets_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct CliOutput {
    status: String,
    command: CliCommand,
}

#[derive(Deserialize)]
struct CliCommand {
    name: String,
    data: CliUsage,
}

#[derive(Deserialize)]
struct CliUsage {
    groups: Vec<CliGroup>,
}

#[derive(Deserialize)]
struct CliGroup {
    name: Option<String>,
    #[serde(default)]
    buckets: Vec<CliBucket>,
}

#[derive(Deserialize)]
struct CliBucket {
    id: String,
    name: Option<String>,
    window: Option<String>,
    remaining_fraction: Option<f64>,
    reset_time: Option<String>,
}

pub fn run(format: Format, stopped: &AtomicBool) -> Result<()> {
    if !matches!(format, Format::Table | Format::Json) {
        bail!("quota supports --format table or json");
    }
    let reading = probe(OsStr::new("agy"), TIMEOUT, stopped)?;
    let observed_at = Utc::now();
    let (groups, reason) = match reading {
        Ok(groups) => (groups, None),
        Err(reason) => (Vec::new(), Some(reason)),
    };
    let report = Report {
        agent: "antigravity",
        observed_at,
        status: if reason.is_some() {
            "unavailable"
        } else {
            "current"
        },
        reason,
        message: reason.map(Unavailable::message),
        groups,
    };
    let mut out = io::stdout().lock();
    if format == Format::Json {
        serde_json::to_writer_pretty(&mut out, &report)?;
        writeln!(out)?;
    } else {
        write_table(&mut out, &report)?;
    }
    out.flush()?;
    Ok(())
}

fn write_table(mut out: impl Write, report: &Report) -> io::Result<()> {
    writeln!(
        out,
        "Antigravity account quota / {}",
        report.observed_at.to_rfc3339()
    )?;
    if let Some(message) = report.message {
        return writeln!(out, "Unavailable. {message}");
    }
    for group in &report.groups {
        writeln!(out, "{}", group.name.as_deref().unwrap_or("Quota"))?;
        for bucket in &group.buckets {
            let percentage = bucket
                .remaining_percent
                .map_or_else(|| "unknown".into(), |value| format!("{value:.2}%"));
            let reset = bucket
                .resets_at
                .map_or_else(|| "unknown".into(), |time| time.to_rfc3339());
            writeln!(
                out,
                "  {} / {} / {percentage} remaining / reset {reset}",
                bucket.name.as_deref().unwrap_or(&bucket.id),
                bucket.window.as_deref().unwrap_or("unknown window"),
            )?;
        }
    }
    Ok(())
}

type QuotaReading = std::result::Result<Vec<Group>, Unavailable>;
type PipeReading = std::result::Result<Vec<u8>, Unavailable>;

fn probe(executable: &OsStr, timeout: Duration, stopped: &AtomicBool) -> Result<QuotaReading> {
    cancel::check(stopped)?;
    let started = Instant::now();
    let mut child = match Command::new(executable)
        .args(["usage", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Err(Unavailable::CliMissing));
        }
        Err(_) => return Ok(Err(Unavailable::CommandFailed)),
    };
    let result = read_child(&mut child, started, timeout, stopped);
    if !matches!(result, Ok(Ok(_))) {
        // A finished child's status is cached by try_wait. On a timeout or
        // cancellation close the probe even if a writer still holds its pipes.
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn read_child(
    child: &mut Child,
    started: Instant,
    timeout: Duration,
    stopped: &AtomicBool,
) -> Result<QuotaReading> {
    let stdout = read_pipe(child.stdout.take().expect("stdout piped"), STDOUT_LIMIT);
    let stderr = read_pipe(child.stderr.take().expect("stderr piped"), STDERR_LIMIT);
    let mut stdout_bytes = None;
    let mut stderr_bytes = None;
    loop {
        cancel::check(stopped)?;
        if started.elapsed() >= timeout {
            return Ok(Err(Unavailable::TimedOut));
        }
        if let Err(reason) = poll_pipe(&stdout, &mut stdout_bytes)
            .and_then(|_| poll_pipe(&stderr, &mut stderr_bytes))
        {
            return Ok(Err(reason));
        }
        match child.try_wait() {
            Ok(Some(status)) if stdout_bytes.is_some() && stderr_bytes.is_some() => {
                let stdout = stdout_bytes.unwrap();
                let stderr = stderr_bytes.unwrap();
                return Ok(if status.success() {
                    decode(&stdout).map_err(|reason| {
                        if reason == Unavailable::UnsupportedPayload {
                            failure_reason(&stdout, &stderr, reason)
                        } else {
                            reason
                        }
                    })
                } else {
                    Err(failure_reason(&stdout, &stderr, Unavailable::CommandFailed))
                });
            }
            Err(_) => return Ok(Err(Unavailable::CommandFailed)),
            _ => thread::sleep(POLL_INTERVAL.min(timeout.saturating_sub(started.elapsed()))),
        }
    }
}

fn read_pipe(reader: impl Read + Send + 'static, limit: u64) -> Receiver<PipeReading> {
    let (send, receive) = mpsc::channel();
    // Drain stdout and stderr concurrently so neither pipe blocks the child.
    // A background reader holds at most limit + 1 bytes.
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = match reader.take(limit + 1).read_to_end(&mut bytes) {
            Ok(size) if size as u64 <= limit => Ok(bytes),
            Ok(_) => Err(Unavailable::OutputTooLarge),
            Err(_) => Err(Unavailable::CommandFailed),
        };
        let _ = send.send(result);
    });
    receive
}

fn poll_pipe(
    reader: &Receiver<PipeReading>,
    bytes: &mut Option<Vec<u8>>,
) -> std::result::Result<(), Unavailable> {
    if bytes.is_none() {
        match reader.try_recv() {
            Ok(result) => *bytes = Some(result?),
            Err(TryRecvError::Empty) => (),
            Err(TryRecvError::Disconnected) => return Err(Unavailable::CommandFailed),
        }
    }
    Ok(())
}

fn failure_reason(stdout: &[u8], stderr: &[u8], fallback: Unavailable) -> Unavailable {
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(stderr),
        String::from_utf8_lossy(stdout)
    )
    .to_ascii_lowercase();
    if [
        "please sign in",
        "not signed in",
        "unauthenticated",
        "authentication required",
        "login required",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
    {
        Unavailable::SignInRequired
    } else if text.contains("usage")
        && [
            "unexpected argument",
            "unknown command",
            "unrecognized command",
        ]
        .iter()
        .any(|phrase| text.contains(phrase))
    {
        Unavailable::CliUnsupported
    } else {
        fallback
    }
}

fn decode(data: &[u8]) -> QuotaReading {
    let output: CliOutput =
        serde_json::from_slice(data).map_err(|_| Unavailable::UnsupportedPayload)?;
    if output.status != "SUCCESS" || output.command.name != "usage" {
        return Err(Unavailable::UnsupportedPayload);
    }
    let groups: Vec<Group> = output
        .command
        .data
        .groups
        .into_iter()
        .filter_map(|group| {
            let buckets: Vec<Bucket> = group.buckets.into_iter().filter_map(bucket).collect();
            (!buckets.is_empty()).then(|| Group {
                name: label(group.name),
                buckets,
            })
        })
        .collect();
    if !groups
        .iter()
        .flat_map(|group| &group.buckets)
        .any(|bucket| bucket.remaining_percent.is_some() || bucket.resets_at.is_some())
    {
        return Err(Unavailable::NoQuota);
    }
    Ok(groups)
}

fn bucket(raw: CliBucket) -> Option<Bucket> {
    Some(Bucket {
        id: label(Some(raw.id))?,
        name: label(raw.name),
        window: label(raw.window),
        remaining_percent: raw
            .remaining_fraction
            .filter(|value| (0.0..=1.0).contains(value))
            .map(|value| value * 100.0),
        // An unused bucket can have an epoch reset even when its allowance is reported.
        resets_at: raw
            .reset_time
            .and_then(|value| DateTime::parse_from_rfc3339(&value).ok())
            .filter(|time| time.timestamp() > 0)
            .map(|time| time.with_timezone(&Utc)),
    })
}

fn label(value: Option<String>) -> Option<String> {
    let clean = sanitize(&value?).replace(['\n', '\t'], " ");
    let clean = clean.trim();
    (!clean.is_empty()).then(|| clean.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Sanitized envelope from the Antigravity CLI 1.5.22 capture.
    const USAGE: &str = r#"{
        "conversation_id":"",
        "status":"SUCCESS",
        "response":"",
        "command":{"name":"usage","data":{"groups":[
            {"name":"Gemini Models","buckets":[
                {"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly",
                 "remaining_fraction":0.25,"reset_time":"2026-12-08T06:54:52Z",
                 "private_field":"excluded"},
                {"id":"gemini-5h","window":"5h","remaining_fraction":0}
            ]},
            {"name":"Claude and GPT models","buckets":[
                {"id":"3p-5h","window":"5h","remaining_fraction":1,
                 "reset_time":"1970-01-01T00:00:00Z"},
                {"id":"future-pool","window":"20h"}
            ]}
        ]}}
    }"#;

    #[test]
    fn preserves_groups_and_dynamic_windows_without_exporting_extra_fields() {
        let groups = decode(USAGE.as_bytes()).unwrap();
        assert_eq!(groups.len(), 2);
        let buckets = &groups[0].buckets;
        assert_eq!(buckets[0].id, "gemini-weekly");
        assert_eq!(buckets[0].remaining_percent, Some(25.0));
        assert_eq!(
            buckets[0].resets_at.unwrap().to_rfc3339(),
            "2026-12-08T06:54:52+00:00"
        );
        assert_eq!(buckets[1].remaining_percent, Some(0.0));
        assert!(buckets[1].resets_at.is_none());
        let buckets = &groups[1].buckets;
        assert_eq!(buckets[0].remaining_percent, Some(100.0));
        assert!(buckets[0].resets_at.is_none());
        assert_eq!(buckets[1].window.as_deref(), Some("20h"));
        assert!(buckets[1].remaining_percent.is_none());
        assert!(!serde_json::to_string(&groups)
            .unwrap()
            .contains("private_field"));
    }

    #[test]
    fn distinguishes_missing_quota_from_unsupported_payload() {
        assert!(matches!(
            decode(br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[]}}}"#),
            Err(Unavailable::NoQuota)
        ));
        assert!(matches!(
            decode(br#"{"status":"SUCCESS","command":{"name":"usage","data":{}}}"#),
            Err(Unavailable::UnsupportedPayload)
        ));
    }

    #[test]
    fn not_found_and_cancellation_have_separate_outcomes() {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("missing-agy");
        let stop = AtomicBool::new(false);
        assert!(matches!(
            probe(executable.as_os_str(), TIMEOUT, &stop).unwrap(),
            Err(Unavailable::CliMissing)
        ));
        let stop = AtomicBool::new(true);
        let Err(error) = probe(executable.as_os_str(), TIMEOUT, &stop) else {
            panic!("expected cancellation");
        };
        assert!(cancel::is_cancelled(&error));
    }

    #[cfg(unix)]
    #[test]
    fn probes_the_documented_command_and_handles_failures_and_timeouts() {
        use std::{fs, os::unix::fs::PermissionsExt, sync::atomic::Ordering};

        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("agy");
        let write_script = |body: &str| {
            fs::write(&executable, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        };
        let stop = AtomicBool::new(false);
        write_script(&format!(
            "[ \"$#\" = 2 ] && [ \"$1\" = usage ] && [ \"$2\" = --json ] || exit 9\ncat <<'JSON'\n{USAGE}\nJSON"
        ));
        assert!(probe(executable.as_os_str(), TIMEOUT, &stop)
            .unwrap()
            .is_ok());
        for (script, expected) in [
            (
                "echo 'Please sign in to view account usage.' >&2; exit 1",
                Unavailable::SignInRequired,
            ),
            (
                "echo 'Unexpected argument \"usage\".' >&2; exit 1",
                Unavailable::CliUnsupported,
            ),
            (
                "echo 'Network unreachable.' >&2; exit 1",
                Unavailable::CommandFailed,
            ),
            (
                "dd if=/dev/zero bs=1024 count=300 2>/dev/null",
                Unavailable::OutputTooLarge,
            ),
        ] {
            write_script(script);
            assert!(matches!(
                probe(executable.as_os_str(), TIMEOUT, &stop).unwrap(),
                Err(reason) if reason == expected
            ));
        }

        write_script("exec sleep 10");
        assert!(matches!(
            probe(executable.as_os_str(), Duration::from_millis(50), &stop).unwrap(),
            Err(Unavailable::TimedOut)
        ));
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(50));
                stop.store(true, Ordering::Relaxed);
            });
            let Err(error) = probe(executable.as_os_str(), TIMEOUT, &stop) else {
                panic!("expected cancellation");
            };
            assert!(cancel::is_cancelled(&error));
        });
    }
}
