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

/// The text cut to at most max columns, ending with "…" when it was cut.
pub fn fit(s: &str, max: usize) -> String {
    let s = one_line(s);
    if width(&s) <= max {
        return s;
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > max {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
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

/// One CSV line, without its line end: a cell with a comma, a quote or a line break is put in
/// quotes, and a text that starts like a formula gets a ' in front, so a spreadsheet shows it as
/// text and runs nothing.
pub fn csv_line(cells: &[Cell]) -> String {
    let cells = cells.iter().map(|cell| {
        let text = match cell {
            Cell::Text(s) if s.starts_with(FORMULA_START) => format!("'{s}"),
            Cell::Text(s) | Cell::Number(s) => s.clone(),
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
        assert_eq!(fit("abcdefg", 6), "abcde…");
        // Two columns each: four fit in 9 with the mark, not five.
        let wide = "\u{4e00}\u{4e8c}\u{4e09}\u{56db}\u{4e94}\u{516d}";
        assert_eq!(fit(wide, 9), "\u{4e00}\u{4e8c}\u{4e09}\u{56db}…");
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
            csv_line(&[Cell::opt_text(Some("\r")), Cell::opt_text(None)]),
            "\"'\r\","
        );
    }
}
