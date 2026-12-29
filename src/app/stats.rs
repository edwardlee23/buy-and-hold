//! Contents of the statistics window: total hours over a period, the most played games, the
//! finished ones and the achievements unlocked, and which calendar years can be chosen. The bar
//! texts are shared with the details panel.

use std::collections::BTreeSet;

use chrono::{Datelike, NaiveDate};
use serde::Serialize;

use super::App;
use super::data::now_secs;
use super::format::format_recent;
use crate::days::{FIRST_DAY, day_start, local_day};
use crate::history::{self, Period, PlayStats, Recent, Unit, YearPlay, year_of};
use crate::model::cmp_names;
use crate::steam::achievements::Progress;
use crate::t;

/// How many of the most played games are listed, and of those with the most achievements.
const TOP_GAMES: usize = 10;

/// One bar of the chart.
#[derive(Debug, PartialEq, Serialize)]
pub struct Bar {
    /// The full date (YYYY-MM-DD), the month, or the first and last dates.
    label: String,
    /// The short date used on the chart.
    short: String,
    /// Its height: minutes, or a number of achievements.
    value: u32,
    text: String,
}

impl Bar {
    pub(super) fn new(bar: history::Bar, unit: Unit) -> Self {
        let history::Bar { first, last, gain } = bar;
        let text = format_recent(gain.minutes, gain.earlier);
        Self::dated(first, last, unit, gain.minutes, text)
    }

    fn dated(first: NaiveDate, last: NaiveDate, unit: Unit, value: u32, text: String) -> Self {
        let range = |text: fn(NaiveDate) -> String| match first == last {
            true => text(first),
            false => t!("date.range", first = text(first), last = text(last)),
        };
        let part = |format: &str| first.format(format).to_string();
        // The first and last months and years may be partial; then the dates are written out.
        let to_the_end = unit.last_day(first) == last;
        Self {
            label: match unit {
                Unit::Month if first.day() == 1 && to_the_end => {
                    t!("date.month", year = part("%Y"), month = part("%m"))
                }
                Unit::Year if first.ordinal() == 1 && to_the_end => part("%Y"),
                _ => range(|d| d.to_string()),
            },
            short: match unit {
                Unit::Month => t!("date.month_short", year = part("%Y"), month = part("%m")),
                Unit::Year => part("%Y"),
                Unit::Day | Unit::Week => range(|d| {
                    t!(
                        "date.day_short",
                        month = d.format("%m"),
                        day = d.format("%d")
                    )
                }),
            },
            value,
            text,
        }
    }
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Game {
    id: u32,
    name: String,
    /// What the list is sorted by: minutes, or a number of achievements.
    value: u32,
    text: String,
}

/// A game finished in the period.
#[derive(Debug, PartialEq, Serialize)]
pub struct Finished {
    pub(crate) id: u32,
    pub(crate) name: String,
    /// YYYY-MM-DD.
    pub(crate) date: String,
}

/// One bar of the achievements: how many were unlocked from first to last (inclusive).
#[derive(Debug, PartialEq)]
pub(crate) struct UnlockBar {
    pub first: NaiveDate,
    pub last: NaiveDate,
    pub count: u32,
}

/// The achievements unlocked in a period.
#[derive(Debug, PartialEq)]
pub(crate) struct Unlocks {
    pub unit: Unit,
    pub bars: Vec<UnlockBar>,
    /// (appid, how many), most first, without games that have none in the period.
    pub games: Vec<(u32, u32)>,
    /// How many unlocked achievements of all games have no date that can be right. They are in no
    /// period.
    pub undated: u32,
    /// The earliest day of all, in the period or not.
    pub since: Option<NaiveDate>,
}

/// The first second after a day.
fn day_end(day: NaiveDate) -> i64 {
    day_start(day.succ_opt().unwrap_or(day))
}

/// How many of the times, the earliest first, are from the second `from` to before `to`.
fn between(times: &[u32], from: i64, to: i64) -> u32 {
    let before = |end: i64| times.partition_point(|&at| i64::from(at) < end);
    let count = before(to).saturating_sub(before(from));
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// The day of the first achievement of all.
fn first_unlock(known: &[(u32, &Progress)], today: NaiveDate) -> Option<NaiveDate> {
    let first = known.iter().filter_map(|game| game.1.times.first()).min()?;
    Some(local_day((*first).into())).filter(|day| *day <= today)
}

/// The achievements unlocked in a period, by what is known of each game; None when nothing is
/// known of any, which does not mean that none were unlocked. Unlike the play time, a period is not
/// cut to when recording started: Steam's dates are from when the games were played.
///
/// The bars are turned into seconds, not the many times into days, which takes far longer.
fn unlocks_in(known: &[(u32, &Progress)], period: Period, today: NaiveDate) -> Option<Unlocks> {
    if known.is_empty() {
        return None;
    }
    let since = first_unlock(known, today);
    let first = period.first_day(today).or(since).unwrap_or(today);
    let (unit, bars) = history::empty_bars(period, first, today);
    let mut bars: Vec<_> = (bars.into_iter())
        .map(|history::Bar { first, last, .. }| {
            let count = 0;
            let bar = UnlockBar { first, last, count };
            (day_start(first), day_end(last), bar)
        })
        .collect();
    // What is later than today is from a wrong clock, and no date either.
    let end = day_end(today);
    let mut undated = 0;
    let mut games = Vec::new();
    for (appid, progress) in known {
        let mut unlocked = 0;
        for (from, to, bar) in &mut bars {
            let count = between(&progress.times, *from, *to);
            bar.count += count;
            unlocked += count;
        }
        if unlocked > 0 {
            games.push((*appid, unlocked));
        }
        let dated = between(&progress.times, 0, end);
        undated += progress.done.unlocked.saturating_sub(dated);
    }
    games.sort_by_key(|&(appid, count)| (std::cmp::Reverse(count), appid));
    Some(Unlocks {
        unit,
        bars: bars.into_iter().map(|bar| bar.2).collect(),
        games,
        undated,
        since,
    })
}

/// The calendar years with an unlocked achievement.
fn unlock_years(known: &[(u32, &Progress)], today: NaiveDate) -> Vec<u16> {
    let Some(first) = first_unlock(known, today) else {
        return Vec::new();
    };
    let any = |year: &u16| {
        let period = Period::Calendar(*year);
        let from = day_start(period.first_day(today).unwrap_or(today));
        let to = day_end(period.last_day(today));
        known
            .iter()
            .any(|game| between(&game.1.times, from, to) > 0)
    };
    (first.year()..=today.year())
        .filter_map(|year| year.try_into().ok())
        .filter(any)
        .collect()
}

/// The section of the achievements.
#[derive(Debug, PartialEq, Serialize)]
pub struct AchievementStats {
    /// How many were unlocked in how many games, or why that is not told.
    summary: String,
    /// What the numbers leave out, in sentences.
    notes: Vec<String>,
    unit: Unit,
    bars: Vec<Bar>,
    games: Vec<Game>,
}

/// Matches Stats in web/src/types.ts.
#[derive(Debug, PartialEq, Serialize)]
pub struct Stats {
    /// The day recording started; None when there is no record yet.
    since: Option<String>,
    /// Whether any day of the period was recorded. Without one the total says nothing, and is not
    /// shown.
    recorded: bool,
    total: String,
    /// Some hours may be from before this period.
    earlier: bool,
    /// How long one bar is; the front end has the words.
    unit: Unit,
    bars: Vec<Bar>,
    games: Vec<Game>,
    /// The latest first.
    finished: Vec<Finished>,
    achievements: AchievementStats,
    /// More about a calendar year, in sentences; empty for the other periods.
    facts: Vec<String>,
    /// The calendar years with play time, a finished game or an unlocked achievement, and the
    /// current one; the latest first.
    years: Vec<u16>,
}

/// What is told of a calendar year besides its total.
fn facts(year: &YearPlay, before: u16) -> Vec<String> {
    let mut facts = Vec::new();
    if year.played > 0 {
        facts.push(t!("stats.year.played", count = year.played));
        if let Some(games) = year.first_time {
            facts.push(t!("stats.year.first_time", games = games));
        }
    }
    if let Some(total) = year.before {
        let time = format_recent(total.minutes, total.earlier);
        facts.push(t!("stats.year.before", year = before, time = time));
    }
    facts
}

impl App {
    pub fn stats(&self, period: Period) -> Stats {
        self.stats_on(period, local_day(now_secs()))
    }

    fn stats_on(&self, period: Period, today: NaiveDate) -> Stats {
        let finished = self.finished_on(period, today);
        let known: Vec<_> = self.all_progress().collect();
        let achievements = self.achievement_stats(unlocks_in(&known, period, today));
        let years = self.years(today, &known);
        let Some(log) = self.play_log() else {
            return Stats {
                since: None,
                recorded: false,
                total: format_recent(0, false),
                earlier: false,
                unit: Unit::Day,
                bars: Vec::new(),
                games: Vec::new(),
                finished,
                achievements,
                facts: Vec::new(),
                years,
            };
        };
        let stats = log.stats(period, today);
        let facts = match (period, log.year(period, &stats, today)) {
            (Period::Calendar(year), Some(told)) => facts(&told, year - 1),
            _ => Vec::new(),
        };
        let PlayStats { unit, bars, games } = stats;
        let total = Recent::sum(games.iter().map(|g| g.1));
        Stats {
            since: log.since().map(|d| d.to_string()),
            recorded: !bars.is_empty(),
            total: format_recent(total.minutes, total.earlier),
            earlier: total.earlier,
            unit,
            bars: bars.into_iter().map(|b| Bar::new(b, unit)).collect(),
            games: games
                .into_iter()
                .take(TOP_GAMES)
                .map(|(id, r)| Game {
                    id,
                    // It may not be in the current list, so a row is built again to get the name.
                    name: self.build_row(id, now_secs()).0.name,
                    value: r.minutes,
                    text: format_recent(r.minutes, r.earlier),
                })
                .collect(),
            finished,
            achievements,
            facts,
            years,
        }
    }

    /// The achievements of the current account unlocked in a period; None when those of no game are
    /// known.
    pub(crate) fn unlocks(&self, period: Period) -> Option<Unlocks> {
        let known: Vec<_> = self.all_progress().collect();
        unlocks_in(&known, period, local_day(now_secs()))
    }

    fn achievement_stats(&self, unlocks: Option<Unlocks>) -> AchievementStats {
        let Some(unlocks) = unlocks else {
            return AchievementStats {
                summary: t!("stats.achievements.unknown"),
                notes: Vec::new(),
                unit: Unit::Day,
                bars: Vec::new(),
                games: Vec::new(),
            };
        };
        let Unlocks {
            unit,
            bars,
            games,
            undated,
            since,
        } = unlocks;
        let text = |count: u32| t!("stats.achievements.count", count = count);
        let summary = if games.is_empty() {
            t!("stats.achievements.none")
        } else {
            let unlocked: u32 = games.iter().map(|game| game.1).sum();
            t!(
                "stats.achievements.unlocked",
                unlocked = unlocked,
                count = games.len()
            )
        };
        let since = since.map(|day| t!("stats.achievements.first", date = day));
        let undated = (undated > 0).then(|| t!("stats.achievements.undated", count = undated));
        let more = t!("stats.achievements.more");
        AchievementStats {
            summary,
            notes: since.into_iter().chain(undated).chain([more]).collect(),
            unit,
            bars: (bars.into_iter())
                .map(|b| Bar::dated(b.first, b.last, unit, b.count, text(b.count)))
                .collect(),
            games: (games.into_iter().take(TOP_GAMES))
                .map(|(id, count)| Game {
                    id,
                    name: self.game_name(id),
                    value: count,
                    text: text(count),
                })
                .collect(),
        }
    }

    fn years(&self, today: NaiveDate, known: &[(u32, &Progress)]) -> Vec<u16> {
        let played = self.play_log().map(|log| log.years(today));
        let finished = (self.finish_days())
            .map(|(_, day)| day)
            .filter(|day| *day <= today);
        let years: BTreeSet<u16> = (finished.chain([today]).filter_map(year_of))
            .chain(unlock_years(known, today))
            .chain(played.into_iter().flatten())
            .collect();
        years.into_iter().rev().collect()
    }

    /// The games of the current account with a day they were finished.
    fn finish_days(&self) -> impl Iterator<Item = (u32, NaiveDate)> {
        let notes = self.notes.value().into_iter().flatten();
        notes.filter_map(|(id, note)| Some((*id, note.finished_day()?)))
    }

    /// The games of the current account finished in a period: the latest first, and by name on the
    /// same day. The period is not cut to when recording started, as the play time
    /// is: the days are the user's own.
    pub(crate) fn finished(&self, period: Period) -> Vec<Finished> {
        self.finished_on(period, local_day(now_secs()))
    }

    fn finished_on(&self, period: Period, today: NaiveDate) -> Vec<Finished> {
        let first = period.first_day(today).unwrap_or(FIRST_DAY);
        let last = period.last_day(today);
        let mut finished: Vec<Finished> = (self.finish_days())
            .filter(|(_, day)| (first..=last).contains(day))
            .map(|(id, day)| Finished {
                id,
                name: self.game_name(id),
                date: day.to_string(),
            })
            .collect();
        finished.sort_by(|a, b| {
            (b.date.cmp(&a.date))
                .then_with(|| cmp_names(&a.name, &b.name))
                .then(a.id.cmp(&b.id))
        });
        finished
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use chrono::Days;

    use super::super::test_app::app;
    use super::*;
    use crate::history::{Period, PlaySource, Total};
    use crate::i18n::{Lang, with_lang};
    use crate::model::{NoteStatus, SortField};
    use crate::state::Source;
    use crate::steam::SteamError;
    use crate::steam::loader::{LoadKind, LocalLoad};
    use crate::steam::localconfig::LocalPlay;

    /// A game read before.
    fn total(appid: u32, minutes: u32) -> [Total; 1] {
        [Total {
            appid,
            minutes,
            last_played: None,
        }]
    }

    /// The play data read: (appid, total minutes, last played).
    fn load(app: &App, plays: Result<Vec<(u32, u32, Option<i64>)>, SteamError>) -> LocalLoad {
        let play = |(appid, playtime_min, last_played)| {
            let play = LocalPlay {
                playtime_min,
                last_played,
            };
            (appid, play)
        };
        LocalLoad {
            generation: app.load_gen,
            kind: LoadKind::Reload,
            collections: Ok(app.cols().to_vec()),
            local: plays.map(|p| p.into_iter().map(play).collect()),
            installed: Ok(Default::default()),
            app_meta: None,
            achievements: None,
            unread_manifests: Default::default(),
            repeated: [false; 3],
        }
    }

    fn read(app: &mut App, minutes: Result<u32, SteamError>) {
        app.apply_load(load(app, minutes.map(|m| vec![(1, m, None)])));
    }

    #[test]
    fn reading_steam_files_records_playtime_and_fills_column() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            assert_eq!(app.stats(Period::Days30).since, None);
            let today = local_day(now_secs());
            let before = today.checked_sub_days(Days::new(3)).unwrap();
            app.history
                .record_play(1, PlaySource::Local, total(1, 60), before);
            read(&mut app, Ok(150));
            assert_eq!(app.rows[0].recent_min, Some(90));
            assert_eq!(app.rows[1].recent_min, None, "no record of this game");
            let rows = serde_json::to_value(app.table()).unwrap();
            assert_eq!(
                (&rows[0]["c"][8], &rows[1]["c"][8]),
                (&"1.5 小時".into(), &"無資料".into()) // cjk-ok: zh-TW wording
            );

            // A failed read keeps the last data and is not a new record.
            read(
                &mut app,
                Err(SteamError::Io("x".into(), std::io::Error::other("locked"))),
            );
            let stats = app.stats(Period::Days30);
            assert_eq!(stats.since, Some(before.to_string()));
            assert_eq!(stats.total, "1.5 小時"); // cjk-ok: zh-TW wording
            assert_eq!((stats.bars.len(), stats.bars[29].value), (30, 90));
            assert_eq!(stats.games.len(), 1);
            assert_eq!(
                (stats.games[0].id, stats.games[0].name.as_str()),
                (1, "App 1")
            );

            app.settings.sort = vec![super::super::columns::default_key(SortField::Recent)];
            app.resort();
            assert_eq!(app.rows[0].appid, 1, "no data sorts last");
            app.settings.sort[0].descending = false;
            app.resort();
            assert_eq!(app.rows[0].appid, 1, "last when ascending too");
        });
    }

    #[test]
    fn newly_bought_game_counts_from_zero() {
        let now = now_secs();
        let today = local_day(now);
        let recent = |last_played, earlier: Option<u64>| {
            let (mut app, _jobs, _ev) = app();
            if let Some(days) = earlier {
                let day = today.checked_sub_days(Days::new(days)).unwrap();
                app.history
                    .record_play(1, PlaySource::Local, total(2, 60), day);
            }
            let plays = [(1, 600, last_played), (2, 60, None)];
            app.apply_load(load(&app, Ok(plays.into_iter().collect())));
            (app.rows[0].recent_min, app.rows[1].recent_min)
        };
        let day_secs = 86_400;
        assert_eq!(recent(Some(now), Some(3)), (Some(600), Some(0)));
        assert_eq!(
            recent(Some(now), None),
            (Some(0), Some(0)),
            "the first record of this source: when it was played is unknown"
        );
        assert_eq!(
            recent(Some(now - 40 * day_secs), Some(3)),
            (Some(0), Some(0)),
            "played before and only just appeared (unhidden, say)"
        );
        assert_eq!(recent(None, Some(3)), (Some(0), Some(0)));
    }

    /// Every day listed by days_ago was read, each time 60 minutes more, and today 5000 minutes were read.
    fn read_on(days_ago: impl Iterator<Item = u64>) -> App {
        let (mut app, _jobs, _ev) = app();
        let today = local_day(now_secs());
        for (minutes, days) in (100..).step_by(60).zip(days_ago) {
            let day = today.checked_sub_days(Days::new(days)).unwrap();
            app.history
                .record_play(1, PlaySource::Local, total(1, minutes), day);
        }
        read(&mut app, Ok(5000));
        app
    }

    #[test]
    fn gain_that_may_predate_the_window_is_marked() {
        with_lang(Lang::ZhTw, || {
            let recent = |app: &App| {
                let rows = serde_json::to_value(app.table()).unwrap();
                rows[0]["c"][8].as_str().unwrap().to_string()
            };
            let app = read_on([76].into_iter());
            assert_eq!(recent(&app), "81.7 小時（含更早）"); // cjk-ok: zh-TW wording
            let stats = serde_json::to_value(app.stats(Period::Days30)).unwrap();
            assert_eq!(stats["earlier"], true);
            assert_eq!(stats["total"], "81.7 小時（含更早）"); // cjk-ok: zh-TW wording
            assert_eq!(stats["bars"][29]["text"], "81.7 小時（含更早）"); // cjk-ok: zh-TW wording
            assert_eq!(stats["bars"][28]["text"], "沒玩"); // cjk-ok: zh-TW wording
            assert_eq!(stats["games"][0]["text"], "81.7 小時（含更早）"); // cjk-ok: zh-TW wording
            let hints = serde_json::to_string(&app.ui()).unwrap();
            assert!(hints.contains("「含更早」：隔了很久才讀取"), "欄標題的提示"); // cjk-ok: zh-TW wording

            // The program opened every day, or every few days but within 30 days: no mark.
            for app in [read_on((1..=76).rev()), read_on([40, 30, 5].into_iter())] {
                assert!(!recent(&app).contains("含更早")); // cjk-ok: zh-TW wording
                let stats = serde_json::to_value(app.stats(Period::Days30)).unwrap();
                assert_eq!(stats["earlier"], false);
                assert!(!stats.to_string().contains("含更早")); // cjk-ok: zh-TW wording
                assert!(!serde_json::to_string(&app.ui()).unwrap().contains("含更早")); // cjk-ok: zh-TW wording
            }
            // The day 30 days ago was not read, so the first gain read after it may be from before.
            assert!(recent(&read_on([40, 29].into_iter())).contains("含更早")); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn rows_are_rebuilt_when_the_day_changes() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            let today = local_day(now_secs());
            let ago = |days| today.checked_sub_days(Days::new(days)).unwrap();
            // 90 minutes played on the day 30 days ago: yesterday it was in the last 30 days, today it is not.
            for (minutes, days) in [(60, 31), (150, 30)] {
                app.history
                    .record_play(1, PlaySource::Local, total(1, minutes), ago(days));
            }
            read(&mut app, Ok(150));
            // Use the rows built yesterday.
            app.today = ago(1);
            app.rows = vec![app.build_row(1, now_secs() - 86_400).0];
            assert_eq!(app.rows[0].recent_min, Some(90));
            read(&mut app, Ok(150));
            assert_eq!(
                app.rows[0].recent_min,
                Some(90),
                "unchanged data is not rebuilt"
            );
            app.take_changes();
            app.tick();
            assert_eq!(app.rows[0].recent_min, Some(0));
            assert_eq!(app.stats(Period::Days30).total, "沒玩"); // cjk-ok: zh-TW wording
            assert_eq!(app.take_changes(), Some(true));
            app.tick();
            assert_eq!(
                app.take_changes(),
                None,
                "no second rebuild on the same day"
            );
        });
    }

    #[test]
    fn unchanged_files_count_as_read_when_the_day_changes() {
        let today = local_day(now_secs());
        for (failed, since) in [(false, Some(today.to_string())), (true, None)] {
            let (mut app, _jobs, _ev) = app();
            let play = LocalPlay {
                playtime_min: 100,
                last_played: None,
            };
            app.local = Source::Ready(HashMap::from([(1, play)]));
            if failed {
                // What is in hand is older data.
                app.local.apply(Err("locked"));
            }
            app.today = today.pred_opt().unwrap();
            app.tick();
            assert_eq!(app.stats(Period::Days30).since, since);
        }
    }

    #[test]
    fn total_counts_every_game_but_only_the_top_ones_are_listed() {
        let (mut app, _jobs, _ev) = app();
        let today = local_day(now_secs());
        let games = |gain: fn(u32) -> u32| (1..=12).flat_map(move |id| total(id, gain(id)));
        let before = today.pred_opt().unwrap();
        app.history
            .record_play(1, PlaySource::Local, games(|_| 0), before);
        app.history
            .record_play(1, PlaySource::Local, games(|id| id * 10), today);
        let stats = app.stats(Period::Days30);
        assert_eq!(stats.total, format_recent(780, false), "all 12 games count");
        let ids: Vec<u32> = stats.games.iter().map(|g| g.id).collect();
        assert_eq!(ids, [12, 11, 10, 9, 8, 7, 6, 5, 4, 3]);
    }

    #[test]
    fn bars_are_labelled_with_their_dates() {
        with_lang(Lang::ZhTw, || {
            let day = |s: &str| s.parse::<NaiveDate>().unwrap();
            for (unit, first, last, label, short) in [
                (Unit::Day, "2026-12-16", "2026-12-16", "2026-12-16", "12/16"),
                (
                    Unit::Week,
                    "2026-12-28",
                    "2027-01-03",
                    "2026-12-28～2027-01-03", // cjk-ok: zh-TW wording
                    "12/28～01/03",           // cjk-ok: zh-TW wording
                ),
                (
                    Unit::Week,
                    "2026-12-14",
                    "2026-12-14",
                    "2026-12-14",
                    "12/14",
                ),
                (
                    Unit::Month,
                    "2026-12-01",
                    "2026-12-31",
                    "2026-12",
                    "2026/12",
                ),
                (
                    Unit::Month,
                    "2025-12-17",
                    "2025-12-31",
                    "2025-12-17～2025-12-31", // cjk-ok: zh-TW wording
                    "2025/12",
                ),
                (
                    Unit::Month,
                    "2026-12-01",
                    "2026-12-16",
                    "2026-12-01～2026-12-16", // cjk-ok: zh-TW wording
                    "2026/12",
                ),
            ] {
                let gain = Recent {
                    minutes: 90,
                    earlier: true,
                };
                let (first, last) = (day(first), day(last));
                let bar = Bar::new(history::Bar { first, last, gain }, unit);
                assert_eq!((bar.label.as_str(), bar.short.as_str()), (label, short));
                assert_eq!(bar.text, "1.5 小時（含更早）"); // cjk-ok: zh-TW wording
            }
        });
    }

    #[test]
    fn stats_follow_the_period() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            let today = local_day(now_secs());
            for (minutes, days) in [(0, 75), (120, 60), (150, 1)] {
                let day = today.checked_sub_days(Days::new(days)).unwrap();
                app.history
                    .record_play(1, PlaySource::Local, total(1, minutes), day);
            }
            let since = app.play_log().unwrap().since().unwrap();
            for (period, text) in [
                ("days30", "0.5 小時"), // cjk-ok: zh-TW wording
                ("days90", "2.5 小時"), // cjk-ok: zh-TW wording
            ] {
                let s = app.stats(serde_json::from_str(&format!("{period:?}")).unwrap());
                assert_eq!(s.total.replace("（含更早）", ""), text, "{period}"); // cjk-ok: zh-TW wording
                assert_eq!(s.games[0].text, s.total);
                assert_eq!(
                    s.since,
                    Some(since.to_string()),
                    "does not change with the period"
                );
            }
            let units = [Period::Days30, Period::Days90].map(|p| app.stats(p).unit);
            assert_eq!(units, [Unit::Day, Unit::Week]);
        });
    }

    /// The first and the last day count. The days are the user's own, so they count from before
    /// play time was recorded too, and without any record of it.
    #[test]
    fn finished_games_are_listed_by_period() {
        let (mut app, _jobs, _ev) = app();
        let today = local_day(now_secs());
        let ago = |days| today.checked_sub_days(Days::new(days)).unwrap();
        let note = |status, finished_on| crate::notes::Note {
            status: Some(status),
            finished_on: Some(finished_on),
            ..Default::default()
        };
        let done = NoteStatus::Finished;
        app.notes = Source::Ready(
            [
                (1, note(done, today)),
                (2, note(done, ago(29))),
                (3, note(done, ago(30))),
                (4, note(done, ago(89))),
                (5, note(done, ago(90))),
                (6, note(done, ago(364))),
                (7, note(done, ago(365))),
                (8, note(done, today.succ_opt().unwrap())),
                (9, note(NoteStatus::Playing, today)),
                (11, note(done, ago(29))),
            ]
            .into(),
        );
        let ids = |app: &App, period| -> Vec<u32> {
            app.stats(period).finished.iter().map(|f| f.id).collect()
        };
        assert!(app.play_log().is_none());
        for recorded in [false, true] {
            if recorded {
                app.history
                    .record_play(1, PlaySource::Local, total(1, 60), today);
            }
            // The same day: by name, as "App 11" is before "App 2".
            assert_eq!(ids(&app, Period::Days30), [1, 11, 2]);
            assert_eq!(ids(&app, Period::Days90), [1, 11, 2, 3, 4]);
            assert_eq!(ids(&app, Period::Year), [1, 11, 2, 3, 4, 5, 6]);
            assert_eq!(ids(&app, Period::All), [1, 11, 2, 3, 4, 5, 6, 7]);
        }
        let first = &app.stats(Period::Days30).finished[0];
        assert_eq!(
            (&first.name, &first.date),
            (&"App 1".into(), &today.to_string())
        );
        app.notes = Source::NotLoaded;
        assert_eq!(app.stats(Period::All).finished, []);
    }

    #[test]
    fn a_calendar_year_tells_more_and_the_years_can_be_chosen() {
        let day = |s: &str| s.parse::<NaiveDate>().unwrap();
        let today = day("2028-03-10");
        let (mut app, _jobs, _ev) = app();
        let finished = |on| crate::notes::Note {
            status: Some(NoteStatus::Finished),
            finished_on: Some(day(on)),
            ..Default::default()
        };
        app.notes = Source::Ready(
            [
                (1, finished("2027-12-31")),
                (2, finished("2028-01-01")),
                (3, finished("2019-06-01")),
                (4, finished("2028-03-11")),
                (5, finished("2029-01-01")),
            ]
            .into(),
        );
        let ids = |stats: &Stats| -> Vec<u32> { stats.finished.iter().map(|f| f.id).collect() };
        // Without any record of play time.
        let stats = app.stats_on(Period::Calendar(2019), today);
        assert_eq!((stats.recorded, stats.since.as_ref()), (false, None));
        assert_eq!(
            (ids(&stats), &stats.years),
            (vec![3], &vec![2028, 2027, 2019])
        );

        for (on, one, two) in [
            ("2025-12-31", 0, 0),
            ("2026-12-01", 0, 50),
            ("2026-12-31", 0, 50),
            ("2027-03-01", 60, 50),
            ("2027-12-31", 60, 50),
            ("2028-02-01", 90, 80),
        ] {
            let read = [(1, one), (2, two)].map(|(id, minutes)| total(id, minutes));
            app.history
                .record_play(1, PlaySource::Local, read.into_iter().flatten(), day(on));
        }
        let of = |year| app.stats_on(Period::Calendar(year), today);
        let stats = of(2028);
        assert_eq!((stats.recorded, stats.total.as_str()), (true, "1.0 hours"));
        assert_eq!(
            stats.facts,
            [
                "2 games played",
                "Played for the first time, as far as the records tell: 0",
                "Total for 2027: 1.0 hours",
            ]
        );
        assert_eq!(ids(&stats), [2]);
        let stats = of(2027);
        assert_eq!(
            stats.facts,
            [
                "1 game played",
                "Played for the first time, as far as the records tell: 1",
            ]
        );
        assert_eq!(ids(&stats), [1]);
        // Recording began in it, and nothing was played after that.
        let stats = of(2026);
        assert_eq!((stats.recorded, stats.facts.len()), (true, 0));
        // Before it: only the finished game is known.
        let stats = of(2019);
        assert_eq!(
            (stats.recorded, stats.since.as_deref()),
            (false, Some("2026-12-01"))
        );
        assert_eq!((ids(&stats), stats.facts.len()), (vec![3], 0));
        assert_eq!(stats.years, [2028, 2027, 2019], "none for 2026");
        assert_eq!(app.stats_on(Period::All, today).facts, [""; 0]);
        // As the front end asks for it.
        let period: Period = serde_json::from_str(r#"{"calendar":2027}"#).unwrap();
        assert_eq!(period, Period::Calendar(2027));
    }

    /// Unix seconds of a local time.
    fn at(day: &str, time: &str) -> u32 {
        let local = format!("{day}T{time}").parse::<chrono::NaiveDateTime>();
        let local = local.unwrap().and_local_timezone(chrono::Local);
        local.earliest().unwrap().timestamp().try_into().unwrap()
    }

    /// A game with this many unlocked achievements, and the times of those that have one.
    fn unlocked(unlocked: u32, times: &[u32]) -> Progress {
        let mut times = times.to_vec();
        times.sort_unstable();
        Progress {
            done: crate::model::Achievements {
                unlocked,
                total: unlocked + 1,
            },
            times,
        }
    }

    #[test]
    fn achievements_count_on_their_local_day() {
        let day = |s: &str| s.parse::<NaiveDate>().unwrap();
        let today = day("2028-03-10");
        let (mut app, _jobs, _ev) = app();
        let games = [
            (
                1,
                unlocked(
                    3,
                    &[
                        at("2026-12-31", "23:59:59"),
                        at("2027-01-01", "00:00:00"),
                        at("2027-12-31", "23:59:59"),
                    ],
                ),
            ),
            (
                2,
                unlocked(
                    5,
                    &[
                        at("2028-02-29", "12:00:00"),
                        at("2028-01-01", "00:00:00"),
                        // Later than today.
                        at("2028-03-11", "00:00:00"),
                        u32::MAX,
                    ],
                ),
            ),
            // Nothing unlocked, and nothing with a date.
            (3, unlocked(0, &[])),
            (4, unlocked(2, &[])),
        ];
        app.achievements = Source::Ready(games.into());
        let known: Vec<_> = app.all_progress().collect();
        let of = |period| unlocks_in(&known, period, today).unwrap();
        let counts = |u: &Unlocks| u.bars.iter().map(|b| b.count).collect::<Vec<u32>>();

        let year = of(Period::Calendar(2027));
        assert_eq!((year.unit, &year.games), (Unit::Month, &vec![(1, 2)]));
        assert_eq!(counts(&year), [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(year.undated, 2 + 3, "in every period the same");
        assert_eq!(year.since, Some(day("2026-12-31")));
        assert_eq!(of(Period::Calendar(2026)).games, [(1, 1)]);
        let year = of(Period::Calendar(2028));
        assert_eq!((counts(&year), &year.games), (vec![1, 1, 0], &vec![(2, 2)]));
        let last = &year.bars[2];
        assert_eq!((last.first, last.last), (day("2028-03-01"), today));
        for empty in [2025, 2029] {
            assert_eq!(of(Period::Calendar(empty)).games, []);
        }

        // From the first achievement on, though play time was never recorded; the leap day is its own.
        let all = of(Period::All);
        assert_eq!(all.games, [(1, 3), (2, 2)]);
        assert_eq!((all.unit, all.bars.len()), (Unit::Month, 16));
        assert_eq!(all.bars[0].first, day("2026-12-31"));
        let recent = of(Period::Days30);
        assert_eq!((recent.unit, recent.bars.len()), (Unit::Day, 30));
        let leap: Vec<_> = recent.bars.iter().filter(|b| b.count > 0).collect();
        assert_eq!((leap.len(), leap[0].first), (1, day("2028-02-29")));

        assert_eq!(app.stats_on(Period::All, today).years, [2028, 2027, 2026]);
    }

    /// The first and the last day of a period count, and equal numbers are in the order of the ids.
    #[test]
    fn achievements_follow_the_periods() {
        let today = "2026-07-15".parse::<NaiveDate>().unwrap();
        let ago = |days| today.checked_sub_days(Days::new(days)).unwrap();
        let game = |days: &[u64]| {
            let times = days.iter().map(|&d| at(&ago(d).to_string(), "12:00:00"));
            unlocked(days.len() as u32, &times.collect::<Vec<u32>>())
        };
        let games = [
            (7, game(&[0, 29])),
            (5, game(&[30, 89])),
            (6, game(&[90, 364, 365])),
            (8, game(&[4000])),
        ];
        let known = games.each_ref().map(|(appid, progress)| (*appid, progress));
        let of = |period| unlocks_in(&known, period, today).unwrap();
        assert_eq!(of(Period::Days30).games, [(7, 2)]);
        assert_eq!(of(Period::Days90).games, [(5, 2), (7, 2)]);
        assert_eq!(of(Period::Year).games, [(5, 2), (6, 2), (7, 2)]);
        let all = of(Period::All);
        assert_eq!(all.games, [(6, 3), (5, 2), (7, 2), (8, 1)]);
        assert_eq!((all.unit, all.since), (Unit::Year, Some(ago(4000))));
        assert_eq!(all.bars.iter().map(|b| b.count).sum::<u32>(), 8);
        // Without any date, a period still has its days.
        let none = unlocks_in(&[(1, &game(&[]))], Period::All, today).unwrap();
        assert_eq!((none.since, none.bars.len()), (None, 1));
        assert_eq!(unlocks_in(&[], Period::All, today), None);
    }

    #[test]
    fn the_achievement_section_says_what_it_leaves_out() {
        let today = "2028-03-10".parse::<NaiveDate>().unwrap();
        let (mut app, _jobs, _ev) = app();
        let of = |app: &App, period| {
            let stats = app.stats_on(period, today);
            assert_eq!(stats.since, None, "no play time was ever recorded");
            stats.achievements
        };
        let lower =
            "Only games whose achievements the app knows are counted, so there may be more.";
        // Nothing is known: not the same as none unlocked.
        let section = of(&app, Period::All);
        assert!(
            section.summary.starts_with("The app does not know"),
            "{}",
            section.summary
        );
        assert_eq!((section.notes, section.games), (vec![], vec![]));

        app.achievements = Source::Ready([(1, unlocked(0, &[]))].into());
        let section = of(&app, Period::All);
        assert_eq!(
            section.summary,
            "No achievement is known to have been unlocked in this period."
        );
        assert_eq!(section.notes, [lower]);

        let times: Vec<u32> = (1..=12)
            .map(|day| at(&format!("2019-05-{day:02}"), "12:00:00"))
            .collect();
        // A year can be chosen only when one was unlocked in it.
        app.achievements = Source::Ready([(1, unlocked(12, &times))].into());
        assert_eq!(app.stats_on(Period::All, today).years, [2028, 2019]);
        // The local file wins over what the API returned, as in the column.
        app.achievements = Source::Ready([(1, unlocked(2, &times[..1]))].into());
        app.api_achievements =
            [(1, unlocked(9, &times[..9])), (2, unlocked(3, &times[..3]))].into();
        let section = of(&app, Period::Calendar(2019));
        assert_eq!(section.summary, "4 unlocked, in 2 games");
        assert_eq!(
            section.notes,
            [
                "The earliest date of an achievement is 2019-05-01.",
                "1 unlocked achievement has no usable date and is in no period.",
                lower,
            ]
        );
        assert_eq!((section.unit, section.bars.len()), (Unit::Month, 12));
        let may = &section.bars[4];
        assert_eq!(
            (may.label.as_str(), may.value, may.text.as_str()),
            ("05/2019", 4, "4 achievements")
        );
        let games: Vec<_> = (section.games.iter())
            .map(|g| (g.id, g.name.as_str(), g.value, g.text.as_str()))
            .collect();
        assert_eq!(
            games,
            [
                (2, "App 2", 3, "3 achievements"),
                (1, "App 1", 1, "1 achievement")
            ]
        );
        let section = of(&app, Period::Calendar(2020));
        assert!(section.summary.starts_with("No achievement is known"));
        assert_eq!(section.notes.len(), 3);

        // Of many games only the first are listed, and all are counted.
        let many = (1..=12).map(|id| (id, unlocked(id, &times[..id as usize])));
        app.achievements = Source::Ready(many.collect());
        let section = of(&app, Period::All);
        assert_eq!(section.summary, "78 unlocked, in 12 games");
        let ids: Vec<u32> = section.games.iter().map(|g| g.id).collect();
        assert_eq!(ids, [12, 11, 10, 9, 8, 7, 6, 5, 4, 3]);
        let years: Vec<&str> = section.bars.iter().map(|b| b.short.as_str()).collect();
        assert_eq!(
            years,
            [
                "2019", "2020", "2021", "2022", "2023", "2024", "2025", "2026", "2027", "2028"
            ]
        );
        let labels = [0, 1, 9].map(|i| section.bars[i].label.as_str());
        assert_eq!(
            labels,
            ["2019-05-01 – 2019-12-31", "2020", "2028-01-01 – 2028-03-10"]
        );
    }

    #[test]
    fn games_finished_on_one_day_are_listed_without_regard_to_case() {
        let (mut app, _jobs, _ev) = app();
        let json = r#"{"response":{"game_count":3,"games":[
            {"appid":1,"name":"abc","playtime_forever":1},
            {"appid":2,"name":"Zed","playtime_forever":1},
            {"appid":3,"name":"Bcd","playtime_forever":1}]}}"#;
        let owned = crate::fetch::parse::parse_owned_games(json);
        let owned = owned.unwrap().unwrap();
        app.owned = Source::Ready(owned.into_iter().map(|g| (g.appid, g)).collect());
        let note = crate::notes::Note {
            status: Some(NoteStatus::Finished),
            finished_on: Some(local_day(now_secs())),
            ..Default::default()
        };
        app.notes = Source::Ready([1, 2, 3].map(|id| (id, note.clone())).into());
        let names: Vec<String> = (app.finished(Period::All).into_iter())
            .map(|f| f.name)
            .collect();
        assert_eq!(names, ["abc", "Bcd", "Zed"]);
    }

    #[test]
    fn failed_read_is_not_recorded_as_todays() {
        let (mut app, _jobs, _ev) = app();
        app.local = Source::Ready(HashMap::from([(
            1,
            LocalPlay {
                playtime_min: 100,
                last_played: None,
            },
        )]));
        let err = SteamError::Io("x".into(), std::io::Error::other("locked"));
        read(&mut app, Err(err));
        assert_eq!(app.stats(Period::Days30).since, None);
    }

    #[test]
    fn other_accounts_records_are_not_shown() {
        let (mut app, _jobs, _ev) = app();
        app.history
            .record_play(2, PlaySource::Local, total(1, 60), local_day(now_secs()));
        assert!(app.play_log().is_none());
        app.local = Source::Ready(HashMap::new());
        assert_eq!(app.stats(Period::Days30).games, []);
    }

    #[test]
    fn bars_and_units_in_other_languages() {
        let day = |s: &str| s.parse::<NaiveDate>().unwrap();
        let bar = |unit, first, last| {
            let gain = Recent {
                minutes: 90,
                earlier: true,
            };
            let (first, last) = (day(first), day(last));
            let bar = Bar::new(history::Bar { first, last, gain }, unit);
            (bar.label, bar.short, bar.text)
        };
        let month = || bar(Unit::Month, "2026-12-01", "2026-12-31");
        let week = || bar(Unit::Week, "2026-12-28", "2027-01-03");
        let texts = |label: &str, short: &str, text: &str| {
            (label.to_string(), short.to_string(), text.to_string())
        };
        let time = "1.5 hours (incl. earlier)";
        assert_eq!(month(), texts("12/2026", "12/2026", time));
        assert_eq!(
            week(),
            texts("2026-12-28 – 2027-01-03", "12/28 – 01/03", time)
        );
        with_lang(Lang::De, || {
            let time = "1,5 Std. (inkl. früher)";
            assert_eq!(
                week(),
                texts("2026-12-28 – 2027-01-03", "28.12. – 03.01.", time)
            );
        });
        let label = |lang| with_lang(lang, || month().0);
        assert_eq!(label(Lang::Ja), "2026年12月"); // cjk-ok: ja wording
        assert_eq!(label(Lang::Ko), "2026년 12월"); // cjk-ok: ko wording
        // The front end words the units itself.
        let units = [Unit::Day, Unit::Week, Unit::Month, Unit::Year];
        let units = serde_json::to_value(units).unwrap();
        assert_eq!(units, serde_json::json!(["day", "week", "month", "year"]));
    }
}
