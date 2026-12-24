//! Text output of bnh: tables aligned by the width a terminal gives each character, and CSV
//! cells that a spreadsheet reads as text.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// How many columns a terminal gives the text: most East Asian characters take two.
pub fn width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// The text in one line: control characters (line breaks, tabs, escape sequences from a game's
/// name) would break the table or change the terminal, so they become spaces.
pub fn one_line(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

const MORE: &str = "...";

/// The text cut to at most max columns, ending with "..." when it was cut: an ASCII mark, as a
/// console with an East Asian code page draws "…" two columns wide.
pub fn fit(s: &str, max: usize) -> String {
    let s = one_line(s);
    if width(&s) <= max {
        return s;
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + MORE.len() > max {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push_str(MORE);
    out
}

/// The lines of a table: the header, then the rows. Each column is as wide as its widest cell
/// and the columns are two spaces apart; right[i] aligns column i to the right. Lines end
/// without spaces.
pub fn table(header: &[String], rows: &[Vec<String>], right: &[bool]) -> Vec<String> {
    let lines: Vec<Vec<String>> = std::iter::once(header)
        .chain(rows.iter().map(Vec::as_slice))
        .map(|cells| cells.iter().map(|c| one_line(c)).collect())
        .collect();
    let mut widths = vec![0; header.len()];
    for line in &lines {
        for (w, cell) in widths.iter_mut().zip(line) {
            *w = (*w).max(width(cell));
        }
    }
    lines
        .iter()
        .map(|line| {
            let cells = line.iter().zip(&widths).enumerate().map(|(i, (cell, w))| {
                let pad = " ".repeat(w - width(cell));
                match right.get(i) {
                    Some(true) => format!("{pad}{cell}"),
                    _ => format!("{cell}{pad}"),
                }
            });
            cells.collect::<Vec<_>>().join("  ").trim_end().to_owned()
        })
        .collect()
}

/// One CSV cell.
pub enum Cell {
    /// Text, which may start like a formula.
    Text(String),
    /// A number written by bnh itself.
    Number(String),
    /// No data.
    Empty,
}

impl Cell {
    pub fn text(s: impl Into<String>) -> Cell {
        Cell::Text(s.into())
    }

    pub fn number(n: impl ToString) -> Cell {
        Cell::Number(n.to_string())
    }

    pub fn opt<T: ToString>(n: Option<T>) -> Cell {
        n.map_or(Cell::Empty, |n| Cell::number(n))
    }

    pub fn opt_text(s: Option<&str>) -> Cell {
        s.map_or(Cell::Empty, Cell::text)
    }
}

/// A text a spreadsheet would run as a formula starts with one of these.
const FORMULA_START: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];

/// The text without control characters other than tab and line breaks: the escape sequences a
/// game's name or a note could hold would change the terminal when the CSV is not redirected,
/// and a spreadsheet has no use for them.
fn no_controls(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\t' | '\r' | '\n' => c,
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

/// JSON with DEL and the C1 control characters written as escapes. serde_json escapes only
/// U+0000 to U+001F; these others can only stand inside strings, where an escape keeps the value.
pub fn escape_json_controls(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if ('\u{7f}'..='\u{9f}').contains(&c) {
            out.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// The text with a ' in front of what a spreadsheet would run as a formula: at its start, and after
/// each ";" and line break, where a spreadsheet that separates cells with ";" (Excel in German, for
/// example) starts a new one, such as at the second of a game's tags or the second line of a note. A
/// quote there counts too, as the formula could follow it. The quotes of csv_line are no help: they
/// are only read at the start of a cell. A list in a note ("- one") gets the ' as well.
fn defused(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut before = None;
    for c in s.chars() {
        let starts = matches!(before, None | Some(';' | '\n' | '\r'));
        if starts && (FORMULA_START.contains(&c) || (c == '"' && before.is_some())) {
            out.push('\'');
        }
        out.push(c);
        before = Some(c);
    }
    no_controls(&out)
}

/// One CSV line, without its line end: a cell with a comma, a quote or a line break is put in
/// quotes, and a text is defused, so a spreadsheet shows it as text and runs nothing.
pub fn csv_line(cells: &[Cell]) -> String {
    let cells = cells.iter().map(|cell| {
        let text = match cell {
            Cell::Text(s) => defused(s),
            Cell::Number(s) => s.clone(),
            Cell::Empty => String::new(),
        };
        if text.contains([',', '"', '\n', '\r']) {
            format!("\"{}\"", text.replace('"', "\"\""))
        } else {
            text
        }
    });
    cells.collect::<Vec<_>>().join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_count_east_asian_characters_twice() {
        assert_eq!(width("abc"), 3);
        assert_eq!(width("\u{904a}\u{6232}"), 4);
        assert_eq!(width("\u{30b2}\u{30fc}\u{30e0}"), 6);
    }

    #[test]
    fn fit_cuts_by_columns() {
        assert_eq!(fit("abcdef", 6), "abcdef");
        assert_eq!(fit("abcdefg", 6), "abc...");
        // Two columns each: three fit in 9 and 10 with the mark, four in 11.
        let wide = "\u{4e00}\u{4e8c}\u{4e09}\u{56db}\u{4e94}\u{516d}";
        assert_eq!(fit(wide, 9), "\u{4e00}\u{4e8c}\u{4e09}...");
        assert_eq!(fit(wide, 10), "\u{4e00}\u{4e8c}\u{4e09}...");
        assert_eq!(fit(wide, 11), "\u{4e00}\u{4e8c}\u{4e09}\u{56db}...");
        assert_eq!(fit("a\nb\tc\u{1b}[31m", 20), "a b c [31m");
    }

    #[test]
    fn tables_line_up_by_display_width() {
        let header = ["ID".to_owned(), "Name".to_owned(), "H".to_owned()];
        let rows = [
            vec![
                "7".to_owned(),
                "\u{904a}\u{6232}".to_owned(),
                "12".to_owned(),
            ],
            vec!["100".to_owned(), "Game".to_owned(), "3".to_owned()],
            vec!["5".to_owned(), "x\ny".to_owned(), String::new()],
        ];
        let lines = table(&header, &rows, &[true, false, true]);
        assert_eq!(
            lines,
            [
                " ID  Name   H",
                "  7  \u{904a}\u{6232}  12",
                "100  Game   3",
                "  5  x y",
            ]
        );
    }

    #[test]
    fn json_escapes_del_and_c1_controls() {
        let value = serde_json::json!({"name": "a\u{1b}b\u{7f}c\u{9b}d\u{a0}e"});
        let json = escape_json_controls(&serde_json::to_string(&value).unwrap());
        let esc = |n: u32| format!("\\u{n:04x}");
        let expected = format!(
            "{{\"name\":\"a{}b{}c{}d\u{a0}e\"}}",
            esc(0x1b),
            esc(0x7f),
            esc(0x9b)
        );
        assert_eq!(json, expected);
        assert!(!json.chars().any(char::is_control));
        let back: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(back, value, "the value is kept");
    }

    /// Where ";" separates the cells, as in Excel in German, a text is split at each one, and the
    /// quotes around it, which then stand inside a cell, do not hold it together.
    #[test]
    fn csv_defuses_formulas_after_semicolons_and_line_breaks() {
        for (text, want) in [
            ("Deck;=1+1", "Deck;'=1+1"),
            ("=a;+b;-c;@d;\te", "'=a;'+b;'-c;'@d;'\te"),
            ("a;=b,c", "\"a;'=b,c\""),
            // A doubled quote at the start is read as nothing, and the formula follows.
            ("a;\"=1+1", "\"a;'\"\"=1+1\""),
            // There, a line break in a note starts a new row.
            ("a\n=1+1", "\"a\n'=1+1\""),
            ("a\r\n=1+1", "\"a\r\n'=1+1\""),
            ("a\r=1+1", "\"a\r'=1+1\""),
            ("a\n\"=1+1", "\"a\n'\"\"=1+1\""),
            (
                "To do:\n- boss\n- 2=b\nend",
                "\"To do:\n'- boss\n'- 2=b\nend\"",
            ),
            ("Steins;Gate; =a;b=c", "Steins;Gate; =a;b=c"),
            ("a;", "a;"),
        ] {
            assert_eq!(csv_line(&[Cell::text(text)]), want);
        }
    }

    #[test]
    fn csv_quotes_and_defuses_formulas() {
        let line = csv_line(&[
            Cell::text("a,b"),
            Cell::text("say \"hi\""),
            Cell::text("two\nlines"),
            Cell::text("=1+1"),
            Cell::text("+x"),
            Cell::text("-x"),
            Cell::text("@x"),
            Cell::text("\tx"),
            Cell::text("=a,b"),
            Cell::number(-5),
            Cell::Empty,
            Cell::text("plain"),
        ]);
        assert_eq!(
            line,
            "\"a,b\",\"say \"\"hi\"\"\",\"two\nlines\",'=1+1,'+x,'-x,'@x,'\tx,\"'=a,b\",-5,,plain"
        );
        assert_eq!(csv_line(&[Cell::opt(Some(3)), Cell::opt::<u8>(None)]), "3,");
        assert_eq!(
            csv_line(&[
                Cell::text("a\u{1b}]52;c;x\u{7}b\u{7f}\u{9b}2Jc\td"),
                Cell::text("=\u{1b}")
            ]),
            "a ]52;c;x b  2Jc\td,'= "
        );
        assert_eq!(
            csv_line(&[Cell::opt_text(Some("\r")), Cell::opt_text(None)]),
            "\"'\r\","
        );
    }
}
