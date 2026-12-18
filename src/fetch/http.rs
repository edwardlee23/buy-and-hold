//! 節流 HTTP 客戶端：每個主機每秒最多一次請求（商店主機每 1.5 秒一次），
//! 限流（429，或商店的 403 與 `null` 回應）則該主機暫停 60 秒。

use super::parse::FetchError;
use crate::env::APP_ID;
use crate::i18n::Lang;
use crate::region::Region;
use crate::t;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const MIN_INTERVAL: Duration = Duration::from_secs(1);
/// 商店主機：appdetails 大約每 5 分鐘只容許 200 次，間隔放寬到 1.5 秒。
const STORE_HOST: &str = "store.steampowered.com";
const STORE_INTERVAL: Duration = Duration::from_millis(1500);
const PENALTY: Duration = Duration::from_secs(60);

/// The texts are in lang; the store region stays Taiwan.
pub fn appdetails_url(appid: u32, lang: Lang) -> String {
    let language = lang.steam();
    format!("https://store.steampowered.com/api/appdetails?appids={appid}&l={language}&cc=tw")
}

/// IUserReviewsService/GetAppReviews：不需 key，只取評論摘要（每頁 1 則）。
pub fn reviews_url(appid: u32, lang: Lang) -> String {
    let language = lang.steam();
    let input = format!(
        r#"{{"appid":{appid},"num_per_page":1,"languages":["all"],"purchase_type":1,"display_language":"{language}"}}"#
    );
    format!(
        "https://api.steampowered.com/IUserReviewsService/GetAppReviews/v1/?input_json={}",
        percent_encode(&input)
    )
}

/// 百分比編碼：只保留 RFC 3986 的非保留字元。
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// IStoreBrowseService/GetItems：一次查多款的商店資料（名稱、種類、發行日、評價、圖片、標籤），不需 key。
/// The texts are in lang; the store region stays Taiwan.
pub fn store_items_url(appids: &[u32], lang: Lang) -> String {
    let ids: Vec<String> = appids
        .iter()
        .map(|id| format!(r#"{{"appid":{id}}}"#))
        .collect();
    let input = format!(
        r#"{{"ids":[{}],"context":{{"language":"{}","country_code":"TW"}},"data_request":{{"include_release":true,"include_reviews":true,"include_assets":true,"include_tag_count":20}}}}"#,
        ids.join(","),
        lang.steam()
    );
    format!(
        "https://api.steampowered.com/IStoreBrowseService/GetItems/v1/?input_json={}",
        percent_encode(&input)
    )
}

/// GetItems 只要價格：data_request 不帶旗標時仍會回 best_purchase_option（依實驗結果）。
/// The amounts are in the currency of the store region, always in hundredths of its main unit
/// (also for yen and won). The language is always the same: only the amounts are read, and they
/// do not depend on it.
pub fn price_items_url(appids: &[u32], region: Region) -> String {
    let ids: Vec<String> = appids
        .iter()
        .map(|id| format!(r#"{{"appid":{id}}}"#))
        .collect();
    let input = format!(
        r#"{{"ids":[{}],"context":{{"language":"tchinese","country_code":"{}"}},"data_request":{{}}}}"#,
        ids.join(","),
        region.code()
    );
    format!(
        "https://api.steampowered.com/IStoreBrowseService/GetItems/v1/?input_json={}",
        percent_encode(&input)
    )
}

/// IWishlistService/GetWishlist：不需 key；私人或空的願望清單回 `{"response":{}}`。
pub fn wishlist_url(steamid64: u64) -> String {
    format!("https://api.steampowered.com/IWishlistService/GetWishlist/v1/?steamid={steamid64}")
}

/// IStoreService/GetTagList：所有商店標籤的 ID 與名稱，不需 key。
pub fn tag_list_url(lang: Lang) -> String {
    let language = lang.steam();
    format!("https://api.steampowered.com/IStoreService/GetTagList/v1/?language={language}")
}

/// skip_unvetted_apps=0：API 預設略過還沒審核完的 app，但 Steam 收藏庫會列出它們。
pub fn owned_games_url(key: &str, steamid64: u64) -> String {
    format!(
        "https://api.steampowered.com/IPlayerService/GetOwnedGames/v1/?key={key}&steamid={steamid64}&include_appinfo=1&include_played_free_games=1&skip_unvetted_apps=0"
    )
}

/// ISteamUserStats/GetPlayerAchievements：一個帳號在一款遊戲的成就；帶 l 才有名稱與說明。
pub fn achievements_url(key: &str, accountid: u32, appid: u32, lang: Lang) -> String {
    let steamid64 = STEAMID64_BASE + u64::from(accountid);
    let language = lang.steam();
    format!(
        "https://api.steampowered.com/ISteamUserStats/GetPlayerAchievements/v1/?key={key}&steamid={steamid64}&appid={appid}&l={language}"
    )
}

/// SteamID64 與 32 位元 accountid 的差（個人帳號）。
pub const STEAMID64_BASE: u64 = 76_561_197_960_265_728;

/// 好友的遊戲庫：參數同 Steam 用戶端抓好友遊戲庫時的設定（含玩過的免費遊戲、不略過未審核的
/// app），不要名稱等 app 資料。
pub fn friend_games_url(key: &str, accountid: u32) -> String {
    let steamid64 = STEAMID64_BASE + u64::from(accountid);
    format!(
        "https://api.steampowered.com/IPlayerService/GetOwnedGames/v1/?key={key}&steamid={steamid64}&include_played_free_games=1&skip_unvetted_apps=0"
    )
}

/// 沒有版本雜湊的固定縮圖網址。shared.cloudflare.steamstatic.com 會 301 到這個主機
/// （2026-12-16 確認），不跟隨轉址後要直接用它。
pub fn thumb_url(appid: u32) -> String {
    format!("https://shared.steamstatic.com/store_item_assets/steam/apps/{appid}/header.jpg")
}

/// 可下載縮圖的主機網域。依實際快取中 appdetails 的 header_image
/// （shared.akamai.steamstatic.com、store.akamai.steamstatic.com）
/// 與固定縮圖網址（shared.steamstatic.com）而定。
const STEAM_IMAGE_DOMAINS: [&str; 1] = ["steamstatic.com"];

/// 網址是否指向 Steam 的圖片主機：https、預設埠、沒有帳密，
/// 主機為 STEAM_IMAGE_DOMAINS 的子網域。
pub fn is_steam_image_url(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else {
        return false;
    };
    if u.scheme() != "https"
        || u.port().is_some()
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return false;
    }
    let Some(host) = u.host_str() else {
        return false;
    };
    STEAM_IMAGE_DOMAINS.iter().any(|d| {
        host.strip_suffix(d)
            .is_some_and(|sub| sub.len() > 1 && sub.ends_with('.'))
    })
}

/// 把網址（或任何文字）中的 `key=<值>` 換成 `key=***`。
pub fn redact_key(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    let mut rest = url;
    while let Some(pos) = rest.find("key=") {
        let at_boundary = pos == 0
            || matches!(
                rest.as_bytes()[pos - 1],
                b'?' | b'&' | b' ' | b'"' | b'(' | b'\'' | b'\n' | b'\r' | b'\t'
            );
        out.push_str(&rest[..pos + 4]);
        rest = &rest[pos + 4..];
        if at_boundary {
            let end = rest
                .find(['&', ' ', '"', ')', '\'', '#', '\n', '\r', '\t'])
                .unwrap_or(rest.len());
            out.push_str("***");
            rest = &rest[end..];
        }
    }
    out.push_str(rest);
    out
}

/// 取出網址的主機（不含埠，轉成小寫）；節流以此為鍵。
/// 主機名稱不分大小寫，轉小寫才不會讓同一主機的不同寫法各自節流、各自暫停。
pub(crate) fn host_of(url: &str) -> String {
    let after_scheme = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(after_scheme);
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    authority
        .split(':')
        .next()
        .unwrap_or(authority)
        .to_ascii_lowercase()
}

/// 每個主機兩次請求之間的最小間隔。
fn min_interval(host: &str) -> Duration {
    if host == STORE_HOST {
        STORE_INTERVAL
    } else {
        MIN_INTERVAL
    }
}

/// 依狀態碼與內容判斷回應：429、商店的 403、商店回 200 但內容是 `null` 都算限流。
pub fn classify_status(host: &str, status: u16, body: &str) -> Result<(), FetchError> {
    let store = host == STORE_HOST;
    match status {
        429 => Err(FetchError::RateLimited),
        403 if store => Err(FetchError::RateLimited),
        200..=299 if store && body.trim() == "null" => Err(FetchError::RateLimited),
        200..=299 => Ok(()),
        other => Err(FetchError::Http(other)),
    }
}

pub trait Clock {
    fn now(&self) -> Instant;
    fn sleep(&self, d: Duration);
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn sleep(&self, d: Duration) {
        std::thread::sleep(d);
    }
}

pub struct Throttle<C: Clock> {
    clock: C,
    next_ok: HashMap<String, Instant>,
    /// 限流（429、商店的 403 或 `null` 回應）後的暫停截止時間。
    paused_until: HashMap<String, Instant>,
}

impl<C: Clock> Throttle<C> {
    pub fn new(clock: C) -> Self {
        Self {
            clock,
            next_ok: HashMap::new(),
            paused_until: HashMap::new(),
        }
    }

    /// 距上次送出不足最小間隔（或被罰）就 sleep 補足，並登記下次可送時間。
    pub fn wait_turn(&mut self, host: &str) {
        if let Some(&next) = self.next_ok.get(host) {
            let now = self.clock.now();
            if next > now {
                self.clock.sleep(next - now);
            }
        }
        let now = self.clock.now();
        self.next_ok
            .insert(host.to_string(), now + min_interval(host));
    }

    /// 被限流：該主機下次可送時間 = 現在 + 60 秒。
    pub fn penalize(&mut self, host: &str) {
        let now = self.clock.now();
        self.next_ok.insert(host.to_string(), now + PENALTY);
        self.paused_until.insert(host.to_string(), now + PENALTY);
    }

    /// 該主機是否還在限流的 60 秒暫停中（一般的請求間隔不算）。
    pub fn is_paused(&self, host: &str) -> bool {
        self.paused_until
            .get(host)
            .is_some_and(|&until| until > self.clock.now())
    }
}

impl Clock for Box<dyn Clock> {
    fn now(&self) -> Instant {
        (**self).now()
    }
    fn sleep(&self, d: Duration) {
        (**self).sleep(d);
    }
}

/// 一次 GET 的原始結果。
pub struct RawResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// 送出 GET 的介面：正式版用 reqwest，測試注入假的實作，不打真實網路。
pub trait Transport {
    /// 只有連不上、逾時等網路層的問題才回 Err（應為 `FetchError::Network`）；
    /// 任何狀態碼都以 Ok 回傳，由 Http 判斷。
    fn get(&mut self, url: &str) -> Result<RawResponse, FetchError>;
}

/// 以 reqwest 送出請求。
pub struct ReqwestTransport {
    client: reqwest::blocking::Client,
}

impl ReqwestTransport {
    pub fn new() -> Result<Self, FetchError> {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent(format!("{APP_ID}/{}", env!("CARGO_PKG_VERSION")))
            // 網址可能帶 API key：不送 Referer，也不自動跟隨轉址。自動轉址還會繞過
            // 節流與縮圖主機的檢查；3xx 交給 classify_status 當成 HTTP 錯誤。
            .referer(false)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(network)?;
        Ok(Self { client })
    }
}

impl Transport for ReqwestTransport {
    fn get(&mut self, url: &str) -> Result<RawResponse, FetchError> {
        let resp = self.client.get(url).send().map_err(network)?;
        let status = resp.status().as_u16();
        let body = resp.bytes().map_err(network)?.to_vec();
        Ok(RawResponse { status, body })
    }
}

/// 無網路模式：HTTP 客戶端建立失敗時使用，每個請求都回網路錯誤。
struct OfflineTransport {
    reason: String,
}

impl Transport for OfflineTransport {
    fn get(&mut self, _url: &str) -> Result<RawResponse, FetchError> {
        Err(FetchError::Network(self.reason.clone()))
    }
}

pub struct Http {
    transport: Box<dyn Transport>,
    throttle: Throttle<Box<dyn Clock>>,
}

impl Http {
    /// 正式版：reqwest 與系統時鐘。HTTP 客戶端建立失敗時回 Err。
    pub fn new() -> Result<Self, FetchError> {
        let transport = ReqwestTransport::new()?;
        Ok(Self::with_transport(
            Box::new(transport),
            Box::new(SystemClock),
        ))
    }

    /// 注入傳輸層與時鐘（測試用假的實作）。
    pub fn with_transport(transport: Box<dyn Transport>, clock: Box<dyn Clock>) -> Self {
        Self {
            transport,
            throttle: Throttle::new(clock),
        }
    }

    /// 無網路模式：每個請求都回 `FetchError::Network(reason)`。
    pub fn offline(reason: &str) -> Self {
        Self::with_transport(
            Box::new(OfflineTransport {
                reason: reason.to_string(),
            }),
            Box::new(SystemClock),
        )
    }

    /// 送出請求；回傳主機與回應，狀態碼交給 check 判斷。
    fn send(&mut self, url: &str) -> Result<(String, RawResponse), FetchError> {
        let host = host_of(url);
        self.throttle.wait_turn(&host);
        let resp = self.transport.get(url)?;
        Ok((host, resp))
    }

    /// 套用 classify_status；限流時讓該主機暫停。
    fn check(&mut self, host: &str, status: u16, body: &str) -> Result<(), FetchError> {
        let result = classify_status(host, status, body);
        if matches!(result, Err(FetchError::RateLimited)) {
            self.throttle.penalize(host);
        }
        result
    }

    /// 網址所屬主機是否因限流暫停中；呼叫端可先跳過，避免在 wait_turn 中阻塞。
    pub fn is_paused(&self, url: &str) -> bool {
        self.throttle.is_paused(&host_of(url))
    }

    /// 主機是否因限流暫停中。
    pub fn host_paused(&self, host: &str) -> bool {
        self.throttle.is_paused(host)
    }

    pub fn get_text(&mut self, url: &str) -> Result<String, FetchError> {
        let (host, resp) = self.send(url)?;
        let text = String::from_utf8_lossy(&resp.body).into_owned();
        self.check(&host, resp.status, &text)?;
        Ok(text)
    }

    /// 同 get_text，但 HTTP 錯誤也回傳狀態碼與內容，給原因寫在內容裡的 API 用。
    pub fn get_any_status(&mut self, url: &str) -> Result<(u16, String), FetchError> {
        let (host, resp) = self.send(url)?;
        let text = String::from_utf8_lossy(&resp.body).into_owned();
        match self.check(&host, resp.status, &text) {
            Ok(()) | Err(FetchError::Http(_)) => Ok((resp.status, text)),
            Err(e) => Err(e),
        }
    }

    pub fn get_bytes(&mut self, url: &str) -> Result<Vec<u8>, FetchError> {
        let (host, resp) = self.send(url)?;
        self.check(&host, resp.status, "")?;
        Ok(resp.body)
    }
}

/// Without the URL, and with every key in the text hidden.
fn network(e: reqwest::Error) -> FetchError {
    FetchError::Network(redact_key(&with_causes(&e.without_url())))
}

/// The text of the error and of its source() chain (timeout, refused connection, DNS, ...).
fn with_causes(e: &dyn std::error::Error) -> String {
    let mut msg = e.to_string();
    let mut source = e.source();
    while let Some(cause) = source {
        let text = cause.to_string();
        // 有些錯誤的文字已含下一層的原因，重複的就不再接。
        if !text.is_empty() && !msg.contains(&text) {
            msg = t!("error.cause", error = msg, cause = text);
        }
        source = cause.source();
    }
    msg
}

/// 測試用的假傳輸層與假時鐘，不打真實網路。
#[cfg(test)]
pub mod testing {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// 假時鐘：記錄每次 sleep，並在 sleep 時自行推進 now。
    #[derive(Clone)]
    pub struct FakeClock {
        base: Instant,
        offset: Rc<RefCell<Duration>>,
        pub sleeps: Rc<RefCell<Vec<Duration>>>,
    }

    impl FakeClock {
        pub fn new() -> Self {
            Self {
                base: Instant::now(),
                offset: Rc::new(RefCell::new(Duration::ZERO)),
                sleeps: Rc::new(RefCell::new(Vec::new())),
            }
        }

        /// 推進時間但不記成 sleep。
        pub fn advance(&self, d: Duration) {
            *self.offset.borrow_mut() += d;
        }
    }

    impl Default for FakeClock {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> Instant {
            self.base + *self.offset.borrow()
        }
        fn sleep(&self, d: Duration) {
            self.sleeps.borrow_mut().push(d);
            *self.offset.borrow_mut() += d;
        }
    }

    /// 假回應。
    #[derive(Clone)]
    pub enum Reply {
        Status(u16, Vec<u8>),
        Network,
    }

    impl Reply {
        pub fn ok(body: &str) -> Self {
            Reply::Status(200, body.as_bytes().to_vec())
        }
        pub fn status(code: u16) -> Self {
            Reply::Status(code, Vec::new())
        }
    }

    /// 依網址片段回應的假傳輸層；後加的規則優先，沒有符合的回 404。
    #[derive(Clone, Default)]
    pub struct FakeTransport {
        routes: Rc<RefCell<Vec<(String, Reply)>>>,
        pub calls: Rc<RefCell<Vec<String>>>,
    }

    impl FakeTransport {
        pub fn route(&self, url_part: &str, reply: Reply) {
            self.routes.borrow_mut().push((url_part.to_string(), reply));
        }

        /// 網址含 url_part 的請求次數。
        pub fn calls_to(&self, url_part: &str) -> usize {
            self.calls
                .borrow()
                .iter()
                .filter(|u| u.contains(url_part))
                .count()
        }
    }

    impl Transport for FakeTransport {
        fn get(&mut self, url: &str) -> Result<RawResponse, FetchError> {
            self.calls.borrow_mut().push(url.to_string());
            let reply = self
                .routes
                .borrow()
                .iter()
                .rev()
                .find(|(part, _)| url.contains(part.as_str()))
                .map_or(Reply::status(404), |(_, r)| r.clone());
            match reply {
                Reply::Status(status, body) => Ok(RawResponse { status, body }),
                // 仿 reqwest 未去網址時的訊息：含完整網址（連同 key），測去 key 的路徑。
                Reply::Network => Err(FetchError::Network(format!(
                    "連線失敗（測試）：error sending request for url ({url})"
                ))),
            }
        }
    }

    /// 以假傳輸層與假時鐘建立 Http。
    pub fn fake_http(t: &FakeTransport, clock: &FakeClock) -> Http {
        Http::with_transport(Box::new(t.clone()), Box::new(clock.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::testing::FakeClock;
    use super::*;
    use crate::i18n::{Lang, with_lang};

    #[test]
    fn price_and_wishlist_urls() {
        let u = price_items_url(&[10, 20], Region::Tw);
        assert!(u.starts_with("https://api.steampowered.com/IStoreBrowseService/GetItems/v1/"));
        assert!(u.contains("%22country_code%22%3A%22TW%22"), "{u}");
        for region in Region::ALL {
            let u = price_items_url(&[10], region);
            let code = format!("%22country_code%22%3A%22{}%22", region.code());
            assert!(u.contains(&code), "{u}");
        }
        assert!(u.contains("%22data_request%22%3A%7B%7D"), "只要價格：{u}");
        assert!(u.contains("%7B%22appid%22%3A10%7D%2C%7B%22appid%22%3A20%7D"));
        assert_eq!(
            wishlist_url(76_561_197_960_265_729),
            "https://api.steampowered.com/IWishlistService/GetWishlist/v1/?steamid=76561197960265729"
        );
        assert!(!wishlist_url(1).contains("key="), "不帶 key");
    }

    #[test]
    fn same_host_waits_one_second() {
        let clock = FakeClock::new();
        let mut t = Throttle::new(clock.clone());
        t.wait_turn("a.com");
        assert!(clock.sleeps.borrow().is_empty());
        t.wait_turn("a.com");
        assert_eq!(*clock.sleeps.borrow(), vec![Duration::from_secs(1)]);
    }

    #[test]
    fn different_hosts_do_not_wait() {
        let clock = FakeClock::new();
        let mut t = Throttle::new(clock.clone());
        t.wait_turn("a.com");
        t.wait_turn("b.com");
        assert!(clock.sleeps.borrow().is_empty());
    }

    #[test]
    fn penalized_host_waits_sixty_seconds() {
        let clock = FakeClock::new();
        let mut t = Throttle::new(clock.clone());
        t.wait_turn("a.com");
        t.penalize("a.com");
        t.wait_turn("b.com");
        assert!(clock.sleeps.borrow().is_empty());
        t.wait_turn("a.com");
        assert_eq!(*clock.sleeps.borrow(), vec![Duration::from_secs(60)]);
    }

    #[test]
    fn is_paused_only_during_429_penalty() {
        let clock = FakeClock::new();
        let mut t = Throttle::new(clock.clone());
        t.wait_turn("a.com");
        assert!(!t.is_paused("a.com"), "一般的 1 秒間隔不算暫停");
        t.penalize("a.com");
        assert!(t.is_paused("a.com"));
        assert!(!t.is_paused("b.com"));
        clock.sleep(Duration::from_secs(59));
        assert!(t.is_paused("a.com"));
        clock.sleep(Duration::from_secs(1));
        assert!(!t.is_paused("a.com"));
    }

    #[test]
    fn store_host_waits_one_and_a_half_seconds() {
        let clock = FakeClock::new();
        let mut t = Throttle::new(clock.clone());
        t.wait_turn("store.steampowered.com");
        t.wait_turn("store.steampowered.com");
        t.wait_turn("api.steampowered.com");
        t.wait_turn("api.steampowered.com");
        assert_eq!(
            *clock.sleeps.borrow(),
            vec![Duration::from_millis(1500), Duration::from_secs(1)]
        );
    }

    #[test]
    fn classify_status_rate_limits() {
        let store = "store.steampowered.com";
        let api = "api.steampowered.com";
        assert!(matches!(
            classify_status(api, 429, ""),
            Err(FetchError::RateLimited)
        ));
        assert!(matches!(
            classify_status(store, 429, ""),
            Err(FetchError::RateLimited)
        ));
        // 商店的 403 是限流；其他主機的 403（例如 key 無效）照常回報。
        assert!(matches!(
            classify_status(store, 403, ""),
            Err(FetchError::RateLimited)
        ));
        assert!(matches!(
            classify_status(api, 403, ""),
            Err(FetchError::Http(403))
        ));
        assert!(matches!(
            classify_status(api, 401, ""),
            Err(FetchError::Http(401))
        ));
        assert!(matches!(
            classify_status(store, 500, ""),
            Err(FetchError::Http(500))
        ));
    }

    #[test]
    fn classify_status_store_null_body_is_rate_limited() {
        let store = "store.steampowered.com";
        assert!(matches!(
            classify_status(store, 200, " null\n"),
            Err(FetchError::RateLimited)
        ));
        assert!(classify_status(store, 200, "{}").is_ok());
        assert!(classify_status(store, 200, "").is_ok());
        assert!(classify_status("steamspy.com", 200, "null").is_ok());
        assert!(classify_status("steamspy.com", 204, "").is_ok());
    }

    #[test]
    fn redact_key_hides_value() {
        assert_eq!(
            redact_key("https://x.com/api?key=ABCDEF&steamid=1"),
            "https://x.com/api?key=***&steamid=1"
        );
        assert_eq!(
            redact_key("https://x.com/api?a=1&key=ZZ"),
            "https://x.com/api?a=1&key=***"
        );
    }

    #[test]
    fn redact_key_after_newline() {
        assert_eq!(redact_key("x\nkey=SECRET"), "x\nkey=***");
        assert_eq!(redact_key("x\r\nkey=SECRET\r\ny"), "x\r\nkey=***\r\ny");
        assert_eq!(redact_key("a\tkey=SECRET"), "a\tkey=***");
    }

    /// 連到本機沒在聽的埠：錯誤訊息要帶出 source() 鏈的原因，且不含 key。
    #[test]
    fn network_error_includes_cause_without_key() {
        let mut t = ReqwestTransport::new().unwrap();
        let Err(FetchError::Network(msg)) = t.get("http://127.0.0.1:1/?key=SECRET") else {
            panic!("預期網路錯誤");
        };
        assert!(!msg.contains("SECRET"), "{msg}");
        assert!(msg.to_lowercase().contains("connect"), "{msg}");
        assert_ne!(msg, "error sending request", "{msg}");
    }

    /// An error with a source.
    #[derive(Debug)]
    struct Nested(&'static str, Option<Box<Nested>>);

    impl std::fmt::Display for Nested {
        fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }

    impl std::error::Error for Nested {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.1.as_deref().map(|e| e as _)
        }
    }

    #[test]
    fn causes_are_added_once_in_both_languages() {
        let chain = ["refused", "", "connect"]
            .into_iter()
            .fold(None, |source, text| Some(Box::new(Nested(text, source))));
        let e = Nested("could not connect", chain);
        assert_eq!(with_causes(&e), "could not connect: refused");
        with_lang(Lang::ZhTw, || {
            assert_eq!(with_causes(&e), "could not connect：refused");
        });
    }

    /// 本機的一次性假伺服器：收一個請求，把請求全文送進通道，再回 response。
    fn serve_once(response: String) -> (std::net::SocketAddr, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buf = [0; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match conn.read(&mut buf).unwrap() {
                    0 => break,
                    n => request.extend_from_slice(&buf[..n]),
                }
            }
            tx.send(String::from_utf8_lossy(&request).into_owned())
                .unwrap();
            conn.write_all(response.as_bytes()).unwrap();
        });
        (addr, rx)
    }

    /// 被轉址時不跟過去，目標主機收不到請求（也就收不到 Referer 裡的 key）。
    #[test]
    fn redirect_is_http_error_and_never_reaches_target() {
        let (b, b_requests) = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".into(),
        );
        let (a, a_requests) = serve_once(format!(
            "HTTP/1.1 302 Found\r\nLocation: http://{b}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ));
        let mut h = Http::with_transport(
            Box::new(ReqwestTransport::new().unwrap()),
            Box::new(FakeClock::new()),
        );
        let result = h.get_text(&format!("http://{a}/?key=SECRETKEY&steamid=1"));
        assert!(a_requests.try_recv().unwrap().contains("key=SECRETKEY"));
        if let Ok(request) = b_requests.try_recv() {
            panic!("轉址的目標不該收到請求，卻收到：{request}");
        }
        assert!(matches!(result, Err(FetchError::Http(302))), "{result:?}");
    }

    #[test]
    fn urls_match_spec() {
        assert_eq!(
            appdetails_url(10, Lang::ZhTw),
            "https://store.steampowered.com/api/appdetails?appids=10&l=tchinese&cc=tw"
        );
        assert_eq!(
            reviews_url(10, Lang::ZhTw),
            "https://api.steampowered.com/IUserReviewsService/GetAppReviews/v1/?input_json=%7B%22appid%22%3A10%2C%22num_per_page%22%3A1%2C%22languages%22%3A%5B%22all%22%5D%2C%22purchase_type%22%3A1%2C%22display_language%22%3A%22tchinese%22%7D"
        );
        assert_eq!(
            store_items_url(&[10, 20], Lang::ZhTw),
            "https://api.steampowered.com/IStoreBrowseService/GetItems/v1/?input_json=%7B%22ids%22%3A%5B%7B%22appid%22%3A10%7D%2C%7B%22appid%22%3A20%7D%5D%2C%22context%22%3A%7B%22language%22%3A%22tchinese%22%2C%22country_code%22%3A%22TW%22%7D%2C%22data_request%22%3A%7B%22include_release%22%3Atrue%2C%22include_reviews%22%3Atrue%2C%22include_assets%22%3Atrue%2C%22include_tag_count%22%3A20%7D%7D"
        );
        assert_eq!(
            tag_list_url(Lang::ZhTw),
            "https://api.steampowered.com/IStoreService/GetTagList/v1/?language=tchinese"
        );
        assert_eq!(
            owned_games_url("K", 7656),
            "https://api.steampowered.com/IPlayerService/GetOwnedGames/v1/?key=K&steamid=7656&include_appinfo=1&include_played_free_games=1&skip_unvetted_apps=0"
        );
        assert_eq!(
            friend_games_url("K", 1),
            "https://api.steampowered.com/IPlayerService/GetOwnedGames/v1/?key=K&steamid=76561197960265729&include_played_free_games=1&skip_unvetted_apps=0"
        );
        assert_eq!(
            thumb_url(10),
            "https://shared.steamstatic.com/store_item_assets/steam/apps/10/header.jpg"
        );
    }

    use super::testing::{FakeTransport, Reply, fake_http};

    const STORE_URL: &str = "https://store.steampowered.com/api/appdetails?appids=1";
    const API_URL: &str = "https://api.steampowered.com/ISteamNews/GetNewsForApp/v2/?appid=1";

    #[test]
    fn get_text_passes_body_through() {
        let net = FakeTransport::default();
        let mut h = fake_http(&net, &FakeClock::new());
        net.route("GetNewsForApp", Reply::ok("{\"ok\":1}"));
        assert_eq!(h.get_text(API_URL).unwrap(), "{\"ok\":1}");
        assert!(!h.is_paused(API_URL));
    }

    #[test]
    fn get_text_429_pauses_host_for_sixty_seconds() {
        let net = FakeTransport::default();
        let clock = FakeClock::new();
        let mut h = fake_http(&net, &clock);
        net.route("GetNewsForApp", Reply::status(429));
        assert!(matches!(h.get_text(API_URL), Err(FetchError::RateLimited)));
        assert!(h.is_paused(API_URL));
        assert!(h.host_paused("api.steampowered.com"));
        assert!(!h.is_paused(STORE_URL), "其他主機不受影響");
        // 暫停中仍硬要送：等滿 60 秒才送出。
        net.route("GetNewsForApp", Reply::ok("{}"));
        assert_eq!(h.get_text(API_URL).unwrap(), "{}");
        assert_eq!(*clock.sleeps.borrow(), vec![Duration::from_secs(60)]);
        assert!(!h.is_paused(API_URL));
    }

    #[test]
    fn get_text_store_403_and_null_pause_store() {
        for reply in [Reply::status(403), Reply::ok(" null\n")] {
            let net = FakeTransport::default();
            let mut h = fake_http(&net, &FakeClock::new());
            net.route("appdetails", reply);
            assert!(matches!(
                h.get_text(STORE_URL),
                Err(FetchError::RateLimited)
            ));
            assert!(h.is_paused(STORE_URL));
        }
    }

    #[test]
    fn get_text_other_errors_do_not_pause() {
        for code in [403, 404, 500] {
            let net = FakeTransport::default();
            let mut h = fake_http(&net, &FakeClock::new());
            net.route("GetNewsForApp", Reply::status(code));
            assert!(matches!(h.get_text(API_URL), Err(FetchError::Http(c)) if c == code));
            assert!(!h.is_paused(API_URL), "{code} 不該暫停");
        }
        // 其他主機回 null 是正常內容。
        let net = FakeTransport::default();
        let mut h = fake_http(&net, &FakeClock::new());
        net.route("GetNewsForApp", Reply::ok("null"));
        assert_eq!(h.get_text(API_URL).unwrap(), "null");
    }

    #[test]
    fn get_text_network_error_passes_through() {
        let net = FakeTransport::default();
        let mut h = fake_http(&net, &FakeClock::new());
        net.route("GetNewsForApp", Reply::Network);
        assert!(matches!(h.get_text(API_URL), Err(FetchError::Network(_))));
        assert!(!h.is_paused(API_URL));
    }

    #[test]
    fn get_bytes_checks_status_and_pauses_on_429() {
        let url = "https://shared.akamai.steamstatic.com/a/header.jpg";
        let net = FakeTransport::default();
        let mut h = fake_http(&net, &FakeClock::new());
        net.route("header.jpg", Reply::Status(200, vec![0xFF, 0xD8]));
        assert_eq!(h.get_bytes(url).unwrap(), vec![0xFF, 0xD8]);
        net.route("header.jpg", Reply::status(404));
        assert!(matches!(h.get_bytes(url), Err(FetchError::Http(404))));
        assert!(!h.is_paused(url));
        net.route("header.jpg", Reply::status(429));
        assert!(matches!(h.get_bytes(url), Err(FetchError::RateLimited)));
        assert!(h.is_paused(url));
    }

    #[test]
    fn requests_identify_the_app_and_its_version() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", server.local_addr().unwrap());
        let request = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut lines = Vec::new();
            for line in std::io::BufRead::lines(std::io::BufReader::new(&stream)) {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                lines.push(line.to_ascii_lowercase());
            }
            let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            std::io::Write::write_all(&mut stream, reply).unwrap();
            lines
        });
        assert_eq!(
            ReqwestTransport::new().unwrap().get(&url).unwrap().status,
            200
        );
        let want = concat!("user-agent: buy-and-hold/", env!("CARGO_PKG_VERSION"));
        let headers = request.join().unwrap();
        assert!(headers.iter().any(|h| h == want), "{headers:?}");
    }

    #[test]
    fn offline_http_reports_network_error() {
        let mut h = Http::offline("HTTP 客戶端建立失敗");
        match h.get_text("https://steamspy.com/api.php") {
            Err(FetchError::Network(m)) => assert!(m.contains("HTTP 客戶端建立失敗")),
            other => panic!("預期網路錯誤，得到 {other:?}"),
        }
        assert!(matches!(
            h.get_bytes("https://steamspy.com/x.jpg"),
            Err(FetchError::Network(_))
        ));
    }

    #[test]
    fn host_of_extracts_host() {
        assert_eq!(host_of("https://steamspy.com/api.php?x=1"), "steamspy.com");
        assert_eq!(host_of("https://a.b:8080/p"), "a.b");
        assert_eq!(
            host_of("https://SHARED.Akamai.SteamStatic.com/a"),
            "shared.akamai.steamstatic.com"
        );
    }

    #[test]
    fn host_case_shares_throttle() {
        let net = FakeTransport::default();
        let mut h = fake_http(&net, &FakeClock::new());
        net.route("header.jpg", Reply::status(429));
        let _ = h.get_bytes("https://shared.akamai.steamstatic.com/a/header.jpg");
        assert!(h.is_paused("https://SHARED.Akamai.SteamStatic.com/a/header.jpg"));
    }

    #[test]
    fn host_case_shares_one_second_interval() {
        let net = FakeTransport::default();
        let clock = FakeClock::new();
        let mut h = fake_http(&net, &clock);
        net.route("header.jpg", Reply::Status(200, vec![0xFF]));
        h.get_bytes("https://shared.akamai.steamstatic.com/a/header.jpg")
            .unwrap();
        h.get_bytes("https://SHARED.Akamai.SteamStatic.com/b/header.jpg")
            .unwrap();
        assert_eq!(*clock.sleeps.borrow(), vec![Duration::from_secs(1)]);
    }

    /// Only the language of the texts changes: the store region is still Taiwan.
    #[test]
    fn urls_ask_for_texts_in_the_language() {
        for (lang, steam) in [
            (Lang::En, "english"),
            (Lang::Ja, "japanese"),
            (Lang::De, "german"),
            (Lang::Ko, "koreana"),
        ] {
            for of in [
                (|l| appdetails_url(10, l)) as fn(Lang) -> String,
                |l| reviews_url(10, l),
                |l| store_items_url(&[10], l),
                |l| tag_list_url(l),
                |l| achievements_url("K", 1, 10, l),
            ] {
                let chinese = of(Lang::ZhTw);
                assert_eq!(chinese.matches("tchinese").count(), 1);
                assert_eq!(of(lang), chinese.replace("tchinese", steam));
            }
        }
    }
}
