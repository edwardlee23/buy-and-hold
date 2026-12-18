//! 備份檔：全部帳號的註記、歷史紀錄與設定，不含 API key。
//!
//! 這裡只有格式與檢查；讀寫檔案與還原在 src/app/backup.rs。格式變到舊程式讀不懂，
//! 或會讀錯時，VERSION 要加 1。

use std::collections::HashSet;
use std::hash::Hash;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::history::{HistoryRows, PlayRow, PriceRow, ReadRow};
use crate::notes::{NoteRow, RATING_MAX};
use crate::region::Region;
use crate::settings::{Settings, upgrade_column_widths};
use crate::t;

const FORMAT: &str = "buy-and-hold-backup";
/// 3: price records and settings have a store region.
const VERSION: u32 = 3;
/// The version before store regions: its prices and its price limit are all from Taiwan, the
/// region that rows and settings without one get.
const NO_REGIONS: u32 = 2;
/// Backups of the app under its earlier name: the same content, only ever in this version.
const OLD_FORMAT: &str = "steam-collection-sorter-backup";
const OLD_VERSION: u32 = 1;

/// 西元 9999 年底（Unix 秒）；更晚的時間一定不對。
const MAX_TIME: i64 = 253_402_300_799;

/// 一份備份的內容。
pub struct Backup {
    /// 產生備份的程式版本。
    pub app_version: String,
    /// 備份的時間（Unix 秒）。
    pub created_at: i64,
    pub notes: Vec<NoteRow>,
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
    /// 不放在最上層：註記匯入只看 version 與 notes，會把全部帳號的註記匯入目前帳號。
    data: D,
}

#[derive(Serialize)]
struct DataOut<'a> {
    notes: &'a [NoteRow],
    playtime: &'a [PlayRow],
    reads: &'a [ReadRow],
    prices: &'a [PriceRow],
    settings: &'a Settings,
}

/// 各筆先不解析，錯誤訊息才能指出是哪一筆。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DataIn {
    notes: Vec<Value>,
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

/// input 裡有、解析後卻不見的欄位，例如較新版本的設定；直接套用會默默少掉它。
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
            settings.column_widths = upgrade_column_widths(settings.column_widths);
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
                playtime: &self.history.playtime,
                reads: &self.history.reads,
                prices: &self.history.prices,
                settings: &self.settings,
            },
        })
        .map_err(|e| e.to_string())
    }

    /// 檢查並解析整份檔案；任何一筆不對就回傳錯誤。
    pub fn parse(json: &[u8]) -> Result<Backup, String> {
        let value: Value =
            serde_json::from_slice(json).map_err(|e| t!("backup.not_json", error = e))?;
        // 先看版本：較新的格式解析不了時，才說得出原因。
        let version = value["version"].as_u64();
        match value["format"].as_str() {
            Some(FORMAT)
                if version == Some(VERSION.into()) || version == Some(NO_REGIONS.into()) => {}
            Some(OLD_FORMAT) if version == Some(OLD_VERSION.into()) => {}
            Some(FORMAT) if version > Some(VERSION.into()) => {
                return Err(t!("backup.too_new", version = version.unwrap_or_default()));
            }
            Some(FORMAT | OLD_FORMAT) => {
                return Err(t!("backup.version_mismatch"));
            }
            _ => return Err(t!("backup.not_ours")),
        }
        let mut value = value;
        if version != Some(VERSION.into()) {
            // From before store regions: every price is from Taiwan.
            let prices = value
                .pointer_mut("/data/prices")
                .and_then(Value::as_array_mut);
            for p in prices
                .into_iter()
                .flatten()
                .filter_map(Value::as_object_mut)
            {
                p.entry("region")
                    .or_insert_with(|| Value::from(Region::Tw.code()));
            }
        }
        let file: BackupFile<DataIn> =
            serde_json::from_value(value).map_err(|e| t!("backup.bad_format", error = e))?;
        let DataIn {
            notes,
            playtime,
            reads,
            prices,
            settings,
        } = file.data;
        Ok(Backup {
            app_version: file.app_version,
            created_at: file.created_at,
            notes: rows(
                |number, e| t!("backup.bad_note", number = number, error = e),
                notes,
                |n: &NoteRow| (n.account, n.appid),
                |n| match n.rating {
                    Some(r) if !(1..=RATING_MAX).contains(&r) => {
                        Err(t!("backup.rating_out_of_range", max = RATING_MAX))
                    }
                    _ if n.is_empty() => Err(t!("backup.empty_note")),
                    _ => Ok(()),
                },
            )?,
            history: HistoryRows {
                playtime: rows(
                    |number, e| t!("backup.bad_play_record", number = number, error = e),
                    playtime,
                    |p: &PlayRow| (p.account, p.appid, p.source, p.day),
                    |_| Ok(()),
                )?,
                reads: rows(
                    |number, e| t!("backup.bad_read_day", number = number, error = e),
                    reads,
                    |r: &ReadRow| (r.account, r.source, r.day),
                    |_| Ok(()),
                )?,
                prices: rows(
                    |number, e| t!("backup.bad_price_record", number = number, error = e),
                    prices,
                    |p: &PriceRow| (p.appid, p.region, p.at),
                    |p| {
                        let too_big = |cents| i64::try_from(cents).is_err();
                        if !(0..=MAX_TIME).contains(&p.at) {
                            Err(t!("backup.time_out_of_range"))
                        } else if too_big(p.final_cents) || too_big(p.original_cents) {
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
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use serde_json::json;

    /// 自編的備份，每種資料各一筆。
    fn sample() -> Value {
        json!({
            "format": "buy-and-hold-backup", "version": 3, "app_version": "0.6.0", "created_at": 1_700_000_000,
            "data": {
                "notes": [{"account": 1, "appid": 620, "status": "finished", "rating": 4,
                           "note": "好", "updated_at": 5}],
                "playtime": [{"account": 1, "appid": 620, "source": "local",
                              "day": "2026-12-16", "minutes": 90}],
                "reads": [{"account": 1, "source": "local", "day": "2026-12-16"}],
                "prices": [{"appid": 620, "region": "US", "at": 5, "final_cents": 8000,
                            "original_cents": 26800, "discount_pct": 70}],
                "settings": {"account_id": 1, "views": [{"name": "我的檢視"}], "region": "JP",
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
        assert_eq!(b.settings.views[0].name, "我的檢視");
        let again: Value = serde_json::from_str(&b.to_json().unwrap()).unwrap();
        for part in ["notes", "playtime", "reads", "prices"] {
            assert_eq!(again["data"][part], sample()["data"][part], "{part}");
        }
        assert_eq!(parse(&again).unwrap().to_json(), b.to_json());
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

    /// A sample from before store regions, in the old format or as version 2.
    fn without_regions(format: &str, version: u32) -> Value {
        let mut v = sample();
        v["format"] = json!(format);
        v["version"] = json!(version);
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

    /// A backup of the app under its earlier name, written before columns had ids.
    #[test]
    fn version_1_is_read_and_written_back_as_version_3() {
        let mut v = without_regions("steam-collection-sorter-backup", 1);
        v["data"]["settings"]["column_widths"] = json!({"名稱": 300, "price": 120, "x": 1});
        let b = parse(&v).unwrap();
        let want = [("name".to_string(), 300), ("price".to_string(), 120)];
        assert_eq!(b.settings.column_widths, want.into());
        assert_eq!(b.app_version, "0.6.0");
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
        for (format, version) in [
            ("steam-collection-sorter-backup", 1),
            ("buy-and-hold-backup", 2),
        ] {
            let b = parse(&without_regions(format, version)).unwrap();
            assert_eq!(b.history.prices[0].region, Region::Tw, "{version}");
            assert_eq!(b.settings.region, Region::Tw, "{version}");
            assert_eq!(b.settings.filter.price_region, None, "{version}");
            assert_eq!(b.settings.filter.price_max_region(), Some(Region::Tw));
        }
        // Version 3 has to say.
        let v = without_regions("buy-and-hold-backup", 3);
        assert!(parse(&v).is_err());
    }

    #[test]
    fn format_name_and_version_belong_together() {
        with_lang(Lang::ZhTw, || {
            for (format, version, want) in [
                ("buy-and-hold-backup", 4, "請先更新程式"),
                ("buy-and-hold-backup", 1, "不是有效的備份檔"),
                ("buy-and-hold-backup", 0, "不是有效的備份檔"),
                ("steam-collection-sorter-backup", 0, "不是有效的備份檔"),
                ("steam-collection-sorter-backup", 2, "不是有效的備份檔"),
                ("steam-collection-sorter-backup", 3, "不是有效的備份檔"),
                ("another-backup", 2, "不是本程式的備份檔"),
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
            assert!(Backup::parse(b"{\"format\":").is_err(), "寫到一半的檔案");
            assert!(Backup::parse(b"[]").is_err());
            for (path, value, want) in [
                ("/format", json!("x"), "不是本程式的備份檔"),
                ("/version", json!("2"), "不是有效的備份檔"),
                ("/data/notes", json!(null), "格式不對"),
                ("/data/notes/0/status", json!("done"), "註記第 1 筆"),
                ("/data/notes/0/rating", json!(6), "自評不在 1–5"),
                ("/data/notes/0/account", json!(-1), "註記第 1 筆"),
                ("/data/playtime/0/source", json!("cloud"), "遊玩紀錄第 1 筆"),
                ("/data/playtime/0/day", json!("2026-02-30"), "日期不對"),
                ("/data/playtime/0/day", json!("2026-2-3"), "日期不對"),
                (
                    "/data/playtime/0/minutes",
                    json!(1_u64 << 32),
                    "遊玩紀錄第 1 筆",
                ),
                ("/data/reads/0/day", json!("昨天"), "讀取日期第 1 筆"),
                ("/data/prices/0/at", json!(i64::MAX), "時間超出範圍"),
                (
                    "/data/prices/0/final_cents",
                    json!(u64::MAX),
                    "價格超出範圍",
                ),
                ("/data/prices/0/discount_pct", json!(101), "折扣"),
                ("/data/prices/0/region", json!("EU"), "價格紀錄第 1 筆"),
                ("/data/settings/region", json!("EU"), "設定不對"),
                ("/data/settings/account_id", json!("一"), "設定不對"),
                ("/data/settings/views", json!([{"sort": [1]}]), "設定不對"),
            ] {
                let mut v = sample();
                *v.pointer_mut(path).unwrap() = value;
                let err = parse(&v).err().unwrap_or_else(|| panic!("{path} 應該拒絕"));
                assert!(err.contains(want), "{path}：{err}");
            }
        });
    }

    #[test]
    fn values_at_the_limits_are_accepted() {
        for (path, value) in [
            // 限時免費。
            ("/data/prices/0/discount_pct", json!(100)),
            ("/data/prices/0/final_cents", json!(0)),
            ("/data/prices/0/at", json!(0)),
            ("/data/prices/0/at", json!(MAX_TIME)),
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
                    assert!(parse(&v).is_err(), "{part} 少了 {name}");
                }
                let mut v = sample();
                v["data"][part][0]["extra"] = json!(1);
                assert!(parse(&v).is_err(), "{part} 多了欄位");
                let mut v = sample();
                v["data"][part].as_array_mut().unwrap().push(first);
                let err = parse(&v).err().unwrap();
                assert!(err.contains("第 2 筆") && err.contains("重複"), "{err}");
                let mut v = sample();
                v["data"].as_object_mut().unwrap().remove(part);
                assert!(parse(&v).is_err(), "少了 {part}");
            }
            let mut v = sample();
            v["data"]["notes"][0] = json!({"account": 1, "appid": 620, "status": null,
            "rating": null, "note": " ", "updated_at": 5});
            assert!(parse(&v).err().unwrap().contains("沒有內容"));
            let mut v = sample();
            v["data"]["settings"]["views"][0]["future"] = json!(true);
            assert!(parse(&v).err().unwrap().contains("future"));
            // An older backup has no language; one that is not known is not replaced silently.
            for (language, ok) in [("ja", true), ("system", true), ("fr", false)] {
                let mut v = sample();
                v["data"]["settings"]["language"] = json!(language);
                let result = parse(&v);
                assert_eq!(result.is_ok(), ok, "{language}");
                assert!(result.err().is_none_or(|e| e.contains("設定不對")));
            }
            // 設定只有缺少的欄位用預設值。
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
                    "這不是本程式的備份檔",
                    "這不是有效的備份檔：格式名稱和版本不符",
                    "備份檔來自較新的版本（格式 4），請先更新程式再還原",
                    "註記第 1 筆不對：自評不在 1–5 之間",
                    "註記第 1 筆不對：沒有內容",
                    "價格紀錄第 1 筆不對：時間超出範圍",
                    "價格紀錄第 1 筆不對：價格超出範圍",
                    "價格紀錄第 1 筆不對：折扣超過 100%",
                    "設定不對：不認得的欄位 future",
                    "備份檔格式不對：",
                    "遊玩紀錄第 1 筆不對：",
                    "讀取日期第 1 筆不對：",
                    "設定不對：",
                    "讀取日期第 2 筆不對：和前面的重複",
                    "檔案不是完整的 JSON：",
                ],
            ),
        ] {
            let shown = with_lang(lang, messages);
            assert_eq!(shown.len(), want.len());
            for (text, want) in shown.iter().zip(want) {
                // Those that end with a colon go on with the parser's words.
                if want.ends_with([' ', '：']) {
                    assert!(text.starts_with(want) && text.len() > want.len(), "{text}");
                } else {
                    assert_eq!(text, want);
                }
            }
        }
    }
}
