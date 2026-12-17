//! The locale files: complete, consistent, and in step with the keys that the code uses.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use buy_and_hold::i18n::{Lang, LangChoice, apply, join, lang, set_lang, system_lang};
use serde::Deserialize;

const LANGS: [&str; 5] = ["en", "zh-TW", "ja", "de", "ko"];

/// Texts that are rightly the same as in English, as (language, key). Anything else that is
/// the same was not translated. Remove an entry when its text is no longer the same.
const SAME_AS_ENGLISH: &[(&str, &str)] = &[("de", "list.separator"), ("ko", "list.separator")];

#[derive(Deserialize)]
#[serde(untagged)]
enum Text {
    Plain(String),
    Plural(Plural),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plural {
    one: Option<String>,
    other: String,
}

impl Text {
    fn one(&self) -> Option<&str> {
        match self {
            Text::Plain(_) => None,
            Text::Plural(p) => p.one.as_deref(),
        }
    }

    fn other(&self) -> &str {
        match self {
            Text::Plain(s) => s,
            Text::Plural(p) => &p.other,
        }
    }

    fn forms(&self) -> impl Iterator<Item = &str> {
        self.one().into_iter().chain([self.other()])
    }
}

type Table = BTreeMap<String, Text>;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn table(lang: &str) -> Table {
    let path = root().join(format!("locales/{lang}.json"));
    let json = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{lang}: {e}"));
    serde_json::from_str(&json).unwrap_or_else(|e| panic!("{lang}: {e}"))
}

/// The names in {braces}.
fn params(text: &str) -> BTreeSet<&str> {
    text.split('{')
        .skip(1)
        .filter_map(|rest| rest.split_once('}'))
        .map(|(name, _)| name)
        .collect()
}

fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{1100}'..='\u{11FF}'
            | '\u{2E80}'..='\u{A4CF}'
            | '\u{A960}'..='\u{A97F}'
            | '\u{AC00}'..='\u{D7FF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FE30}'..='\u{FE4F}'
            | '\u{FF00}'..='\u{FFEF}'
            | '\u{20000}'..='\u{3FFFF}'
    )
}

#[test]
fn all_files_have_the_same_keys_and_parameters() {
    let en = table("en");
    for lang in LANGS {
        let t = table(lang);
        assert!(t.keys().eq(en.keys()), "{lang}: the keys differ from en");
        for (key, text) in &t {
            let source = &en[key];
            assert!(text.forms().all(|s| !s.is_empty()), "{lang} {key}: empty");
            assert_eq!(
                params(text.other()),
                params(source.other()),
                "{lang} {key}: parameters"
            );
            let plural = matches!(text, Text::Plural(_));
            let source_plural = matches!(source, Text::Plural(_));
            assert_eq!(plural, source_plural, "{lang} {key}: plural or not");
            let needs_one = plural && matches!(lang, "en" | "de");
            assert_eq!(text.one().is_some(), needs_one, "{lang} {key}: \"one\"");
            if plural {
                // "one" may say the number in words.
                let mut one = text.one().map_or_else(BTreeSet::new, params);
                one.insert("count");
                let other = params(text.other());
                assert!(other.contains("count"), "{lang} {key}: {{count}}");
                assert!(
                    text.one().is_none() || one == other,
                    "{lang} {key}: \"one\""
                );
            }
        }
    }
}

#[test]
fn english_and_german_have_no_cjk() {
    for lang in ["en", "de"] {
        for (key, text) in table(lang) {
            assert!(!text.forms().any(|s| s.contains(is_cjk)), "{lang} {key}");
        }
    }
}

#[test]
fn texts_equal_to_english_are_listed() {
    let en = table("en");
    let mut same = BTreeSet::new();
    for lang in ["ja", "de", "ko"] {
        for (key, text) in table(lang) {
            let source = &en[&key];
            // One untranslated form is enough.
            if text.other() == source.other()
                || text.one().is_some_and(|one| Some(one) == source.one())
            {
                same.insert((lang, key));
            }
        }
    }
    let listed = SAME_AS_ENGLISH.iter().map(|(l, k)| (*l, k.to_string()));
    assert_eq!(same, listed.collect(), "left: found, right: listed");
}

/// The keys in calls of the translation function (opening is t!( or t( up to the parenthesis).
/// Err has the line of a call whose key is not a plain string.
fn keys_in(source: &str, opening: &str, comments: &[&str]) -> Result<Vec<String>, usize> {
    // Comments may show made-up keys. Blank lines in their place keep the line numbers.
    let code: String = source
        .lines()
        .map(|line| {
            let comment = comments.iter().any(|c| line.trim_start().starts_with(c));
            if comment {
                "\n".into()
            } else {
                format!("{line}\n")
            }
        })
        .collect();
    let mut keys = Vec::new();
    for (at, _) in code.match_indices(opening) {
        let before = &code[..at];
        // format!(, .at(, import(, object.t( and the definition itself are something else.
        if before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.' | '#'))
            || before.ends_with("function ")
        {
            continue;
        }
        let key = code[at + opening.len()..].trim_start();
        let key = key
            .strip_prefix('"')
            .and_then(|rest| rest.split_once('"'))
            .map(|(key, _)| key)
            .filter(|key| !key.contains(['\\', '\n']))
            .ok_or(before.matches('\n').count() + 1)?;
        keys.push(key.to_string());
    }
    Ok(keys)
}

fn rust_keys(source: &str) -> Result<Vec<String>, usize> {
    keys_in(source, "t!(", &["//"])
}

fn web_keys(source: &str) -> Result<Vec<String>, usize> {
    keys_in(source, "t(", &["//", "/*", "* "])
}

#[test]
fn the_scan_finds_calls_only() {
    let rust = r#"
        /// t!("in.a.comment")
        let a = t!("one");
        *b = crate::t!(
            "two.lines",
            count = format!("{n}"),
        );
        assert!(c.at("x")); import!("y"); let s = format!("z"); print!("w");
        vec![t!("three"), buy_and_hold::t!("four", name = t!("nested"))];
    "#;
    let want = ["one", "two.lines", "three", "four", "nested"];
    assert_eq!(rust_keys(rust).unwrap(), want);
    assert_eq!(rust_keys("\n// x\nt!(key)"), Err(3));
    assert_eq!(rust_keys(r##"t!(r"raw")"##), Err(1));

    let web = r#"
        /** t("in.a.comment") */
        export function t(key: string) {}
        items.at("x"); await import("./y"); format("z"); i18n.t("w"); $t("v"); expect("u");
        <b title={t("one")}>{t(
            "two.lines",
            { count },
        )}</b>;
    "#;
    assert_eq!(web_keys(web).unwrap(), ["one", "two.lines"]);
    assert_eq!(web_keys("t(`a.${b}`)"), Err(1));
}

fn source_files(dir: &Path, extensions: &[&str], found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            source_files(&path, extensions, found);
        } else if path
            .extension()
            .is_some_and(|e| extensions.iter().any(|x| e == *x))
        {
            found.push(path);
        }
    }
}

#[test]
fn used_keys_exist_and_no_key_is_unused() {
    type Scan = fn(&str) -> Result<Vec<String>, usize>;
    let mut used = BTreeSet::new();
    for (dir, extensions, scan) in [
        ("src", &["rs"][..], rust_keys as Scan),
        ("web/src", &["ts", "tsx"][..], web_keys as Scan),
    ] {
        let mut files = Vec::new();
        source_files(&root().join(dir), extensions, &mut files);
        assert!(!files.is_empty(), "{dir}");
        for path in files {
            let source = std::fs::read_to_string(&path).unwrap();
            let name = path.strip_prefix(root()).unwrap().display();
            let keys = scan(&source)
                .unwrap_or_else(|line| panic!("{name}:{line}: the key must be a plain string"));
            used.extend(keys);
        }
    }
    let known: BTreeSet<String> = table("en").into_keys().collect();
    let missing: Vec<_> = used.difference(&known).collect();
    let unused: Vec<_> = known.difference(&used).collect();
    assert!(missing.is_empty(), "not in the locale files: {missing:?}");
    assert!(unused.is_empty(), "not used in the code: {unused:?}");
}

/// The only test here that sets the language: it is shared by the whole process.
#[test]
fn the_language_is_shared_by_all_threads() {
    assert_eq!(lang(), system_lang(), "before it is set");
    let items = ["a", "b"].map(String::from);
    for (l, joined) in [
        (Lang::En, "a, b"),
        (Lang::ZhTw, "a、b"),
        (Lang::Ja, "a、b"),
        (Lang::De, "a, b"),
        (Lang::Ko, "a, b"),
    ] {
        set_lang(l);
        assert_eq!(std::thread::spawn(lang).join().unwrap(), l);
        assert_eq!(join(&items), joined);
    }
    assert_eq!(buy_and_hold::t!("list.separator"), ", ");
    apply(LangChoice::System);
    assert_eq!(lang(), system_lang());
}
