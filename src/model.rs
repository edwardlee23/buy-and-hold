//! 資料模型、多層排序與篩選。

use serde::{Deserialize, Serialize};

use crate::filter::{FilterContext, extra_matches, release_bounds};
use crate::history::PriceTrend;
pub use crate::notes::{Note, NoteStatus};
use crate::region::Region;
pub use crate::steam::achievements::Achievements;
use std::cmp::Ordering;

/// 評論摘要。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub desc: String,
    /// 好評率的整數百分比；顯示、排序與篩選都用這個值（GetItems 給的原樣保留）。
    pub percent: u32,
    /// 正評數；GetItems 沒有給，是由百分比換算的約略值（算分數用）。
    pub positive: u32,
    pub total: u32,
}

/// 商店標籤：Steam 的標籤 ID 與顯示名稱（繁中；不知道名稱時是替代文字）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    pub id: u32,
    pub name: String,
}

/// 商店價格（以主要單位的百分之一為單位，同 GetItems）；免費遊戲三者都是 0（是有資料，不是無資料）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Price {
    /// The store region it is from: the amounts are in its currency, and it is only compared
    /// with records of the same region.
    pub region: Region,
    pub original_cents: u64,
    pub final_cents: u64,
    /// 折扣百分比；沒有特價是 0。
    pub discount_pct: u8,
    /// 價格快取的抓取時間（Unix 秒）；解析時是 None，建列時由 UI 填入。
    pub updated: Option<i64>,
}

impl Price {
    /// 特價中（折扣大於 0）。
    pub fn on_sale(&self) -> bool {
        self.discount_pct > 0
    }
}

/// 清單中的一列遊戲。
#[derive(Clone, Debug)]
pub struct GameRow {
    pub appid: u32,
    pub name: String,
    /// 種類（game、dlc、music…）：主要取自 GetItems 的 type（換成 appdetails 的名稱），
    /// GetItems 沒有這一款時才用 appdetails 的 type。
    pub kind: Option<String>,
    /// 商店標籤，依權重遞減（appinfo 最多 20 個；表格只顯示前 5 個）。
    pub tags: Vec<Tag>,
    pub review: Option<Review>,
    /// 公開分支最後一次發佈的時間（appinfo 的 timeupdated）。
    pub last_update: Option<i64>,
    /// 顯示用文字：appdetails 的原字串，或 GetItems 的自訂發行日文字（例如預定的季度）；
    /// None 時以 release_ts 顯示日期。
    pub release_date: Option<String>,
    /// 排序用，解析不了則 None。
    pub release_ts: Option<i64>,
    pub playtime_min: u32,
    pub last_played: Option<i64>,
    /// 近 30 天增加的遊玩時數（分鐘，見 history.rs）；沒有紀錄時為 None。
    pub recent_min: Option<u32>,
    /// recent_min 可能含 30 天以前的時數（隔了太久才讀取）。
    pub recent_earlier: bool,
    /// 本機統計檔的成就完成度；沒有統計檔或沒有成就時為 None（見 steam/achievements.rs）。
    pub achievements: Option<Achievements>,
    /// 使用者自己的註記（狀態、自評、備註；見 notes.rs）；沒設定時是空的。
    pub note: Note,
    /// 這一款要不要顯示價格：願望清單上、沒擁有的遊戲才要；false 時價格與折扣欄空白。
    pub price_wanted: bool,
    /// 商店價格（只有 price_wanted 的列會抓）；還沒抓到或不能買時為 None。
    pub price: Option<Price>,
    /// 目前價格和過去的紀錄比較（見 history.rs）；沒有價格時為 None。
    pub price_trend: Option<PriceTrend>,
    /// 加入願望清單的時間（Unix 秒）；不在願望清單上或沒有這個欄位時為 None。
    pub wishlist_added: Option<i64>,
    /// 「下一款玩什麼」分數（0–100，見 score.rs）；建列時依設定算好。
    pub score: Option<f64>,
}

/// 還沒抓到名稱時顯示的佔位字。
pub fn placeholder_name(appid: u32) -> String {
    format!("App {appid}")
}

impl GameRow {
    /// 沒有任何資料的列（不配置記憶體），排序時暫時佔位用。
    fn empty() -> GameRow {
        GameRow {
            appid: 0,
            name: String::new(),
            kind: None,
            tags: Vec::new(),
            review: None,
            last_update: None,
            release_date: None,
            release_ts: None,
            playtime_min: 0,
            last_played: None,
            achievements: None,
            score: None,
            note: Default::default(),
            price_wanted: false,
            price: None,
            wishlist_added: None,
            recent_min: None,
            recent_earlier: false,
            price_trend: None,
        }
    }

    /// 名稱是否為真名（不是 `placeholder_name` 的佔位字）。
    pub fn has_name(&self) -> bool {
        self.name
            .strip_prefix("App ")
            .is_none_or(|rest| rest != self.appid.to_string())
    }

    /// 表格顯示的好評率整數百分比；評論數少於 10 視為無資料。
    /// 排序與篩選門檻也比這個值：同百分比的遊戲才會照下一層排序，
    /// 也不會排除表格上正好顯示門檻值的遊戲。
    pub fn rating_percent(&self) -> Option<u32> {
        self.review
            .as_ref()
            .filter(|r| r.total >= 10)
            .map(|r| r.percent)
    }

    /// 表格顯示的遊玩時數，以 0.1 小時為單位（四捨五入）。
    pub fn playtime_tenths(&self) -> u32 {
        playtime_tenths(self.playtime_min)
    }
}

impl Review {
    /// 由正評數與總數算出百分比（四捨五入，0.5 進位）；total 為 0 時為 0。
    pub fn from_counts(desc: &str, positive: u32, total: u32) -> Review {
        let pct = (u64::from(positive) * 100 + u64::from(total) / 2)
            .checked_div(u64::from(total))
            .unwrap_or(0);
        Review {
            desc: desc.to_owned(),
            percent: u32::try_from(pct).unwrap_or(u32::MAX),
            positive,
            total,
        }
    }
}

/// 分鐘換成 0.1 小時為單位（四捨五入，0.05 進位）；表格與篩選共用。
pub fn playtime_tenths(min: u32) -> u32 {
    min / 6 + u32::from(min % 6 >= 3)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortField {
    Name,
    Tag,
    Rating,
    ReviewCount,
    /// 舊版設定存的是 LastNews（最近公告），讀進來當成最近更新。
    #[serde(alias = "LastNews")]
    LastUpdate,
    Release,
    Playtime,
    LastPlayed,
    /// 近 30 天的遊玩時數。
    Recent,
    /// 「下一款玩什麼」分數（見 score.rs）。
    Score,
    /// 成就完成度（解鎖比例）。
    Achievements,
    /// 註記的狀態（想玩、玩到一半、玩完、放棄的順序）。
    Status,
    /// 註記的自評。
    MyRating,
    /// 售價（願望清單上沒擁有的遊戲）。
    Price,
    /// 折扣百分比。
    Discount,
    /// 加入願望清單的時間。
    WishlistAdded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortKey {
    pub field: SortField,
    pub descending: bool,
}

/// 無資料（None）一律排最後，不論遞增或遞減。
fn cmp_opt<T>(
    a: Option<T>,
    b: Option<T>,
    desc: bool,
    cmp: impl Fn(&T, &T) -> Ordering,
) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => {
            let o = cmp(&x, &y);
            if desc { o.reverse() } else { o }
        }
    }
}

fn cmp_key(
    a: &GameRow,
    b: &GameRow,
    key: SortKey,
    names: Option<(Option<&str>, Option<&str>)>,
) -> Ordering {
    let d = key.descending;
    match key.field {
        // 佔位字「App {appid}」不是真名：當成無資料排最後。
        SortField::Name => match names {
            Some((x, y)) => cmp_opt(x, y, d, |x, y| x.cmp(y)),
            None => cmp_opt(name_key(a), name_key(b), d, |x, y| x.cmp(y)),
        },
        SortField::Tag => cmp_opt(a.tags.first(), b.tags.first(), d, |x, y| {
            x.name.cmp(&y.name).then(x.id.cmp(&y.id))
        }),
        SortField::Rating => cmp_opt(a.rating_percent(), b.rating_percent(), d, |x, y| x.cmp(y)),
        SortField::ReviewCount => cmp_opt(
            a.review.as_ref().map(|r| r.total),
            b.review.as_ref().map(|r| r.total),
            d,
            |x, y| x.cmp(y),
        ),
        SortField::LastUpdate => cmp_opt(a.last_update, b.last_update, d, |x, y| x.cmp(y)),
        SortField::Release => cmp_opt(a.release_ts, b.release_ts, d, |x, y| x.cmp(y)),
        SortField::Playtime => {
            let o = a.playtime_min.cmp(&b.playtime_min);
            if d { o.reverse() } else { o }
        }
        SortField::LastPlayed => cmp_opt(a.last_played, b.last_played, d, |x, y| x.cmp(y)),
        SortField::Recent => cmp_opt(a.recent_min, b.recent_min, d, |x, y| x.cmp(y)),
        SortField::Score => cmp_opt(a.score, b.score, d, |x, y| x.total_cmp(y)),
        SortField::Achievements => cmp_opt(
            a.achievements.map(|x| x.ratio()),
            b.achievements.map(|x| x.ratio()),
            d,
            |x, y| x.total_cmp(y),
        ),
        SortField::Status => cmp_opt(
            a.note.status.map(NoteStatus::rank),
            b.note.status.map(NoteStatus::rank),
            d,
            |x, y| x.cmp(y),
        ),
        SortField::MyRating => cmp_opt(a.note.rating, b.note.rating, d, |x, y| x.cmp(y)),
        // 免費（0 元）是有資料，遞增時排最前。
        SortField::Price => cmp_opt(
            a.price.map(|p| p.final_cents),
            b.price.map(|p| p.final_cents),
            d,
            |x, y| x.cmp(y),
        ),
        SortField::Discount => cmp_opt(
            a.price.map(|p| p.discount_pct),
            b.price.map(|p| p.discount_pct),
            d,
            |x, y| x.cmp(y),
        ),
        SortField::WishlistAdded => cmp_opt(a.wishlist_added, b.wishlist_added, d, |x, y| x.cmp(y)),
    }
}

/// 名稱排序用的鍵：轉小寫；佔位字「App {appid}」不是真名，當成無資料。
fn name_key(r: &GameRow) -> Option<String> {
    r.has_name().then(|| r.name.to_lowercase())
}

fn cmp_rows(
    a: &GameRow,
    b: &GameRow,
    keys: &[SortKey],
    names: Option<(Option<&str>, Option<&str>)>,
) -> Ordering {
    keys.iter()
        .map(|k| cmp_key(a, b, *k, names))
        .find(|o| o.is_ne())
        .unwrap_or_else(|| a.appid.cmp(&b.appid))
}

/// 依多個鍵排序；全部相同時以 appid 遞增收尾。
/// 名稱是第一個鍵時先把每列的名稱轉小寫一次再排序：每次比較都轉會配置大量字串，
/// 5,000 款依名稱排序要將近 10 ms，超出單幀預算。名稱在後面的鍵時只有前面
/// 相同才比到，逐次轉換反而較快。
pub fn sort_rows(rows: &mut [GameRow], keys: &[SortKey]) {
    if keys.first().is_none_or(|k| k.field != SortField::Name) {
        rows.sort_by(|a, b| cmp_rows(a, b, keys, None));
        return;
    }
    // 暫時把列搬出來和名稱鍵放在一起排序，再依序放回；佔位用的空列不配置記憶體。
    let mut pairs: Vec<(Option<String>, GameRow)> = rows
        .iter_mut()
        .map(|r| (name_key(r), std::mem::replace(r, GameRow::empty())))
        .collect();
    pairs.sort_by(|(na, a), (nb, b)| cmp_rows(a, b, keys, Some((na.as_deref(), nb.as_deref()))));
    for (slot, (_, row)) in rows.iter_mut().zip(pairs) {
        *slot = row;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filter {
    pub unplayed_only: bool,
    pub show_non_games: bool,
    /// 標籤 ID；任一符合，tags_all 時要全部符合。
    #[serde(default)]
    pub tag_ids: Vec<u32>,
    #[serde(default)]
    pub tags_all: bool,
    /// 有這些標籤任一個就不顯示；不會和 tag_ids 重複。
    #[serde(default)]
    pub tag_excluded: Vec<u32>,
    /// 舊版（SteamSpy 時期）存的英文標籤名稱；拿到 Steam 的英文標籤清單後換成 tag_ids 並清空。
    #[serde(default, rename = "tags", skip_serializing_if = "Vec::is_empty")]
    pub legacy_tags: Vec<String>,
    /// 以下為「更多篩選」（見 filter.rs）。只看本機已安裝的。
    #[serde(default)]
    pub installed_only: bool,
    /// 功能與硬體選項編號（同動態收藏第 3 組），全部符合。
    #[serde(default)]
    pub features: Vec<u32>,
    /// Steam 語言編號，任一符合。
    #[serde(default)]
    pub languages: Vec<u32>,
    /// 好評率下限（%）。
    #[serde(default)]
    pub min_rating: Option<u8>,
    /// 評論數下限。
    #[serde(default)]
    pub min_reviews: Option<u32>,
    /// 發行年份起訖（含）。
    #[serde(default)]
    pub year_from: Option<i32>,
    #[serde(default)]
    pub year_to: Option<i32>,
    /// 遊玩時數起訖（小時，含）。
    #[serde(default)]
    pub hours_min: Option<u32>,
    #[serde(default)]
    pub hours_max: Option<u32>,
    /// 名稱搜尋：不分大小寫的子字串；空白表示不篩。
    #[serde(default)]
    pub name_query: String,
    /// 成就完成度起訖（%，含）；比表格顯示的百分比。
    #[serde(default)]
    pub achievements_min: Option<u8>,
    #[serde(default)]
    pub achievements_max: Option<u8>,
    /// 註記狀態符合任一個就隱藏；沒設狀態的不隱藏。
    #[serde(default)]
    pub hidden_statuses: Vec<NoteStatus>,
    /// 只看特價中的（折扣大於 0）；沒有價格資料的不符合。
    #[serde(default)]
    pub on_sale_only: bool,
    /// 只顯示目前是記錄以來最低價的遊戲；沒有價格資料的不符合。
    #[serde(default)]
    pub at_low_only: bool,
    /// 售價上限（元，含）；沒有價格資料的不符合。
    #[serde(default)]
    pub price_max: Option<u32>,
    /// The store region that price_max was set in; only applied there, and never converted.
    /// None with a price_max: set before there were regions, so in Taiwan.
    #[serde(default)]
    pub price_region: Option<Region>,
}

impl Filter {
    /// The store region whose prices price_max is in; None without a price_max.
    pub fn price_max_region(&self) -> Option<Region> {
        self.price_max
            .map(|_| self.price_region.unwrap_or(Region::Tw))
    }
}

/// 把舊版的英文標籤篩選換成標籤 ID（不分大小寫比對 Steam 的英文名稱）；回傳對不上而丟掉的名稱。
pub fn migrate_legacy_tags(f: &mut Filter, english: &[(u32, String)]) -> Vec<String> {
    let mut unmatched = Vec::new();
    for name in std::mem::take(&mut f.legacy_tags) {
        match english.iter().find(|(_, n)| n.eq_ignore_ascii_case(&name)) {
            Some((id, _)) if !f.tag_ids.contains(id) && !f.tag_excluded.contains(id) => {
                f.tag_ids.push(*id);
            }
            Some(_) => {}
            None => unmatched.push(name),
        }
    }
    unmatched
}

/// 標籤條件。還沒有標籤資料的列，選了標籤時不符合，只有排除時留下（不知道有沒有那個標籤）。
fn tags_match(r: &GameRow, f: &Filter) -> bool {
    let has = |id: &u32| r.tags.iter().any(|t| t.id == *id);
    let included = if f.tags_all {
        f.tag_ids.iter().all(has)
    } else {
        f.tag_ids.is_empty() || f.tag_ids.iter().any(has)
    };
    included && !f.tag_excluded.iter().any(has)
}

/// 篩選；`kind == None`（尚未抓到資料）視為遊戲。
pub fn filter_rows<'a>(rows: &'a [GameRow], f: &Filter, ctx: &FilterContext) -> Vec<&'a GameRow> {
    let query = f.name_query.trim().to_lowercase();
    let released = release_bounds(f);
    rows.iter()
        .filter(|r| query.is_empty() || r.name.to_lowercase().contains(&query))
        .filter(|r| !f.unplayed_only || r.playtime_min == 0)
        .filter(|r| f.show_non_games || r.kind.as_deref().is_none_or(|k| k == "game"))
        .filter(|r| tags_match(r, f))
        .filter(|r| extra_matches(r, f, ctx, released.as_ref()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(appid: u32, name: &str, tags: &[(u32, &str)], rev: Option<(u32, u32)>) -> GameRow {
        GameRow {
            appid,
            name: name.into(),
            kind: Some("game".into()),
            tags: tags
                .iter()
                .map(|(id, name)| Tag {
                    id: *id,
                    name: name.to_string(),
                })
                .collect(),
            review: rev.map(|(p, t)| Review::from_counts("", p, t)),
            last_update: None,
            release_date: None,
            release_ts: None,
            playtime_min: 0,
            last_played: None,
            achievements: None,
            note: Default::default(),
            price_wanted: false,
            price: None,
            wishlist_added: None,
            recent_min: None,
            recent_earlier: false,
            price_trend: None,
            score: None,
        }
    }

    fn key(field: SortField, descending: bool) -> SortKey {
        SortKey { field, descending }
    }

    fn ids(rows: &[GameRow]) -> Vec<u32> {
        rows.iter().map(|r| r.appid).collect()
    }

    #[test]
    fn legacy_english_tag_filter_migrates_to_ids() {
        let english = [
            (492, "Indie".to_string()),
            (1664, "Puzzle".to_string()),
            (122, "RPG".to_string()),
        ];
        let old = r#"{"unplayed_only":true,"show_non_games":false,"tags":["indie","RPG","Gone Tag","Puzzle"]}"#;
        let mut f: Filter = serde_json::from_str(old).unwrap();
        assert_eq!(f.legacy_tags.len(), 4);
        f.tag_ids.push(122);
        let unmatched = migrate_legacy_tags(&mut f, &english);
        assert_eq!(unmatched, ["Gone Tag"]);
        assert_eq!(f.tag_ids, [122, 492, 1664], "不分大小寫，不重複");
        assert!(f.legacy_tags.is_empty());
        assert!(f.unplayed_only);
        // 存檔不再寫出舊欄位；再讀回來一樣。
        let saved = serde_json::to_string(&f).unwrap();
        assert!(!saved.contains("\"tags\""), "{saved}");
        assert_eq!(serde_json::from_str::<Filter>(&saved).unwrap(), f);
        // 舊版篩選的遊戲，遷移後一樣選得到。
        let rows = [
            row(1, "A", &[(492, "獨立")], None),
            row(2, "B", &[(19, "動作")], None),
        ];
        let f = Filter {
            unplayed_only: false,
            ..f
        };
        assert_eq!(filter_rows(&rows, &f, &FilterContext::default()).len(), 1);
    }

    #[test]
    fn old_last_news_sort_key_reads_as_last_update() {
        let k: SortKey = serde_json::from_str(r#"{"field":"LastNews","descending":true}"#).unwrap();
        assert_eq!(k, key(SortField::LastUpdate, true));
        let saved = serde_json::to_string(&k).unwrap();
        assert!(saved.contains("LastUpdate"), "{saved}");
    }

    #[test]
    fn last_update_sorts_with_missing_last() {
        let mut rows = vec![
            row(1, "A", &[], None),
            row(2, "B", &[], None),
            row(3, "C", &[], None),
        ];
        rows[1].last_update = Some(5);
        rows[2].last_update = Some(9);
        for (desc, want) in [(true, [3, 2, 1]), (false, [2, 3, 1])] {
            sort_rows(&mut rows, &[key(SortField::LastUpdate, desc)]);
            assert_eq!(ids(&rows), want, "desc={desc}");
        }
    }

    #[test]
    fn multi_key_sort_tag_then_rating_desc() {
        let mut rows = vec![
            row(1, "A", &[(1716, "類 Rogue")], Some((90, 100))),
            row(2, "B", &[(19, "動作")], Some((70, 100))),
            row(3, "C", &[(1716, "類 Rogue")], Some((95, 100))),
        ];
        sort_rows(
            &mut rows,
            &[key(SortField::Tag, false), key(SortField::Rating, true)],
        );
        assert_eq!(ids(&rows), vec![2, 3, 1]);
    }

    /// GetItems 只給整數百分比；百分比相同的遊戲要照下一層排序，不受反推正評數的捨入影響。
    #[test]
    fn same_displayed_rating_falls_through_to_next_key() {
        use crate::fetch::parse::parse_store_item;
        let item = |appid, total: u32| {
            let json = format!(
                r#"{{"id":{appid},"success":1,"reviews":{{"summary_filtered":{{"review_count":{total},"percent_positive":96}}}}}}"#
            );
            GameRow {
                review: parse_store_item(&json).unwrap().unwrap().review,
                ..row(appid, "A", &[], None)
            }
        };
        let mut rows = vec![item(1, 1290), item(2, 25), item(3, 200_010)];
        sort_rows(
            &mut rows,
            &[
                key(SortField::Rating, true),
                key(SortField::ReviewCount, true),
            ],
        );
        assert_eq!(ids(&rows), [3, 1, 2]);
    }

    #[test]
    fn missing_values_sort_last_both_directions() {
        for desc in [false, true] {
            let mut rows = vec![
                row(1, "A", &[], None),
                row(2, "B", &[], Some((50, 100))),
                row(3, "C", &[], Some((80, 100))),
            ];
            sort_rows(&mut rows, &[key(SortField::Rating, desc)]);
            assert_eq!(rows.last().unwrap().appid, 1, "desc={desc}");
        }
    }

    #[test]
    fn tag_sort_uses_first_tag_name_then_id() {
        let mut rows = vec![
            row(1, "A", &[(9, "Beta"), (1, "Alpha")], None),
            row(2, "B", &[(5, "Alpha")], None),
            row(3, "C", &[(4, "Alpha")], None),
        ];
        sort_rows(&mut rows, &[key(SortField::Tag, false)]);
        // 只看第一個標籤；同名再依 ID。
        assert_eq!(ids(&rows), vec![3, 2, 1]);
    }

    #[test]
    fn score_sorts_with_missing_last() {
        let mut rows = vec![
            row(1, "A", &[], None),
            row(2, "B", &[], None),
            row(3, "C", &[], None),
        ];
        rows[0].score = Some(40.0);
        rows[2].score = Some(90.0);
        for desc in [true, false] {
            sort_rows(&mut rows, &[key(SortField::Score, desc)]);
            assert_eq!(
                *ids(&rows).last().unwrap(),
                2,
                "沒有分數排最後（descending={desc}）"
            );
        }
        sort_rows(&mut rows, &[key(SortField::Score, true)]);
        assert_eq!(ids(&rows), vec![3, 1, 2]);
    }

    /// 某欄由小到大應有的 appid 順序。各欄的順序都不同，也不是 appid 遞增：
    /// 拿錯欄位比較或沒有比較時，結果都會不一樣。
    fn ascending(field: SortField) -> [u32; 4] {
        match field {
            SortField::Name => [2, 3, 5, 4],
            SortField::Tag => [2, 4, 3, 5],
            SortField::Rating => [2, 4, 5, 3],
            SortField::ReviewCount => [2, 5, 3, 4],
            SortField::LastUpdate => [2, 5, 4, 3],
            SortField::Release => [3, 2, 4, 5],
            SortField::Playtime => [3, 2, 5, 4],
            SortField::LastPlayed => [3, 4, 2, 5],
            SortField::Recent => [3, 4, 5, 2],
            SortField::Score => [3, 5, 2, 4],
            SortField::Achievements => [3, 5, 4, 2],
            SortField::Status => [4, 2, 3, 5],
            SortField::MyRating => [4, 2, 5, 3],
            SortField::Price => [4, 3, 2, 5],
            SortField::Discount => [4, 3, 5, 2],
            SortField::WishlistAdded => [4, 5, 2, 3],
        }
    }

    /// 把某欄設成第 rank 小（0–3）的值；各時間欄的值也不同。
    fn set_rank(r: &mut GameRow, field: SortField, rank: usize) {
        let n = u32::try_from(rank).unwrap();
        let small = u8::try_from(rank).unwrap();
        let time = |base: i64| Some(base + i64::from(n));
        let review = r.review.get_or_insert(Review::from_counts("", 0, 100));
        let price = r.price.get_or_insert(Price {
            region: Region::Tw,
            original_cents: 100_000,
            final_cents: 0,
            discount_pct: 0,
            updated: None,
        });
        match field {
            SortField::Name => r.name = ["alpha", "Beta", "gamma", "Omega"][rank].into(),
            SortField::Tag => {
                r.tags = vec![Tag {
                    id: 9 - n,
                    name: ["A", "B", "C", "D"][rank].into(),
                }];
            }
            SortField::Rating => review.percent = 60 + n,
            SortField::ReviewCount => review.total = 100 + n,
            SortField::LastUpdate => r.last_update = time(1_000),
            SortField::Release => r.release_ts = time(2_000),
            SortField::LastPlayed => r.last_played = time(3_000),
            SortField::WishlistAdded => r.wishlist_added = time(4_000),
            SortField::Playtime => r.playtime_min = 500 + n,
            SortField::Recent => r.recent_min = Some(50 + n),
            SortField::Score => r.score = Some(10.5 + f64::from(n)),
            SortField::Achievements => {
                let (unlocked, total) = [(4, 40), (3, 20), (2, 8), (1, 2)][rank];
                r.achievements = Some(Achievements { unlocked, total });
            }
            SortField::Status => {
                r.note.status = Some(
                    [
                        NoteStatus::Want,
                        NoteStatus::Playing,
                        NoteStatus::Finished,
                        NoteStatus::Abandoned,
                    ][rank],
                );
            }
            SortField::MyRating => r.note.rating = Some(1 + small),
            SortField::Price => price.final_cents = 10_000 + u64::from(n),
            SortField::Discount => price.discount_pct = 20 + small,
        }
    }

    /// 表格每個可排序欄位，兩個方向的完整順序都正確，無資料的列一律排最後。
    #[test]
    fn every_field_sorts_fully_in_both_directions() {
        use crate::app::columns::ALL_FIELDS;
        let orders: std::collections::HashSet<_> = ALL_FIELDS.map(ascending).into();
        assert_eq!(orders.len(), ALL_FIELDS.len(), "各欄的順序不能重複");

        // 無資料的列 appid 最小，避免靠 appid 收尾剛好排到最後。
        let mut rows = vec![row(1, &placeholder_name(1), &[], None)];
        rows.extend((2..=5).map(|appid| row(appid, "", &[], None)));
        for field in ALL_FIELDS {
            for (rank, appid) in ascending(field).into_iter().enumerate() {
                set_rank(&mut rows[appid as usize - 1], field, rank);
            }
        }
        for field in ALL_FIELDS {
            for desc in [false, true] {
                let mut want = ascending(field).to_vec();
                if desc {
                    want.reverse();
                }
                // 時數一定有值：沒玩過是 0，遞增時排最前。
                let missing_first = field == SortField::Playtime && !desc;
                want.insert(if missing_first { 0 } else { 4 }, 1);
                let mut sorted = rows.clone();
                sort_rows(&mut sorted, &[key(field, desc)]);
                assert_eq!(ids(&sorted), want, "{field:?} desc={desc}");
            }
        }
    }

    #[test]
    fn price_discount_and_wishlist_sort_with_missing_last() {
        let mut rows: Vec<GameRow> = (1..=4).map(|i| row(i, "A", &[], None)).collect();
        let p = |final_cents, discount_pct| {
            Some(Price {
                region: Region::Tw,
                original_cents: 100_000,
                final_cents,
                discount_pct,
                updated: None,
            })
        };
        rows[0].price = p(39_900, 60);
        rows[1].price = p(0, 0); // 免費是有資料
        rows[2].price = p(18_800, 75);
        rows[0].wishlist_added = Some(300);
        rows[2].wishlist_added = Some(100);
        sort_rows(&mut rows, &[key(SortField::Price, false)]);
        assert_eq!(ids(&rows), vec![2, 3, 1, 4], "免費最便宜，無資料最後");
        sort_rows(&mut rows, &[key(SortField::Price, true)]);
        assert_eq!(ids(&rows), vec![1, 3, 2, 4]);
        sort_rows(&mut rows, &[key(SortField::Discount, true)]);
        assert_eq!(ids(&rows), vec![3, 1, 2, 4]);
        sort_rows(&mut rows, &[key(SortField::WishlistAdded, true)]);
        assert_eq!(ids(&rows), vec![1, 3, 2, 4]);
        sort_rows(&mut rows, &[key(SortField::WishlistAdded, false)]);
        assert_eq!(ids(&rows), vec![3, 1, 2, 4]);
    }

    #[test]
    fn achievements_sort_by_ratio_with_missing_last() {
        let mut rows = vec![
            row(1, "A", &[], None),
            row(2, "B", &[], None),
            row(3, "C", &[], None),
            row(4, "D", &[], None),
        ];
        let a = |unlocked, total| Some(Achievements { unlocked, total });
        rows[1].achievements = a(1, 2);
        rows[2].achievements = a(3, 40);
        rows[3].achievements = a(10, 10);
        sort_rows(&mut rows, &[key(SortField::Achievements, true)]);
        assert_eq!(ids(&rows), vec![4, 2, 3, 1], "比例，不是解鎖數");
        sort_rows(&mut rows, &[key(SortField::Achievements, false)]);
        assert_eq!(ids(&rows), vec![3, 2, 4, 1]);
        let k: SortKey =
            serde_json::from_str(r#"{"field":"Achievements","descending":true}"#).unwrap();
        assert_eq!(k, key(SortField::Achievements, true));
    }

    #[test]
    fn note_status_and_my_rating_sort_with_missing_last() {
        let mut rows = vec![
            row(1, "A", &[], None),
            row(2, "B", &[], None),
            row(3, "C", &[], None),
            row(4, "D", &[], None),
        ];
        rows[1].note.status = Some(NoteStatus::Abandoned);
        rows[2].note.status = Some(NoteStatus::Want);
        rows[3].note.status = Some(NoteStatus::Finished);
        sort_rows(&mut rows, &[key(SortField::Status, false)]);
        assert_eq!(
            ids(&rows),
            vec![3, 4, 2, 1],
            "想玩、玩到一半、玩完、放棄；未設定最後"
        );
        sort_rows(&mut rows, &[key(SortField::Status, true)]);
        assert_eq!(ids(&rows), vec![2, 4, 3, 1]);
        for r in &mut rows {
            r.note.rating = match r.appid {
                2 => Some(5),
                3 => Some(1),
                _ => None,
            };
        }
        sort_rows(&mut rows, &[key(SortField::MyRating, true)]);
        assert_eq!(ids(&rows), vec![2, 3, 1, 4]);
        sort_rows(&mut rows, &[key(SortField::MyRating, false)]);
        assert_eq!(ids(&rows), vec![3, 2, 1, 4]);
    }

    #[test]
    fn empty_tags_sort_last() {
        let mut rows = vec![row(1, "A", &[], None), row(2, "B", &[(7, "Zed")], None)];
        sort_rows(&mut rows, &[key(SortField::Tag, true)]);
        assert_eq!(ids(&rows), vec![2, 1]);
    }

    #[test]
    fn few_reviews_count_as_missing() {
        assert_eq!(row(1, "A", &[], Some((9, 9))).rating_percent(), None);
        assert_eq!(row(1, "A", &[], None).rating_percent(), None);
        assert_eq!(row(1, "A", &[], Some((5, 10))).rating_percent(), Some(50));
    }

    #[test]
    fn name_is_case_insensitive_and_ties_break_by_appid() {
        let mut rows = vec![
            row(3, "banana", &[], None),
            row(2, "Apple", &[], None),
            row(1, "apple", &[], None),
        ];
        sort_rows(&mut rows, &[key(SortField::Name, false)]);
        assert_eq!(ids(&rows), vec![1, 2, 3]);
        // 沒有排序鍵時依 appid 排：先打亂，才看得出真的有排。
        rows.swap(0, 2);
        assert_eq!(ids(&rows), vec![3, 2, 1]);
        sort_rows(&mut rows, &[]);
        assert_eq!(ids(&rows), vec![1, 2, 3]);
    }

    /// 還沒抓到名稱的列（佔位字「App {appid}」）在名稱排序的兩個方向都排最後。
    #[test]
    fn missing_names_sort_last_both_directions() {
        let placeholder = |appid| row(appid, &placeholder_name(appid), &[], None);
        let mut rows = vec![row(1, "Zelda", &[], None), placeholder(620)];
        sort_rows(&mut rows, &[key(SortField::Name, false)]);
        assert_eq!(ids(&rows), vec![1, 620]);
        sort_rows(&mut rows, &[key(SortField::Name, true)]);
        assert_eq!(ids(&rows), vec![1, 620]);

        let mut rows = vec![
            placeholder(900),
            row(2, "Apple", &[], None),
            placeholder(620),
            row(3, "Banana", &[], None),
        ];
        sort_rows(&mut rows, &[key(SortField::Name, false)]);
        assert_eq!(ids(&rows), vec![2, 3, 620, 900]);
        sort_rows(&mut rows, &[key(SortField::Name, true)]);
        assert_eq!(
            ids(&rows),
            vec![3, 2, 620, 900],
            "沒有名稱的仍以 appid 遞增收尾"
        );
        // 名稱剛好是別款 appid 的佔位字，仍算真名。
        assert!(row(5, "App 620", &[], None).has_name());
        assert!(!placeholder(620).has_name());
    }

    #[test]
    fn numeric_fields_sort_with_missing_last() {
        let mut rows = vec![
            row(1, "A", &[], Some((1, 5))),
            row(2, "B", &[], Some((1, 50))),
            row(3, "C", &[], None),
        ];
        sort_rows(&mut rows, &[key(SortField::ReviewCount, true)]);
        assert_eq!(ids(&rows), vec![2, 1, 3]);
        rows[0].last_played = Some(5);
        rows[1].last_played = Some(9);
        rows[0].playtime_min = 3;
        sort_rows(&mut rows, &[key(SortField::LastPlayed, true)]);
        assert_eq!(rows[0].last_played, Some(9));
        assert_eq!(rows[2].last_played, None);
        sort_rows(&mut rows, &[key(SortField::Playtime, true)]);
        assert_eq!(rows[0].playtime_min, 3);
    }

    #[test]
    fn unplayed_filter() {
        let mut a = row(1, "A", &[], None);
        a.playtime_min = 30;
        let b = row(2, "B", &[], None);
        let rows = [a, b];
        let f = Filter {
            unplayed_only: true,
            ..Filter::default()
        };
        let out = filter_rows(&rows, &f, &FilterContext::default());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].appid, 2);
    }

    #[test]
    fn non_games_hidden_by_default() {
        let mut dlc = row(1, "D", &[], None);
        dlc.kind = Some("dlc".into());
        let mut unknown = row(2, "U", &[], None);
        unknown.kind = None;
        let game = row(3, "G", &[], None);
        let rows = [dlc, unknown, game];
        let out: Vec<u32> = filter_rows(&rows, &Filter::default(), &FilterContext::default())
            .iter()
            .map(|r| r.appid)
            .collect();
        assert_eq!(out, vec![2, 3]);
        let all = Filter {
            show_non_games: true,
            ..Filter::default()
        };
        assert_eq!(filter_rows(&rows, &all, &FilterContext::default()).len(), 3);
    }

    #[test]
    fn name_search_is_case_insensitive_substring() {
        let rows = [
            row(1, "Hollow Knight", &[], None),
            row(2, "Knights of 魔法", &[], None),
            row(3, "Celeste", &[], None),
        ];
        let search = |q: &str| -> Vec<u32> {
            let f = Filter {
                name_query: q.into(),
                ..Filter::default()
            };
            filter_rows(&rows, &f, &FilterContext::default())
                .iter()
                .map(|r| r.appid)
                .collect()
        };
        assert_eq!(search("KNIGHT"), [1, 2]);
        assert_eq!(search("  low "), [1], "前後空白不算");
        assert_eq!(search("魔法"), [2]);
        assert_eq!(search(""), [1, 2, 3]);
        assert_eq!(search("zzz"), Vec::<u32>::new());
        let old: Filter = serde_json::from_str(r#"{"unplayed_only":false}"#).unwrap();
        assert!(old.name_query.is_empty(), "舊設定沒有名稱搜尋");
    }

    #[test]
    fn tag_filter_matches_any() {
        let rows = [
            row(1, "A", &[(19, "動作"), (492, "獨立")], None),
            row(2, "B", &[(122, "角色扮演")], None),
            row(3, "C", &[(1664, "解謎")], None),
        ];
        let f = Filter {
            tag_ids: vec![492, 122],
            ..Filter::default()
        };
        let out: Vec<u32> = filter_rows(&rows, &f, &FilterContext::default())
            .iter()
            .map(|r| r.appid)
            .collect();
        assert_eq!(out, vec![1, 2]);
    }

    /// 還沒有標籤資料的遊戲（4）不知道有沒有某個標籤：選了標籤時不符合，只有排除時留下。
    #[test]
    fn tag_filter_all_and_excluded() {
        let rows = [
            row(1, "A", &[(19, "動作"), (492, "獨立")], None),
            row(2, "B", &[(19, "動作"), (1667, "恐怖")], None),
            row(3, "C", &[(492, "獨立"), (19, "動作"), (1667, "恐怖")], None),
            row(4, "D", &[], None),
        ];
        for (tag_ids, tags_all, tag_excluded, want) in [
            (vec![19, 492], false, vec![], vec![1, 2, 3]),
            (vec![19, 492], true, vec![], vec![1, 3]),
            (vec![], false, vec![1667], vec![1, 4]),
            (vec![], false, vec![1667, 492], vec![4]),
            (vec![19, 492], false, vec![1667], vec![1]),
            (vec![19, 1667], true, vec![492], vec![2]),
            (vec![], true, vec![], vec![1, 2, 3, 4]),
        ] {
            let f = Filter {
                tag_ids,
                tags_all,
                tag_excluded,
                ..Filter::default()
            };
            let out: Vec<u32> = filter_rows(&rows, &f, &FilterContext::default())
                .iter()
                .map(|r| r.appid)
                .collect();
            assert_eq!(out, want, "{f:?}");
        }
    }

    /// 舊版標籤還沒換成 ID 時就排除了同一個標籤：以後選的排除為準。
    #[test]
    fn migrated_tag_does_not_override_exclusion() {
        let mut f = Filter {
            legacy_tags: vec!["Indie".into()],
            tag_excluded: vec![492],
            ..Filter::default()
        };
        assert!(migrate_legacy_tags(&mut f, &[(492, "Indie".into())]).is_empty());
        assert!(f.tag_ids.is_empty());
        assert_eq!(f.tag_excluded, [492]);
    }
}
