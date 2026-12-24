use std::sync::Mutex;

use chrono::{DateTime, Local};
use serde_json::Value;

/// How much of a limit of the plan is used up.
#[derive(Debug, Clone, PartialEq)]
pub struct Limit {
    /// For the status line, such as `5h`.
    pub short: String,
    pub name: String,
    pub percent: u64,
    /// When it starts again.
    pub reset: Option<DateTime<Local>>,
}

impl Limit {
    /// Reads what Claude Code says about the usage. Empty without a plan.
    pub fn read(usage: &Value) -> Vec<Limit> {
        let limits = &usage["rate_limits"];
        let list = |key: &str| limits[key].as_array().into_iter().flatten();
        // Claude Code names the limits of single models in one of two ways, or not at all after an answer.
        let models = list("model_scoped").map(|limit| (&limit["display_name"], limit));
        let models = models.chain(list("limits").map(|limit| (&limit["scope"]["model"]["display_name"], limit)));

        let mut found = Vec::from_iter(Limit::of("5h", "Session", &limits["five_hour"]));
        found.extend(Limit::of("7d", "Week", &limits["seven_day"]));
        for (model, limit) in models {
            let Some(model) = model.as_str().filter(|model| found.iter().all(|known| known.short != **model)) else { continue };
            found.extend(Limit::of(model, &format!("Week, {model}"), limit));
        }
        found
    }

    fn of(short: &str, name: &str, limit: &Value) -> Option<Limit> {
        let numbers = ["utilization_precise", "percent_precise", "utilization", "percent"];
        // Rounded down, as in the status line of Claude Code.
        let percent = numbers.iter().find_map(|key| limit[*key].as_f64())? as u64;
        let reset = limit["resets_at"].as_str().and_then(|time| DateTime::parse_from_rfc3339(time).ok()).map(DateTime::from);
        Some(Limit { short: short.into(), name: name.into(), percent, reset })
    }

    /// Whether it has not started again since.
    fn is_current(&self) -> bool {
        self.reset.is_none_or(|reset| reset > Local::now())
    }
}

/// The limits of the plan as last reported.
#[derive(Default)]
pub struct Limits(Mutex<Vec<Limit>>);

impl Limits {
    /// Takes what Claude Code says. After an answer it leaves out the limits of single models, so those stay.
    pub fn update(&self, mut limits: Vec<Limit>) {
        let mut known = self.0.lock().unwrap();
        known.retain(|old| limits.iter().all(|new| new.name != old.name));
        limits.append(&mut known);
        *known = limits;
    }

    /// How much is used up now. A limit that has started again since is left out.
    pub fn current(&self) -> Vec<Limit> {
        self.0.lock().unwrap().iter().filter(|limit| limit.is_current()).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn limits_are_read_in_both_ways_of_claude_code() {
        let time = "2100-01-01T00:00:00+00:00";
        let window = |percent: f64| json!({ "utilization": percent.ceil(), "utilization_precise": percent, "resets_at": time });
        let both = json!({ "five_hour": window(9.7), "seven_day": window(82.1), "seven_day_opus": null });
        let read = |more: Value| -> Vec<String> {
            let mut limits = both.clone();
            limits.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            let limits = Limit::read(&json!({ "rate_limits": limits }));
            assert!(limits.iter().all(Limit::is_current));
            limits.iter().map(|limit| format!("{} {}% {}", limit.short, limit.percent, limit.name)).collect()
        };

        let expected = ["5h 9% Session", "7d 82% Week", "Fable 100% Week, Fable"];
        let scoped = json!({ "model_scoped": [{ "display_name": "Fable", "utilization": 100 }], "limits": null });
        assert_eq!(read(scoped), expected);
        let fable = json!({ "kind": "weekly_scoped", "percent": 100, "scope": { "model": { "display_name": "Fable" } } });
        assert_eq!(read(json!({ "limits": [{ "kind": "session", "percent": 10, "scope": null }, fable] })), expected);
        assert!(Limit::read(&json!({ "rate_limits": null })).is_empty());
    }

    #[test]
    fn limits_stay_until_there_are_new_ones() {
        let limit = |name: &str, percent| Limit { short: name.into(), name: name.into(), percent, reset: None };
        let limits = Limits::default();
        limits.update(vec![limit("Session", 9), limit("Fable", 100)]);
        limits.update(vec![limit("Session", 10)]);
        limits.update(Vec::new());
        assert_eq!(limits.current(), [limit("Session", 10), limit("Fable", 100)]);
        // It starts from 0 again, and how far it is then is not known.
        limits.update(vec![Limit { reset: Some(Local::now()), ..limit("Session", 11) }]);
        assert_eq!(limits.current(), [limit("Fable", 100)]);
    }
}
