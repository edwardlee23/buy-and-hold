//! 統計視窗的內容：一段期間的總時數與玩最多的遊戲。長條的文字和詳細面板共用。

use chrono::{Datelike, NaiveDate};
use serde::Serialize;

use super::App;
use super::data::{local_day, now_secs};
use super::format::format_recent;
use crate::history::{self, Period, PlayStats, Recent, Unit};
use crate::t;

/// 列出玩最多的幾款。
const TOP_GAMES: usize = 10;

/// 圖上的一根長條。
#[derive(Debug, PartialEq, Serialize)]
pub struct Bar {
    /// 完整的日期（YYYY-MM-DD）、月份或起訖日期。
    label: String,
    /// 圖上用的短日期。
    short: String,
    minutes: u32,
    text: String,
}

impl Bar {
    pub(super) fn new(bar: history::Bar, unit: Unit) -> Self {
        let history::Bar { first, last, gain } = bar;
        let range = |text: fn(NaiveDate) -> String| match first == last {
            true => text(first),
            false => t!("date.range", first = text(first), last = text(last)),
        };
        let part = |format: &str| first.format(format).to_string();
        // 頭尾的月份可能不完整，這時寫出日期。
        let whole_month = unit == Unit::Month && first.day() == 1 && unit.last_day(first) == last;
        Self {
            label: if whole_month {
                t!("date.month", year = part("%Y"), month = part("%m"))
            } else {
                range(|d| d.to_string())
            },
            short: if unit == Unit::Month {
                t!("date.month_short", year = part("%Y"), month = part("%m"))
            } else {
                range(|d| {
                    t!(
                        "date.day_short",
                        month = d.format("%m"),
                        day = d.format("%d")
                    )
                })
            },
            minutes: gain.minutes,
            text: format_recent(gain.minutes, gain.earlier),
        }
    }
}

pub(super) fn unit_text(unit: Unit) -> String {
    match unit {
        Unit::Day => t!("stats.daily"),
        Unit::Week => t!("stats.weekly"),
        Unit::Month => t!("stats.monthly"),
    }
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Game {
    id: u32,
    name: String,
    minutes: u32,
    text: String,
}

/// 對應 web/src/types.ts 的 Stats。
#[derive(Debug, PartialEq, Serialize)]
pub struct Stats {
    /// 從哪天開始記錄；還沒有紀錄時為 None。
    since: Option<String>,
    total: String,
    /// 有時數可能含這段期間以前的。
    earlier: bool,
    /// 一根長條多長：「每日」、「每週」或「每月」。
    unit: String,
    bars: Vec<Bar>,
    games: Vec<Game>,
}

impl App {
    pub fn stats(&self, period: Period) -> Stats {
        let today = local_day(now_secs());
        let Some(log) = self.play_log() else {
            return Stats {
                since: None,
                total: format_recent(0, false),
                earlier: false,
                unit: unit_text(Unit::Day),
                bars: Vec::new(),
                games: Vec::new(),
            };
        };
        let PlayStats { unit, bars, games } = log.stats(period, today);
        let total = Recent::sum(games.iter().map(|g| g.1));
        Stats {
            since: log.since().map(|d| d.to_string()),
            total: format_recent(total.minutes, total.earlier),
            earlier: total.earlier,
            unit: unit_text(unit),
            bars: bars.into_iter().map(|b| Bar::new(b, unit)).collect(),
            games: games
                .into_iter()
                .take(TOP_GAMES)
                .map(|(id, r)| Game {
                    id,
                    // 不一定在目前的清單裡，所以重新組一列來取名稱。
                    name: self.build_row(id, now_secs()).0.name,
                    minutes: r.minutes,
                    text: format_recent(r.minutes, r.earlier),
                })
                .collect(),
        }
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
    use crate::model::SortField;
    use crate::state::Source;
    use crate::steam::SteamError;
    use crate::steam::loader::{LoadKind, LocalLoad};
    use crate::steam::localconfig::LocalPlay;

    /// 先前讀到的一款遊戲。
    fn total(appid: u32, minutes: u32) -> [Total; 1] {
        [Total {
            appid,
            minutes,
            last_played: None,
        }]
    }

    /// 讀到的遊玩資料：（appid, 累計分鐘數, 最後遊玩時間）。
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
            assert_eq!(app.rows[1].recent_min, None, "沒有這一款的紀錄");
            let rows = serde_json::to_value(app.table()).unwrap();
            assert_eq!(
                (&rows[0]["c"][7], &rows[1]["c"][7]),
                (&"1.5 小時".into(), &"無資料".into())
            );

            // 讀檔失敗時沿用上次的資料，不是新的紀錄。
            read(
                &mut app,
                Err(SteamError::Io("x".into(), std::io::Error::other("被鎖住"))),
            );
            let stats = app.stats(Period::Days30);
            assert_eq!(stats.since, Some(before.to_string()));
            assert_eq!(stats.total, "1.5 小時");
            assert_eq!((stats.bars.len(), stats.bars[29].minutes), (30, 90));
            assert_eq!(stats.games.len(), 1);
            assert_eq!(
                (stats.games[0].id, stats.games[0].name.as_str()),
                (1, "App 1")
            );

            app.settings.sort = vec![super::super::columns::default_key(SortField::Recent)];
            app.resort();
            assert_eq!(app.rows[0].appid, 1, "無資料排最後");
            app.settings.sort[0].descending = false;
            app.resort();
            assert_eq!(app.rows[0].appid, 1, "遞增時也排最後");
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
            "這個來源第一次記錄：不知道是什麼時候玩的"
        );
        assert_eq!(
            recent(Some(now - 40 * day_secs), Some(3)),
            (Some(0), Some(0)),
            "以前玩的，只是剛出現（例如取消隱藏）"
        );
        assert_eq!(recent(None, Some(3)), (Some(0), Some(0)));
    }

    /// 最近 days_ago 列出的日子都讀過，每次多 60 分鐘，最後今天讀到 5000 分鐘。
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
                rows[0]["c"][7].as_str().unwrap().to_string()
            };
            let app = read_on([76].into_iter());
            assert_eq!(recent(&app), "81.7 小時（含更早）");
            let stats = serde_json::to_value(app.stats(Period::Days30)).unwrap();
            assert_eq!(stats["earlier"], true);
            assert_eq!(stats["total"], "81.7 小時（含更早）");
            assert_eq!(stats["bars"][29]["text"], "81.7 小時（含更早）");
            assert_eq!(stats["bars"][28]["text"], "沒玩");
            assert_eq!(stats["games"][0]["text"], "81.7 小時（含更早）");
            let hints = serde_json::to_string(&app.ui()).unwrap();
            assert!(hints.contains("「含更早」：隔了很久才讀取"), "欄標題的提示");

            // 每天都開程式，或隔幾天但還在 30 天以內：不標示。
            for app in [read_on((1..=76).rev()), read_on([40, 30, 5].into_iter())] {
                assert!(!recent(&app).contains("含更早"));
                let stats = serde_json::to_value(app.stats(Period::Days30)).unwrap();
                assert_eq!(stats["earlier"], false);
                assert!(!stats.to_string().contains("含更早"));
                assert!(!serde_json::to_string(&app.ui()).unwrap().contains("含更早"));
            }
            // 30 天前那天沒讀，之後第一次讀到的增加量可能是那之前玩的。
            assert!(recent(&read_on([40, 29].into_iter())).contains("含更早"));
        });
    }

    #[test]
    fn rows_are_rebuilt_when_the_day_changes() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            let today = local_day(now_secs());
            let ago = |days| today.checked_sub_days(Days::new(days)).unwrap();
            // 30 天前那天玩了 90 分鐘：昨天還在近 30 天裡，今天不在。
            for (minutes, days) in [(60, 31), (150, 30)] {
                app.history
                    .record_play(1, PlaySource::Local, total(1, minutes), ago(days));
            }
            read(&mut app, Ok(150));
            // 換成昨天建好的列。
            app.today = ago(1);
            app.rows = vec![app.build_row(1, now_secs() - 86_400).0];
            assert_eq!(app.rows[0].recent_min, Some(90));
            read(&mut app, Ok(150));
            assert_eq!(app.rows[0].recent_min, Some(90), "資料沒變不重建");
            app.take_changes();
            app.tick();
            assert_eq!(app.rows[0].recent_min, Some(0));
            assert_eq!(app.stats(Period::Days30).total, "沒玩");
            assert_eq!(app.take_changes(), Some(true));
            app.tick();
            assert_eq!(app.take_changes(), None, "同一天不再重建");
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
                // 手上是以前的資料。
                app.local.apply(Err("被鎖住"));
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
        assert_eq!(stats.total, format_recent(780, false), "12 款都算");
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
                    "2026-12-28～2027-01-03",
                    "12/28～01/03",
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
                    "2025-12-17～2025-12-31",
                    "2025/12",
                ),
                (
                    Unit::Month,
                    "2026-12-01",
                    "2026-12-16",
                    "2026-12-01～2026-12-16",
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
                assert_eq!(bar.text, "1.5 小時（含更早）");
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
            for (period, text) in [("days30", "0.5 小時"), ("days90", "2.5 小時")] {
                let s = app.stats(serde_json::from_str(&format!("{period:?}")).unwrap());
                assert_eq!(s.total.replace("（含更早）", ""), text, "{period}");
                assert_eq!(s.games[0].text, s.total);
                assert_eq!(s.since, Some(since.to_string()), "不隨期間變");
            }
            let units = [Period::Days30, Period::Days90].map(|p| app.stats(p).unit);
            assert_eq!(units, ["每日", "每週"]);
        });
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
        let err = SteamError::Io("x".into(), std::io::Error::other("被鎖住"));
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
        assert_eq!(label(Lang::Ja), "2026年12月");
        assert_eq!(label(Lang::Ko), "2026년 12월");
        let units = || [Unit::Day, Unit::Week, Unit::Month].map(unit_text);
        assert_eq!(units(), ["Daily", "Weekly", "Monthly"]);
        assert_eq!(with_lang(Lang::ZhTw, units), ["每日", "每週", "每月"]);
    }
}
