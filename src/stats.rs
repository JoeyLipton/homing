//! Usage counts: clicks, scrolls and window switches per day, and which
//! apps the clicks went to. Only daily totals are kept, in
//! `~/.local/state/homing/stats.json`, and nothing leaves the computer.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Day {
    pub clicks: u32,
    pub scrolls: u32,
    pub windows: u32,
    /// Clicks per app (WM_CLASS).
    pub apps: BTreeMap<String, u32>,
}

impl Day {
    pub fn total(&self) -> u32 {
        self.clicks + self.scrolls + self.windows
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Click,
    Scroll,
    Window,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Stats {
    /// Keyed by local date, "YYYY-MM-DD".
    pub days: BTreeMap<String, Day>,
    #[serde(skip)]
    dirty_since: Option<Instant>,
}

/// Days of history kept.
const KEEP_DAYS: usize = 400;

impl Stats {
    pub fn path() -> PathBuf {
        crate::config::state_home().join("stats.json")
    }

    pub fn load() -> Stats {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn record(&mut self, e: Event, app: &str) {
        self.record_on(&today(), e, app);
    }

    fn record_on(&mut self, date: &str, e: Event, app: &str) {
        let d = self.days.entry(date.to_string()).or_default();
        match e {
            Event::Click => {
                d.clicks += 1;
                if !app.is_empty() {
                    *d.apps.entry(app.to_string()).or_default() += 1;
                }
            }
            Event::Scroll => d.scrolls += 1,
            Event::Window => d.windows += 1,
        }
        while self.days.len() > KEEP_DAYS {
            let first = self.days.keys().next().cloned().unwrap_or_default();
            self.days.remove(&first);
        }
        self.dirty_since.get_or_insert_with(Instant::now);
    }

    /// When the counts should next be written out.
    pub fn save_due(&self) -> Option<Instant> {
        self.dirty_since.map(|t| t + Duration::from_secs(20))
    }

    pub fn save(&mut self) {
        if self.dirty_since.is_none() {
            return;
        }
        let path = Self::path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string(self) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
                self.dirty_since = None;
            }
        }
    }

    pub fn reset(&mut self) {
        self.days.clear();
        self.dirty_since = Some(Instant::now());
        self.save();
    }

    pub fn day(&self, date: &str) -> Day {
        self.days.get(date).cloned().unwrap_or_default()
    }

    /// Days in a row with any use, ending today (or yesterday, so the
    /// streak doesn't look broken first thing in the morning).
    pub fn streak(&self) -> u32 {
        self.streak_from(&today())
    }

    fn streak_from(&self, today: &str) -> u32 {
        let mut d = today.to_string();
        if self.day(&d).total() == 0 {
            d = day_before(&d);
        }
        let mut n = 0;
        while self.day(&d).total() > 0 {
            n += 1;
            d = day_before(&d);
        }
        n
    }

    /// Clicks per app over the last `days` days, most first.
    pub fn top_apps(&self, days: usize) -> Vec<(String, u32)> {
        let mut totals: BTreeMap<String, u32> = BTreeMap::new();
        for d in self.days.values().rev().take(days) {
            for (app, n) in &d.apps {
                *totals.entry(app.clone()).or_default() += n;
            }
        }
        let mut v: Vec<(String, u32)> = totals.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        v
    }

    /// Totals for the last `n` days, oldest first (for the heatmap).
    pub fn recent(&self, n: usize) -> Vec<(String, u32)> {
        let mut out = Vec::with_capacity(n);
        let mut d = today();
        for _ in 0..n {
            out.push((d.clone(), self.day(&d).total()));
            d = day_before(&d);
        }
        out.reverse();
        out
    }

    pub fn all_time(&self) -> Day {
        let mut t = Day::default();
        for d in self.days.values() {
            t.clicks += d.clicks;
            t.scrolls += d.scrolls;
            t.windows += d.windows;
        }
        t
    }

    pub fn summary(&self) -> String {
        let today = self.day(&today());
        let all = self.all_time();
        let line = |d: &Day| {
            format!(
                "{}, {}, {}",
                plural(d.clicks, "click", "clicks"),
                plural(d.scrolls, "scroll", "scrolls"),
                plural(d.windows, "window switch", "window switches")
            )
        };
        let mut s = format!(
            "Today:    {}\nAll time: {}\nStreak:   {}\n",
            line(&today),
            line(&all),
            plural(self.streak(), "day", "days")
        );
        let top = self.top_apps(30);
        if !top.is_empty() {
            s.push_str("Top apps (30 days):\n");
            for (app, n) in top.iter().take(5) {
                s.push_str(&format!("  {app:<20} {n}\n"));
            }
        }
        s
    }
}

pub fn plural(n: u32, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Today's local date as "YYYY-MM-DD".
pub fn today() -> String {
    // SAFETY: time() and localtime_r() with valid pointers.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
    }
}

/// The day before a "YYYY-MM-DD" date.
pub fn day_before(date: &str) -> String {
    let mut parts = date.split('-').map(|p| p.parse::<i32>().unwrap_or(1));
    let (mut y, mut m, mut d) =
        (parts.next().unwrap_or(1970), parts.next().unwrap_or(1), parts.next().unwrap_or(1));
    d -= 1;
    if d == 0 {
        m -= 1;
        if m == 0 {
            m = 12;
            y -= 1;
        }
        d = days_in(y, m);
    }
    format!("{y:04}-{m:02}-{d:02}")
}

fn days_in(y: i32, m: i32) -> i32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        _ => 28,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_go_back() {
        assert_eq!(day_before("2026-03-01"), "2026-02-28");
        assert_eq!(day_before("2024-03-01"), "2024-02-29");
        assert_eq!(day_before("2026-01-01"), "2025-12-31");
        assert_eq!(day_before("2026-11-28"), "2026-11-27");
    }

    #[test]
    fn counts_and_streaks() {
        let mut s = Stats::default();
        s.record_on("2026-11-26", Event::Click, "firefox");
        s.record_on("2026-11-27", Event::Click, "firefox");
        s.record_on("2026-11-27", Event::Click, "Thunar");
        s.record_on("2026-11-28", Event::Scroll, "");
        assert_eq!(s.streak_from("2026-11-28"), 3);
        // Nothing yet today: yesterday's streak still counts.
        assert_eq!(s.streak_from("2026-11-29"), 3);
        assert_eq!(s.streak_from("2026-12-01"), 0);
        assert_eq!(s.top_apps(30)[0], ("firefox".to_string(), 2));
        assert_eq!(s.all_time().clicks, 3);
        assert!(s.save_due().is_some());
    }

    #[test]
    fn today_looks_like_a_date() {
        let t = today();
        assert_eq!(t.len(), 10);
        assert_eq!(&t[4..5], "-");
    }
}
