//! Steam store regions: which store the prices come from, and how its currency is written.
//! The region is independent of the language, as in Steam: changing one never changes the other.

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Globalization::GetUserDefaultGeoName;

use crate::t;

/// A Steam store region that prices are shown for. Its code is the ISO 3166 alpha-2 code in upper
/// case, in the settings, the cache, the price records and backups; the euro area goes by DE.
#[derive(
    Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default,
)]
pub enum Region {
    /// The default for data from before there were regions: all of it is from this store.
    #[default]
    #[serde(rename = "TW")]
    Tw,
    #[serde(rename = "US")]
    Us,
    #[serde(rename = "JP")]
    Jp,
    #[serde(rename = "GB")]
    Gb,
    /// The euro area.
    #[serde(rename = "DE")]
    De,
    #[serde(rename = "HK")]
    Hk,
    #[serde(rename = "KR")]
    Kr,
    #[serde(rename = "CA")]
    Ca,
    #[serde(rename = "AU")]
    Au,
}

/// The countries and territories that pay in euros, other than Germany: the euro area, the
/// countries that use the euro by agreement or on their own (AD, MC, SM, VA, ME, XK), and the
/// territories that Windows lists apart from their country (AX, the French ones).
const EURO: [&str; 35] = [
    "AT", "BE", "BG", "CY", "EE", "ES", "FI", "FR", "GR", "HR", "IE", "IT", "LT", "LU", "LV", "MT",
    "NL", "PT", "SI", "SK", "AD", "MC", "SM", "VA", "ME", "XK", "AX", "GF", "GP", "MQ", "RE", "YT",
    "PM", "BL", "MF",
];

/// How a currency writes an amount.
struct Currency {
    symbol: &'static str,
    /// The symbol comes after the amount.
    after: bool,
    /// A space between the symbol and the amount.
    space: bool,
    /// Always two decimals; otherwise decimals only when there is a fraction.
    decimals: bool,
    /// The marks between thousands and before decimals.
    marks: (char, char),
}

const POINT: (char, char) = (',', '.');
const COMMA: (char, char) = ('.', ',');

impl Region {
    /// In the order of the declaration, which is also that of the menu.
    pub const ALL: [Region; 9] = [
        Self::Tw,
        Self::Us,
        Self::Jp,
        Self::Gb,
        Self::De,
        Self::Hk,
        Self::Kr,
        Self::Ca,
        Self::Au,
    ];

    /// The code in the settings, the cache, the records and backups, and for Steam.
    pub fn code(self) -> &'static str {
        match self {
            Self::Tw => "TW",
            Self::Us => "US",
            Self::Jp => "JP",
            Self::Gb => "GB",
            Self::De => "DE",
            Self::Hk => "HK",
            Self::Kr => "KR",
            Self::Ca => "CA",
            Self::Au => "AU",
        }
    }

    /// The region with this code; None for any other text.
    pub fn from_code(code: &str) -> Option<Region> {
        Self::ALL.into_iter().find(|r| r.code() == code)
    }

    /// The store region for the country or region of Windows (ISO 3166 alpha-2): the euro area
    /// for a country that pays in euros, the United States for one that has no region here.
    pub fn from_geo(code: &str) -> Region {
        let code = code.to_ascii_uppercase();
        if EURO.contains(&code.as_str()) {
            return Self::De;
        }
        Self::from_code(&code).unwrap_or(Self::Us)
    }

    fn currency(self) -> Currency {
        let (symbol, after, space, decimals, marks) = match self {
            Self::Tw => ("NT$", false, true, false, POINT),
            Self::Us => ("$", false, false, true, POINT),
            Self::Jp => ("¥", false, true, false, POINT),
            Self::Gb => ("£", false, false, true, POINT),
            Self::De => ("€", true, true, true, COMMA),
            Self::Hk => ("HK$", false, true, true, POINT),
            Self::Kr => ("₩", false, true, false, POINT),
            Self::Ca => ("CDN$", false, true, true, POINT),
            Self::Au => ("A$", false, true, true, POINT),
        };
        Currency {
            symbol,
            after,
            space,
            decimals,
            marks,
        }
    }

    /// What a new price limit starts at, in whole units of the currency: about the price of a
    /// mid-price game, one for US$14.99, in that store. A round number that the user then
    /// changes, so it does not follow the exchange rates.
    pub fn price_start(self) -> u32 {
        match self {
            Self::Tw => 300,
            Self::Us | Self::Gb | Self::De => 15,
            Self::Jp => 2_000,
            Self::Hk => 120,
            Self::Kr => 20_000,
            Self::Ca => 20,
            Self::Au => 25,
        }
    }

    /// The symbol of the currency, such as NT$.
    pub fn symbol(self) -> &'static str {
        self.currency().symbol
    }

    /// The text before and after an amount, such as ("NT$ ", "") or ("", " €").
    pub fn around(self) -> (String, String) {
        let c = self.currency();
        let space = if c.space { " " } else { "" };
        if c.after {
            (String::new(), format!("{space}{}", c.symbol))
        } else {
            (format!("{}{space}", c.symbol), String::new())
        }
    }

    /// An amount in hundredths of the main unit, as Steam gives it, the way the store writes
    /// it: NT$ 1,599, $15.99 or 15,99 €. The language does not change it.
    pub fn format(self, cents: u64) -> String {
        let c = self.currency();
        let (thousands, point) = c.marks;
        let digits = (cents / 100).to_string();
        let mut number = String::new();
        for (i, d) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                number.push(thousands);
            }
            number.push(d);
        }
        let fraction = cents % 100;
        if c.decimals || fraction != 0 {
            number = format!("{number}{point}{fraction:02}");
        }
        let (before, after) = self.around();
        format!("{before}{number}{after}")
    }

    /// The name of the region in the current language.
    pub fn name(self) -> String {
        match self {
            Self::Tw => t!("region.tw"),
            Self::Us => t!("region.us"),
            Self::Jp => t!("region.jp"),
            Self::Gb => t!("region.gb"),
            Self::De => t!("region.de"),
            Self::Hk => t!("region.hk"),
            Self::Kr => t!("region.kr"),
            Self::Ca => t!("region.ca"),
            Self::Au => t!("region.au"),
        }
    }

    /// The name of the currency in the current language, as in "prices in euros".
    pub fn currency_name(self) -> String {
        match self {
            Self::Tw => t!("currency.tw"),
            Self::Us => t!("currency.us"),
            Self::Jp => t!("currency.jp"),
            Self::Gb => t!("currency.gb"),
            Self::De => t!("currency.de"),
            Self::Hk => t!("currency.hk"),
            Self::Kr => t!("currency.kr"),
            Self::Ca => t!("currency.ca"),
            Self::Au => t!("currency.au"),
        }
    }

    /// The region in the menu: its name with the currency symbol.
    pub fn label(self) -> String {
        t!(
            "settings.region_option",
            region = self.name(),
            currency = self.symbol()
        )
    }
}

/// The store region for the country or region set in Windows; the United States when it cannot
/// be found out or has no region here.
pub fn system_region() -> Region {
    Region::from_geo(&geo_name().unwrap_or_default())
}

/// The code of the country or region set in Windows, such as TW; a number such as 001 when it
/// is none in particular.
fn geo_name() -> Option<String> {
    let mut buf = [0u16; 16];
    // SAFETY: the pointer is to a live buffer, and the call writes at most its length in UTF-16
    // units, the closing zero included.
    let written = unsafe { GetUserDefaultGeoName(buf.as_mut_ptr(), 16) };
    written_text(&buf, written)
}

/// The text that a Windows call wrote into buf: written units, the closing zero included; 0 on
/// failure.
fn written_text(buf: &[u16], written: i32) -> Option<String> {
    let len = usize::try_from(written).ok()?.checked_sub(1)?;
    let text = buf.get(..len)?;
    (!text.is_empty()).then(|| String::from_utf16_lossy(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    #[test]
    fn amounts_are_written_as_the_store_writes_them() {
        for (region, want) in [
            (Region::Tw, "NT$ 1,599"),
            (Region::Jp, "¥ 1,599"),
            (Region::Kr, "₩ 1,599"),
        ] {
            assert_eq!(region.format(159_900), want);
        }
        for (region, want) in [
            (Region::Us, "$15.99"),
            (Region::Gb, "£15.99"),
            (Region::De, "15,99 €"),
            (Region::Hk, "HK$ 15.99"),
            (Region::Ca, "CDN$ 15.99"),
            (Region::Au, "A$ 15.99"),
        ] {
            assert_eq!(region.format(1_599), want);
        }
    }

    #[test]
    fn decimals_grouping_and_the_language() {
        assert_eq!(
            Region::Tw.format(12_345),
            "NT$ 123.45",
            "a fraction is shown"
        );
        assert_eq!(Region::Tw.format(123_456_700), "NT$ 1,234,567");
        assert_eq!(Region::Tw.format(99_900), "NT$ 999");
        assert_eq!(Region::Tw.format(5), "NT$ 0.05");
        assert_eq!(Region::Us.format(2_000), "$20.00", "always two decimals");
        assert_eq!(Region::Us.format(0), "$0.00");
        assert_eq!(Region::De.format(123_456), "1.234,56 €");
        assert_eq!(Region::Jp.format(150), "¥ 1.50");
        // As the store gave them on 2026-12-18 for one game on sale: always in hundredths of the
        // main unit, also for yen and won (¥280 was 28000, ₩ 2,200 was 220000).
        assert_eq!(Region::Jp.format(28_000), "¥ 280");
        assert_eq!(Region::Kr.format(220_000), "₩ 2,200");
        assert_eq!(Region::Us.format(199), "$1.99");
        assert_eq!(Region::De.format(193), "1,93 €");
        // The price text belongs to the region alone.
        for lang in Lang::ALL {
            with_lang(lang, || {
                assert_eq!(Region::Tw.format(123_456), "NT$ 1,234.56", "{lang:?}");
                assert_eq!(Region::De.format(123_456), "1.234,56 €", "{lang:?}");
            });
        }
    }

    #[test]
    fn the_text_around_an_amount() {
        assert_eq!(Region::Tw.around(), ("NT$ ".to_string(), String::new()));
        assert_eq!(Region::Us.around(), ("$".to_string(), String::new()));
        assert_eq!(Region::De.around(), (String::new(), " €".to_string()));
        assert_eq!(Region::Ca.symbol(), "CDN$");
    }

    #[test]
    fn windows_regions_map_to_store_regions() {
        for code in [
            "FR", "ES", "IT", "NL", "AT", "IE", "FI", "DE", "de", "BG", "HR", "ME", "XK", "RE",
        ] {
            assert_eq!(Region::from_geo(code), Region::De, "{code}");
        }
        for code in ["CN", "BR", "", "001", "ZZ", "UK"] {
            assert_eq!(Region::from_geo(code), Region::Us, "{code}");
        }
        for region in Region::ALL {
            assert_eq!(Region::from_geo(region.code()), region);
            assert_eq!(Region::from_code(region.code()), Some(region));
            assert_eq!(Region::ALL[region as usize], region);
        }
        assert_eq!(Region::from_geo("tw"), Region::Tw);
        assert_eq!(Region::from_code("tw"), None);
        assert_eq!(Region::from_code("EU"), None);
    }

    #[test]
    fn codes_are_those_of_serde() {
        for region in Region::ALL {
            let json = serde_json::to_value(region).unwrap();
            assert_eq!(json, region.code());
            assert_eq!(serde_json::from_value::<Region>(json).unwrap(), region);
        }
        assert!(serde_json::from_str::<Region>("\"EU\"").is_err());
    }

    #[test]
    fn names_in_the_menu() {
        with_lang(Lang::En, || {
            assert_eq!(Region::Tw.label(), "Taiwan (NT$)");
            assert_eq!(Region::De.label(), "Euro area (€)");
            assert_eq!(Region::Us.currency_name(), "US dollars");
        });
        with_lang(Lang::ZhTw, || {
            assert_eq!(Region::Tw.label(), "台灣（NT$）"); // cjk-ok: zh-TW wording
            assert_eq!(Region::Tw.currency_name(), "新台幣"); // cjk-ok: zh-TW wording
        });
        for lang in Lang::ALL {
            with_lang(lang, || {
                let names: std::collections::HashSet<String> =
                    Region::ALL.iter().map(|r| r.label()).collect();
                assert_eq!(names.len(), Region::ALL.len(), "{lang:?}");
                let currencies: std::collections::HashSet<String> =
                    Region::ALL.iter().map(|r| r.currency_name()).collect();
                assert_eq!(currencies.len(), Region::ALL.len(), "{lang:?}");
            });
        }
    }

    #[test]
    fn written_text_ends_before_the_zero() {
        let buf: Vec<u16> = "TW\0xx".encode_utf16().collect();
        assert_eq!(written_text(&buf, 3).as_deref(), Some("TW"));
        assert_eq!(written_text(&buf, 1), None, "only the zero");
        assert_eq!(written_text(&buf, 0), None, "the call failed");
        assert_eq!(written_text(&buf, -1), None);
        assert_eq!(written_text(&buf, 99), None, "longer than the buffer");
    }

    #[test]
    fn the_region_of_this_computer() {
        let code = geo_name().expect("Windows has a country or region");
        assert!(
            (code.len() == 2 && code.chars().all(|c| c.is_ascii_uppercase()))
                || (code.len() == 3 && code.chars().all(|c| c.is_ascii_digit())),
            "{code}"
        );
        assert_eq!(system_region(), Region::from_geo(&code));
    }
}
