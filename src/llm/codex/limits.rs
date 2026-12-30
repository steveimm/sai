use anyhow::{Context, Result};
use chrono::DateTime;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::Process;
use crate::llm::LIST_TIMEOUT;
use crate::llm::limits::Limit;
use crate::text::single_line;

pub async fn limits() -> Result<Vec<Limit>> {
    let ask = async {
        let mut process = Process::start().await?;
        process.call("account/rateLimits/read", json!({})).await
    };
    let report = timeout(LIST_TIMEOUT, ask).await.context("Codex did not report its limits in time.")??;
    Ok(read(&report))
}

/// A request can report several plans. An update has only one of them.
pub fn read(report: &Value) -> Vec<Limit> {
    let mut limits = Vec::new();
    if let Some(plans) = report["rateLimitsByLimitId"].as_object().filter(|plans| !plans.is_empty()) {
        if let Some(plan) = plans.get("codex") {
            add(&mut limits, "codex", plan);
        }
        for (id, plan) in plans {
            if id != "codex" {
                add(&mut limits, id, plan);
            }
        }
    } else {
        let plan = &report["rateLimits"];
        add(&mut limits, plan["limitId"].as_str().unwrap_or("codex"), plan);
    }
    limits
}

fn add(limits: &mut Vec<Limit>, id: &str, plan: &Value) {
    for (key, label) in [("primary", "Primary"), ("secondary", "Secondary")] {
        let window = &plan[key];
        let Some(percent) = window["usedPercent"].as_u64() else { continue };
        let reset = window["resetsAt"].as_i64().and_then(|seconds| DateTime::from_timestamp(seconds, 0)).map(DateTime::from);
        let mut short = match window["windowDurationMins"].as_u64() {
            Some(0) | None => label.into(),
            Some(minutes) if minutes % 1440 == 0 => format!("{}d", minutes / 1440),
            Some(minutes) if minutes % 60 == 0 => format!("{}h", minutes / 60),
            Some(minutes) => format!("{minutes}m"),
        };
        let mut name = match short.as_str() {
            "5h" => "Session".to_string(),
            "7d" => "Week".to_string(),
            _ => short.clone(),
        };
        if id != "codex" {
            let model = single_line(plan["limitName"].as_str().unwrap_or(id));
            name = format!("{name}, {model}");
            short = format!("{model} {short}");
        }
        limits.push(Limit { short, name, percent, reset });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::limits::Limits;

    #[test]
    fn a_single_update_keeps_the_other_windows_and_model_limits() {
        let limits = Limits::default();
        let window = |minutes, used| json!({ "windowDurationMins": minutes, "usedPercent": used, "resetsAt": 4102444800_u64 });
        let report = json!({
            "rateLimits": { "primary": window(300, 1) },
            "rateLimitsByLimitId": {
                "codex": { "primary": window(300, 20), "secondary": window(10080, 5) },
                "other": { "limitName": "Other", "primary": window(90, 10) }
            }
        });
        limits.update(read(&report));
        limits.update(read(&json!({ "rateLimits": { "limitId": "codex", "primary": window(300, 25) } })));
        let current = limits.current();
        let shown: Vec<_> = current.iter().map(|limit| (limit.short.as_str(), limit.percent)).collect();
        assert_eq!(shown, [("5h", 25), ("7d", 5), ("Other 90m", 10)]);
        assert_eq!(current[0].reset.unwrap().timestamp(), 4102444800);
    }
}
