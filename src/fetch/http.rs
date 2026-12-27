//! Throttled HTTP client: at most one request per second per host (one per 1.5 seconds for the store host);
//! when rate limited (429, or the store's 403 and `null` responses) that host pauses for 60 seconds.

use super::parse::{FetchError, OWN_FEED};
use crate::env::APP_ID;
use crate::i18n::Lang;
use crate::region::Region;
use crate::t;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const MIN_INTERVAL: Duration = Duration::from_secs(1);
/// Store host: appdetails allows only about 200 requests per 5 minutes, so the interval is widened to 1.5 seconds.
const STORE_HOST: &str = "store.steampowered.com";
const STORE_INTERVAL: Duration = Duration::from_millis(1500);
const PENALTY: Duration = Duration::from_secs(60);

/// The texts are in lang. Only for games that GetItems has in no region asked (see store_items_url),
/// so the region stays Taiwan.
pub fn appdetails_url(appid: u32, lang: Lang) -> String {
    let language = lang.steam();
    format!("https://store.steampowered.com/api/appdetails?appids={appid}&l={language}&cc=tw")
}

/// IUserReviewsService/GetAppReviews: needs no key, takes only the review summary (1 review per page).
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

/// Percent encoding: keeps only RFC 3986 unreserved characters.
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

/// IStoreBrowseService/GetItems: store data of several games at once (name, type, release date, rating, images, tags), needs no key.
/// The texts are in lang. The region is Taiwan first, whatever region the user set: nearly every game
/// has the same data in all of them, and one region keeps one copy of it, which stays when the user
/// changes the region. Some games are locked out of regions, though (Lost Ark, FINAL FANTASY XIV
/// Online and Path of Exile 2 out of Taiwan on 2026-12-24): there Steam gives only the name, with
/// success 15, so those are asked for again in the user's region (Source::RegionItems).
pub fn store_items_url(appids: &[u32], region: Region, lang: Lang) -> String {
    let ids: Vec<String> = appids
        .iter()
        .map(|id| format!(r#"{{"appid":{id}}}"#))
        .collect();
    let input = format!(
        r#"{{"ids":[{}],"context":{{"language":"{}","country_code":"{}"}},"data_request":{{"include_release":true,"include_reviews":true,"include_assets":true,"include_tag_count":20}}}}"#,
        ids.join(","),
        lang.steam(),
        region.code()
    );
    format!(
        "https://api.steampowered.com/IStoreBrowseService/GetItems/v1/?input_json={}",
        percent_encode(&input)
    )
}

/// GetItems for prices only: with no flags in data_request it still returns best_purchase_option (found by experiment).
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

/// IWishlistService/GetWishlist: needs no key; a private or empty wishlist returns `{"response":{}}`.
pub fn wishlist_url(steamid64: u64) -> String {
    format!("https://api.steampowered.com/IWishlistService/GetWishlist/v1/?steamid={steamid64}")
}

/// IStoreService/GetTagList: IDs and names of all store tags, needs no key.
pub fn tag_list_url(lang: Lang) -> String {
    let language = lang.steam();
    format!("https://api.steampowered.com/IStoreService/GetTagList/v1/?language={language}")
}

/// skip_unvetted_apps=0: the API skips apps not yet fully reviewed by default, but the Steam library lists them.
pub fn owned_games_url(key: &str, steamid64: u64) -> String {
    format!(
        "https://api.steampowered.com/IPlayerService/GetOwnedGames/v1/?key={key}&steamid={steamid64}&include_appinfo=1&include_played_free_games=1&skip_unvetted_apps=0"
    )
}

/// ISteamUserStats/GetPlayerAchievements: one account's achievements in one game; names and descriptions only with l.
pub fn achievements_url(key: &str, accountid: u32, appid: u32, lang: Lang) -> String {
    let steamid64 = STEAMID64_BASE + u64::from(accountid);
    let language = lang.steam();
    format!(
        "https://api.steampowered.com/ISteamUserStats/GetPlayerAchievements/v1/?key={key}&steamid={steamid64}&appid={appid}&l={language}"
    )
}

/// ISteamUserStats/GetNumberOfCurrentPlayers: how many are in one game now, needs no key.
pub fn players_url(appid: u32) -> String {
    format!(
        "https://api.steampowered.com/ISteamUserStats/GetNumberOfCurrentPlayers/v1/?appid={appid}"
    )
}

/// ISteamUserStats/GetGlobalAchievementPercentagesForApp: how many of all players have each
/// achievement of one game, needs no key.
pub fn achievement_rates_url(appid: u32) -> String {
    format!(
        "https://api.steampowered.com/ISteamUserStats/GetGlobalAchievementPercentagesForApp/v2/?gameid={appid}"
    )
}

/// ISteamNews/GetNewsForApp: the newest announcements of the game's own developer, needs no key and
/// has no language. Without the feed filter the newest five often hold none of them, only what
/// others wrote (7 of 25 games on 2026-12-22). maxlength=1 leaves out the text, which is not used.
pub fn news_url(appid: u32) -> String {
    format!(
        "https://api.steampowered.com/ISteamNews/GetNewsForApp/v2/?appid={appid}&count=5&maxlength=1&feeds={OWN_FEED}"
    )
}

/// IStoreBrowseService/GetDLCForAppsSolr: the appids of a game's DLC, needs no key. Not documented by
/// Valve. It has the store's items of the type DLC, so no soundtracks, which are of another type.
/// Without a count it gives only 20 of them (checked on 2026-12-23). The region stays Taiwan, where the
/// list is empty for a game that is locked out of it; App::known_dlc does not take that for "none".
pub fn dlc_url(appid: u32) -> String {
    let input = format!(
        r#"{{"context":{{"language":"english","country_code":"TW"}},"appids":[{appid}],"count":{MAX_DLC}}}"#
    );
    format!(
        "https://api.steampowered.com/IStoreBrowseService/GetDLCForAppsSolr/v1/?input_json={}",
        percent_encode(&input)
    )
}

/// More DLC than any game has: the most seen was 897.
const MAX_DLC: u32 = 5_000;

/// Difference between a SteamID64 and a 32-bit accountid (individual accounts).
pub const STEAMID64_BASE: u64 = 76_561_197_960_265_728;

/// A friend's game library: parameters as the Steam client sets them when it fetches a friend's library (played free games included, unvetted
/// apps not skipped), without app data such as names.
pub fn friend_games_url(key: &str, accountid: u32) -> String {
    let steamid64 = STEAMID64_BASE + u64::from(accountid);
    format!(
        "https://api.steampowered.com/IPlayerService/GetOwnedGames/v1/?key={key}&steamid={steamid64}&include_played_free_games=1&skip_unvetted_apps=0"
    )
}

/// ISteamUser/GetFriendList: the accounts that are friends of one. HTTP 401 when the list is not public,
/// and for a wrong key too.
pub fn friend_list_url(key: &str, accountid: u32) -> String {
    let steamid64 = STEAMID64_BASE + u64::from(accountid);
    format!(
        "https://api.steampowered.com/ISteamUser/GetFriendList/v1/?key={key}&steamid={steamid64}&relationship=friend"
    )
}

/// The most accounts that one request for names may have.
pub const MAX_SUMMARIES: usize = 100;

/// ISteamUser/GetPlayerSummaries: the public profiles of these accounts, at most MAX_SUMMARIES.
pub fn player_summaries_url(key: &str, accountids: &[u32]) -> String {
    let ids: Vec<String> = (accountids.iter())
        .map(|id| (STEAMID64_BASE + u64::from(*id)).to_string())
        .collect();
    format!(
        "https://api.steampowered.com/ISteamUser/GetPlayerSummaries/v2/?key={key}&steamids={}",
        ids.join(",")
    )
}

/// Fixed thumbnail URL without a version hash. shared.cloudflare.steamstatic.com redirects (301) to this host
/// (confirmed 2026-12-16); redirects are not followed, so it is used directly.
pub fn thumb_url(appid: u32) -> String {
    format!("https://shared.steamstatic.com/store_item_assets/steam/apps/{appid}/header.jpg")
}

/// Host domains thumbnails may be downloaded from. Based on the header_image of appdetails in a real cache
/// (shared.akamai.steamstatic.com, store.akamai.steamstatic.com)
/// and the fixed thumbnail URL (shared.steamstatic.com).
const STEAM_IMAGE_DOMAINS: [&str; 1] = ["steamstatic.com"];

/// Whether a URL points to a Steam image host: https, the default port, no user name or password,
/// and a host that is a subdomain of STEAM_IMAGE_DOMAINS.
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

/// The address to open for a link from a reply: https only, without a user name or password (they
/// can make it look like another host). Commas are encoded, as explorer.exe takes one for the end.
pub fn web_page_url(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    let plain = url.scheme() == "https" && url.username().is_empty() && url.password().is_none();
    plain.then(|| url.as_str().replace(',', "%2C"))
}

/// Replaces `key=<value>` in a URL (or any text) with `key=***`.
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

/// Replaces every SteamID64 in a text with `***`.
pub fn hide_steamids(text: &str) -> String {
    const DIGITS: usize = 17;
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
        let (before, digits) = rest.split_at(start);
        let end = (digits.find(|c: char| !c.is_ascii_digit())).unwrap_or(digits.len());
        let (number, after) = digits.split_at(end);
        out.push_str(before);
        out.push_str(if number.len() == DIGITS {
            "***"
        } else {
            number
        });
        rest = after;
    }
    out + rest
}

/// Takes the host of a URL (without the port, in lower case); throttling is keyed by it.
/// Host names ignore case; lower case keeps different spellings of the same host from being throttled and paused separately.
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

/// Minimum interval between two requests to each host.
fn min_interval(host: &str) -> Duration {
    if host == STORE_HOST {
        STORE_INTERVAL
    } else {
        MIN_INTERVAL
    }
}

/// Judges a response by status code and content: 429, the store's 403, and a store 200 whose content is `null` all count as rate limiting.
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
    /// The worker's main loop waited this long, with nothing it could ask for: lets a clock in tests
    /// move only when the worker waits, whatever the speed of the computer.
    #[cfg(test)]
    fn waited(&self, _d: Duration) {}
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
    /// End of the pause after rate limiting (429, the store's 403 or a `null` response).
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

    /// Sleeps out the rest when less than the minimum interval (or a penalty) has passed since the last send, and records the next time a send is allowed.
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

    /// Rate limited: the host's next allowed send = now + 60 seconds.
    pub fn penalize(&mut self, host: &str) {
        let now = self.clock.now();
        self.next_ok.insert(host.to_string(), now + PENALTY);
        self.paused_until.insert(host.to_string(), now + PENALTY);
    }

    /// Whether the host is still in the 60-second rate limit pause (the usual request interval does not count).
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
    #[cfg(test)]
    fn waited(&self, d: Duration) {
        (**self).waited(d);
    }
}

/// Raw result of one GET.
pub struct RawResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Interface that sends a GET: reqwest in the real program, a fake implementation injected in tests, never the real network.
pub trait Transport {
    /// Returns Err only for network-level problems such as no connection or a timeout (should be `FetchError::Network`);
    /// every status code returns Ok, and Http judges it.
    fn get(&mut self, url: &str) -> Result<RawResponse, FetchError>;
}

/// Sends requests with reqwest.
pub struct ReqwestTransport {
    client: reqwest::blocking::Client,
}

impl ReqwestTransport {
    pub fn new() -> Result<Self, FetchError> {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent(format!("{APP_ID}/{}", env!("CARGO_PKG_VERSION")))
            // The URL may carry the API key: send no Referer and do not follow redirects. Following redirects would also bypass
            // throttling and the thumbnail host check; classify_status treats 3xx as an HTTP error.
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

/// Offline mode: used when the HTTP client could not be created; every request returns a network error.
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
    /// Real program: reqwest and the system clock. Returns Err when the HTTP client could not be created.
    pub fn new() -> Result<Self, FetchError> {
        let transport = ReqwestTransport::new()?;
        Ok(Self::with_transport(
            Box::new(transport),
            Box::new(SystemClock),
        ))
    }

    /// Injects the transport and the clock (fake implementations in tests).
    pub fn with_transport(transport: Box<dyn Transport>, clock: Box<dyn Clock>) -> Self {
        Self {
            transport,
            throttle: Throttle::new(clock),
        }
    }

    /// Offline mode: every request returns `FetchError::Network(reason)`.
    pub fn offline(reason: &str) -> Self {
        Self::with_transport(
            Box::new(OfflineTransport {
                reason: reason.to_string(),
            }),
            Box::new(SystemClock),
        )
    }

    /// Sends a request; returns the host and the response, and check judges the status code.
    fn send(&mut self, url: &str) -> Result<(String, RawResponse), FetchError> {
        let host = host_of(url);
        self.throttle.wait_turn(&host);
        let resp = self.transport.get(url)?;
        Ok((host, resp))
    }

    /// Applies classify_status; pauses the host when rate limited.
    fn check(&mut self, host: &str, status: u16, body: &str) -> Result<(), FetchError> {
        let result = classify_status(host, status, body);
        if matches!(result, Err(FetchError::RateLimited)) {
            self.throttle.penalize(host);
        }
        result
    }

    /// Tells the clock of a wait in the main loop (see Clock::waited).
    #[cfg(test)]
    pub fn waited(&self, d: Duration) {
        self.throttle.clock.waited(d);
    }

    /// The time by the clock that the throttle goes by.
    pub fn now(&self) -> Instant {
        self.throttle.clock.now()
    }

    /// Whether the URL's host is paused for rate limiting; a caller can skip it first instead of blocking in wait_turn.
    pub fn is_paused(&self, url: &str) -> bool {
        self.throttle.is_paused(&host_of(url))
    }

    /// Whether the host is paused for rate limiting.
    pub fn host_paused(&self, host: &str) -> bool {
        self.throttle.is_paused(host)
    }

    pub fn get_text(&mut self, url: &str) -> Result<String, FetchError> {
        let (host, resp) = self.send(url)?;
        let text = String::from_utf8_lossy(&resp.body).into_owned();
        self.check(&host, resp.status, &text)?;
        Ok(text)
    }

    /// Like get_text, but an HTTP error also returns the status code and content, for APIs that put the reason in the content.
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
        // Some error texts already hold the next level's cause; a repeated one is not added again.
        if !text.is_empty() && !msg.contains(&text) {
            msg = t!("error.cause", error = msg, cause = text);
        }
        source = cause.source();
    }
    msg
}

/// Fake transport and fake clock for tests, never the real network.
#[cfg(test)]
pub mod testing {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Fake clock: records every sleep and moves now forward itself while sleeping.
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

        /// Moves time forward without counting it as a sleep.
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

    /// Fake response.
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

    /// Fake transport that answers by URL part; rules added later win, and with no match it returns 404.
    #[derive(Clone, Default)]
    pub struct FakeTransport {
        routes: Rc<RefCell<Vec<(String, Reply)>>>,
        pub calls: Rc<RefCell<Vec<String>>>,
        during: Rc<RefCell<Option<During>>>,
    }

    type During = Box<dyn Fn(&str)>;

    impl FakeTransport {
        pub fn route(&self, url_part: &str, reply: Reply) {
            self.routes.borrow_mut().push((url_part.to_string(), reply));
        }

        /// Runs this during every request from now on, with its URL: what happens meanwhile.
        pub fn during(&self, f: impl Fn(&str) + 'static) {
            *self.during.borrow_mut() = Some(Box::new(f));
        }

        /// Number of requests whose URL contains url_part.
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
            if let Some(during) = &*self.during.borrow() {
                during(url);
            }
            let reply = self
                .routes
                .borrow()
                .iter()
                .rev()
                .find(|(part, _)| url.contains(part.as_str()))
                .map_or(Reply::status(404), |(_, r)| r.clone());
            match reply {
                Reply::Status(status, body) => Ok(RawResponse { status, body }),
                // Mimics reqwest's message before the URL is removed: it holds the whole URL (with the key), to test the path that hides the key.
                Reply::Network => Err(FetchError::Network(format!(
                    "connection failed (test): error sending request for url ({url})"
                ))),
            }
        }
    }

    /// Builds Http with the fake transport and the fake clock.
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
        assert!(
            u.contains("%22data_request%22%3A%7B%7D"),
            "prices only: {u}"
        );
        assert!(u.contains("%7B%22appid%22%3A10%7D%2C%7B%22appid%22%3A20%7D"));
        assert_eq!(
            wishlist_url(76_561_197_960_265_729),
            "https://api.steampowered.com/IWishlistService/GetWishlist/v1/?steamid=76561197960265729"
        );
        assert!(!wishlist_url(1).contains("key="), "no key");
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
        assert!(
            !t.is_paused("a.com"),
            "the usual 1-second interval is not a pause"
        );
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
        // The store's 403 is rate limiting; a 403 from other hosts (such as an invalid key) is reported as usual.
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
    fn steamids_are_hidden_and_other_numbers_stay() {
        assert_eq!(
            hide_steamids("a=76561197960265839,76561197960265950&n=12 x7"),
            "a=***,***&n=12 x7"
        );
        assert_eq!(hide_steamids("no number"), "no number");
        assert_eq!(hide_steamids("76561197960265839"), "***");
        assert_eq!(hide_steamids("1234567890123456"), "1234567890123456");
        assert_eq!(hide_steamids("123456789012345678"), "123456789012345678");
    }

    #[test]
    fn friend_urls_name_the_accounts() {
        assert_eq!(
            friend_list_url("K", 1),
            "https://api.steampowered.com/ISteamUser/GetFriendList/v1/?key=K&steamid=76561197960265729&relationship=friend"
        );
        assert_eq!(
            player_summaries_url("K", &[1, 111]),
            "https://api.steampowered.com/ISteamUser/GetPlayerSummaries/v2/?key=K&steamids=76561197960265729,76561197960265839"
        );
    }

    #[test]
    fn redact_key_after_newline() {
        assert_eq!(redact_key("x\nkey=SECRET"), "x\nkey=***");
        assert_eq!(redact_key("x\r\nkey=SECRET\r\ny"), "x\r\nkey=***\r\ny");
        assert_eq!(redact_key("a\tkey=SECRET"), "a\tkey=***");
    }

    /// Connecting to a local port nobody listens on: the error message carries the causes of the source() chain, without the key.
    #[test]
    fn network_error_includes_cause_without_key() {
        let mut t = ReqwestTransport::new().unwrap();
        let Err(FetchError::Network(msg)) = t.get("http://127.0.0.1:1/?key=SECRET") else {
            panic!("expected a network error");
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
            assert_eq!(with_causes(&e), "could not connect：refused"); // cjk-ok: zh-TW wording
        });
    }

    /// One-shot fake local server: takes one request, sends its full text into the channel, then returns response.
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

    /// A redirect is not followed, so the target host gets no request (and so no key in a Referer).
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
            panic!("the redirect target should get no request, but got: {request}");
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
            store_items_url(&[10, 20], Region::Tw, Lang::ZhTw),
            "https://api.steampowered.com/IStoreBrowseService/GetItems/v1/?input_json=%7B%22ids%22%3A%5B%7B%22appid%22%3A10%7D%2C%7B%22appid%22%3A20%7D%5D%2C%22context%22%3A%7B%22language%22%3A%22tchinese%22%2C%22country_code%22%3A%22TW%22%7D%2C%22data_request%22%3A%7B%22include_release%22%3Atrue%2C%22include_reviews%22%3Atrue%2C%22include_assets%22%3Atrue%2C%22include_tag_count%22%3A20%7D%7D"
        );
        assert_eq!(
            tag_list_url(Lang::ZhTw),
            "https://api.steampowered.com/IStoreService/GetTagList/v1/?language=tchinese"
        );
        assert_eq!(
            players_url(10),
            "https://api.steampowered.com/ISteamUserStats/GetNumberOfCurrentPlayers/v1/?appid=10"
        );
        assert_eq!(
            achievement_rates_url(10),
            "https://api.steampowered.com/ISteamUserStats/GetGlobalAchievementPercentagesForApp/v2/?gameid=10"
        );
        assert_eq!(
            news_url(10),
            "https://api.steampowered.com/ISteamNews/GetNewsForApp/v2/?appid=10&count=5&maxlength=1&feeds=steam_community_announcements"
        );
        assert_eq!(
            dlc_url(10),
            "https://api.steampowered.com/IStoreBrowseService/GetDLCForAppsSolr/v1/?input_json=%7B%22context%22%3A%7B%22language%22%3A%22english%22%2C%22country_code%22%3A%22TW%22%7D%2C%22appids%22%3A%5B10%5D%2C%22count%22%3A5000%7D"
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

    #[test]
    fn only_plain_https_links_are_opened() {
        for (url, opened) in [
            (
                "https://steamstore-a.akamaihd.net/news/externalpost/steam_community_announcements/1",
                Some(
                    "https://steamstore-a.akamaihd.net/news/externalpost/steam_community_announcements/1",
                ),
            ),
            (
                "https://news.example/a, b \"c\"?d=1,2",
                Some("https://news.example/a%2C%20b%20%22c%22?d=1%2C2"),
            ),
            ("HTTPS://News.Example", Some("https://news.example/")),
            ("http://news.example/a", None),
            ("steam://run/10", None),
            ("file:///C:/a.exe", None),
            ("javascript:alert(1)", None),
            // Written in parts so check-privacy does not take them for an email.
            (concat!("https://user", "@news.example/"), None),
            (concat!("https://:word", "@news.example/"), None),
            ("news.example/a", None),
            ("", None),
        ] {
            assert_eq!(web_page_url(url).as_deref(), opened, "{url}");
        }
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
        assert!(!h.is_paused(STORE_URL), "other hosts are not affected");
        // Sending anyway during the pause: it waits the full 60 seconds before sending.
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
            assert!(!h.is_paused(API_URL), "{code} should not pause");
        }
        // null from other hosts is normal content.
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
        let mut h = Http::offline("HTTP client could not be created");
        match h.get_text("https://steamspy.com/api.php") {
            Err(FetchError::Network(m)) => assert!(m.contains("HTTP client could not be created")),
            other => panic!("expected a network error, got {other:?}"),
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
                |l| store_items_url(&[10], Region::Tw, l),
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
