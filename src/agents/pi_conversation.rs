//! Read Pi's retained message entries in append order, including branches.
//! Only the header is inspected for sessions outside the selection.
use crate::{
    agents::{discover, string, timestamp},
    cancel,
    conversation::{sanitize, Block, BlockKind, Conversation, ConversationFile, Turn},
    model::{AgentKind, SessionKey, Source},
    reader::{Frame, JsonlCursor},
};
use anyhow::{bail, Result};
use chrono::DateTime;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
    sync::atomic::AtomicBool,
};

fn part_text(part: &Value) -> Option<String> {
    match part["type"].as_str()? {
        "text" => part["text"].as_str().map(sanitize),
        "image" => Some("[Image attachment]".into()),
        _ => None,
    }
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => sanitize(text),
        Value::Array(parts) => parts
            .iter()
            .filter_map(part_text)
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

#[derive(Default)]
struct History {
    seen: HashSet<String>,
    blocks: Vec<Block>,
    calls: HashMap<String, usize>,
}

impl History {
    fn push(&mut self, entry: &Value, source: &str, path: &Path, line: u64) {
        if entry["type"] != "message" {
            return;
        }
        let id = string(entry, "id").unwrap_or_else(|| format!("line-{line}"));
        if !self.seen.insert(id.clone()) {
            return;
        }
        let message = &entry["message"];
        let content = &message["content"];
        let block = |index, kind, text| Block {
            id: format!("{}:{index}", sanitize(&id)),
            kind,
            timestamp: timestamp(entry).or_else(|| {
                message["timestamp"]
                    .as_i64()
                    .and_then(DateTime::from_timestamp_millis)
            }),
            text,
            model: message["responseModel"]
                .as_str()
                .or_else(|| message["model"].as_str())
                .map(sanitize),
            mode: None,
            call_id: None,
            tool_name: None,
            output: None,
            status: None,
            duration_ms: None,
            source: source.into(),
            path: path.into(),
            line,
        };
        match message["role"].as_str() {
            Some("user") => {
                let text = content_text(content);
                if !text.is_empty() {
                    self.blocks.push(block(0, BlockKind::User, text));
                }
            }
            Some("assistant") => {
                if let Some(text) = content.as_str() {
                    self.blocks
                        .push(block(0, BlockKind::Assistant, sanitize(text)));
                }
                for (index, part) in content.as_array().into_iter().flatten().enumerate() {
                    if part["type"] == "toolCall" {
                        let args =
                            serde_json::to_string_pretty(&part["arguments"]).unwrap_or_default();
                        let mut tool = block(index, BlockKind::Tool, sanitize(&args));
                        tool.tool_name = part["name"].as_str().map(sanitize);
                        if let Some(call) = part["id"].as_str() {
                            self.calls.insert(call.into(), self.blocks.len());
                            tool.call_id = Some(sanitize(call));
                        }
                        self.blocks.push(tool);
                    } else if let Some(text) = part_text(part) {
                        self.blocks.push(block(index, BlockKind::Assistant, text));
                    }
                }
            }
            Some("toolResult") => {
                let output = content_text(content);
                let call = message["toolCallId"].as_str();
                if let Some(index) = call.and_then(|id| self.calls.remove(id)) {
                    let tool = &mut self.blocks[index];
                    tool.output = Some(output);
                    tool.status = message["isError"]
                        .as_bool()
                        .map(|error| if error { "error" } else { "completed" }.into());
                } else {
                    self.blocks.push(block(
                        0,
                        BlockKind::Notice,
                        format!("Tool result without matching call\n{output}"),
                    ));
                }
            }
            Some("bashExecution") => {
                let mut tool = block(
                    0,
                    BlockKind::Tool,
                    message["command"]
                        .as_str()
                        .map(sanitize)
                        .unwrap_or_default(),
                );
                tool.tool_name = Some("bash".into());
                tool.output = message["output"].as_str().map(sanitize);
                self.blocks.push(tool);
            }
            _ => {}
        }
    }

    fn turns(self) -> Vec<Turn> {
        let mut turns = Vec::new();
        for block in self.blocks {
            if block.kind == BlockKind::User || turns.is_empty() {
                let title = if block.kind == BlockKind::User {
                    block
                        .text
                        .lines()
                        .find(|line| !line.trim().is_empty())
                        .unwrap_or("User")
                } else {
                    "Earlier activity"
                };
                turns.push(Turn {
                    id: block.id.clone(),
                    title: title.to_owned(),
                    timestamp: block.timestamp,
                    blocks: Vec::new(),
                    inherited: false,
                });
            }
            turns.last_mut().unwrap().blocks.push(block);
        }
        turns
    }
}

fn read_file(
    conversation: &mut Conversation,
    history: &mut History,
    source: &str,
    path: &Path,
    stopped: &AtomicBool,
) -> Result<()> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut bytes = Vec::new();
    reader.read_until(b'\n', &mut bytes)?;
    let Ok(header) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(());
    };
    if header["type"] != "session" || header["id"].as_str() != Some(&conversation.session.native_id)
    {
        return Ok(());
    }
    let metadata = reader.get_ref().metadata()?;
    if conversation.project.is_none() {
        conversation.project = header["cwd"].as_str().map(sanitize);
    }
    if !conversation.sources.iter().any(|name| name == source) {
        conversation.sources.push(source.into());
    }
    conversation.files.push(ConversationFile {
        source: source.into(),
        path: path.into(),
        len: metadata.len(),
        modified: metadata.modified().ok().map(Into::into),
    });
    let mut cursor = JsonlCursor {
        line: 1,
        ..Default::default()
    };
    let mut selected = true;
    cursor.consume(reader, stopped, |frame, line| {
        if !selected {
            return;
        }
        let (Frame::Line(bytes) | Frame::MalformedFinal(bytes)) = frame;
        match serde_json::from_slice::<Value>(bytes) {
            Ok(entry) if entry["type"] == "session" => {
                selected = false;
                conversation.warnings.push(sanitize(&format!(
                    "{}:{line}: ignored entries after a second Pi session header",
                    path.display()
                )));
            }
            Ok(entry) => history.push(&entry, source, path, line),
            Err(_) if conversation.warnings.len() < 64 => conversation.warnings.push(sanitize(
                &format!("{}:{line}: malformed Pi entry", path.display()),
            )),
            Err(_) => {}
        }
    })?;
    conversation.pending += usize::from(!cursor.pending.is_empty());
    Ok(())
}

pub(crate) fn load(
    sources: &[Source],
    session: &SessionKey,
    stopped: &AtomicBool,
) -> Result<Conversation> {
    cancel::check(stopped)?;
    if !session.is_main() || session.native_id.is_empty() {
        bail!("Expected a Pi session ID");
    }
    let mut conversation = Conversation {
        session: session.clone(),
        parent: None,
        project: None,
        sources: Vec::new(),
        files: Vec::new(),
        turns: Vec::new(),
        warnings: Vec::new(),
        pending: 0,
    };
    let mut history = History::default();
    for source in sources
        .iter()
        .filter(|source| source.agent == AgentKind::Pi)
    {
        let files = match discover(source, stopped) {
            Ok(files) => files,
            Err(error) if cancel::is_cancelled(&error) => return Err(error),
            Err(error) => {
                conversation.warnings.push(sanitize(&error.to_string()));
                continue;
            }
        };
        for file in files {
            cancel::check(stopped)?;
            if let Err(error) = read_file(
                &mut conversation,
                &mut history,
                &source.name,
                &file.path,
                stopped,
            ) {
                cancel::check(stopped)?;
                if conversation.warnings.len() < 64 {
                    conversation.warnings.push(sanitize(&format!(
                        "Cannot load {}: {error}",
                        file.path.display()
                    )));
                }
            }
        }
    }
    if conversation.files.is_empty() {
        bail!(
            "No retained conversation files found for session {} in the selected sources",
            session.selector()
        );
    }
    conversation.turns = history.turns();
    Ok(conversation)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn groups_repeated_prompts_and_pairs_results_without_exposing_attachments() {
        let entries = [
            json!({"id":"u1","message":{"role":"user","content":[{"type":"text","text":"Run"},{"type":"image","data":"hidden"}]}}),
            json!({"id":"a1","message":{"role":"assistant","content":[{"type":"toolCall","id":"call","name":"read","arguments":{"path":"file"}}]}}),
            json!({"id":"r1","message":{"role":"toolResult","toolCallId":"call","content":[{"type":"text","text":"fail\u{1b}[31med"}],"isError":true}}),
            json!({"id":"u2","message":{"role":"user","content":"Run"}}),
        ];
        let mut history = History::default();
        for _ in 0..2 {
            for (index, entry) in entries.iter().enumerate() {
                let mut entry = entry.clone();
                entry["type"] = json!("message");
                history.push(&entry, "pi", Path::new("pi.jsonl"), index as u64 + 2);
            }
        }
        let turns = history.turns();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].title, "Run");
        assert_eq!(turns[0].blocks[0].text, "Run\n[Image attachment]");
        let tool = &turns[0].blocks[1];
        assert_eq!(tool.output.as_deref(), Some("failed"));
        assert_eq!(tool.status.as_deref(), Some("error"));
        assert_eq!(tool.line, 3);
    }
}
