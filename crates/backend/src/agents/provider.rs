//! Headless CLI adapters. Prompts go through a pipe, never through the shell,
//! command-line arguments, a PTY, or a file in the project.
use super::{Member, Provider};
use crate::process::Process;
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use smol::{
    future::{or, try_zip},
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
};
use std::{io::Write, os::unix::process::CommandExt, path::Path, process::Stdio, time::Duration};

const MAX_EVENT: usize = 4 * 1024 * 1024;
const MAX_REPLY: usize = 64 * 1024;
const MAX_ERROR: usize = 2048;

pub(super) struct Reply {
    pub tokens: u64,
    pub cost_usd: Option<f64>,
    pub text: String,
    pub session: Option<String>,
}

#[derive(Default)]
struct Response {
    tokens: u64,
    cost_usd: Option<f64>,
    session: Option<String>,
    answer: String,
    error: Option<String>,
    completed: bool,
}

fn session_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 128
        && text.as_bytes()[0].is_ascii_alphanumeric()
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

impl Response {
    fn event(&mut self, provider: Provider, line: &[u8]) -> Result<Option<&'static str>> {
        // Ignore banner lines from login wrappers. Only a provider's structured
        // final event can complete a turn; tool output never becomes a reply.
        let Ok(data) = serde_json::from_slice::<Value>(line) else {
            return Ok(None);
        };
        let kind = data["type"].as_str().unwrap_or_default();
        let mut progress = None;
        let mut answer = None;
        let mut session = None;
        if matches!(
            (provider, kind),
            (Provider::Codex, "turn.completed") | (Provider::Claude, "result")
        ) {
            let usage = &data["usage"];
            let mut fields = vec!["input_tokens", "output_tokens"];
            // Claude reports cache creation and hits separately. Codex includes cached input.
            if provider == Provider::Claude {
                fields.extend(["cache_creation_input_tokens", "cache_read_input_tokens"]);
            }
            self.tokens = fields
                .iter()
                .filter_map(|k| usage[*k].as_u64())
                .fold(0u64, u64::saturating_add);
            self.cost_usd = data["total_cost_usd"]
                .as_f64()
                .filter(|n| n.is_finite() && *n >= 0.);
        }
        match (provider, kind) {
            (Provider::Codex, "thread.started") => session = data["thread_id"].as_str(),
            (Provider::Codex, "item.started" | "item.completed") => {
                let item = &data["item"];
                match item["type"].as_str().unwrap_or_default() {
                    "agent_message" if kind == "item.completed" => answer = item["text"].as_str(),
                    "command_execution" => progress = Some("Running a command"),
                    "file_change" => progress = Some("Updating files"),
                    "mcp_tool_call" => progress = Some("Using a tool"),
                    "web_search" => progress = Some("Searching"),
                    _ => {}
                }
            }
            (Provider::Codex, "turn.completed") => {
                self.completed = true;
                self.error = None;
            }
            (Provider::Codex, "turn.failed" | "error") => {
                let reason = data["error"]["message"]
                    .as_str()
                    .or_else(|| data["message"].as_str());
                self.error = Some(reason.unwrap_or("The Codex turn failed").to_owned());
            }
            (Provider::Claude, "system") => session = data["session_id"].as_str(),
            (Provider::Claude, "assistant") => {
                if let Some(parts) = data["message"]["content"].as_array() {
                    for part in parts {
                        if part["type"] == "tool_use" {
                            progress = Some(match part["name"].as_str().unwrap_or_default() {
                                "Read" => "Reading files",
                                "Glob" | "Grep" => "Searching files",
                                "Write" | "Edit" => "Updating files",
                                _ => "Using a tool",
                            });
                        }
                    }
                }
            }
            (Provider::Claude, "result") => {
                session = data["session_id"].as_str();
                if data["is_error"] == true
                    || data["subtype"].as_str().is_some_and(|s| s != "success")
                {
                    self.error = Some(
                        data["result"]
                            .as_str()
                            .or_else(|| data["errors"][0].as_str())
                            .unwrap_or("The Claude Code turn failed")
                            .to_owned(),
                    );
                } else {
                    self.completed = true;
                    if data["structured_output"].is_object() {
                        self.answer = data["structured_output"].to_string();
                    } else {
                        answer = data["result"].as_str();
                    }
                }
            }
            _ => {}
        }
        if let Some(id) = session.filter(|s| session_id(s)) {
            self.session = Some(id.to_owned());
        }
        if let Some(text) = answer {
            self.answer = text.trim().to_owned();
        }
        ensure!(
            self.answer.len() <= MAX_REPLY,
            "Agent reply exceeded 64 KiB"
        );
        Ok(progress)
    }

    fn finish(self, ok: bool, stderr: &str) -> Result<Reply> {
        if let Some(error) = self.error {
            bail!("{}", concise(&error));
        }
        if !ok || !self.completed || self.answer.trim().is_empty() {
            let detail = concise(stderr);
            if detail.is_empty() {
                bail!("No completed reply. Check the CLI sign-in and project permissions.");
            }
            bail!("{detail}");
        }
        Ok(Reply {
            tokens: self.tokens,
            cost_usd: self.cost_usd,
            text: self.answer,
            session: self.session,
        })
    }
}

fn concise(text: &str) -> String {
    text.lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect()
}

fn command(
    node: &Member,
    root: &Path,
    edits: bool,
    schema: Option<&Value>,
) -> Result<(std::process::Command, Option<tempfile::NamedTempFile>)> {
    let mut cmd = std::process::Command::new(node.provider.require()?);
    cmd.current_dir(root)
        .process_group(0)
        .env("MULTI_TERM_PANE", node.pane.to_string())
        .env("MULTI_TERM_MEMBER", node.number.to_string())
        .env("NO_COLOR", "1")
        // Members report through their CLI's protocol and never drive a session.
        .env_remove("ACID_UI_SOCKET")
        .env_remove("ACID_BIN");
    if let Some(id) = &node.session {
        ensure!(session_id(id), "Invalid saved conversation ID");
    }
    let mut temp = None;
    match node.provider {
        Provider::Codex => {
            cmd.args([
                "exec",
                "--no-subagents",
                "--sandbox",
                if edits {
                    "workspace-write"
                } else {
                    "read-only"
                },
            ]);
            if node.session.is_some() {
                cmd.arg("resume");
            }
            cmd.args(["--json", "--skip-git-repo-check"]);
            if let Some(schema) = schema {
                let mut file = tempfile::NamedTempFile::new()?;
                file.write_all(schema.to_string().as_bytes())?;
                cmd.arg("--output-schema").arg(file.path());
                temp = Some(file);
            }
            if let Some(id) = &node.session {
                cmd.arg(id);
            }
            cmd.arg("-");
        }
        Provider::Claude => {
            cmd.args([
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--restricted",
                "--strict-mcp-config",
                "--permission-mode",
                if edits { "acceptEdits" } else { "dontAsk" },
                "--tools",
                if edits {
                    "Read,Glob,Grep,Edit,Write"
                } else {
                    "Read,Glob,Grep"
                },
            ]);
            if let Some(schema) = schema {
                cmd.arg("--json-schema").arg(schema.to_string());
            }
            if let Some(id) = &node.session {
                cmd.arg("--resume").arg(id);
            }
        }
        _ => bail!("{} supports interactive tabs only", node.provider.label()),
    }
    Ok((cmd, temp))
}

async fn events(
    mut output: impl AsyncRead + Unpin,
    provider: Provider,
    mut progress: impl FnMut(&'static str),
) -> Result<Response> {
    let mut reply = Response::default();
    let mut buffer = [0; 8192];
    let mut line = Vec::new();
    loop {
        let bytes = output.read(&mut buffer).await?;
        for part in buffer[..bytes].split_inclusive(|c| *c == b'\n') {
            ensure!(
                line.len() + part.len() <= MAX_EVENT,
                "Agent event exceeded 4 MiB"
            );
            line.extend_from_slice(part);
            if line.ends_with(b"\n") {
                if let Some(message) = reply.event(provider, &line)? {
                    progress(message);
                }
                line.clear();
            }
        }
        if bytes == 0 {
            if !line.is_empty() {
                reply.event(provider, &line)?;
            }
            return Ok(reply);
        }
    }
}

async fn diagnostics(mut stderr: impl AsyncRead + Unpin) -> Result<String> {
    let mut tail = vec![];
    let mut buf = [0; 4096];
    loop {
        let n = stderr.read(&mut buf).await?;
        if n == 0 {
            return Ok(String::from_utf8_lossy(&tail).into_owned());
        }
        tail.extend_from_slice(&buf[..n]);
        if tail.len() > MAX_ERROR {
            tail.drain(..tail.len() - MAX_ERROR);
        }
    }
}

pub(super) async fn ask(
    node: &Member,
    root: &Path,
    edits: bool,
    minutes: u32,
    prompt: &str,
    schema: Option<&Value>,
    progress: impl FnMut(&'static str),
) -> Result<Reply> {
    let (cmd, _schema) = command(node, root, edits, schema)?;
    let mut child = Process(
        // The async wrapper tracks which streams were explicitly configured.
        // Set them *after* conversion so spawn cannot inherit the GUI's stdin.
        Command::from(cmd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("Could not start {}", node.provider.label()))?,
    );
    let mut stdin = child.0.stdin.take().context("Missing agent input pipe")?;
    let stdout = child.0.stdout.take().context("Missing agent output pipe")?;
    let stderr = child.0.stderr.take().context("Missing agent error pipe")?;
    let input = async move {
        let result = stdin.write_all(prompt.as_bytes()).await;
        drop(stdin);
        // Prefer a structured sign-in or CLI error over a broken pipe.
        Ok::<_, anyhow::Error>(result)
    };
    let turn = async {
        let (written, (output, diagnostic)) = try_zip(
            input,
            try_zip(events(stdout, node.provider, progress), diagnostics(stderr)),
        )
        .await?;
        let status = child.0.status().await?;
        let reply = output.finish(status.success(), &diagnostic)?;
        written?;
        Ok(reply)
    };
    or(turn, async {
        smol::Timer::after(Duration::from_secs(u64::from(minutes) * 60)).await;
        bail!("This turn exceeded {minutes} minutes. Send a follow-up to continue.")
    })
    .await
}
