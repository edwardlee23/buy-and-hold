//! Languages and texts. The texts are in locales/*.json, one file per language, built into the
//! program and shared with the front end. `t!("some.key", name = value)` gives a text in the
//! current language; its key is a plain string, so that tests/locales.rs finds every use.

#[cfg(test)]
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::LazyLock;
#[cfg(not(test))]
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::de::IntoDeserializer;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};

/// A language the app is translated into.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Lang {
    #[serde(rename = "en")]
    En,
    #[serde(rename = "zh-TW")]
    ZhTw,
    #[serde(rename = "ja")]
    Ja,
    #[serde(rename = "de")]
    De,
    #[serde(rename = "ko")]
    Ko,
}

impl Lang {
    /// In the order of the declaration: `ALL[lang as usize] == lang`.
    pub const ALL: [Self; 5] = [Self::En, Self::ZhTw, Self::Ja, Self::De, Self::Ko];

    /// The code in the settings, in the cache and in file names.
    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhTw => "zh-TW",
            Self::Ja => "ja",
            Self::De => "de",
            Self::Ko => "ko",
        }
    }

    /// Where to look for data that each language has its own copy of: this language, then
    /// English, Traditional Chinese and the rest.
    pub fn fallbacks(self) -> [Self; 5] {
        let mut all = Self::ALL;
        // Stable: the others keep their order.
        all.sort_by_key(|l| *l != self);
        all
    }

    /// What Steam calls it.
    pub fn steam(self) -> &'static str {
        match self {
            Self::En => "english",
            Self::ZhTw => "tchinese",
            Self::Ja => "japanese",
            Self::De => "german",
            Self::Ko => "koreana",
        }
    }
}

/// The language setting: "system", or the code of a language.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum LangChoice {
    /// The language of Windows.
    #[default]
    System,
    Fixed(Lang),
}

impl Serialize for LangChoice {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::System => serializer.serialize_str("system"),
            Self::Fixed(lang) => lang.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for LangChoice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let code = String::deserialize(deserializer)?;
        if code == "system" {
            return Ok(Self::System);
        }
        Lang::deserialize(code.into_deserializer()).map(Self::Fixed)
    }
}

/// The index of the current language in Lang::ALL; past the end until it is set.
#[cfg(not(test))]
static CURRENT: AtomicUsize = AtomicUsize::new(usize::MAX);

// In unit tests each thread has its own, so that tests running side by side do not mix.
#[cfg(test)]
thread_local! {
    static CURRENT: Cell<Lang> = const { Cell::new(Lang::En) };
}

/// The current language, the same in all threads. Before set_lang it is that of Windows.
pub fn lang() -> Lang {
    #[cfg(test)]
    return CURRENT.get();
    #[cfg(not(test))]
    Lang::ALL
        .get(CURRENT.load(Ordering::Relaxed))
        .copied()
        .unwrap_or_else(system_lang)
}

pub fn set_lang(l: Lang) {
    #[cfg(test)]
    CURRENT.set(l);
    #[cfg(not(test))]
    CURRENT.store(l as usize, Ordering::Relaxed);
}

/// Makes the language setting the current language.
pub fn apply(choice: LangChoice) {
    set_lang(match choice {
        LangChoice::Fixed(lang) => lang,
        LangChoice::System => system_choice(),
    });
}

#[cfg(not(test))]
use system_lang as system_choice;

/// Unit tests must not depend on the computer they run on: System keeps the language that the
/// thread has.
#[cfg(test)]
fn system_choice() -> Lang {
    lang()
}

/// Runs f in another language, on this thread only. An App started in f keeps the language
/// unless its settings name another.
#[cfg(test)]
pub fn with_lang<T>(l: Lang, f: impl FnOnce() -> T) -> T {
    /// Also restores after a panic.
    struct Restore(Lang);
    impl Drop for Restore {
        fn drop(&mut self) {
            set_lang(self.0);
        }
    }
    let _restore = Restore(lang());
    set_lang(l);
    f()
}

/// The translation for a language tag such as zh-Hant-TW; English when there is none. There is
/// no Simplified Chinese, so only tags for Traditional Chinese count. The script comes before
/// the region in a tag and decides: zh-Hans-HK is Simplified.
pub fn lang_from_tag(tag: &str) -> Lang {
    let tag = tag.to_ascii_lowercase();
    let mut parts = tag.split('-');
    match parts.next() {
        Some("zh") => match parts.find(|p| matches!(*p, "hans" | "hant" | "tw" | "hk" | "mo")) {
            None | Some("hans") => Lang::En,
            Some(_) => Lang::ZhTw,
        },
        Some("ja") => Lang::Ja,
        Some("de") => Lang::De,
        Some("ko") => Lang::Ko,
        _ => Lang::En,
    }
}

/// The language of Windows, or English when that cannot be found out.
pub fn system_lang() -> Lang {
    ui_language().map_or(Lang::En, |tag| lang_from_tag(&tag))
}

/// The tag of the first language the user prefers for Windows itself.
fn ui_language() -> Option<String> {
    let (mut count, mut len) = (0, 0);
    // SAFETY: the pointers are to live variables. Without a buffer and with length 0, the call
    // only writes the length needed, in UTF-16 units.
    let ok = unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            std::ptr::null_mut(),
            &mut len,
        )
    };
    if ok == 0 {
        return None;
    }
    let mut list = vec![0; len as usize];
    // SAFETY: as above, and list has room for len units.
    let ok = unsafe {
        GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, list.as_mut_ptr(), &mut len)
    };
    if ok == 0 {
        return None;
    }
    first_entry(&list)
}

/// The first entry of a Windows string list: each ends with a zero.
fn first_entry(list: &[u16]) -> Option<String> {
    let first = list.split(|c| *c == 0).next()?;
    (!first.is_empty()).then(|| String::from_utf16_lossy(first))
}

/// A text of a locale file: a string, or forms chosen by the parameter count.
#[derive(Deserialize)]
#[serde(untagged)]
enum Text {
    Plain(String),
    Plural {
        /// For languages that have a singular.
        one: Option<String>,
        other: String,
    },
}

/// The texts of each language, in the order of Lang::ALL.
struct Locales([HashMap<String, Text>; 5]);

static LOCALES: LazyLock<Locales> = LazyLock::new(|| {
    Locales::parse([
        include_str!("../locales/en.json"),
        include_str!("../locales/zh-TW.json"),
        include_str!("../locales/ja.json"),
        include_str!("../locales/de.json"),
        include_str!("../locales/ko.json"),
    ])
});

impl Locales {
    /// A broken file counts as empty: the app still runs, and tests/locales.rs reports it.
    fn parse(files: [&str; 5]) -> Self {
        Self(files.map(|json| serde_json::from_str(json).unwrap_or_default()))
    }

    /// The text in lang, else in English, else the key.
    fn text(&self, lang: Lang, key: &str, args: &[(&str, String)]) -> String {
        let find = |l: Lang| self.0[l as usize].get(key);
        match find(lang).or_else(|| find(Lang::En)) {
            Some(Text::Plain(s)) => fill(s, args),
            Some(Text::Plural { one: Some(one), .. })
                if args.iter().any(|(name, v)| *name == "count" && v == "1") =>
            {
                fill(one, args)
            }
            Some(Text::Plural { other, .. }) => fill(other, args),
            None => key.to_string(),
        }
    }
}

/// Puts the values in place of the {names}. Braces in a value, and names without one, stay.
fn fill(text: &str, args: &[(&str, String)]) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, (name, after))) = rest
        .split_once('{')
        .and_then(|(before, tail)| Some((before, tail.split_once('}')?)))
    {
        out.push_str(before);
        match args.iter().find(|(n, _)| *n == name) {
            Some((_, value)) => out.push_str(value),
            None => out.extend(["{", name, "}"]),
        }
        rest = after;
    }
    out + rest
}

/// What t! calls; use the macro, so that the key is checked.
#[doc(hidden)]
pub fn text(key: &str, args: &[(&str, String)]) -> String {
    LOCALES.text(lang(), key, args)
}

/// The text of a key in the current language, with its parameters filled in. A text with a
/// plural takes the parameter count.
#[macro_export]
macro_rules! t {
    ($key:literal $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::i18n::text($key, &[$((stringify!($name), $value.to_string())),*])
    };
}

/// Joins a list the way the language writes it.
pub fn join(items: &[String]) -> String {
    items.join(&t!("list.separator"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Locales {
        Locales::parse([
            r#"{
                "games": { "one": "{count} game", "other": "{count} games" },
                "named": "{name} in {place}",
                "english_only": "Only {name}"
            }"#,
            r#"{ "games": { "other": "{count} 款" }, "named": "{place}的{name}" }"#, // cjk-ok: sample zh-TW text
            r#"{ "games": { "other": "{count} 本" } }"#, // cjk-ok: sample ja text
            r#"{ "games": { "one": "{count} Spiel", "other": "{count} Spiele" } }"#,
            "not JSON",
        ])
    }

    fn args(list: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
        list.iter().map(|(n, v)| (*n, v.to_string())).collect()
    }

    #[test]
    fn data_falls_back_to_english_then_chinese_then_the_rest() {
        use Lang::*;
        for (lang, want) in [
            (En, [En, ZhTw, Ja, De, Ko]),
            (ZhTw, [ZhTw, En, Ja, De, Ko]),
            (Ja, [Ja, En, ZhTw, De, Ko]),
            (De, [De, En, ZhTw, Ja, Ko]),
            (Ko, [Ko, En, ZhTw, Ja, De]),
        ] {
            assert_eq!(lang.fallbacks(), want);
        }
    }

    /// Also in the settings, so a change would lose the setting and the cache.
    #[test]
    fn codes_are_those_of_the_settings() {
        for lang in Lang::ALL {
            assert_eq!(serde_json::to_value(lang).unwrap(), lang.code());
        }
        assert_eq!(Lang::ALL.map(Lang::code), ["en", "zh-TW", "ja", "de", "ko"]);
    }

    #[test]
    fn language_tags() {
        for (want, tags) in [
            (
                Lang::ZhTw,
                &["zh-TW", "zh-Hant-TW", "zh-Hant", "zh-HK", "zh-MO", "ZH-tw"][..],
            ),
            (
                Lang::En,
                &[
                    "zh-CN",
                    "zh-Hans",
                    "zh-Hans-HK",
                    "zh-Hans-MO",
                    "zh-SG",
                    "zh",
                    "fr",
                    "en-US",
                    "",
                    "jam",
                    "den-CA",
                ],
            ),
            (Lang::Ja, &["ja", "ja-JP", "JA-jp"]),
            (Lang::De, &["de", "de-AT"]),
            (Lang::Ko, &["ko", "ko-KR"]),
        ] {
            for tag in tags {
                assert_eq!(lang_from_tag(tag), want, "{tag}");
            }
        }
    }

    #[test]
    fn plurals_follow_the_count() {
        let locales = sample();
        for (lang, want) in [
            (Lang::En, ["0 games", "1 game", "2 games"]),
            (Lang::ZhTw, ["0 款", "1 款", "2 款"]), // cjk-ok: sample zh-TW text
            (Lang::Ja, ["0 本", "1 本", "2 本"]),   // cjk-ok: sample ja text
            (Lang::De, ["0 Spiele", "1 Spiel", "2 Spiele"]),
        ] {
            let shown =
                ["0", "1", "2"].map(|n| locales.text(lang, "games", &args(&[("count", n)])));
            assert_eq!(shown, want, "{lang:?}");
        }
        // Only count decides.
        let other = args(&[("level", "1"), ("count", "3")]);
        assert_eq!(locales.text(Lang::En, "games", &other), "3 games");
    }

    #[test]
    fn parameters_are_replaced_once() {
        let locales = sample();
        let a = args(&[("name", "{place}"), ("place", "{x}")]);
        assert_eq!(locales.text(Lang::En, "named", &a), "{place} in {x}");
        assert_eq!(locales.text(Lang::ZhTw, "named", &a), "{x}的{place}"); // cjk-ok: sample zh-TW text
        assert_eq!(fill("a {b", &a), "a {b");
        assert_eq!(fill("{name} {unknown}!", &a), "{place} {unknown}!");
    }

    #[test]
    fn missing_texts_fall_back_to_english_then_to_the_key() {
        let locales = sample();
        let a = args(&[("name", "x")]);
        // Ko is a broken file.
        for lang in [Lang::ZhTw, Lang::Ko] {
            assert_eq!(locales.text(lang, "english_only", &a), "Only x");
            assert_eq!(locales.text(lang, "no.such.key", &a), "no.such.key");
        }
    }

    #[test]
    fn texts_without_other_tests_are_worded_in_each_language() {
        fn at(lang: Lang, key: &str, a: &[(&'static str, &str)]) -> String {
            with_lang(lang, || text(key, &args(a)))
        }
        let err = [("error", "E")];
        let pos = [("position", "7")];
        let index = [("index", "3"), ("position", "7")];
        type Case<'a> = (&'a str, &'a [(&'static str, &'a str)], [&'a str; 3]);
        let cases: [Case; 8] = [
            (
                "cache.not_expired",
                &err,
                [
                    "Could not mark the cached data for a new download: E",
                    "Die Daten im Cache konnten nicht für einen neuen Abruf markiert werden: E",
                    "無法把快取標為必須重抓：E", // cjk-ok: zh-TW wording
                ],
            ),
            (
                "fetch.no_http",
                &err,
                [
                    "Could not set up the HTTP client, so there is no network access this time: E",
                    "Der HTTP-Client konnte nicht erstellt werden, daher gibt es diesmal keinen Netzwerkzugriff: E",
                    "HTTP 客戶端建立失敗，改為無網路模式：E", // cjk-ok: zh-TW wording
                ],
            ),
            (
                "achievements.private_profile",
                &[],
                [
                    "Steam answered that the profile is not public, so there is no achievement data. Set “Game details” to public in the privacy settings of Steam",
                    "Laut Steam ist das Profil nicht öffentlich, daher gibt es keine Errungenschaftsdaten. Bitte „Spieldetails“ in den Datenschutzeinstellungen von Steam auf öffentlich stellen",
                    "Steam 回應個人檔案不公開，查不到成就；可把 Steam 隱私設定的「遊戲詳細資料」改成公開", // cjk-ok: zh-TW wording
                ],
            ),
            (
                "appinfo.unended_string",
                &pos,
                [
                    "the string that starts at byte 7 has no end",
                    "die Zeichenfolge ab Byte 7 hat kein Ende",
                    "第 7 位元組起的字串沒有結尾", // cjk-ok: zh-TW wording
                ],
            ),
            (
                "appinfo.bad_string_index",
                &index,
                [
                    "the string table index 3 at byte 7 is out of range",
                    "der Index 3 der Zeichenfolgentabelle bei Byte 7 liegt außerhalb des gültigen Bereichs",
                    "第 7 位元組的字串表索引 3 超出範圍", // cjk-ok: zh-TW wording
                ],
            ),
            (
                "thumbs.not_saved",
                &err,
                [
                    "Could not save an image: E",
                    "Ein Bild konnte nicht gespeichert werden: E",
                    "縮圖寫入失敗：E", // cjk-ok: zh-TW wording
                ],
            ),
            (
                "history.not_read",
                &err,
                [
                    "Could not read the playtime and price records, so nothing is recorded this time: E",
                    "Die Spielzeit- und Preisaufzeichnungen konnten nicht gelesen werden, daher wird diesmal nichts aufgezeichnet: E",
                    "歷史紀錄讀取失敗，本次不記錄：E", // cjk-ok: zh-TW wording
                ],
            ),
            (
                "history.no_writer",
                &err,
                [
                    "Saving the playtime and price records could not be started, so they are not saved this time: E",
                    "Das Speichern der Spielzeit- und Preisaufzeichnungen konnte nicht gestartet werden, daher werden sie diesmal nicht gespeichert: E",
                    "無法建立歷史紀錄的寫入執行緒，本次不存檔：E", // cjk-ok: zh-TW wording
                ],
            ),
        ];
        for (key, a, [en, de, zh]) in cases {
            assert_eq!(at(Lang::En, key, a), en, "{key}");
            assert_eq!(at(Lang::De, key, a), de, "{key}");
            assert_eq!(at(Lang::ZhTw, key, a), zh, "{key}");
        }
    }

    #[test]
    fn lists_are_joined_for_the_language() {
        let items = ["a", "b", "c"].map(String::from);
        assert_eq!(join(&items), "a, b, c", "tests default to English");
        assert_eq!(with_lang(Lang::ZhTw, || join(&items)), "a、b、c"); // cjk-ok: zh-TW wording
        assert_eq!(with_lang(Lang::Ja, || join(&items)), "a、b、c"); // cjk-ok: ja wording
        assert_eq!(with_lang(Lang::De, || join(&items)), "a, b, c");
        assert_eq!(join(&items[..1]), "a");
        assert_eq!(join(&[]), "");
    }

    #[test]
    fn the_test_language_belongs_to_the_thread() {
        assert_eq!(lang(), Lang::En);
        with_lang(Lang::Ko, || {
            assert_eq!(lang(), Lang::Ko);
            assert_eq!(std::thread::spawn(lang).join().unwrap(), Lang::En);
            with_lang(Lang::Ja, || assert_eq!(lang(), Lang::Ja));
            assert_eq!(lang(), Lang::Ko);
        });
        assert_eq!(lang(), Lang::En);
        let panicked = std::panic::catch_unwind(|| with_lang(Lang::De, || panic!("expected")));
        assert!(panicked.is_err());
        assert_eq!(lang(), Lang::En, "restored after a panic too");
    }

    #[test]
    fn a_choice_is_applied() {
        apply(LangChoice::Fixed(Lang::De));
        assert_eq!(lang(), Lang::De);
        apply(LangChoice::System);
        assert_eq!(lang(), Lang::De, "not the language of this computer");
    }

    #[test]
    fn codes() {
        for (lang, code, steam) in [
            (Lang::En, "en", "english"),
            (Lang::ZhTw, "zh-TW", "tchinese"),
            (Lang::Ja, "ja", "japanese"),
            (Lang::De, "de", "german"),
            (Lang::Ko, "ko", "koreana"),
        ] {
            assert_eq!(serde_json::to_value(lang).unwrap(), code);
            assert_eq!(serde_json::from_value::<Lang>(code.into()).unwrap(), lang);
            let choice = serde_json::to_value(LangChoice::Fixed(lang)).unwrap();
            assert_eq!(choice, code);
            assert_eq!(
                serde_json::from_value::<LangChoice>(choice).unwrap(),
                LangChoice::Fixed(lang)
            );
            assert_eq!(lang.steam(), steam);
            assert_eq!(Lang::ALL[lang as usize], lang);
        }
        assert_eq!(serde_json::to_value(LangChoice::System).unwrap(), "system");
        let system = serde_json::from_value::<LangChoice>("system".into());
        assert_eq!(system.unwrap(), LangChoice::System);
    }

    #[test]
    fn first_of_a_windows_list() {
        let list = |s: &str| s.encode_utf16().collect::<Vec<_>>();
        assert_eq!(first_entry(&list("ja-JP\0en-US\0\0")).unwrap(), "ja-JP");
        assert_eq!(first_entry(&list("\0\0")), None);
        assert_eq!(first_entry(&[]), None);
    }

    #[test]
    fn windows_tells_its_language() {
        let tag = ui_language().expect("Windows always has a UI language");
        let (language, region) = tag.split_once('-').expect("a tag such as en-US");
        assert!((2..=3).contains(&language.len()), "{tag}");
        assert!(!region.is_empty() && !region.contains('\0'), "{tag}");
        assert_eq!(system_lang(), lang_from_tag(&tag));
    }
}
