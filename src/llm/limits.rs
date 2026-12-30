use std::sync::Mutex;

use chrono::{DateTime, Local, TimeDelta};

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
    /// Whether it has not started again since.
    pub(super) fn is_current(&self) -> bool {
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
    /// A server can be minutes behind, so an older report does not count.
    /// An answer can leave out limits of single models, so those stay.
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
    use super::*;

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
