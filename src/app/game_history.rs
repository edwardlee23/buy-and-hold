//! The "history" section of the details panel: a game's hours over the last year and all its price records.

use serde::Serialize;

use super::App;
use super::data::now_secs;
use super::format::{format_cents, format_date, format_discount, format_price, format_recent};
use super::stats::Bar;
use crate::days::local_day;
use crate::history::{Period, PricePoint, Unit};
use crate::model::Price;
use crate::t;

/// Matches GameHistory in web/src/types.ts.
#[derive(Debug, PartialEq, Serialize)]
pub struct GameHistory {
    /// Hours over the last year; None when this game has no record yet.
    play: Option<Play>,
    /// None when there is no price record.
    price: Option<Prices>,
}

#[derive(Debug, PartialEq, Serialize)]
struct Play {
    /// The day recording started.
    since: String,
    total: String,
    minutes: u32,
    earlier: bool,
    /// Same as Stats.
    unit: Unit,
    bars: Vec<Bar>,
}

#[derive(Debug, PartialEq, Serialize)]
struct Prices {
    /// In ascending time order, without those recorded while the clock was ahead.
    points: Vec<PriceItem>,
    /// Recorded while the clock was ahead, so later than now; not drawn.
    future: Vec<PriceItem>,
    /// When the price was last fetched (Unix seconds) and its date; the chart ends here.
    until: i64,
    until_date: String,
    /// The lowest price since recording started and the date it was first seen.
    low: String,
    /// The user's target price, drawn as a line.
    target: Option<TargetLine>,
}

#[derive(Debug, PartialEq, Serialize)]
struct TargetLine {
    cents: u32,
    price: String,
}

#[derive(Debug, PartialEq, Serialize)]
struct PriceItem {
    at: i64,
    cents: u64,
    date: String,
    price: String,
    discount: String,
    /// Is the lowest price since recording started, and a higher price was seen before.
    low: bool,
}

impl App {
    pub(super) fn game_history(&self, appid: u32) -> GameHistory {
        GameHistory {
            play: self.game_play(appid),
            price: self.game_prices(appid, now_secs()),
        }
    }

    fn game_play(&self, appid: u32) -> Option<Play> {
        let log = self.play_log()?;
        let game = log.game(appid, Period::Year, local_day(now_secs()))?;
        Some(Play {
            since: log.since()?.to_string(),
            total: format_recent(game.total.minutes, game.total.earlier),
            minutes: game.total.minutes,
            earlier: game.total.earlier,
            unit: game.unit,
            bars: (game.bars.into_iter())
                .map(|b| Bar::new(b, game.unit))
                .collect(),
        })
    }

    /// The records of the current store region only.
    fn game_prices(&self, appid: u32, now: i64) -> Option<Prices> {
        let region = self.settings.region;
        let (past, future) = self.history.prices(appid, region, now);
        let all = || past.iter().chain(future);
        // For equal prices take the earliest record, the same as the price column's tooltip.
        let low = all().min_by_key(|p| p.final_cents)?;
        let varies = all().any(|p| p.final_cents > low.final_cents);
        let item = |p: &PricePoint| {
            let price = Price {
                region,
                original_cents: p.original_cents,
                final_cents: p.final_cents,
                discount_pct: p.discount_pct,
                updated: None,
            };
            PriceItem {
                at: p.at,
                cents: p.final_cents,
                date: format_date(p.at),
                price: format_price(&price),
                discount: format_discount(&price),
                low: varies && p.final_cents == low.final_cents,
            }
        };
        // A record is added only when the price changes; for a period without change, the cache tells when it was fetched.
        // A response fetched after the game left the store has no price and must not count as still on sale.
        let fetched = self.cached_price(appid).and_then(|p| p.updated);
        let last = past.last().unwrap_or(low).at;
        let until = fetched.map_or(last, |at| at.min(now).max(last));
        Some(Prices {
            points: past.iter().map(item).collect(),
            future: future.iter().map(item).collect(),
            until,
            until_date: format_date(until),
            low: t!(
                "price.low_on",
                price = format_cents(region, low.final_cents),
                date = format_date(low.at)
            ),
            target: self.targets.get(&(appid, region)).map(|t| TargetLine {
                cents: t.cents,
                price: format_cents(region, t.cents.into()),
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use chrono::Days;

    use super::super::test_app::app;
    use super::*;
    use crate::cache::Source as CacheSource;
    use crate::history::{PlaySource, Total};
    use crate::i18n::{Lang, with_lang};
    use crate::region::Region;

    const DAY: i64 = 86_400;

    fn play(app: &mut App, account: u32, days_ago: u64, minutes: u32) {
        let total = Total {
            appid: 1,
            minutes,
            last_played: None,
        };
        let day = local_day(now_secs()).checked_sub_days(Days::new(days_ago));
        app.history
            .record_play(account, PlaySource::Local, [total], day.unwrap());
    }

    fn price(app: &mut App, at: i64, final_cents: u64) {
        let price = Price {
            region: Region::Tw,
            original_cents: 26_800,
            final_cents,
            discount_pct: if final_cents < 26_800 { 70 } else { 0 },
            updated: Some(at),
        };
        app.history.record_prices([(1, price)], now_secs());
    }

    const SOLD: &str = r#"{"id":1,"success":1,"type":0,"best_purchase_option":{"final_price_in_cents":"8000","original_price_in_cents":"26800"}}"#;
    /// No longer sold: the game can be looked up but has no purchase option.
    const NOT_SOLD: &str = r#"{"id":1,"success":1,"type":0}"#;

    /// The latest price response in the cache.
    fn fetch(app: &App, body: &str, at: i64) {
        let cache = app.cache.as_ref().unwrap();
        cache
            .put_ok(1, CacheSource::Price(Region::Tw), body, at)
            .unwrap();
    }

    #[test]
    fn playtime_is_of_this_game_and_account() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            assert_eq!(app.game_history(1).play, None);
            play(&mut app, 2, 3, 0);
            play(&mut app, 2, 0, 600);
            assert_eq!(app.game_history(1).play, None, "of another account");
            play(&mut app, 1, 50, 0);
            let p = app.game_history(1).play.unwrap();
            assert_eq!((p.minutes, p.total.as_str()), (0, "沒玩")); // cjk-ok: zh-TW wording
            play(&mut app, 1, 0, 90);
            let p = app.game_history(1).play.unwrap();
            assert_eq!((p.total.as_str(), p.unit), ("1.5 小時", Unit::Week)); // cjk-ok: zh-TW wording
            let last = serde_json::to_value(p.bars.last().unwrap()).unwrap();
            assert_eq!(last["minutes"], 90);
            assert_eq!(app.game_history(2).play, None, "no record of this game");
            // The details panel carries the same content.
            app.rebuild_all(false);
            assert_eq!(app.details(1).unwrap().history, app.game_history(1));
        });
    }

    #[test]
    fn prices_mark_the_lowest_and_end_at_the_last_fetch() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            let now = now_secs();
            assert_eq!(app.game_history(1).price, None);
            price(&mut app, now - 90 * DAY, 26_800);
            let p = app.game_history(1).price.unwrap();
            assert!(!p.points[0].low, "a single price is not a lowest price");
            assert_eq!(
                p.until,
                now - 90 * DAY,
                "unknown whether the price stayed after that"
            );
            for (days, cents) in [(60, 8_000), (50, 26_800), (10, 8_000)] {
                price(&mut app, now - days * DAY, cents);
            }
            let fetched = now - 3 * DAY;
            fetch(&app, SOLD, fetched);
            let p = app.game_history(1).price.unwrap();
            let low: Vec<bool> = p.points.iter().map(|p| p.low).collect();
            assert_eq!(low, [false, true, false, true]);
            assert_eq!(p.points[1].price, "NT$ 80（原價 NT$ 268）"); // cjk-ok: zh-TW wording
            assert_eq!(p.points[1].discount, "-70%");
            assert_eq!(p.low, format!("NT$ 80（{}）", format_date(now - 60 * DAY))); // cjk-ok: zh-TW wording
            assert_eq!((p.until, p.until_date), (fetched, format_date(fetched)));
            assert_eq!(p.future, []);
        });
    }

    #[test]
    fn price_line_ends_between_the_last_record_and_now() {
        let (mut app, _jobs, _ev) = app();
        let now = now_secs();
        price(&mut app, now - 90 * DAY, 26_800);
        price(&mut app, now - 60 * DAY, 8_000);
        for (body, fetched, until) in [
            (NOT_SOLD, now, now - 60 * DAY),
            ("broken", now, now - 60 * DAY),
            // The restored records are newer than this computer's cache.
            (SOLD, now - 70 * DAY, now - 60 * DAY),
            (SOLD, now - DAY, now - DAY),
        ] {
            fetch(&app, body, fetched);
            let p = app.game_history(1).price.unwrap();
            assert_eq!(p.until, until, "{body} {}", (now - fetched) / DAY);
        }
        // Fetched while the clock was ahead: drawn only up to now.
        fetch(&app, SOLD, now + 400 * DAY);
        let until = app.game_history(1).price.unwrap().until;
        assert!((now..=now_secs()).contains(&until), "{}", until - now);
    }

    #[test]
    fn prices_recorded_with_a_fast_clock_are_kept_apart() {
        let (mut app, _jobs, _ev) = app();
        let now = now_secs();
        price(&mut app, now + 400 * DAY, 8_000);
        let p = app.game_history(1).price.unwrap();
        assert_eq!((p.points.len(), p.future.len()), (0, 1));
        price(&mut app, now - DAY, 26_800);
        let p = app.game_history(1).price.unwrap();
        assert_eq!((p.points.len(), p.future.len()), (1, 1));
        assert!(
            p.future[0].low && p.low.starts_with("NT$ 80"),
            "still the lowest price"
        );
        assert_eq!(p.until, now - DAY);
    }

    /// Only the records of the current store region, and the last fetch in it.
    #[test]
    fn prices_are_those_of_the_current_region() {
        let (mut app, _jobs, _ev) = app();
        let now = now_secs();
        price(&mut app, now - 9 * DAY, 26_800);
        fetch(&app, SOLD, now - DAY);
        app.settings.region = Region::Us;
        assert_eq!(
            app.game_history(1).price,
            None,
            "none in the United States yet"
        );
        let us = Price {
            region: Region::Us,
            original_cents: 1_999,
            final_cents: 999,
            discount_pct: 50,
            updated: Some(now - 2 * DAY),
        };
        app.history.record_prices([(1, us)], now);
        let p = app.game_history(1).price.unwrap();
        assert_eq!(p.points.len(), 1);
        assert_eq!(p.points[0].price, "$9.99 (was $19.99)");
        assert_eq!(p.low, format!("$9.99 ({})", format_date(now - 2 * DAY)));
        assert_eq!(p.until, now - 2 * DAY, "not the fetch in Taiwan");
        app.settings.region = Region::Tw;
        let p = app.game_history(1).price.unwrap();
        assert_eq!((p.points.len(), p.until), (1, now - DAY));
        assert!(p.low.starts_with("NT$ 268"));
    }

    #[test]
    fn lowest_price_in_english() {
        let (mut app, _jobs, _ev) = app();
        let now = now_secs();
        for (days, cents, low) in [(9, 26_800, "NT$ 268"), (5, 8_000, "NT$ 80"), (2, 0, "Free")] {
            let at = now - days * DAY;
            price(&mut app, at, cents);
            let shown = app.game_history(1).price.unwrap().low;
            assert_eq!(shown, format!("{low} ({})", format_date(at)));
        }
    }
}
