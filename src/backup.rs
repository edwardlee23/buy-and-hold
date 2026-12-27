//! Backup file: the notes, own tags, target prices, play queue, history records and settings of every account, without the API key.
//!
//! Only the format and the checks are here; reading and writing the file and restoring are in
//! src/app/backup.rs. When the format changes so that the old program cannot read it, or would read
//! it wrongly, add 1 to VERSION.

use std::collections::HashSet;
use std::hash::Hash;

use chrono::NaiveDate;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::days;
use crate::history::{FIRST_DAY, HistoryRows, PlayRow, PlaySource, PriceRow, ReadRow};
use crate::my_tags::{self, TagRow};
use crate::notes::{NoteRow, RATING_MAX};
use crate::queue::{self, QueueRow};
use crate::settings::Settings;
use crate::t;
use crate::targets::TargetRow;

const FORMAT: &str = "buy-and-hold-backup";
/// 3: what was read from Steam's local file has the id of the computer that read it. Version 2,
/// which has no ids, is still read. New data is a new field of DataOut and DataIn, with
/// #[serde(default)] in the latter for the files from before it.
const VERSION: u32 = 3;
/// Price records and settings may have a store region; without one they are from Taiwan.
const OLDEST_VERSION: u32 = 2;

/// The end of the year 9999 (Unix seconds); any later time is surely wrong.
const MAX_TIME: i64 = 253_402_300_799;

/// The content of one backup.
pub struct Backup {
    /// The version of the program that made the backup.
    pub app_version: String,
    /// When the backup was made (Unix seconds).
    pub created_at: i64,
    pub notes: Vec<NoteRow>,
    pub my_tags: Vec<TagRow>,
    pub targets: Vec<TargetRow>,
    pub queue: Vec<QueueRow>,
    pub history: HistoryRows,
    pub settings: Settings,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupFile<D> {
    format: String,
    version: u32,
    app_version: String,
    created_at: i64,
    /// Not at the top level: a notes import only looks at version and notes, and would import the
    /// notes of every account into the current account.
    data: D,
}

#[derive(Serialize)]
struct DataOut<'a> {
    notes: &'a [NoteRow],
    my_tags: &'a [TagRow],
    targets: &'a [TargetRow],
    queue: &'a [QueueRow],
    playtime: &'a [PlayRow],
    reads: &'a [ReadRow],
    prices: &'a [PriceRow],
    settings: &'a Settings,
}

/// Splits the text of a backup at the time it was made, which is left out.
fn around_time(json: &[u8]) -> Option<(&[u8], &[u8])> {
    // The first one is the field itself: only the format and the versions come before it.
    let key = b"\"created_at\":";
    let start = json.windows(key.len()).position(|part| part == key)? + key.len();
    let digits = json[start..].iter().take_while(|c| c.is_ascii_digit());
    Some((&json[..start], &json[start + digits.count()..]))
}

/// Whether two backup files have the same content apart from the time they were made. Compares the
/// text, which is much smaller than the parsed rows: the same data always gives the same text.
pub(crate) fn same_but_time(a: &[u8], b: &[u8]) -> bool {
    around_time(a).is_some_and(|parts| around_time(b) == Some(parts))
}

/// The rows are not parsed yet, so an error message can say which row it is.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DataIn {
    notes: Vec<Value>,
    #[serde(default)]
    my_tags: Vec<Value>,
    #[serde(default)]
    targets: Vec<Value>,
    #[serde(default)]
    queue: Vec<Value>,
    playtime: Vec<Value>,
    reads: Vec<Value>,
    prices: Vec<Value>,
    settings: Value,
}

/// Parses each row of one kind of data. An error when a row has the wrong format, does not pass
/// check, or repeats an earlier one; problem makes its text from the row's number and the reason.
fn rows<T: DeserializeOwned, K: Hash + Eq>(
    problem: impl Fn(usize, String) -> String,
    values: Vec<Value>,
    key: impl Fn(&T) -> K,
    check: impl Fn(&T) -> Result<(), String>,
) -> Result<Vec<T>, String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(values.len());
    for (i, v) in values.into_iter().enumerate() {
        let fail = |e: String| problem(i + 1, e);
        let row: T = serde_json::from_value(v).map_err(|e| fail(e.to_string()))?;
        check(&row).map_err(fail)?;
        if !seen.insert(key(&row)) {
            return Err(fail(t!("backup.repeated")));
        }
        out.push(row);
    }
    Ok(out)
}

/// Nothing is recorded before FIRST_DAY, so an earlier day is surely wrong. A future one can come
/// from a clock that was ahead.
fn recorded_day(day: NaiveDate) -> Result<(), String> {
    if day < FIRST_DAY {
        return Err(t!("backup.bad_date", date = day));
    }
    Ok(())
}

fn recorded_time(at: i64) -> Result<(), String> {
    if !(0..=MAX_TIME).contains(&at) {
        return Err(t!("backup.time_out_of_range"));
    }
    Ok(())
}

/// A field that is in input but gone after parsing, such as a setting of a newer version; applying
/// it directly would silently lose it.
fn unknown_field(input: &Value, kept: &Value) -> Option<String> {
    match (input, kept) {
        (Value::Object(input), Value::Object(kept)) => {
            input.iter().find_map(|(name, v)| match kept.get(name) {
                Some(k) => unknown_field(v, k),
                None => Some(name.clone()),
            })
        }
        (Value::Array(input), Value::Array(kept)) => input
            .iter()
            .zip(kept)
            .find_map(|(i, k)| unknown_field(i, k)),
        _ => None,
    }
}

fn parse_settings(value: Value) -> Result<Settings, String> {
    let fail = |e: String| t!("backup.bad_settings", error = e);
    let mut settings: Settings =
        serde_json::from_value(value.clone()).map_err(|e| fail(e.to_string()))?;
    let kept = serde_json::to_value(&settings).map_err(|e| fail(e.to_string()))?;
    match unknown_field(&value, &kept) {
        Some(name) => Err(fail(t!("backup.unknown_field", name = name))),
        None => {
            settings.clean_columns();
            Ok(settings)
        }
    }
}

impl Backup {
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string(&BackupFile {
            format: FORMAT.to_string(),
            version: VERSION,
            app_version: self.app_version.clone(),
            created_at: self.created_at,
            data: DataOut {
                notes: &self.notes,
                my_tags: &self.my_tags,
                targets: &self.targets,
                queue: &self.queue,
                playtime: &self.history.playtime,
                reads: &self.history.reads,
                prices: &self.history.prices,
                settings: &self.settings,
            },
        })
        .map_err(|e| e.to_string())
    }

    /// Checks and parses the whole file; returns an error if any row is wrong.
    pub fn parse(json: &[u8]) -> Result<Backup, String> {
        let value: Value =
            serde_json::from_slice(json).map_err(|e| t!("backup.not_json", error = e))?;
        // The version first: only then can it say why a newer format cannot be parsed.
        let version = value["version"].as_u64();
        match value["format"].as_str() {
            Some(FORMAT)
                if version
                    .is_some_and(|v| (OLDEST_VERSION.into()..=VERSION.into()).contains(&v)) => {}
            Some(FORMAT) if version > Some(VERSION.into()) => {
                return Err(t!("backup.too_new", version = version.unwrap_or_default()));
            }
            Some(FORMAT) => {
                return Err(t!("backup.version_mismatch"));
            }
            _ => return Err(t!("backup.not_ours")),
        }
        let file: BackupFile<DataIn> =
            serde_json::from_value(value).map_err(|e| t!("backup.bad_format", error = e))?;
        let DataIn {
            notes,
            my_tags,
            targets,
            queue,
            playtime,
            reads,
            prices,
            settings,
        } = file.data;
        let mut backup = Backup {
            app_version: file.app_version,
            created_at: file.created_at,
            notes: rows(
                |number, e| t!("backup.bad_note", number = number, error = e),
                notes,
                |n: &NoteRow| (n.account, n.appid),
                |n| match (n.rating, n.finished_on) {
                    (Some(r), _) if !(1..=RATING_MAX).contains(&r) => {
                        Err(t!("backup.rating_out_of_range", max = RATING_MAX))
                    }
                    (_, Some(day)) if day < days::FIRST_DAY => {
                        Err(t!("backup.bad_date", date = day))
                    }
                    _ if n.is_empty() => Err(t!("backup.empty_note")),
                    _ => Ok(()),
                },
            )?,
            my_tags: rows(
                |number, e| t!("backup.bad_my_tag", number = number, error = e),
                my_tags,
                |t: &TagRow| (t.account, t.appid, my_tags::key(&t.name)),
                |t| my_tags::clean(&t.name).map(drop),
            )?,
            targets: rows(
                |number, e| t!("backup.bad_target", number = number, error = e),
                targets,
                |t: &TargetRow| (t.account, t.appid, t.region),
                |t| recorded_time(t.updated_at),
            )?,
            queue: rows(
                |number, e| t!("backup.bad_queue", number = number, error = e),
                queue,
                |q: &QueueRow| q.account,
                |q| {
                    recorded_time(q.updated_at)?;
                    if q.games.len() > queue::MAX {
                        return Err(t!("queue.full", max = queue::MAX));
                    }
                    let games: HashSet<_> = q.games.iter().collect();
                    if games.len() < q.games.len() {
                        return Err(t!("backup.repeated"));
                    }
                    Ok(())
                },
            )?,
            history: HistoryRows {
                playtime: rows(
                    |number, e| t!("backup.bad_play_record", number = number, error = e),
                    playtime,
                    |p: &PlayRow| (p.account, p.appid, p.source, p.day, p.computer.clone()),
                    |p| recorded_day(p.day),
                )?,
                reads: rows(
                    |number, e| t!("backup.bad_read_day", number = number, error = e),
                    reads,
                    |r: &ReadRow| (r.account, r.source, r.day, r.computer.clone()),
                    |r| recorded_day(r.day),
                )?,
                prices: rows(
                    |number, e| t!("backup.bad_price_record", number = number, error = e),
                    prices,
                    |p: &PriceRow| (p.appid, p.region, p.at),
                    |p| {
                        let too_big = |cents| i64::try_from(cents).is_err();
                        recorded_time(p.at)?;
                        if too_big(p.final_cents) || too_big(p.original_cents) {
                            Err(t!("backup.price_out_of_range"))
                        } else if p.discount_pct > 100 {
                            Err(t!("backup.discount_over_100"))
                        } else {
                            Ok(())
                        }
                    },
                )?,
            },
            settings: parse_settings(settings)?,
        };
        backup.name_computer();
        Ok(backup)
    }

    /// Records without an id are all of one computer, but it is not known which: they get a name
    /// after the backup. Two such backups can be from two computers, so they do not share one, and
    /// restoring one of them again finds the records it brought before.
    fn name_computer(&mut self) {
        let name = format!("backup-{}", self.created_at);
        let play = self.history.playtime.iter_mut();
        let reads = self.history.reads.iter_mut();
        for (source, computer) in play
            .map(|p| (p.source, &mut p.computer))
            .chain(reads.map(|r| (r.source, &mut r.computer)))
        {
            if source == PlaySource::Local && computer.is_none() {
                *computer = Some(name.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use crate::region::Region;
    use serde_json::json;

    /// A self-made backup with one row of each kind of data.
    fn sample() -> Value {
        json!({
            "format": "buy-and-hold-backup", "version": 3, "app_version": "0.6.0", "created_at": 1_700_000_000,
            "data": {
                "notes": [{"account": 1, "appid": 620, "status": "finished", "rating": 4,
                           "note": "good", "updated_at": 5}],
                "playtime": [{"account": 1, "appid": 620, "source": "local",
                              "day": "2026-12-16", "minutes": 90, "computer": "a1"}],
                "reads": [{"account": 1, "source": "local", "day": "2026-12-16",
                           "computer": "a1"}],
                "prices": [{"appid": 620, "region": "US", "at": 5, "final_cents": 8000,
                            "original_cents": 26800, "discount_pct": 70}],
                "settings": {"account_id": 1, "views": [{"name": "我的檢視"}], "region": "JP", // cjk-ok: a view name that is not ASCII
                             "filter": {"price_max": 300, "price_region": "KR"}}
            }
        })
    }

    fn parse(v: &Value) -> Result<Backup, String> {
        Backup::parse(v.to_string().as_bytes())
    }

    #[test]
    fn parsed_file_writes_back_the_same_content() {
        let b = parse(&sample()).unwrap();
        assert_eq!(b.settings.views[0].name, "我的檢視"); // cjk-ok: a view name that is not ASCII
        let again: Value = serde_json::from_str(&b.to_json().unwrap()).unwrap();
        for part in ["notes", "playtime", "reads", "prices"] {
            assert_eq!(again["data"][part], sample()["data"][part], "{part}");
        }
        assert_eq!(parse(&again).unwrap().to_json(), b.to_json());
    }

    #[test]
    fn only_the_time_may_differ() {
        let of = |change: fn(&mut Backup)| {
            let mut b = parse(&sample()).unwrap();
            change(&mut b);
            b.to_json().unwrap()
        };
        let same = |a: &str, b: &str| same_but_time(a.as_bytes(), b.as_bytes());
        let first = of(|_| {});
        assert!(same(&first, &first));
        assert!(same(&first, &of(|b| b.created_at = 5)));
        assert!(!same(&first, &of(|b| b.notes[0].rating = Some(3))));
        assert!(!same(&first, &of(|b| b.app_version = "0.7.0".into())));
        // A text in the data that looks like the time.
        let remark = |b: &mut Backup| b.notes[0].note = "\"created_at\":1".into();
        assert!(!same(&first, &of(remark)));
        for broken in ["", "{}", &first[..60]] {
            assert!(!same(&first, broken) && !same(broken, &first), "{broken}");
        }
        assert!(!same("", ""), "not backups");
    }

    /// A backup without a day has no field for it, so versions before it can still read it.
    #[test]
    fn finish_days_are_carried_and_checked() {
        let b = parse(&sample()).unwrap();
        assert_eq!(b.notes[0].finished_on, None);
        assert!(!b.to_json().unwrap().contains("finished_on"));
        let with = |note: Value| {
            let mut v = sample();
            v["data"]["notes"] = json!([note]);
            v
        };
        let note = |day: &str| {
            json!({"account": 1, "appid": 620, "status": "finished", "rating": 4, "note": "good",
                   "finished_on": day, "updated_at": 5})
        };
        // A day alone is kept too, and a future one can come from a clock that was ahead.
        let alone = json!({"account": 1, "appid": 620, "status": null, "rating": null, "note": "",
                           "finished_on": "1970-01-01", "updated_at": 5});
        for note in [note("2026-03-04"), note("2999-01-01"), alone] {
            let b = parse(&with(note.clone())).unwrap();
            let again: Value = serde_json::from_str(&b.to_json().unwrap()).unwrap();
            assert_eq!(again["data"]["notes"][0], note);
        }
        for bad in ["1969-12-31", "2026-3-4", "2026-02-30"] {
            let e = parse(&with(note(bad))).err().unwrap();
            assert!(e.contains("Note 1 is not valid") && e.contains(bad), "{e}");
        }
    }

    #[test]
    fn own_tags_are_carried_and_checked() {
        assert!(parse(&sample()).unwrap().my_tags.is_empty(), "none in it");
        let tag = |account: u32, appid: u32, name: &str| json!({"account": account, "appid": appid, "name": name, "updated_at": 7});
        let with = |tags: Value| {
            let mut v = sample();
            v["data"]["my_tags"] = tags;
            v
        };
        let tags = json!([
            tag(1, 620, "short"),
            tag(1, 620, "Deck"),
            tag(2, 620, "short")
        ]);
        let b = parse(&with(tags.clone())).unwrap();
        let again: Value = serde_json::from_str(&b.to_json().unwrap()).unwrap();
        assert_eq!(again["data"]["my_tags"], tags);
        for (bad, why) in [
            (
                json!([tag(1, 620, "short"), tag(1, 620, "a\nb")]),
                "Own tag 2 is not valid",
            ),
            (json!([tag(1, 620, "short"), tag(1, 620, " SHORT")]), "2"),
            (
                json!([{"account": 1, "appid": 620, "name": "a"}]),
                "Own tag 1 ",
            ),
        ] {
            let e = parse(&with(bad)).err().unwrap();
            assert!(e.contains(why), "{e}");
        }
    }

    #[test]
    fn targets_are_carried_and_checked() {
        assert!(parse(&sample()).unwrap().targets.is_empty(), "none in it");
        let target = |appid: u32, region: &str, at: i64| json!({"account": 1, "appid": appid, "region": region, "cents": 500, "updated_at": at});
        let with = |targets: Value| {
            let mut v = sample();
            v["data"]["targets"] = targets;
            v
        };
        let targets = json!([target(620, "US", 0), target(620, "TW", 7)]);
        let b = parse(&with(targets.clone())).unwrap();
        let again: Value = serde_json::from_str(&b.to_json().unwrap()).unwrap();
        assert_eq!(again["data"]["targets"], targets);
        for (bad, why) in [
            (
                json!([target(1, "US", 1), target(1, "US", 2)]),
                "Target price 2 is not valid",
            ),
            (json!([target(1, "XX", 1)]), "Target price 1 is not valid"),
            (json!([target(1, "US", -1)]), "the time is out of range"),
            (
                json!([target(1, "US", MAX_TIME + 1)]),
                "the time is out of range",
            ),
        ] {
            let e = parse(&with(bad)).err().unwrap();
            assert!(e.contains(why), "{e}");
        }
    }

    #[test]
    fn queues_are_carried_and_checked() {
        assert!(parse(&sample()).unwrap().queue.is_empty(), "none in it");
        let queue = |account: u32, games: &[u32], at: i64| json!({"account": account, "games": games, "updated_at": at});
        let with = |queues: Value| {
            let mut v = sample();
            v["data"]["queue"] = queues;
            v
        };
        let full: Vec<u32> = (0..200).collect();
        let queues = json!([queue(1, &[620, 10], 0), queue(2, &full, 7)]);
        let b = parse(&with(queues.clone())).unwrap();
        let again: Value = serde_json::from_str(&b.to_json().unwrap()).unwrap();
        assert_eq!(again["data"]["queue"], queues);
        let more: Vec<u32> = (0..201).collect();
        for (bad, why) in [
            (
                json!([queue(1, &[1], 1), queue(1, &[2], 2)]),
                "Queue 2 is not valid",
            ),
            (json!([queue(1, &[5, 6, 5], 1)]), "Queue 1 is not valid"),
            (json!([queue(1, &more, 1)]), "at most 200 games"),
            (json!([queue(1, &[1], -1)]), "the time is out of range"),
        ] {
            let e = parse(&with(bad)).err().unwrap();
            assert!(e.contains(why), "{e}");
        }
    }

    /// Version 2 has no computer ids: what is from a local file gets one name for the whole backup,
    /// the owned list none.
    #[test]
    fn version_2_is_read_as_the_records_of_one_computer() {
        let mut v = sample();
        v["version"] = json!(2);
        for part in ["playtime", "reads"] {
            let rows = v["data"][part].as_array_mut().unwrap();
            rows[0].as_object_mut().unwrap().remove("computer");
            let mut owned = rows[0].clone();
            owned["source"] = json!("owned");
            rows.push(owned);
        }
        let b = parse(&v).unwrap();
        let name = Some("backup-1700000000".to_string());
        let play: Vec<_> = b.history.playtime.iter().map(|p| &p.computer).collect();
        let reads: Vec<_> = b.history.reads.iter().map(|r| &r.computer).collect();
        assert_eq!(play, [&name, &None]);
        assert_eq!(reads, [&name, &None]);
    }

    #[test]
    fn one_day_on_two_computers_is_not_a_repeat() {
        let mut v = sample();
        for part in ["playtime", "reads"] {
            let mut other = v["data"][part][0].clone();
            other["computer"] = json!("b2");
            v["data"][part].as_array_mut().unwrap().push(other);
        }
        let h = parse(&v).unwrap().history;
        assert_eq!((h.playtime.len(), h.reads.len()), (2, 2));
        assert_eq!(h.reads[1].computer.as_deref(), Some("b2"));
    }

    #[test]
    fn regions_of_prices_and_settings_are_kept() {
        let b = parse(&sample()).unwrap();
        assert_eq!(b.history.prices[0].region, Region::Us);
        assert_eq!(b.settings.region, Region::Jp);
        assert_eq!(b.settings.filter.price_region, Some(Region::Kr));
        // The same game at the same time in two regions is not a repeat.
        let mut v = sample();
        let mut tw = v["data"]["prices"][0].clone();
        tw["region"] = json!("TW");
        v["data"]["prices"].as_array_mut().unwrap().push(tw);
        let regions: Vec<Region> = parse(&v)
            .unwrap()
            .history
            .prices
            .iter()
            .map(|p| p.region)
            .collect();
        assert_eq!(regions, [Region::Us, Region::Tw]);
    }

    /// A sample from before store regions.
    fn without_regions() -> Value {
        let mut v = sample();
        v["data"]["prices"][0]
            .as_object_mut()
            .unwrap()
            .remove("region");
        let settings = v["data"]["settings"].as_object_mut().unwrap();
        settings.remove("region");
        settings["filter"]
            .as_object_mut()
            .unwrap()
            .remove("price_region");
        v
    }

    /// The ids of picked friends are in a backup, no names; one from before them has none.
    #[test]
    fn picked_friends_are_carried() {
        let mut v = sample();
        assert!(parse(&v).unwrap().settings.filter.friends.is_empty());
        v["data"]["settings"]["filter"] = json!({"friends": [222, 111]});
        let backup = parse(&v).unwrap();
        assert_eq!(backup.settings.filter.friends, [222, 111]);
        let again = Backup::parse(backup.to_json().unwrap().as_bytes()).unwrap();
        assert_eq!(again.settings.filter.friends, [222, 111]);
    }

    #[test]
    fn column_choices_are_carried_and_cleaned() {
        let mut v = without_regions();
        let settings = &mut v["data"]["settings"];
        settings["column_widths"] = json!({"price": 0, "tags": 200});
        settings["hidden_columns"] = json!(["tags", "x"]);
        settings["column_order"] = json!(["tags", "score", "x"]);
        let b = parse(&v).unwrap();
        let s = &b.settings;
        assert_eq!(s.column_widths, [("tags".to_string(), 200)].into());
        assert_eq!(s.hidden_columns, ["tags", "price"]);
        assert_eq!(s.column_order[1..5], ["name", "tags", "rating", "players"]);
        let again = Backup::parse(b.to_json().unwrap().as_bytes()).unwrap();
        assert_eq!(again.settings.hidden_columns, s.hidden_columns);
        assert_eq!(again.settings.column_order, s.column_order);
    }

    /// Column widths saved under an old column title are read under the column's id.
    #[test]
    fn old_column_titles_become_ids() {
        let mut v = without_regions();
        v["data"]["settings"]["column_widths"] = json!({"名稱": 300, "price": 120, "x": 1}); // cjk-ok: an old Chinese column title
        let b = parse(&v).unwrap();
        let want = [("name".to_string(), 300), ("price".to_string(), 120)];
        assert_eq!(b.settings.column_widths, want.into());
        let again: Value = serde_json::from_str(&b.to_json().unwrap()).unwrap();
        assert_eq!(again["format"], "buy-and-hold-backup");
        assert_eq!(again["version"], 3);
        for part in ["notes", "playtime", "reads"] {
            assert_eq!(again["data"][part], v["data"][part], "{part}");
        }
        v["data"]["prices"][0]["region"] = json!("TW");
        assert_eq!(again["data"]["prices"], v["data"]["prices"]);
    }

    /// Backups from before store regions are all from Taiwan: their prices, their region, and
    /// the region of their price limit.
    #[test]
    fn backups_without_regions_are_from_taiwan() {
        let b = parse(&without_regions()).unwrap();
        assert_eq!(b.history.prices[0].region, Region::Tw);
        assert_eq!(b.settings.region, Region::Tw);
        assert_eq!(b.settings.filter.price_region, None);
        assert_eq!(b.settings.filter.price_max_region(), Some(Region::Tw));
        // Version 2 with regions keeps them.
        assert_eq!(
            parse(&sample()).unwrap().history.prices[0].region,
            Region::Us
        );
    }

    #[test]
    fn format_name_and_version_belong_together() {
        with_lang(Lang::ZhTw, || {
            for (format, version, want) in [
                ("buy-and-hold-backup", 4, "請先更新程式"), // cjk-ok: zh-TW wording
                ("buy-and-hold-backup", 1, "不是有效的備份檔"), // cjk-ok: zh-TW wording
                ("buy-and-hold-backup", 0, "不是有效的備份檔"), // cjk-ok: zh-TW wording
                ("another-backup", 2, "不是本程式的備份檔"), // cjk-ok: zh-TW wording
            ] {
                let mut v = sample();
                v["format"] = json!(format);
                v["version"] = json!(version);
                let err = parse(&v).err().unwrap();
                assert!(err.contains(want), "{format} {version}: {err}");
            }
        });
    }

    #[test]
    fn any_bad_value_rejects_the_whole_file() {
        with_lang(Lang::ZhTw, || {
            assert!(
                Backup::parse(b"{\"format\":").is_err(),
                "a half-written file"
            );
            assert!(Backup::parse(b"[]").is_err());
            for (path, value, want) in [
                ("/format", json!("x"), "不是本程式的備份檔"), // cjk-ok: zh-TW wording
                ("/version", json!("2"), "不是有效的備份檔"),  // cjk-ok: zh-TW wording
                ("/data/notes", json!(null), "格式不對"),      // cjk-ok: zh-TW wording
                ("/data/notes/0/status", json!("done"), "註記第 1 筆"), // cjk-ok: zh-TW wording
                ("/data/notes/0/rating", json!(6), "自評不在 1–5"), // cjk-ok: zh-TW wording
                ("/data/notes/0/account", json!(-1), "註記第 1 筆"), // cjk-ok: zh-TW wording
                ("/data/playtime/0/source", json!("cloud"), "遊玩紀錄第 1 筆"), // cjk-ok: zh-TW wording
                ("/data/playtime/0/day", json!("2026-02-30"), "日期不對"), // cjk-ok: zh-TW wording
                ("/data/playtime/0/day", json!("2026-2-3"), "日期不對"),   // cjk-ok: zh-TW wording
                (
                    "/data/playtime/0/minutes",
                    json!(1_u64 << 32),
                    "遊玩紀錄第 1 筆", // cjk-ok: zh-TW wording
                ),
                ("/data/playtime/0/day", json!("2025-12-31"), "日期不對"), // cjk-ok: zh-TW wording
                ("/data/reads/0/day", json!("yesterday"), "讀取日期第 1 筆"), // cjk-ok: zh-TW wording
                ("/data/reads/0/day", json!("0001-01-01"), "日期不對"), // cjk-ok: zh-TW wording
                ("/data/prices/0/at", json!(i64::MAX), "時間超出範圍"), // cjk-ok: zh-TW wording
                (
                    "/data/prices/0/final_cents",
                    json!(u64::MAX),
                    "價格超出範圍", // cjk-ok: zh-TW wording
                ),
                ("/data/prices/0/discount_pct", json!(101), "折扣"), // cjk-ok: zh-TW wording
                ("/data/prices/0/region", json!("EU"), "價格紀錄第 1 筆"), // cjk-ok: zh-TW wording
                ("/data/settings/region", json!("EU"), "設定不對"),  // cjk-ok: zh-TW wording
                ("/data/settings/account_id", json!("one"), "設定不對"), // cjk-ok: zh-TW wording
                ("/data/settings/views", json!([{"sort": [1]}]), "設定不對"), // cjk-ok: zh-TW wording
            ] {
                let mut v = sample();
                *v.pointer_mut(path).unwrap() = value;
                let err = parse(&v)
                    .err()
                    .unwrap_or_else(|| panic!("{path} should be rejected"));
                assert!(err.contains(want), "{path}: {err}");
            }
        });
    }

    #[test]
    fn values_at_the_limits_are_accepted() {
        for (path, value) in [
            // Free for a limited time.
            ("/data/prices/0/discount_pct", json!(100)),
            ("/data/prices/0/final_cents", json!(0)),
            ("/data/prices/0/at", json!(0)),
            ("/data/prices/0/at", json!(MAX_TIME)),
            ("/data/playtime/0/day", json!("2026-01-01")),
            ("/data/reads/0/day", json!("2026-01-01")),
            // Recorded while the clock was ahead.
            ("/data/playtime/0/day", json!("2999-12-31")),
            ("/data/reads/0/day", json!("2999-12-31")),
            ("/data/notes/0/rating", json!(1)),
            ("/data/notes/0/rating", json!(RATING_MAX)),
        ] {
            let mut v = sample();
            *v.pointer_mut(path).unwrap() = value.clone();
            assert!(parse(&v).is_ok(), "{path} {value}");
        }
    }

    #[test]
    fn missing_extra_and_repeated_rows_are_rejected() {
        with_lang(Lang::ZhTw, || {
            for part in ["notes", "playtime", "reads", "prices"] {
                let first = sample()["data"][part][0].clone();
                for name in first.as_object().unwrap().keys() {
                    let mut v = sample();
                    v["data"][part][0].as_object_mut().unwrap().remove(name);
                    // A price without a region is from Taiwan (from before there were regions), and
                    // a record without a computer from before there were ids.
                    let optional =
                        (part, name.as_str()) == ("prices", "region") || name == "computer";
                    assert_eq!(parse(&v).is_err(), !optional, "{part} without {name}");
                }
                let mut v = sample();
                v["data"][part][0]["extra"] = json!(1);
                assert!(parse(&v).is_err(), "{part} with an extra field");
                let mut v = sample();
                v["data"][part].as_array_mut().unwrap().push(first);
                let err = parse(&v).err().unwrap();
                assert!(err.contains("第 2 筆") && err.contains("重複"), "{err}"); // cjk-ok: zh-TW wording
                let mut v = sample();
                v["data"].as_object_mut().unwrap().remove(part);
                assert!(parse(&v).is_err(), "without {part}");
            }
            let mut v = sample();
            v["data"]["notes"][0] = json!({"account": 1, "appid": 620, "status": null,
            "rating": null, "note": " ", "updated_at": 5});
            assert!(parse(&v).err().unwrap().contains("沒有內容")); // cjk-ok: zh-TW wording
            let mut v = sample();
            v["data"]["settings"]["views"][0]["future"] = json!(true);
            assert!(parse(&v).err().unwrap().contains("future"));
            // An older backup has no language; one that is not known is not replaced silently.
            for (language, ok) in [("ja", true), ("system", true), ("fr", false)] {
                let mut v = sample();
                v["data"]["settings"]["language"] = json!(language);
                let result = parse(&v);
                assert_eq!(result.is_ok(), ok, "{language}");
                assert!(result.err().is_none_or(|e| e.contains("設定不對"))); // cjk-ok: zh-TW wording
            }
            // Only the missing settings fields take their default values.
            let mut v = sample();
            v["data"]["settings"] = json!({});
            assert!(parse(&v).is_ok());
        });
    }

    /// The whole texts; only what the JSON parser says is left out.
    #[test]
    fn problems_in_both_languages() {
        let problems = [
            ("/format", json!("x")),
            ("/version", json!(1)),
            ("/version", json!(4)),
            ("/data/notes/0/rating", json!(6)),
            (
                "/data/notes/0",
                json!({"account": 1, "appid": 620, "status": null,
                "rating": null, "note": " ", "updated_at": 5}),
            ),
            ("/data/prices/0/at", json!(-1)),
            ("/data/prices/0/original_cents", json!(u64::MAX)),
            ("/data/prices/0/discount_pct", json!(101)),
            ("/data/settings/future", json!(1)),
            ("/data/notes", json!(null)),
            ("/data/playtime/0/source", json!("cloud")),
            ("/data/reads/0/day", json!(5)),
            ("/data/settings/account_id", json!("x")),
        ];
        let messages = || {
            let mut shown: Vec<String> = problems
                .iter()
                .map(|(path, value)| {
                    let mut v = sample();
                    if *path == "/data/settings/future" {
                        v["data"]["settings"]["future"] = value.clone();
                    } else {
                        *v.pointer_mut(path).unwrap() = value.clone();
                    }
                    parse(&v).err().unwrap()
                })
                .collect();
            let mut v = sample();
            let first = v["data"]["reads"][0].clone();
            v["data"]["reads"].as_array_mut().unwrap().push(first);
            shown.push(parse(&v).err().unwrap());
            shown.push(Backup::parse(b"{").err().unwrap());
            shown
        };
        for (lang, want) in [
            (
                Lang::En,
                [
                    "This is not a backup file of this app",
                    "This is not a valid backup file: the format name and the version do not match",
                    "The backup is from a newer version (format 4). Update the app before restoring it",
                    "Note 1 is not valid: the rating is not between 1 and 5",
                    "Note 1 is not valid: it is empty",
                    "Price record 1 is not valid: the time is out of range",
                    "Price record 1 is not valid: the price is out of range",
                    "Price record 1 is not valid: the discount is over 100%",
                    "The settings are not valid: unknown field future",
                    "The backup file has the wrong format: ",
                    "Playtime record 1 is not valid: ",
                    "Entry 1 of the reading dates is not valid: ",
                    "The settings are not valid: ",
                    "Entry 2 of the reading dates is not valid: it repeats an earlier one",
                    "The file is not complete JSON: ",
                ],
            ),
            (
                Lang::ZhTw,
                [
                    "這不是本程式的備份檔",                               // cjk-ok: zh-TW wording
                    "這不是有效的備份檔：格式名稱和版本不符",             // cjk-ok: zh-TW wording
                    "備份檔來自較新的版本（格式 4），請先更新程式再還原", // cjk-ok: zh-TW wording
                    "註記第 1 筆不對：自評不在 1–5 之間",                 // cjk-ok: zh-TW wording
                    "註記第 1 筆不對：沒有內容",                          // cjk-ok: zh-TW wording
                    "價格紀錄第 1 筆不對：時間超出範圍",                  // cjk-ok: zh-TW wording
                    "價格紀錄第 1 筆不對：價格超出範圍",                  // cjk-ok: zh-TW wording
                    "價格紀錄第 1 筆不對：折扣超過 100%",                 // cjk-ok: zh-TW wording
                    "設定不對：不認得的欄位 future",                      // cjk-ok: zh-TW wording
                    "備份檔格式不對：",                                   // cjk-ok: zh-TW wording
                    "遊玩紀錄第 1 筆不對：",                              // cjk-ok: zh-TW wording
                    "讀取日期第 1 筆不對：",                              // cjk-ok: zh-TW wording
                    "設定不對：",                                         // cjk-ok: zh-TW wording
                    "讀取日期第 2 筆不對：和前面的重複",                  // cjk-ok: zh-TW wording
                    "檔案不是完整的 JSON：",                              // cjk-ok: zh-TW wording
                ],
            ),
        ] {
            let shown = with_lang(lang, messages);
            assert_eq!(shown.len(), want.len());
            for (text, want) in shown.iter().zip(want) {
                // Those that end with a colon go on with the parser's words.
                if want.ends_with([
                    ' ', '：', // cjk-ok: zh-TW colon
                ]) {
                    assert!(text.starts_with(want) && text.len() > want.len(), "{text}");
                } else {
                    assert_eq!(text, want);
                }
            }
        }
    }
}
