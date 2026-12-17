//! SQLite 快取：存放各來源的原始 JSON 字串與失敗紀錄。

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::t;

/// 開啟快取時的錯誤。
#[derive(thiserror::Error, Debug)]
pub enum CacheError {
    CreateDir(PathBuf, std::io::Error),
    Sqlite(#[from] rusqlite::Error),
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::CreateDir(path, e) => f.write_str(&t!(
                "cache.folder_not_created",
                path = path.display(),
                error = e
            )),
            Self::Sqlite(e) => e.fmt(f),
        }
    }
}

/// 快取的位置。UI 決定後交給 worker，兩邊才會讀寫同一份資料。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheLocation {
    /// cache.sqlite 檔案。
    File(PathBuf),
    /// 檔案開不起來時的暫時快取：具名的共享記憶體資料庫，UI 與 worker 各開一條連線。
    SharedMemory(String),
}

impl CacheLocation {
    /// 新的暫時快取位置；名稱含程序 ID 與流水號，同一程序內每次都不同。
    pub fn new_shared_memory() -> CacheLocation {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        CacheLocation::SharedMemory(format!("scs-temp-cache-{}-{n}", std::process::id()))
    }

    /// 開一條連到此位置的連線。
    pub fn open(&self) -> Result<Cache, CacheError> {
        match self {
            CacheLocation::File(path) => Cache::open(path),
            CacheLocation::SharedMemory(name) => Ok(Cache::open_shared_memory(name)?),
        }
    }
}

/// 資料來源；對應資料庫中穩定的 TEXT 值。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Source {
    /// IStoreBrowseService/GetItems 的一款（名稱、種類、發行日、評價、圖片、標籤）。
    StoreItems,
    AppDetails,
    Reviews,
    /// IStoreService/GetTagList（繁中）；appid 固定為 0。
    TagListZh,
    /// IStoreService/GetTagList（英文，只用來轉換舊版設定的英文標籤篩選）；appid 固定為 0。
    TagListEn,
    /// GetItems 只要價格的一款（願望清單上沒擁有的遊戲）。
    Price,
    /// IWishlistService/GetWishlist 的回應；appid 欄存帳號的 32 位元 accountid。
    Wishlist,
    /// 一個帳號（32 位元 accountid）的 GetPlayerAchievements 回應。
    Achievements(u32),
    /// 一個帳號的成就請求回「不公開」的款，只有失敗紀錄。和其他原因的失敗分開記，
    /// 使用者改成公開後才能只清掉這些。
    AchievementsPrivate(u32),
}

impl Source {
    /// 快取存活秒數：appdetails 與標籤清單 30 天，GetItems、評價與成就 7 天（GetItems 含評價），
    /// 願望清單 1 天，價格 6 小時（變動快）。
    pub fn ttl_secs(self) -> i64 {
        match self {
            Source::AppDetails | Source::TagListZh | Source::TagListEn => 30 * 86_400,
            Source::StoreItems
            | Source::Reviews
            | Source::Achievements(_)
            | Source::AchievementsPrivate(_) => 7 * 86_400,
            Source::Wishlist => 86_400,
            Source::Price => 6 * 3_600,
        }
    }

    /// 資料庫中儲存的穩定文字值。
    fn as_str(self) -> Cow<'static, str> {
        Cow::Borrowed(match self {
            Source::StoreItems => "store_items",
            Source::AppDetails => "appdetails",
            // v2：舊的 appreviews 端點（2026-10-22 停用）留下的紀錄不再被讀到。
            Source::Reviews => "reviews_v2",
            Source::TagListZh => "tag_list_tchinese",
            Source::TagListEn => "tag_list_english",
            Source::Price => "price",
            Source::Wishlist => "wishlist",
            Source::Achievements(accountid) => {
                return Cow::Owned(format!("achievements_{accountid}"));
            }
            Source::AchievementsPrivate(accountid) => {
                return Cow::Owned(format!("achievements_private_{accountid}"));
            }
        })
    }
}

/// 失敗紀錄的有效秒數（1 天）。
pub const FAILURE_TTL_SECS: i64 = 86_400;
/// 好友遊戲庫的快取存活秒數（1 天）。
pub const FRIEND_TTL_SECS: i64 = 86_400;

/// 時間戳 `t` 在 `now` 之前不到 `ttl` 秒才算仍在有效期間。
/// `t` 在未來（抓取時時鐘偏快、之後被調回）一律視為已過期，免得時鐘追上前都不重抓、不重試。
fn within(t: i64, now: i64, ttl: i64) -> bool {
    t <= now && now - t < ttl
}

/// 查詢結果。
#[derive(Debug, PartialEq, Eq)]
pub enum Cached {
    Fresh(String),
    Stale(String),
    FailedRecently,
    Missing,
}

pub struct Cache {
    conn: Connection,
}

impl Cache {
    /// 開啟（必要時建立）檔案資料庫，父目錄不存在會一併建立。
    pub fn open(path: &Path) -> Result<Cache, CacheError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| CacheError::CreateDir(parent.to_path_buf(), e))?;
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Ok(Self::init(conn)?)
    }

    pub fn open_in_memory() -> rusqlite::Result<Cache> {
        Self::init(Connection::open_in_memory()?)
    }

    /// 開啟具名的共享記憶體資料庫：同一程序內以同名開啟的連線看到同一份資料。
    /// 最後一條連線關閉時資料消失。
    pub fn open_shared_memory(name: &str) -> rusqlite::Result<Cache> {
        let uri = format!("file:{name}?mode=memory&cache=shared");
        let flags = OpenFlags::default() | OpenFlags::SQLITE_OPEN_URI;
        let conn = Connection::open_with_flags(uri, flags)?;
        // 共享快取用資料表鎖：別的連線正在讀時，寫入會直接失敗（SQLITE_LOCKED，不等待）。
        // 讀取改成不拿鎖就不會擋到寫入；每次寫入都是單一敘述，讀到還沒提交的資料也無妨。
        conn.pragma_update(None, "read_uncommitted", true)?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> rusqlite::Result<Cache> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS entries (
                appid INTEGER NOT NULL,
                source TEXT NOT NULL,
                body TEXT NULL,
                fetched_at INTEGER NULL,
                failed_at INTEGER NULL,
                PRIMARY KEY (appid, source)
            );
            CREATE TABLE IF NOT EXISTS thumb_failures (
                appid INTEGER PRIMARY KEY,
                failed_at INTEGER NOT NULL
            );
            -- 「好友」條件用的好友遊戲庫（GetOwnedGames 的原始回應），以 32 位元 accountid 為鍵。
            CREATE TABLE IF NOT EXISTS friend_games (
                accountid INTEGER PRIMARY KEY,
                body TEXT NULL,
                fetched_at INTEGER NULL,
                failed_at INTEGER NULL
            );
            -- 舊的 appreviews 端點（2026-10-22 停用），以及已移除的新聞來源（2026-12-07 起改用
            -- appinfo）與 SteamSpy 來源（改用官方標籤 ID）留下的紀錄不再被讀取，刪掉以免一直佔空間。
            DELETE FROM entries WHERE source IN ('reviews', 'news', 'steamspy');",
        )?;
        Ok(Cache { conn })
    }

    /// 判斷順序：近期失敗 → 新鮮 → 過期 → 無資料。
    pub fn get(&self, appid: u32, src: Source, now: i64) -> rusqlite::Result<Cached> {
        let row: Option<(Option<String>, Option<i64>, Option<i64>)> = self
            .conn
            .query_row(
                "SELECT body, fetched_at, failed_at FROM entries WHERE appid = ?1 AND source = ?2",
                (appid, src.as_str()),
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((body, fetched_at, failed_at)) = row else {
            return Ok(Cached::Missing);
        };
        if failed_at.is_some_and(|t| within(t, now, FAILURE_TTL_SECS)) {
            return Ok(Cached::FailedRecently);
        }
        Ok(match (body, fetched_at) {
            // 負的抓取時間：expire_app 標為必須重抓。
            (Some(b), Some(t)) if t >= 0 && within(t, now, src.ttl_secs()) => Cached::Fresh(b),
            (Some(b), _) => Cached::Stale(b),
            _ => Cached::Missing,
        })
    }

    /// 只讀已存的內容，不看失敗紀錄與新舊（顯示用；是否重抓仍以 get 判斷）。
    pub fn body(&self, appid: u32, src: Source) -> rusqlite::Result<Option<String>> {
        let body: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT body FROM entries WHERE appid = ?1 AND source = ?2",
                (appid, src.as_str()),
                |r| r.get(0),
            )
            .optional()?;
        Ok(body.flatten())
    }

    /// 一個來源存過的所有內容：(appid, 內容)，不看失敗紀錄與新舊。
    pub fn bodies(&self, src: Source) -> rusqlite::Result<Vec<(u32, String)>> {
        self.conn
            .prepare("SELECT appid, body FROM entries WHERE source = ?1 AND body IS NOT NULL")?
            .query_map((src.as_str(),), |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }

    /// 成功內容的抓取時間（Unix 秒）；沒有成功內容時為 None。
    pub fn fetched_at(&self, appid: u32, src: Source) -> rusqlite::Result<Option<i64>> {
        let t: Option<Option<i64>> = self
            .conn
            .query_row(
                "SELECT ABS(fetched_at) FROM entries WHERE appid = ?1 AND source = ?2 AND body IS NOT NULL",
                (appid, src.as_str()),
                |r| r.get(0),
            )
            .optional()?;
        Ok(t.flatten())
    }

    /// 寫入成功內容，並清除失敗紀錄。
    pub fn put_ok(&self, appid: u32, src: Source, body: &str, now: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO entries (appid, source, body, fetched_at, failed_at)
             VALUES (?1, ?2, ?3, ?4, NULL)
             ON CONFLICT(appid, source) DO UPDATE SET
                body = excluded.body, fetched_at = excluded.fetched_at, failed_at = NULL",
            (appid, src.as_str(), body, now),
        )?;
        Ok(())
    }

    /// 刪掉一個來源的紀錄（內容與失敗時間）。
    pub fn remove(&self, appid: u32, src: Source) -> rusqlite::Result<()> {
        self.conn.execute(
            "DELETE FROM entries WHERE appid = ?1 AND source = ?2",
            (appid, src.as_str()),
        )?;
        Ok(())
    }

    /// 只記失敗時間，不覆蓋既有成功內容。
    pub fn put_failed(&self, appid: u32, src: Source, now: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO entries (appid, source, failed_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(appid, source) DO UPDATE SET failed_at = excluded.failed_at",
            (appid, src.as_str(), now),
        )?;
        Ok(())
    }

    /// 清掉一個來源的所有失敗紀錄，內容留著。
    pub fn clear_failures(&self, src: Source) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE entries SET failed_at = NULL WHERE source = ?1",
            (src.as_str(),),
        )?;
        Ok(())
    }

    /// 測試用：之後所有寫入都失敗，讀取照常。
    #[cfg(test)]
    pub fn fail_writes_for_test(&self) {
        self.conn
            .execute_batch(
                "CREATE TEMP TRIGGER no_insert BEFORE INSERT ON main.entries
                    BEGIN SELECT RAISE(FAIL, '測試：寫入失敗'); END;
                 CREATE TEMP TRIGGER no_update BEFORE UPDATE ON main.entries
                    BEGIN SELECT RAISE(FAIL, '測試：寫入失敗'); END;",
            )
            .unwrap();
    }

    /// 測試用：把多筆寫入包在同一個交易裡（量測時大量建資料用）。
    #[cfg(test)]
    pub fn batch_for_test(&self, f: impl FnOnce()) {
        self.conn.execute_batch("BEGIN").unwrap();
        f();
        self.conn.execute_batch("COMMIT").unwrap();
    }

    /// 測試用：刪掉資料表，之後的讀寫都失敗。
    #[cfg(test)]
    pub fn fail_reads_for_test(&self) {
        self.conn.execute_batch("DROP TABLE entries;").unwrap();
    }

    /// 記下縮圖下載失敗的時間。
    pub fn put_thumb_failed(&self, appid: u32, now: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO thumb_failures (appid, failed_at) VALUES (?1, ?2)
             ON CONFLICT(appid) DO UPDATE SET failed_at = excluded.failed_at",
            (appid, now),
        )?;
        Ok(())
    }

    /// 縮圖是否在失敗紀錄的有效期間（1 天）內下載失敗過；與其他來源的失敗規則一致。
    pub fn thumb_failed_recently(&self, appid: u32, now: i64) -> rusqlite::Result<bool> {
        let failed_at: Option<i64> = self
            .conn
            .query_row(
                "SELECT failed_at FROM thumb_failures WHERE appid = ?1",
                (appid,),
                |r| r.get(0),
            )
            .optional()?;
        Ok(failed_at.is_some_and(|t| within(t, now, FAILURE_TTL_SECS)))
    }

    /// 好友遊戲庫的快取；判斷順序同 get：近期失敗 → 新鮮（1 天內）→ 過期 → 無資料。
    pub fn get_friend(&self, accountid: u32, now: i64) -> rusqlite::Result<Cached> {
        let row: Option<(Option<String>, Option<i64>, Option<i64>)> = self
            .conn
            .query_row(
                "SELECT body, fetched_at, failed_at FROM friend_games WHERE accountid = ?1",
                (accountid,),
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((body, fetched_at, failed_at)) = row else {
            return Ok(Cached::Missing);
        };
        if failed_at.is_some_and(|t| within(t, now, FAILURE_TTL_SECS)) {
            return Ok(Cached::FailedRecently);
        }
        Ok(match (body, fetched_at) {
            (Some(b), Some(t)) if within(t, now, FRIEND_TTL_SECS) => Cached::Fresh(b),
            (Some(b), _) => Cached::Stale(b),
            _ => Cached::Missing,
        })
    }

    /// 只讀已存的好友遊戲庫，不看失敗紀錄與新舊。
    pub fn friend_body(&self, accountid: u32) -> rusqlite::Result<Option<String>> {
        let body: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT body FROM friend_games WHERE accountid = ?1",
                (accountid,),
                |r| r.get(0),
            )
            .optional()?;
        Ok(body.flatten())
    }

    /// 寫入好友遊戲庫的回應，並清除失敗紀錄。
    pub fn put_friend_ok(&self, accountid: u32, body: &str, now: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO friend_games (accountid, body, fetched_at, failed_at)
             VALUES (?1, ?2, ?3, NULL)
             ON CONFLICT(accountid) DO UPDATE SET
                body = excluded.body, fetched_at = excluded.fetched_at, failed_at = NULL",
            (accountid, body, now),
        )?;
        Ok(())
    }

    /// 只記好友遊戲庫的失敗時間，不覆蓋既有內容。
    pub fn put_friend_failed(&self, accountid: u32, now: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO friend_games (accountid, failed_at) VALUES (?1, ?2)
             ON CONFLICT(accountid) DO UPDATE SET failed_at = excluded.failed_at",
            (accountid, now),
        )?;
        Ok(())
    }

    /// 把某遊戲所有來源標為必須重抓，並清掉縮圖失敗的紀錄（強制更新單列用）。
    /// 內容留著：抓取成功前照樣顯示舊資料，失敗也不會遺失。抓取時間改成負數而不是清掉，
    /// 畫面上的更新時間與價格紀錄的比對才不會消失；不加欄位，舊的快取檔能直接用。
    /// 願望清單的 appid 欄存的是 accountid，不是這一款，不動。
    pub fn expire_app(&self, appid: u32) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE entries SET fetched_at = -ABS(fetched_at), failed_at = NULL
             WHERE appid = ?1 AND source != ?2",
            (appid, Source::Wishlist.as_str()),
        )?;
        self.conn
            .execute("DELETE FROM thumb_failures WHERE appid = ?1", (appid,))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    const DAY: i64 = 86_400;

    #[test]
    fn price_expires_after_six_hours_and_wishlist_after_a_day() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(10, Source::Price, "p", 1_000).unwrap();
        c.put_ok(10, Source::Wishlist, "w", 1_000).unwrap();
        let at = |src, t| c.get(10, src, t).unwrap();
        assert!(matches!(
            at(Source::Price, 1_000 + 6 * 3_600 - 1),
            Cached::Fresh(_)
        ));
        assert!(matches!(
            at(Source::Price, 1_000 + 6 * 3_600),
            Cached::Stale(_)
        ));
        assert!(matches!(
            at(Source::Wishlist, 1_000 + DAY - 1),
            Cached::Fresh(_)
        ));
        assert!(matches!(
            at(Source::Wishlist, 1_000 + DAY),
            Cached::Stale(_)
        ));
        assert_eq!(c.fetched_at(10, Source::Price).unwrap(), Some(1_000));
        assert_eq!(c.fetched_at(11, Source::Price).unwrap(), None);
        c.put_failed(12, Source::Price, 1_000).unwrap();
        assert_eq!(
            c.fetched_at(12, Source::Price).unwrap(),
            None,
            "只有失敗紀錄"
        );
    }

    #[test]
    fn clear_failures_touches_only_one_source() {
        let c = Cache::open_in_memory().unwrap();
        let sources = [
            Source::Achievements(1),
            Source::Achievements(2),
            Source::StoreItems,
        ];
        for src in sources {
            c.put_failed(10, src, 1_000).unwrap();
        }
        c.clear_failures(Source::Achievements(1)).unwrap();
        assert_eq!(
            sources.map(|src| c.get(10, src, 1_000).unwrap()),
            [
                Cached::Missing,
                Cached::FailedRecently,
                Cached::FailedRecently
            ]
        );
    }

    #[test]
    fn achievements_are_kept_per_account() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(10, Source::Achievements(1), "a", 1_000).unwrap();
        c.put_ok(20, Source::Achievements(1), "b", 1_000).unwrap();
        c.put_ok(10, Source::Achievements(2), "c", 1_000).unwrap();
        c.put_failed(30, Source::Achievements(1), 1_000).unwrap();
        let at = |account, t| c.get(10, Source::Achievements(account), t).unwrap();
        assert_eq!(at(1, 1_000 + 7 * DAY - 1), Cached::Fresh("a".into()));
        assert_eq!(at(1, 1_000 + 7 * DAY), Cached::Stale("a".into()));
        assert_eq!(at(2, 1_000), Cached::Fresh("c".into()));
        assert_eq!(at(3, 1_000), Cached::Missing);
        let mut all = c.bodies(Source::Achievements(1)).unwrap();
        all.sort();
        assert_eq!(all, [(10, "a".into()), (20, "b".into())]);
    }

    #[test]
    fn force_update_keeps_wishlist_stored_under_same_number() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(10, Source::Price, "p", 1_000).unwrap();
        c.put_ok(10, Source::Wishlist, "w", 1_000).unwrap();
        c.expire_app(10).unwrap();
        assert_eq!(
            c.get(10, Source::Price, 1_000).unwrap(),
            Cached::Stale("p".into())
        );
        assert_eq!(
            c.get(10, Source::Wishlist, 1_000).unwrap(),
            Cached::Fresh("w".into())
        );
    }

    #[test]
    fn fresh_then_stale_after_ttl() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(10, Source::AppDetails, "{}", 1_000).unwrap();
        let ttl = 30 * DAY;
        assert!(
            matches!(c.get(10, Source::AppDetails, 1_000 + ttl - 1).unwrap(), Cached::Fresh(b) if b == "{}")
        );
        assert!(
            matches!(c.get(10, Source::AppDetails, 1_000 + ttl + 1).unwrap(), Cached::Stale(b) if b == "{}")
        );
        assert!(matches!(
            c.get(10, Source::Reviews, 1_000).unwrap(),
            Cached::Missing
        ));
    }

    #[test]
    fn failure_suppresses_retry_for_a_day() {
        let c = Cache::open_in_memory().unwrap();
        c.put_failed(20, Source::Reviews, 5_000).unwrap();
        assert!(matches!(
            c.get(20, Source::Reviews, 5_000 + DAY - 1).unwrap(),
            Cached::FailedRecently
        ));
        assert!(matches!(
            c.get(20, Source::Reviews, 5_000 + DAY + 1).unwrap(),
            Cached::Missing
        ));
    }

    #[test]
    fn failure_keeps_old_body() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(30, Source::Reviews, "old", 1_000).unwrap();
        c.put_failed(30, Source::Reviews, 8 * DAY).unwrap();
        assert!(matches!(
            c.get(30, Source::Reviews, 8 * DAY + 10).unwrap(),
            Cached::FailedRecently
        ));
        assert!(
            matches!(c.get(30, Source::Reviews, 9 * DAY + 10).unwrap(), Cached::Stale(b) if b == "old")
        );
    }

    #[test]
    fn body_ignores_failure_and_age() {
        let c = Cache::open_in_memory().unwrap();
        assert_eq!(c.body(31, Source::Reviews).unwrap(), None);
        c.put_failed(31, Source::Reviews, 100).unwrap();
        assert_eq!(c.body(31, Source::Reviews).unwrap(), None);
        c.put_ok(32, Source::Reviews, "old", 1).unwrap();
        c.put_failed(32, Source::Reviews, 100).unwrap();
        assert_eq!(c.body(32, Source::Reviews).unwrap().as_deref(), Some("old"));
    }

    #[test]
    fn legacy_reviews_rows_are_ignored() {
        let c = Cache::open_in_memory().unwrap();
        c.conn
            .execute(
                "INSERT INTO entries (appid, source, body, fetched_at) VALUES (60, 'reviews', 'html', 1)",
                (),
            )
            .unwrap();
        c.conn
            .execute(
                "INSERT INTO entries (appid, source, failed_at) VALUES (61, 'reviews', 1)",
                (),
            )
            .unwrap();
        assert!(matches!(
            c.get(60, Source::Reviews, 2).unwrap(),
            Cached::Missing
        ));
        assert!(matches!(
            c.get(61, Source::Reviews, 2).unwrap(),
            Cached::Missing
        ));
    }

    #[test]
    fn open_deletes_legacy_reviews_rows() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE entries (
                appid INTEGER NOT NULL,
                source TEXT NOT NULL,
                body TEXT NULL,
                fetched_at INTEGER NULL,
                failed_at INTEGER NULL,
                PRIMARY KEY (appid, source)
            );
            INSERT INTO entries (appid, source, body, fetched_at) VALUES (60, 'reviews', 'html', 1);
            INSERT INTO entries (appid, source, failed_at) VALUES (61, 'reviews', 1);
            INSERT INTO entries (appid, source, body, fetched_at) VALUES (60, 'reviews_v2', 'new', 1);
            INSERT INTO entries (appid, source, body, fetched_at) VALUES (60, 'news', 'old', 1);
            INSERT INTO entries (appid, source, body, fetched_at) VALUES (60, 'steamspy', 'old', 1);",
        )
        .unwrap();
        let c = Cache::init(conn).unwrap();
        let count = |src: &str| -> i64 {
            c.conn
                .query_row(
                    "SELECT COUNT(*) FROM entries WHERE source = ?1",
                    (src,),
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(count("reviews"), 0, "舊端點的列應已刪除");
        assert_eq!(count("reviews_v2"), 1, "新來源的列保留");
        assert_eq!(count("news"), 0, "已移除的新聞來源的列應已刪除");
        assert_eq!(count("steamspy"), 0, "已移除的 SteamSpy 來源的列應已刪除");
    }

    #[test]
    fn put_ok_clears_failure() {
        let c = Cache::open_in_memory().unwrap();
        c.put_failed(40, Source::Reviews, 100).unwrap();
        c.put_ok(40, Source::Reviews, "new", 200).unwrap();
        assert!(matches!(c.get(40, Source::Reviews, 300).unwrap(), Cached::Fresh(b) if b == "new"));
    }

    #[test]
    fn expire_app_marks_all_sources_for_refetch_and_keeps_bodies() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(50, Source::AppDetails, "a", 1).unwrap();
        c.put_ok(50, Source::Reviews, "n", 1).unwrap();
        c.put_ok(51, Source::Reviews, "other", 1).unwrap();
        c.put_failed(50, Source::Reviews, 1).unwrap();
        c.put_failed(50, Source::StoreItems, 1).unwrap();
        c.expire_app(50).unwrap();
        assert_eq!(
            c.get(50, Source::AppDetails, 2).unwrap(),
            Cached::Stale("a".into())
        );
        assert_eq!(
            c.get(50, Source::Reviews, 2).unwrap(),
            Cached::Stale("n".into()),
            "失敗紀錄也清掉，才會馬上重抓"
        );
        assert_eq!(
            c.get(50, Source::StoreItems, 2).unwrap(),
            Cached::Missing,
            "只有失敗紀錄的沒有內容可留"
        );
        assert!(matches!(
            c.get(51, Source::Reviews, 2).unwrap(),
            Cached::Fresh(_)
        ));
    }

    /// 抓取時間是畫面上的更新時間，也是比對價格紀錄的依據。
    #[test]
    fn expire_app_keeps_fetched_at() {
        let c = Cache::open_in_memory().unwrap();
        let now = 1_700_000_000;
        c.put_ok(50, Source::Price, "p", now).unwrap();
        for _ in 0..2 {
            c.expire_app(50).unwrap();
            assert_eq!(
                c.get(50, Source::Price, now).unwrap(),
                Cached::Stale("p".into())
            );
            assert_eq!(c.fetched_at(50, Source::Price).unwrap(), Some(now));
        }
        c.put_ok(50, Source::Price, "q", now + 1).unwrap();
        assert_eq!(c.fetched_at(50, Source::Price).unwrap(), Some(now + 1));
        assert_eq!(
            c.get(50, Source::Price, now + 1).unwrap(),
            Cached::Fresh("q".into())
        );
    }

    #[test]
    fn thumb_failure_lasts_one_day_and_clears_with_expire_app() {
        let c = Cache::open_in_memory().unwrap();
        assert!(!c.thumb_failed_recently(70, 1000).unwrap());
        c.put_thumb_failed(70, 1000).unwrap();
        assert!(c.thumb_failed_recently(70, 1000).unwrap());
        assert!(
            c.thumb_failed_recently(70, 1000 + FAILURE_TTL_SECS - 1)
                .unwrap()
        );
        assert!(
            !c.thumb_failed_recently(70, 1000 + FAILURE_TTL_SECS)
                .unwrap()
        );
        assert!(!c.thumb_failed_recently(71, 1000).unwrap());
        c.expire_app(70).unwrap();
        assert!(!c.thumb_failed_recently(70, 1000).unwrap());
    }

    #[test]
    fn friend_games_last_one_day_and_failure_keeps_body() {
        let c = Cache::open_in_memory().unwrap();
        assert_eq!(c.get_friend(111, 0).unwrap(), Cached::Missing);
        c.put_friend_ok(111, "games", 1_000).unwrap();
        assert_eq!(
            c.get_friend(111, 1_000 + DAY - 1).unwrap(),
            Cached::Fresh("games".into())
        );
        assert_eq!(
            c.get_friend(111, 1_000 + DAY).unwrap(),
            Cached::Stale("games".into())
        );
        c.put_friend_failed(111, 5 * DAY).unwrap();
        assert_eq!(
            c.get_friend(111, 5 * DAY + 1).unwrap(),
            Cached::FailedRecently
        );
        assert_eq!(
            c.get_friend(111, 6 * DAY + 1).unwrap(),
            Cached::Stale("games".into()),
            "失敗紀錄過期後仍有舊內容"
        );
        assert_eq!(c.friend_body(111).unwrap().as_deref(), Some("games"));
        assert_eq!(c.friend_body(222).unwrap(), None);
        // 與遊戲的快取分開：同一個數字的 appid 不受影響，強制更新遊戲也不會動到好友。
        assert_eq!(c.get(111, Source::AppDetails, 0).unwrap(), Cached::Missing);
        c.put_friend_ok(111, "games", 6 * DAY).unwrap();
        c.expire_app(111).unwrap();
        assert_eq!(
            c.get_friend(111, 6 * DAY + 1).unwrap(),
            Cached::Fresh("games".into())
        );
    }

    #[test]
    fn future_fetched_at_counts_as_stale() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(80, Source::Reviews, "x", 1_000 + 365 * DAY)
            .unwrap();
        assert_eq!(
            c.get(80, Source::Reviews, 1_000 + 8 * DAY).unwrap(),
            Cached::Stale("x".into()),
            "抓取時間在未來（時鐘調回）應視為過期"
        );
    }

    #[test]
    fn shared_memory_is_seen_by_both_connections() {
        // UI 與 worker 各開一條連線，worker 寫入的資料 UI 要讀得到。
        let name = "scs-test-shared-memory";
        let ui = Cache::open_shared_memory(name).unwrap();
        let worker = Cache::open_shared_memory(name).unwrap();
        worker.put_ok(10, Source::StoreItems, "{}", 1).unwrap();
        assert_eq!(
            ui.get(10, Source::StoreItems, 1).unwrap(),
            Cached::Fresh("{}".into())
        );
    }

    /// UI 一邊讀，worker 的寫入不會因為資料表鎖而失敗。
    #[test]
    fn shared_memory_writes_succeed_while_other_connection_reads() {
        let location = CacheLocation::new_shared_memory();
        let ui = location.open().unwrap();
        let worker = location.open().unwrap();
        let body = "x".repeat(2_000);
        let (tx, rx) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            let mut errors = Vec::new();
            for batch in 0..20 {
                for i in 0..50 {
                    let appid = batch * 50 + i;
                    if let Err(e) = worker.put_ok(appid, Source::StoreItems, &body, 1) {
                        errors.push(e.to_string());
                    }
                    tx.send(appid).unwrap();
                }
            }
            errors
        });
        let mut unread = 0;
        for appid in rx {
            if ui.body(appid, Source::StoreItems).unwrap().is_none() {
                unread += 1;
            }
        }
        let errors = writer.join().unwrap();
        assert!(
            errors.is_empty(),
            "{} 款寫入失敗，第一個錯誤：{}",
            errors.len(),
            errors[0]
        );
        assert_eq!(unread, 0, "寫完才通知，UI 應該都讀得到");
    }

    #[test]
    fn future_failed_at_allows_retry() {
        let c = Cache::open_in_memory().unwrap();
        c.put_failed(81, Source::Reviews, 1_000 + 365 * DAY)
            .unwrap();
        assert_eq!(
            c.get(81, Source::Reviews, 1_000 + 2 * DAY).unwrap(),
            Cached::Missing,
            "失敗時間在未來（時鐘調回）應視為已過重試期"
        );
    }

    #[test]
    fn future_thumb_failure_allows_retry() {
        let c = Cache::open_in_memory().unwrap();
        c.put_thumb_failed(82, 1_000 + 365 * DAY).unwrap();
        assert!(
            !c.thumb_failed_recently(82, 1_000 + 2 * DAY).unwrap(),
            "縮圖失敗時間在未來應視為已過重試期"
        );
    }

    #[test]
    fn future_friend_timestamps_count_as_expired() {
        let c = Cache::open_in_memory().unwrap();
        c.put_friend_ok(83, "games", 1_000 + 365 * DAY).unwrap();
        assert_eq!(
            c.get_friend(83, 1_000 + 2 * DAY).unwrap(),
            Cached::Stale("games".into()),
            "好友遊戲庫抓取時間在未來應視為過期"
        );
        c.put_friend_failed(84, 1_000 + 365 * DAY).unwrap();
        assert_eq!(
            c.get_friend(84, 1_000 + 2 * DAY).unwrap(),
            Cached::Missing,
            "好友遊戲庫失敗時間在未來應視為已過重試期"
        );
    }

    #[test]
    fn shared_memory_locations_are_distinct_and_shared() {
        let a = CacheLocation::new_shared_memory();
        let b = CacheLocation::new_shared_memory();
        assert_ne!(a, b, "每次產生的暫時快取名稱不同");
        let ui = a.open().unwrap();
        let worker = a.open().unwrap();
        let other = b.open().unwrap();
        worker.put_ok(11, Source::Reviews, "r", 1).unwrap();
        assert_eq!(
            ui.get(11, Source::Reviews, 1).unwrap(),
            Cached::Fresh("r".into()),
            "同一位置的兩條連線共用資料"
        );
        assert_eq!(
            other.get(11, Source::Reviews, 1).unwrap(),
            Cached::Missing,
            "不同位置互不影響"
        );
    }

    #[test]
    fn open_reports_dir_creation_failure() {
        with_lang(Lang::ZhTw, || {
            let dir =
                std::env::temp_dir().join(format!("scs-cache-blocker-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            // 父目錄的位置被一般檔案佔住，建立資料夾必定失敗。
            let blocker = dir.join("blocker");
            std::fs::write(&blocker, b"x").unwrap();
            let err = Cache::open(&blocker.join("sub").join("cache.sqlite"))
                .err()
                .expect("應該失敗");
            let msg = err.to_string();
            std::fs::remove_dir_all(&dir).unwrap();
            assert!(msg.contains("無法建立快取資料夾"), "訊息：{msg}");
        });
    }

    #[test]
    fn open_creates_parent_dir_and_persists() {
        let dir = std::env::temp_dir().join(format!("scs-cache-test-{}", std::process::id()));
        let path = dir.join("sub").join("cache.sqlite");
        {
            let c = Cache::open(&path).unwrap();
            c.put_ok(1, Source::AppDetails, "x", 1).unwrap();
        }
        let c = Cache::open(&path).unwrap();
        assert!(matches!(
            c.get(1, Source::AppDetails, 2).unwrap(),
            Cached::Fresh(_)
        ));
        drop(c);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn errors_in_both_languages() {
        let folder = CacheError::CreateDir("a".into(), std::io::Error::other("x"));
        let sqlite = CacheError::Sqlite(rusqlite::Error::InvalidQuery);
        assert_eq!(folder.to_string(), "Could not create the cache folder a: x");
        assert_eq!(
            sqlite.to_string(),
            rusqlite::Error::InvalidQuery.to_string()
        );
        with_lang(Lang::ZhTw, || {
            assert_eq!(folder.to_string(), "無法建立快取資料夾 a：x");
        });
    }
}
