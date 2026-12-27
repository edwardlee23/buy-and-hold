//! Table columns and sorting by column header.
//!
//! COLUMNS is the one list of columns. The user's choice is kept apart from it, as lists of ids in
//! the settings: the order, the hidden columns, and those shown that are hidden at first. A saved
//! list is cleaned up and completed when it is read, so one from a version with other columns still
//! works. The cells of a row stay in the order of COLUMNS whatever the user chooses, so moving a
//! column does not send the rows again.

use chrono::NaiveDate;

use super::format::format_date;
use crate::model::{GameRow, SortField, SortKey};
use crate::notes::NoteStatus;
use crate::region::Region;
use crate::t;

/// Sortable columns, in the order of the "+ add level" menu.
pub const ALL_FIELDS: [SortField; 20] = [
    SortField::Name,
    SortField::Score,
    SortField::Tag,
    SortField::Rating,
    SortField::ReviewCount,
    SortField::Players,
    SortField::LastUpdate,
    SortField::Release,
    SortField::Playtime,
    SortField::Recent,
    SortField::LastPlayed,
    SortField::Achievements,
    SortField::Status,
    SortField::FinishedOn,
    SortField::MyRating,
    SortField::MyTag,
    SortField::Price,
    SortField::Discount,
    SortField::Queue,
    SortField::WishlistAdded,
];

/// A table column. The id is stable: the saved widths, order and hidden columns and the frontend
/// refer to it, never to the label.
#[derive(Clone, Copy, Debug)]
pub struct ColumnDef {
    pub id: &'static str,
    /// What the column sorts by; the thumbnail does not sort.
    pub field: Option<SortField>,
}

const fn column(id: &'static str, field: Option<SortField>) -> ColumnDef {
    ColumnDef { id, field }
}

/// The table's columns, in the order that they have until the user moves one. The cells of a row
/// always keep this order (see cell_index).
pub const COLUMNS: [ColumnDef; 19] = [
    column("thumbnail", None),
    column("name", Some(SortField::Name)),
    column("score", Some(SortField::Score)),
    column("tags", Some(SortField::Tag)),
    column("rating", Some(SortField::Rating)),
    column("players", Some(SortField::Players)),
    column("updated", Some(SortField::LastUpdate)),
    column("released", Some(SortField::Release)),
    column("playtime", Some(SortField::Playtime)),
    column("recent", Some(SortField::Recent)),
    column("last_played", Some(SortField::LastPlayed)),
    column("achievements", Some(SortField::Achievements)),
    column("status", Some(SortField::Status)),
    column("finished_on", Some(SortField::FinishedOn)),
    column("my_rating", Some(SortField::MyRating)),
    column("my_tags", Some(SortField::MyTag)),
    column("price", Some(SortField::Price)),
    column("discount", Some(SortField::Discount)),
    column("queue", Some(SortField::Queue)),
];

/// How many columns at the start (the thumbnail and the name) are always shown and stay in place.
const FIXED: usize = 2;

fn is_fixed(id: &str) -> bool {
    COLUMNS[..FIXED].iter().any(|c| c.id == id)
}

/// Left out of the table until the user shows them: added later, and empty for most games. They
/// have a list of their own in the settings, as a file from before them does not name them.
const HIDDEN_AT_FIRST: [&str; 2] = ["finished_on", "queue"];

pub fn hidden_at_first(id: &str) -> bool {
    HIDDEN_AT_FIRST.contains(&id)
}

/// Whether the user can hide this column; not one that is unknown.
pub fn can_hide(id: &str) -> bool {
    COLUMNS.iter().any(|c| c.id == id) && !is_fixed(id)
}

/// All columns in the order saved as ids: unknown and repeated ids are left out, and a column that
/// is missing, as one that a later version adds, comes after the one it follows in COLUMNS.
pub fn in_order(saved: &[String]) -> Vec<ColumnDef> {
    let mut out = COLUMNS[..FIXED].to_vec();
    let place = |columns: &[ColumnDef], id: &str| columns.iter().position(|c| c.id == id);
    for id in saved {
        if let Some(i) = place(&COLUMNS, id)
            && place(&out, id).is_none()
        {
            out.push(COLUMNS[i]);
        }
    }
    for pair in COLUMNS.windows(2) {
        if place(&out, pair[1].id).is_none()
            && let Some(before) = place(&out, pair[0].id)
        {
            out.insert(before + 1, pair[1]);
        }
    }
    out
}

/// The order as it is saved: nothing while it is that of COLUMNS.
fn order_to_save(columns: &[ColumnDef]) -> Vec<String> {
    if columns.iter().map(|c| c.id).eq(COLUMNS.map(|c| c.id)) {
        return Vec::new();
    }
    columns.iter().map(|c| c.id.to_string()).collect()
}

/// A saved order without what in_order leaves out, and with what it adds.
pub fn clean_order(saved: &[String]) -> Vec<String> {
    order_to_save(&in_order(saved))
}

/// The hidden columns without unknown and repeated ids, those that are always shown and those that
/// are hidden at first anyway.
pub fn clean_hidden(saved: &[String]) -> Vec<String> {
    known(saved, |id| can_hide(id) && !hidden_at_first(id))
}

/// The columns that are hidden at first and that the user shows, without any other ids.
pub fn clean_shown(saved: &[String]) -> Vec<String> {
    known(saved, hidden_at_first)
}

/// The ids of saved that belong in the list, each once, in the order of COLUMNS.
fn known(saved: &[String], belongs: impl Fn(&str) -> bool) -> Vec<String> {
    (COLUMNS.iter())
        .filter(|c| belongs(c.id) && saved.iter().any(|id| id == c.id))
        .map(|c| c.id.to_string())
        .collect()
}

/// Whether the column at this index of an order can move one place up (to the left) or down.
pub fn can_move(index: usize, up: bool) -> bool {
    if up {
        index > FIXED
    } else {
        (FIXED..COLUMNS.len() - 1).contains(&index)
    }
}

/// The order to save after a column moves one place; None when it cannot move.
pub fn moved(saved: &[String], id: &str, up: bool) -> Option<Vec<String>> {
    let mut columns = in_order(saved);
    let at = columns.iter().position(|c| c.id == id)?;
    if !can_move(at, up) {
        return None;
    }
    columns.swap(at, if up { at - 1 } else { at + 1 });
    Some(order_to_save(&columns))
}

/// The place of the column's text in a row's cells (cell_texts), which leave out the thumbnail.
pub fn cell_index(id: &str) -> Option<usize> {
    COLUMNS.iter().skip(1).position(|c| c.id == id)
}

/// The column title shown to the user; an unknown id is shown as it is.
pub fn column_label(id: &'static str) -> String {
    match id {
        "thumbnail" => t!("column.thumbnail"),
        "name" => t!("column.name"),
        "score" => t!("column.score"),
        "tags" => t!("column.tags"),
        "rating" => t!("column.rating"),
        "players" => t!("column.players"),
        "updated" => t!("column.updated"),
        "released" => t!("column.released"),
        "playtime" => t!("column.playtime"),
        "recent" => t!("column.recent"),
        "last_played" => t!("column.last_played"),
        "achievements" => t!("column.achievements"),
        "status" => t!("column.status"),
        "finished_on" => t!("column.finished_on"),
        "my_rating" => t!("column.my_rating"),
        "my_tags" => t!("column.my_tags"),
        "price" => t!("column.price"),
        "discount" => t!("column.discount"),
        "queue" => t!("column.queue"),
        other => other.to_string(),
    }
}

pub fn field_label(f: SortField) -> String {
    match f {
        SortField::Name => t!("column.name"),
        SortField::Tag => t!("column.tags"),
        SortField::Rating => t!("sort.rating"),
        SortField::ReviewCount => t!("sort.review_count"),
        SortField::Players => t!("column.players"),
        SortField::LastUpdate => t!("column.updated"),
        SortField::Release => t!("column.released"),
        SortField::Playtime => t!("column.playtime"),
        SortField::Recent => t!("column.recent"),
        SortField::LastPlayed => t!("column.last_played"),
        SortField::Score => t!("column.score"),
        SortField::Achievements => t!("sort.achievements"),
        SortField::Status => t!("column.status"),
        SortField::FinishedOn => t!("column.finished_on"),
        SortField::MyRating => t!("column.my_rating"),
        SortField::MyTag => t!("column.my_tags"),
        SortField::Price => t!("column.price"),
        SortField::Discount => t!("column.discount"),
        SortField::Queue => t!("column.queue"),
        SortField::WishlistAdded => t!("sort.wishlist_added"),
    }
}

/// Default direction of a new sort level: text, note status (want to play first), price (cheapest first) and the queue ascending;
/// other numbers and dates descending (largest and newest first).
pub fn default_key(field: SortField) -> SortKey {
    SortKey {
        field,
        descending: !matches!(
            field,
            SortField::Name
                | SortField::Tag
                | SortField::Status
                | SortField::MyTag
                | SortField::Price
                | SortField::Queue
        ),
    }
}

/// The direction of a sort level in words, by what the column holds: "A to Z" for text, "Newest first" for dates,
/// the status that comes first for the note status, and "High to low" for numbers.
pub fn direction_label(key: SortKey) -> String {
    let d = key.descending;
    match key.field {
        SortField::Name | SortField::Tag | SortField::MyTag => {
            if d {
                t!("sort.dir.z_a")
            } else {
                t!("sort.dir.a_z")
            }
        }
        SortField::LastUpdate
        | SortField::Release
        | SortField::LastPlayed
        | SortField::FinishedOn
        | SortField::WishlistAdded => {
            if d {
                t!("sort.dir.newest")
            } else {
                t!("sort.dir.oldest")
            }
        }
        SortField::Status => {
            let all = NoteStatus::ALL;
            let first = if d { all[all.len() - 1] } else { all[0] };
            t!("sort.dir.first", value = first.label())
        }
        SortField::Score
        | SortField::Rating
        | SortField::ReviewCount
        | SortField::Players
        | SortField::Playtime
        | SortField::Recent
        | SortField::Achievements
        | SortField::MyRating
        | SortField::Price
        | SortField::Discount
        | SortField::Queue => {
            if d {
                t!("sort.dir.high_low")
            } else {
                t!("sort.dir.low_high")
            }
        }
    }
}

/// Tooltip of the "price" column header: how often prices are updated and when the newest one in the table was fetched.
/// The prices are those of the store region.
pub fn price_hint(rows: &[&GameRow], region: Region) -> String {
    let base = t!("header.price", currency = region.currency_name());
    match rows.iter().filter_map(|r| r.price?.updated).max() {
        Some(at) => {
            let updated = t!("header.price_updated", date = format_date(at));
            format!("{base}\n{updated}")
        }
        None => base,
    }
}

/// Tooltip of the "last 30 days" column header; since is the date recording started.
fn recent_hint(rows: &[&GameRow], since: Option<NaiveDate>) -> String {
    let hint = match since {
        Some(date) => t!("header.recent", date = date),
        None => t!("header.recent_no_records"),
    };
    if rows.iter().any(|r| r.recent_earlier) {
        format!("{hint}\n{}", t!("header.recent_earlier"))
    } else {
        hint
    }
}

/// Tooltip of a column header; since is the date recording of play time started, region is the store region of prices.
pub fn header_hint(
    field: SortField,
    rows: &[&GameRow],
    since: Option<NaiveDate>,
    region: Region,
) -> String {
    let how = t!("header.sort");
    match field {
        SortField::Price => format!("{}\n{how}", price_hint(rows, region)),
        SortField::Recent => format!("{}\n{how}", recent_hint(rows, since)),
        SortField::Players => format!("{}\n{how}", t!("header.players")),
        SortField::LastUpdate => format!("{}\n{how}", t!("header.updated")),
        _ => how,
    }
}

/// Click a column header: sort by that column only (toggle the direction when it is already the only level).
/// Shift+click: append it as the next level; toggle its direction when it is already in the list.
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
    use crate::i18n::{Lang, with_lang};

    fn key(field: SortField, descending: bool) -> SortKey {
        SortKey { field, descending }
    }

    fn strings(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    fn ids(columns: &[ColumnDef]) -> Vec<&'static str> {
        columns.iter().map(|c| c.id).collect()
    }

    /// The default order with one column taken out and put back at a place.
    fn with_moved(id: &'static str, to: usize) -> Vec<&'static str> {
        let mut all = ids(&COLUMNS);
        all.retain(|x| *x != id);
        all.insert(to, id);
        all
    }

    #[test]
    fn a_saved_order_is_completed_and_cleaned() {
        let default = ids(&COLUMNS);
        assert_eq!(ids(&in_order(&[])), default);
        assert!(clean_order(&[]).is_empty());
        assert!(clean_order(&strings(&default)).is_empty());
        // A saved order from before a column existed: it comes after its neighbour, wherever that is.
        let mut saved = with_moved("rating", 2);
        saved.retain(|id| *id != "players");
        let mut want = with_moved("rating", 2);
        want.retain(|id| *id != "players");
        want.insert(3, "players");
        assert_eq!(ids(&in_order(&strings(&saved))), want);
        assert_eq!(clean_order(&strings(&saved)), strings(&want));
        // Unknown and repeated ids, and the fixed columns in another place.
        let odd = strings(&["price", "no_such", "price", "name", "Price", "thumbnail"]);
        let mut want = vec!["thumbnail", "name", "score", "tags", "rating", "players"];
        want.extend(["updated", "released", "playtime", "recent", "last_played"]);
        want.extend(["achievements", "status", "finished_on", "my_rating"]);
        want.extend(["my_tags", "price", "discount", "queue"]);
        assert_eq!(ids(&in_order(&odd))[..2], ["thumbnail", "name"]);
        let got = ids(&in_order(&odd));
        assert_eq!(got.len(), COLUMNS.len());
        assert_eq!(got.iter().position(|id| *id == "price"), Some(16));
        assert_eq!(got, want);
        // With only two of them saved, the others still come after the one they follow.
        let two = strings(&["discount", "score"]);
        assert_eq!(
            ids(&in_order(&two))[..6],
            ["thumbnail", "name", "discount", "queue", "score", "tags"]
        );
    }

    #[test]
    fn hidden_columns_are_cleaned() {
        let saved = strings(&["price", "name", "score", "no_such", "price", "thumbnail"]);
        assert_eq!(clean_hidden(&saved), ["score", "price"]);
        assert!(can_hide("score") && !can_hide("no_such"));
        assert!(!can_hide("name") && !can_hide("thumbnail"));
    }

    #[test]
    fn columns_move_one_place_but_never_past_the_fixed_ones() {
        let move_from = |saved: &[&str], id, up| moved(&strings(saved), id, up);
        let up = with_moved("tags", 2);
        assert_eq!(move_from(&[], "tags", true), Some(strings(&up)));
        assert_eq!(move_from(&[], "score", false), Some(strings(&up)));
        assert_eq!(move_from(&up, "tags", false), Some(vec![]), "back in place");
        for (id, up) in [
            ("thumbnail", true),
            ("thumbnail", false),
            ("name", true),
            ("name", false),
            ("score", true),
            ("queue", false),
            ("no_such", true),
        ] {
            assert_eq!(move_from(&[], id, up), None, "{id} {up}");
        }
        let last = with_moved("queue", 17);
        assert_eq!(move_from(&[], "queue", true), Some(strings(&last)));
    }

    #[test]
    fn cells_leave_out_the_thumbnail() {
        assert_eq!(cell_index("thumbnail"), None);
        assert_eq!(cell_index("name"), Some(0));
        assert_eq!(cell_index("discount"), Some(16));
        assert_eq!(cell_index("no_such"), None);
    }

    #[test]
    fn price_sorts_cheapest_first_and_hint_shows_latest_update() {
        with_lang(Lang::ZhTw, || {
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
                    region: Region::Tw,
                    original_cents: 0,
                    final_cents: 0,
                    discount_pct: 0,
                    updated,
                }),
                wishlist_added: None,
                recent_min: None,
                recent_earlier: false,
                players: None,
                price_trend: None,
                target: None,
                queue: None,
                note: Default::default(),
                my_tags: Vec::new(),
                score: None,
            };
            let (a, b) = (row(Some(1_700_000_000)), row(Some(1_700_100_000)));
            let hint = price_hint(&[&a, &b], Region::Tw);
            assert!(hint.contains("每 6 小時更新")); // cjk-ok: zh-TW wording
            assert!(hint.contains(&format_date(1_700_100_000)), "{hint}");
            assert!(!price_hint(&[&row(None)], Region::Tw).contains("更新於")); // cjk-ok: zh-TW wording
            let date = format_date(1_700_100_000);
            let mut earlier = row(None);
            earlier.recent_earlier = true;
            let day = "2026-12-01".parse().ok();
            assert!(
                recent_hint(&[&earlier], day)
                    .ends_with("含更早」：隔了很久才讀取，其中可能有 30 天以前玩的") // cjk-ok: zh-TW wording
            );
            assert!(!recent_hint(&[&a], day).contains("含更早")); // cjk-ok: zh-TW wording
            with_lang(Lang::En, || {
                assert_eq!(
                    price_hint(&[&a, &b], Region::Tw),
                    format!(
                        "Store price in New Taiwan dollars, updated every 6 hours\nPrices updated on {date}"
                    )
                );
                assert!(
                    price_hint(&[], Region::De)
                        .starts_with("Store price in euros, updated every 6 hours")
                );
                assert!(recent_hint(&[&earlier], day).ends_with("\n“incl. earlier”: there was a long gap between readings, so some of it may be from more than 30 days ago"));
                assert!(!recent_hint(&[&a], day).contains("incl. earlier"));
            });
        });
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

    #[test]
    fn direction_labels_name_the_order_by_what_the_column_holds() {
        use SortField::*;
        let expected = [
            (Name, "A to Z", "Z to A"),
            (Score, "Low to high", "High to low"),
            (Tag, "A to Z", "Z to A"),
            (Rating, "Low to high", "High to low"),
            (ReviewCount, "Low to high", "High to low"),
            (Players, "Low to high", "High to low"),
            (LastUpdate, "Oldest first", "Newest first"),
            (Release, "Oldest first", "Newest first"),
            (Playtime, "Low to high", "High to low"),
            (Recent, "Low to high", "High to low"),
            (LastPlayed, "Oldest first", "Newest first"),
            (Achievements, "Low to high", "High to low"),
            (Status, "Want to play first", "Abandoned first"),
            (FinishedOn, "Oldest first", "Newest first"),
            (MyRating, "Low to high", "High to low"),
            (MyTag, "A to Z", "Z to A"),
            (Price, "Low to high", "High to low"),
            (Discount, "Low to high", "High to low"),
            (Queue, "Low to high", "High to low"),
            (WishlistAdded, "Oldest first", "Newest first"),
        ];
        assert_eq!(expected.map(|(f, _, _)| f), ALL_FIELDS, "every field, once");
        let check = |lang: Lang, cases: &[(SortField, &str, &str)]| {
            with_lang(lang, || {
                for &(f, asc, desc) in cases {
                    assert_eq!(
                        direction_label(key(f, false)),
                        asc,
                        "{lang:?} {f:?} ascending"
                    );
                    assert_eq!(
                        direction_label(key(f, true)),
                        desc,
                        "{lang:?} {f:?} descending"
                    );
                }
            });
        };
        check(Lang::En, &expected);
        check(
            Lang::ZhTw,
            &[
                (Name, "A 到 Z", "Z 到 A"),        // cjk-ok: zh-TW wording
                (Release, "由舊到新", "由新到舊"), // cjk-ok: zh-TW wording
                (Status, "想玩在前", "放棄在前"),  // cjk-ok: zh-TW wording
                (Price, "由低到高", "由高到低"),   // cjk-ok: zh-TW wording
            ],
        );
        check(
            Lang::De,
            &[(Status, "Vorgemerkt zuerst", "Abgebrochen zuerst")],
        );
        check(Lang::Ja, &[(LastPlayed, "古い順", "新しい順")]); // cjk-ok: ja wording
        check(Lang::Ko, &[(Discount, "낮은 순", "높은 순")]); // cjk-ok: ko wording
    }

    #[test]
    fn field_labels() {
        let labels = || ALL_FIELDS.map(field_label);
        assert_eq!(
            with_lang(Lang::ZhTw, labels),
            [
                "名稱",             // cjk-ok: zh-TW wording
                "分數",             // cjk-ok: zh-TW wording
                "標籤",             // cjk-ok: zh-TW wording
                "好評%",            // cjk-ok: zh-TW wording
                "評論數",           // cjk-ok: zh-TW wording
                "線上人數",         // cjk-ok: zh-TW wording
                "最近更新",         // cjk-ok: zh-TW wording
                "發行日",           // cjk-ok: zh-TW wording
                "時數",             // cjk-ok: zh-TW wording
                "近 30 天",         // cjk-ok: zh-TW wording
                "最後玩",           // cjk-ok: zh-TW wording
                "成就完成度",       // cjk-ok: zh-TW wording
                "狀態",             // cjk-ok: zh-TW wording
                "玩完日期",         // cjk-ok: zh-TW wording
                "自評",             // cjk-ok: zh-TW wording
                "自訂標籤",         // cjk-ok: zh-TW wording
                "價格",             // cjk-ok: zh-TW wording
                "折扣",             // cjk-ok: zh-TW wording
                "佇列",             // cjk-ok: zh-TW wording
                "加入願望清單時間", // cjk-ok: zh-TW wording
            ]
        );
        assert_eq!(
            labels(),
            [
                "Name",
                "Score",
                "Tags",
                "Positive %",
                "Review count",
                "Players now",
                "Last update",
                "Release date",
                "Playtime",
                "Last 30 days",
                "Last played",
                "Achievement progress",
                "Status",
                "Finished on",
                "My rating",
                "My tags",
                "Price",
                "Discount",
                "Queue",
                "Added to wishlist",
            ]
        );
        assert_eq!(column_label("something_else"), "something_else");
    }

    #[test]
    fn header_hints() {
        let day = "2026-12-01".parse().ok();
        let hints = || {
            [
                header_hint(SortField::Name, &[], day, Region::Tw),
                header_hint(SortField::Price, &[], day, Region::Tw),
                header_hint(SortField::Recent, &[], day, Region::Tw),
                header_hint(SortField::Recent, &[], None, Region::Tw),
                header_hint(SortField::Players, &[], day, Region::Tw),
                header_hint(SortField::LastUpdate, &[], day, Region::Tw),
            ]
        };
        let zh = "點擊：只依此欄排序（再點切換方向）\nShift+點擊：加為下一層"; // cjk-ok: zh-TW wording
        let updated = "這台電腦上 Steam 記錄的最近更新；沒有時改用開發者在 Steam 的最新公告日期"; // cjk-ok: zh-TW wording
        assert_eq!(
            with_lang(Lang::ZhTw, hints),
            [
                zh.to_string(),
                format!("新台幣，商店頁的售價；每 6 小時更新\n{zh}"), // cjk-ok: zh-TW wording
                format!("近 30 天的遊玩時數，由本程式的紀錄計算；從 2026-12-01 開始記錄\n{zh}"), // cjk-ok: zh-TW wording
                format!("近 30 天的遊玩時數，由本程式的紀錄計算；還沒有紀錄\n{zh}"), // cjk-ok: zh-TW wording
                format!("現在正在玩的人數，由 Steam 提供；最多每小時更新一次\n{zh}"), // cjk-ok: zh-TW wording
                format!("{updated}\n{zh}"),
            ]
        );
        let en = "Click: sort by this column only (again to reverse)\n\
                  Shift+click: add as the next level";
        let recent = "Playtime in the last 30 days, from the records of this app;";
        assert_eq!(
            hints(),
            [
                en.to_string(),
                format!("Store price in New Taiwan dollars, updated every 6 hours\n{en}"),
                format!("{recent} recorded since 2026-12-01\n{en}"),
                format!("{recent} no records yet\n{en}"),
                format!("Players in the game now, from Steam; updated at most once an hour\n{en}"),
                format!(
                    "The last update known on this computer, or else the developer’s latest \
                     announcement on Steam\n{en}"
                ),
            ]
        );
    }
}
