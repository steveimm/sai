use std::sync::Mutex;

use chrono::{DateTime, Local, TimeDelta};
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

    /// Whether this report is newer than another one. How much is used up only grows until the limit starts again.
    fn is_newer(&self, other: &Self) -> bool {
        match (self.reset, other.reset) {
            // Two reports can name the same time with another fraction of a second.
            // Of two times, one that has not passed counts, because it can also be that of another account.
            (Some(own), Some(other)) if (own - other).abs() > TimeDelta::minutes(1) => self.is_current(),
            (Some(_), None) => true,
            _ => self.percent > other.percent,
        }
    }
}

/// The limits of the plan as last reported.
#[derive(Default)]
pub struct Limits(Mutex<Vec<Limit>>);

impl Limits {
    /// Takes what Claude Code says. Its server can be minutes behind, so an older report does not count.
    /// After an answer it leaves out the limits of single models, so those stay.
    pub fn update(&self, limits: Vec<Limit>) {
        let mut known = self.0.lock().unwrap();
        let mut others = std::mem::take(&mut *known);
        others.retain(Limit::is_current);
        for new in limits {
            let old = others.iter().position(|old| old.name == new.name).map(|index| others.remove(index));
            known.push(old.filter(|old| !new.is_newer(old)).unwrap_or(new));
        }
        known.append(&mut others);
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

    #[test]
    fn an_older_report_does_not_count() {
        let start = Local::now();
        let limit = |name: &str, percent, minutes: Option<i64>| Limit {
            short: name.into(),
            name: name.into(),
            percent,
            reset: minutes.map(|minutes| start + TimeDelta::minutes(minutes)),
        };
        let week = || limit("Week", 2, Some(9000));
        let limits = Limits::default();
        for ((percent, reset), expected) in [
            // The server does not know yet that the limit has started.
            ((0, None), (0, None)),
            ((0, Some(300)), (0, Some(300))),
            ((0, None), (0, Some(300))),
            ((4, Some(300)), (4, Some(300))),
            ((0, None), (4, Some(300))),
            ((3, Some(300)), (4, Some(300))),
            ((6, Some(300)), (6, Some(300))),
            // The limit has started again, and then comes a report from before that.
            ((1, Some(600)), (1, Some(600))),
            ((90, Some(-5)), (1, Some(600))),
            // The user has changed the account.
            ((0, Some(400)), (0, Some(400))),
        ] {
            limits.update(vec![limit("Session", percent, reset), week()]);
            assert_eq!(limits.current(), [limit("Session", expected.0, expected.1), week()]);
        }
        let same = Limit { reset: Some(start + TimeDelta::minutes(9000) + TimeDelta::milliseconds(300)), ..limit("Week", 1, None) };
        limits.update(vec![limit("Session", 1, Some(400)), same]);
        assert_eq!(limits.current(), [limit("Session", 1, Some(400)), week()]);
    }
}
