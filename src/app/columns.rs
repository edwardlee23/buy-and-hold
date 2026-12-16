//! 表格的欄位與欄標題排序。

use chrono::NaiveDate;

use super::format::format_date;
use crate::model::{GameRow, SortField, SortKey};

/// 可排序欄位，依「+ 加一層」選單的順序。
pub const ALL_FIELDS: [SortField; 16] = [
    SortField::Name,
    SortField::Score,
    SortField::Tag,
    SortField::Rating,
    SortField::ReviewCount,
    SortField::LastUpdate,
    SortField::Release,
    SortField::Playtime,
    SortField::Recent,
    SortField::LastPlayed,
    SortField::Achievements,
    SortField::Status,
    SortField::MyRating,
    SortField::Price,
    SortField::Discount,
    SortField::WishlistAdded,
];

/// A table column. The id is stable: saved widths and the frontend refer to it, never to the label.
#[derive(Clone, Copy, Debug)]
pub struct ColumnDef {
    pub id: &'static str,
    /// What the column sorts by; the thumbnail does not sort.
    pub field: Option<SortField>,
}

const fn column(id: &'static str, field: Option<SortField>) -> ColumnDef {
    ColumnDef { id, field }
}

/// The table's columns, in display order.
pub const COLUMNS: [ColumnDef; 15] = [
    column("thumbnail", None),
    column("name", Some(SortField::Name)),
    column("score", Some(SortField::Score)),
    column("tags", Some(SortField::Tag)),
    column("rating", Some(SortField::Rating)),
    column("updated", Some(SortField::LastUpdate)),
    column("released", Some(SortField::Release)),
    column("playtime", Some(SortField::Playtime)),
    column("recent", Some(SortField::Recent)),
    column("last_played", Some(SortField::LastPlayed)),
    column("achievements", Some(SortField::Achievements)),
    column("status", Some(SortField::Status)),
    column("my_rating", Some(SortField::MyRating)),
    column("price", Some(SortField::Price)),
    column("discount", Some(SortField::Discount)),
];

/// The column title shown to the user; an unknown id is shown as it is.
pub fn column_label(id: &'static str) -> &'static str {
    match id {
        "thumbnail" => "縮圖",
        "name" => "名稱",
        "score" => "分數",
        "tags" => "標籤",
        "rating" => "評價",
        "updated" => "最近更新",
        "released" => "發行日",
        "playtime" => "時數",
        "recent" => "近 30 天",
        "last_played" => "最後玩",
        "achievements" => "成就",
        "status" => "狀態",
        "my_rating" => "自評",
        "price" => "價格",
        "discount" => "折扣",
        other => other,
    }
}

pub fn field_label(f: SortField) -> &'static str {
    match f {
        SortField::Name => "名稱",
        SortField::Tag => "標籤",
        SortField::Rating => "好評%",
        SortField::ReviewCount => "評論數",
        SortField::LastUpdate => "最近更新",
        SortField::Release => "發行日",
        SortField::Playtime => "時數",
        SortField::Recent => "近 30 天",
        SortField::LastPlayed => "最後玩",
        SortField::Score => "分數",
        SortField::Achievements => "成就完成度",
        SortField::Status => "狀態",
        SortField::MyRating => "自評",
        SortField::Price => "價格",
        SortField::Discount => "折扣",
        SortField::WishlistAdded => "加入願望清單時間",
    }
}

/// 新加入的排序層預設方向：文字、註記狀態（想玩在前）與價格（便宜的在前）遞增，其餘數值與日期遞減（大的、新的在前）。
pub fn default_key(field: SortField) -> SortKey {
    SortKey {
        field,
        descending: !matches!(
            field,
            SortField::Name | SortField::Tag | SortField::Status | SortField::Price
        ),
    }
}

/// 「價格」欄標題的滑鼠提示：價格多久更新一次，以及表格裡最新一筆的抓取時間。
pub fn price_hint(rows: &[&GameRow]) -> String {
    let base = "新台幣，商店頁的售價；每 6 小時更新";
    match rows.iter().filter_map(|r| r.price?.updated).max() {
        Some(t) => format!("{base}\n價格更新於 {}", format_date(t)),
        None => base.to_string(),
    }
}

/// 「近 30 天」欄標題的滑鼠提示；since 是開始記錄的日期。
fn recent_hint(rows: &[&GameRow], since: Option<NaiveDate>) -> String {
    let since = since.map_or_else(|| "還沒有紀錄".to_string(), |d| format!("從 {d} 開始記錄"));
    let hint = format!("近 30 天的遊玩時數，由本程式的紀錄計算；{since}");
    if rows.iter().any(|r| r.recent_earlier) {
        format!("{hint}\n「含更早」：隔了很久才讀取，其中可能有 30 天以前玩的")
    } else {
        hint
    }
}

/// 欄標題的滑鼠提示；since 是開始記錄遊玩時數的日期。
pub fn header_hint(field: SortField, rows: &[&GameRow], since: Option<NaiveDate>) -> String {
    let how = "點擊：只依此欄排序（再點切換方向）\nShift+點擊：加為下一層";
    match field {
        SortField::Price => format!("{}\n{how}", price_hint(rows)),
        SortField::Recent => format!("{}\n{how}", recent_hint(rows, since)),
        _ => how.to_string(),
    }
}

/// 點欄標題：只依該欄排序（已是唯一一層則切換方向）。
/// Shift+點：附加為下一層；已在清單中則切換它的方向。
pub fn header_click(keys: &mut Vec<SortKey>, field: SortField, shift: bool) {
    if shift {
        match keys.iter_mut().find(|k| k.field == field) {
            Some(k) => k.descending = !k.descending,
            None => keys.push(default_key(field)),
        }
    } else if let [only] = keys.as_mut_slice()
        && only.field == field
    {
        only.descending = !only.descending;
    } else {
        *keys = vec![default_key(field)];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(field: SortField, descending: bool) -> SortKey {
        SortKey { field, descending }
    }

    #[test]
    fn price_sorts_cheapest_first_and_hint_shows_latest_update() {
        assert!(!default_key(SortField::Price).descending);
        assert!(default_key(SortField::Discount).descending);
        assert!(default_key(SortField::WishlistAdded).descending);
        let row = |updated| GameRow {
            appid: 1,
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
            price_wanted: true,
            price: Some(crate::model::Price {
                original_cents: 0,
                final_cents: 0,
                discount_pct: 0,
                updated,
            }),
            wishlist_added: None,
            recent_min: None,
            recent_earlier: false,
            price_trend: None,
            note: Default::default(),
            score: None,
        };
        let (a, b) = (row(Some(1_700_000_000)), row(Some(1_700_100_000)));
        let hint = price_hint(&[&a, &b]);
        assert!(hint.contains("每 6 小時更新"));
        assert!(hint.contains(&format_date(1_700_100_000)), "{hint}");
        assert!(!price_hint(&[&row(None)]).contains("更新於"));
    }

    #[test]
    fn click_sets_single_key_then_toggles() {
        let mut keys = vec![key(SortField::Tag, false), key(SortField::Rating, true)];
        header_click(&mut keys, SortField::Rating, false);
        assert_eq!(keys, [key(SortField::Rating, true)]);
        header_click(&mut keys, SortField::Rating, false);
        assert_eq!(keys, [key(SortField::Rating, false)]);
        header_click(&mut keys, SortField::Name, false);
        assert_eq!(keys, [key(SortField::Name, false)]);
    }

    #[test]
    fn shift_click_appends_or_toggles() {
        let mut keys = vec![key(SortField::Tag, false)];
        header_click(&mut keys, SortField::Rating, true);
        assert_eq!(
            keys,
            [key(SortField::Tag, false), key(SortField::Rating, true)]
        );
        header_click(&mut keys, SortField::Tag, true);
        assert_eq!(
            keys,
            [key(SortField::Tag, true), key(SortField::Rating, true)]
        );
    }
}
