//! The locale files: complete, consistent, and in step with the keys that the code uses.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use buy_and_hold::i18n::{Lang, LangChoice, apply, join, lang, set_lang, system_lang};
use serde::Deserialize;

const LANGS: [&str; 5] = ["en", "zh-TW", "ja", "de", "ko"];

/// Texts that are rightly the same as in English, as (language, key). Anything else that is
/// the same was not translated. Remove an entry when its text is no longer the same.
const SAME_AS_ENGLISH: &[(&str, &str)] = &[
    ("de", "chart.bar"),
    ("de", "column.name"),
    ("de", "column.status"),
    ("de", "column.tags"),
    ("de", "condition.group.genre"),
    ("de", "condition.vr"),
    ("de", "date.month"),
    ("de", "date.month_short"),
    ("de", "date.range"),
    ("de", "details.title"),
    ("de", "error.cause"),
    ("de", "feature.cloud"),
    ("de", "errors.repeated"),
    ("de", "feature.workshop"),
    ("de", "filter.label_with_unit"),
    ("de", "filter.status"),
    ("de", "game_action.dlc"),
    ("de", "game_action.screenshots"),
    ("de", "game_action.workshop"),
    ("de", "language.thai"),
    ("de", "list.group_separator"),
    ("de", "list.sentences"),
    ("de", "list.separator"),
    ("de", "note.status_label"),
    ("de", "note.text_label"),
    ("de", "note.text_mark"),
    ("de", "region.jp"),
    ("de", "region.tw"),
    ("de", "release.month"),
    ("de", "release.year"),
    ("de", "restore.summary.accounts"),
    ("de", "settings.problem_and_backup"),
    ("de", "settings.region_option"),
    ("de", "tag_filter.any"),
    ("de", "toolbar.account"),
    ("ja", "condition.vr"),
    ("ja", "date.day_short"),
    ("ja", "game_action.dlc"),
    ("ko", "chart.bar"),
    ("ko", "condition.vr"),
    ("ko", "date.day_short"),
    ("ko", "error.cause"),
    ("ko", "feature.cloud"),
    ("ko", "game_action.dlc"),
    ("ko", "list.group_separator"),
    ("ko", "list.sentences"),
    ("ko", "list.separator"),
    ("ko", "note.text_mark"),
    ("ko", "settings.problem_and_backup"),
    ("ko", "settings.region_option"),
    ("zh-TW", "condition.vr"),
    ("zh-TW", "date.day_short"),
    ("zh-TW", "game_action.dlc"),
    ("zh-TW", "key.title"),
    ("zh-TW", "toolbar.key"),
];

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

/// The names in {braces}; None when the braces are anything but pairs around a name.
fn params(text: &str) -> Option<BTreeSet<&str>> {
    let mut names = BTreeSet::new();
    let mut rest = text;
    while let Some(at) = rest.find(['{', '}']) {
        let (name, after) = rest[at..].strip_prefix('{')?.split_once('}')?;
        if !is_name(name) {
            return None;
        }
        names.insert(name);
        rest = after;
    }
    Some(names)
}

fn is_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c == '_')
}

#[test]
fn braces_are_pairs_around_a_name() {
    let names = |list: &[&'static str]| Some(list.iter().copied().collect());
    assert_eq!(params("plain"), names(&[]));
    assert_eq!(params("{a}{b_c} {a}"), names(&["a", "b_c"]));
    for bad in ["{", "}", "{a", "a}", "{}", "{ a}", "{ {a}", "{{a}}", "{A}"] {
        assert_eq!(params(bad), None, "{bad}");
    }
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
            assert!(
                text.forms().all(|s| params(s).is_some()),
                "{lang} {key}: braces"
            );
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
                let mut one = text.one().and_then(params).unwrap_or_default();
                one.insert("count");
                let other = params(text.other()).unwrap_or_default();
                assert!(other.contains("count"), "{lang} {key}: {{count}}");
                assert!(
                    text.one().is_none() || one == other,
                    "{lang} {key}: \"one\""
                );
            }
        }
    }
}

/// The texts with a {count} that are no plural: with 1 they would read "1 records".
fn counts_without_plural(table: &Table) -> Vec<&str> {
    let has_count = |text: &Text| params(text.other()).is_some_and(|p| p.contains("count"));
    let found = table
        .iter()
        .filter(|(_, text)| matches!(text, Text::Plain(_)) && has_count(text));
    found.map(|(key, _)| key.as_str()).collect()
}

#[test]
fn texts_with_a_count_are_plurals() {
    let sample = r#"{
        "wrong": "{count} records",
        "plural": {"one": "{count} record", "other": "{count} records"},
        "no.count": "{total} records"
    }"#;
    let sample: Table = serde_json::from_str(sample).unwrap();
    assert_eq!(counts_without_plural(&sample), ["wrong"]);
    for lang in LANGS {
        let none: [&str; 0] = [];
        assert_eq!(counts_without_plural(&table(lang)), none, "{lang}");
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

/// The texts are the same on every system, so a path in them has forward slashes: Windows takes
/// them too, while a backslash is no separator on Linux and macOS.
#[test]
fn paths_have_forward_slashes() {
    for lang in LANGS {
        for (key, text) in table(lang) {
            assert!(!text.forms().any(|s| s.contains('\\')), "{lang} {key}");
        }
    }
}

/// The keys whose text is the same as in English; one untranslated form is enough.
fn same_as_english<'a>(en: &Table, table: &'a Table) -> Vec<&'a str> {
    let same = |(key, text): &(&String, &Text)| {
        let source = &en[*key];
        text.other() == source.other() || text.one().is_some_and(|one| Some(one) == source.one())
    };
    let found = table.iter().filter(same);
    found.map(|(key, _)| key.as_str()).collect()
}

#[test]
fn texts_equal_to_english_are_found() {
    let parse = |json: &str| serde_json::from_str::<Table>(json).unwrap();
    let en = parse(
        r#"{"a": "Tags", "b": "Name", "c": {"one": "a day", "other": "days"},
            "d": {"one": "a week", "other": "weeks"}, "e": {"one": "a year", "other": "years"}}"#,
    );
    let other = parse(
        r#"{"a": "Tags", "b": "Titel", "c": {"one": "a day", "other": "Tage"},
            "d": {"other": "weeks"}, "e": {"other": "Jahre"}}"#,
    );
    assert_eq!(same_as_english(&en, &other), ["a", "c", "d"]);
}

#[test]
fn texts_equal_to_english_are_listed() {
    let en = table("en");
    let mut same = BTreeSet::new();
    for lang in LANGS.into_iter().filter(|lang| *lang != "en") {
        let table = table(lang);
        let keys = same_as_english(&en, &table).into_iter();
        same.extend(keys.map(|key| (lang, key.to_owned())));
    }
    let listed = SAME_AS_ENGLISH.iter().map(|(l, k)| (*l, k.to_string()));
    assert_eq!(same, listed.collect(), "left: found, right: listed");
}

/// Messages tell the user which button or filter to use, in quotes. The name in them has to be
/// the one on the screen.
#[test]
fn messages_quote_the_names_on_the_screen() {
    for lang in LANGS {
        let texts = table(lang);
        let (open, close) = match lang {
            "zh-TW" | "ja" => ('「', '」'), // cjk-ok: zh-TW and ja quotation marks
            "de" => ('„', '“'),
            _ => ('“', '”'),
        };
        for (name, messages) in [
            (
                "toolbar.refresh",
                &[
                    "wishlist.not_fetched",
                    "achievements.unreadable",
                    "achievements.unreadable_kept",
                    "missing.friends_failed.reason",
                ][..],
            ),
            (
                "filter.installed",
                &[
                    "filter.no_install_data",
                    "filter.no_appinfo_or_install_data",
                    "missing.installed.reason",
                ],
            ),
        ] {
            let quoted = format!("{open}{}{close}", texts[name].other());
            for message in messages {
                for text in texts[*message].forms() {
                    assert!(
                        text.contains(&quoted),
                        "{lang} {message}: {text} has no {quoted}"
                    );
                }
            }
        }
        // The notes below the charts explain the mark that the times carry.
        let mark = texts["recent.with_earlier"].other();
        let mark = mark.replace("{time}", "");
        let mark = mark.trim_matches([' ', '(', ')', '（', '）']); // cjk-ok: zh-TW full-width parentheses
        for note in [
            "header.recent_earlier",
            "stats.earlier.days30",
            "stats.earlier.days90",
            "stats.earlier.year",
            "stats.earlier.calendar",
            "stats.earlier.all",
            "game_history.earlier",
        ] {
            let quoted = format!("{open}{mark}{close}");
            assert!(
                texts[note].other().contains(&quoted),
                "{lang} {note}: {quoted}"
            );
        }
    }
}

/// A call of the translation function.
#[derive(Debug, PartialEq)]
struct Call {
    line: usize,
    key: String,
    params: BTreeSet<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Syntax {
    /// t!("key", name = value)
    Rust,
    /// t("key", { name: value, other })
    Web,
}

/// All calls in a file. Err has the line of a call that the scan cannot read: the key has to be
/// a plain string, and the parameters have to be written out in the call.
fn calls_in(source: &str, syntax: Syntax) -> Result<Vec<Call>, usize> {
    let (openings, comments) = match syntax {
        Syntax::Rust => (&["t!(", "t![", "t!{"][..], &["//"][..]),
        Syntax::Web => (&["t("][..], &["//", "/*", "* "][..]),
    };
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
    let mut calls = Vec::new();
    for opening in openings {
        for (at, _) in code.match_indices(opening) {
            let before = &code[..at];
            // format!(, .at(, import(, object.t( and the definition itself are something else.
            if before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.' | '#'))
                || before.ends_with("function ")
            {
                continue;
            }
            let line = before.matches('\n').count() + 1;
            if !opening.ends_with('(') {
                return Err(line);
            }
            let (key, params) = key_and_params(&code[at + opening.len()..], syntax).ok_or(line)?;
            calls.push(Call { line, key, params });
        }
    }
    Ok(calls)
}

/// Reads a call from after its parenthesis.
fn key_and_params(code: &str, syntax: Syntax) -> Option<(String, BTreeSet<String>)> {
    let mut parts = split_list(code)?;
    if parts.is_empty() {
        return None;
    }
    let key = parts.remove(0).strip_prefix('"')?.strip_suffix('"')?;
    if key.contains(['"', '\\', '\n']) {
        return None;
    }
    let mut separator = '=';
    if syntax == Syntax::Web {
        separator = ':';
        parts = match parts[..] {
            [] => Vec::new(),
            [object] => split_list(object.strip_prefix('{')?)?,
            _ => return None,
        };
    }
    let params = parts.into_iter().map(|part| {
        let name = part.split(separator).next()?.trim();
        // In TypeScript the name alone is enough.
        let complete = syntax == Syntax::Web || part.contains(separator);
        (complete && is_name(name)).then(|| name.to_string())
    });
    Some((key.to_string(), params.collect::<Option<_>>()?))
}

/// The parts between commas up to the bracket that closes the list; None without one.
fn split_list(code: &str) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0, 0);
    let mut chars = code.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' | '`' => loop {
                match chars.next()?.1 {
                    '\\' => drop(chars.next()),
                    end if end == c => break,
                    _ => {}
                }
            },
            // A character such as ')' or '\''; otherwise a lifetime.
            '\'' => {
                let rest = chars.as_str();
                let skip = if rest.starts_with('\\') { 3 } else { 2 };
                if rest.chars().nth(skip - 1) == Some('\'') {
                    chars.nth(skip - 1);
                }
            }
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth > 0 => depth -= 1,
            ',' | ')' | ']' | '}' if depth == 0 => {
                parts.push(code[start..at].trim());
                start = at + 1;
                if c != ',' {
                    // A trailing comma, or no parts at all.
                    parts.pop_if(|last| last.is_empty());
                    return Some(parts);
                }
            }
            _ => {}
        }
    }
    None
}

/// The line where the test code of a Rust file starts: at its first inline test module, which
/// the files here have at the end. Later lines are past the code the program runs.
fn rust_tests_start(source: &str) -> usize {
    let lines: Vec<&str> = source.lines().collect();
    lines
        .windows(2)
        .position(|w| w[0] == "#[cfg(test)]" && w[1].contains("mod ") && w[1].ends_with('{'))
        .map_or(usize::MAX, |i| i + 1)
}

/// Whether a whole file is test code, by its name (with forward slashes).
fn is_test_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.starts_with("web/src/test/")
        || name.contains(".test.")
        || name == "tests.rs"
        || (name.starts_with("test_") && name.ends_with(".rs"))
}

#[test]
fn the_scan_finds_calls_only() {
    let show = |calls: Result<Vec<Call>, usize>| -> Vec<String> {
        let show = |c: Call| {
            let params: Vec<_> = c.params.into_iter().collect();
            format!("{}:{}({})", c.line, c.key, params.join(" "))
        };
        calls.unwrap().into_iter().map(show).collect()
    };
    let rust = r#"
        /// t!("in.a.comment")
        let a = t!("one");
        *b = crate::t!(
            "two.lines",
            count = format!("{n}, \"{m})", f(x, [y])),
            mark = ')',
        );
        assert!(c.at("x")); import!("y"); let s = format!("z"); print!["w"];
        vec![t!("three"), buy_and_hold::t!("four", name = t!("nested"), is = a == b)];
    "#;
    let want = [
        "3:one()",
        "4:two.lines(count mark)",
        "10:three()",
        "10:four(is name)",
        "10:nested()",
    ];
    assert_eq!(show(calls_in(rust, Syntax::Rust)), want);

    let web = r#"
        /** t("in.a.comment") */
        export function t(key: string) {}
        items.at("x"); await import("./y"); format("z"); i18n.t("w"); $t("v"); expect("u");
        <b title={t("one")}>{t(
            "two.lines",
            { count, name: f(a, { b: 1 }), },
        )}</b>;
    "#;
    let want = ["5:one()", "5:two.lines(count name)"];
    assert_eq!(show(calls_in(web, Syntax::Web)), want);

    for bad in [
        "t!(key)",
        "t!()",
        r##"t!(r"raw")"##,
        r#"t!["a"]"#,
        r#"t!{"a"}"#,
        r#"t!("a" "b")"#,
        r#"t!("a", count)"#,
        r#"t!("a""#,
    ] {
        assert_eq!(
            calls_in(&format!("\n// x\n{bad}"), Syntax::Rust),
            Err(3),
            "{bad}"
        );
    }
    for bad in [
        "t(`a.${b}`)",
        r#"t("a" + b)"#,
        r#"t("a" + "b")"#,
        r#"t(x ? "a" : "b")"#,
        r#"t("a", values)"#,
        r#"t("a", { ...values })"#,
        r#"t("a", { b }, c)"#,
    ] {
        assert_eq!(calls_in(bad, Syntax::Web), Err(1), "{bad}");
    }
}

#[test]
fn test_code_is_recognized() {
    let source = "#[cfg(test)]\nuse x;\nfn f() {}\n#[cfg(test)]\nmod tests {\n}\n";
    assert_eq!(rust_tests_start(source), 4);
    assert_eq!(
        rust_tests_start("#[cfg(test)]\nmod test_app;\nfn f() {}\n"),
        usize::MAX
    );
    for path in [
        "src/app/test_app.rs",
        "src/cli/tests.rs",
        "web/src/A.test.tsx",
        "web/src/test/start.tsx",
    ] {
        assert!(is_test_file(path), "{path}");
    }
    for path in [
        "src/app/mod.rs",
        "src/latest_tests.rs",
        "web/src/test.ts",
        "web/src/latest_a.ts",
    ] {
        assert!(!is_test_file(path), "{path}");
    }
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
fn used_keys_exist_with_their_parameters_and_no_key_is_unused() {
    let en = table("en");
    let mut used = BTreeSet::new();
    for (dir, extensions, syntax) in [
        ("src", &["rs"][..], Syntax::Rust),
        ("web/src", &["ts", "tsx"][..], Syntax::Web),
    ] {
        let mut files = Vec::new();
        source_files(&root().join(dir), extensions, &mut files);
        assert!(!files.is_empty(), "{dir}");
        for path in files {
            let source = std::fs::read_to_string(&path).unwrap();
            let name = path.strip_prefix(root()).unwrap().to_string_lossy();
            let name = name.replace('\\', "/");
            assert!(
                name == "src/i18n.rs" || !source.contains("i18n::text("),
                "{name}: use t!, which this test can check"
            );
            let calls = calls_in(&source, syntax).unwrap_or_else(|line| {
                panic!("{name}:{line}: write the key as a plain string and name each parameter")
            });
            let tests_start = match syntax {
                _ if is_test_file(&name) => 0,
                Syntax::Rust => rust_tests_start(&source),
                Syntax::Web => usize::MAX,
            };
            for Call {
                line,
                key,
                params: given,
            } in calls
            {
                let text = en
                    .get(&key)
                    .unwrap_or_else(|| panic!("{name}:{line}: {key} is not in the locale files"));
                let wanted = params(text.other()).unwrap_or_default();
                assert!(
                    given.iter().eq(wanted.iter()),
                    "{name}:{line}: {key} takes {wanted:?}, not {given:?}"
                );
                // A key that only tests use is not needed.
                if line < tests_start {
                    used.insert(key);
                }
            }
        }
    }
    let unused: Vec<_> = en.keys().filter(|key| !used.contains(*key)).collect();
    assert!(unused.is_empty(), "not used in the code: {unused:?}");
}

/// Here and not in src, where the scan would refuse the parameters.
#[test]
fn the_macro_takes_parameters() {
    let (n, name) = (1, "x");
    let shown = buy_and_hold::t!("no.such.key", count = n + 1, name = name,);
    assert_eq!(shown, "no.such.key");
}

/// The only test here that sets the language: it is shared by the whole process.
#[test]
fn the_language_is_shared_by_all_threads() {
    assert_eq!(lang(), system_lang(), "before it is set");
    let items = ["a", "b"].map(String::from);
    for (l, joined) in [
        (Lang::En, "a, b"),
        (Lang::ZhTw, "a、b"), // cjk-ok: zh-TW wording
        (Lang::Ja, "a、b"),   // cjk-ok: ja wording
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
