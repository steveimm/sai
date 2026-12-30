use std::process::Stdio;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use crate::process::exec::Group;
use crate::text::parse_json;

pub struct Process {
    _group: Group,
    _child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    id: u64,
}

impl Process {
    pub async fn start() -> Result<Self> {
        let mut command = Command::new("codex");
        // sai already limits tool results. A second cut can hide the middle of a file, also on replay.
        command
            .args(["app-server", "-c", "tool_output_token_limit=100000"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let (mut child, group) = Group::spawn(&mut command).context("Cannot start codex app-server")?;
        let input = child.stdin.take().context("Codex has no standard input")?;
        let output = BufReader::new(child.stdout.take().context("Codex has no standard output")?).lines();
        let mut process = Self { _group: group, _child: child, input, output, id: 0 };

        let client = json!({ "name": "sai", "version": env!("CARGO_PKG_VERSION") });
        process.call("initialize", json!({ "clientInfo": client, "capabilities": { "experimentalApi": true } })).await?;
        process.send(json!({ "method": "initialized" })).await?;
        Ok(process)
    }

    pub async fn send(&mut self, value: Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(&value)?;
        bytes.push(b'\n');
        self.input.write_all(&bytes).await.context("Cannot write to Codex")
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Result<()> {
        self.id += 1;
        self.send(json!({ "id": self.id, "method": method, "params": params })).await
    }

    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.request(method, params).await?;
        loop {
            let mut reply = self.next().await?;
            if reply["id"] == self.id && reply["method"].is_null() {
                if let Some(error) = reply["error"]["message"].as_str() {
                    bail!("Codex rejected {method}: {error}");
                }
                return Ok(reply["result"].take());
            }
        }
    }

    pub async fn next(&mut self) -> Result<Value> {
        let line = self.output.next_line().await.context("Cannot read from Codex")?.context("Codex ended before it answered.")?;
        parse_json(&line).context("Codex sent invalid JSON")
    }
}
