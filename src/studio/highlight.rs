//! Lenient SQL coloring for the editor. An incomplete literal or comment
//! extends to the end of the buffer so the caret stays stable while typing.
use super::style::{ACC, BLUE, DIM, FG, GOLD, MUTED, mono};
use eframe::egui::{Color32, Galley, TextBuffer, TextFormat, Ui, text::LayoutJob};
use std::sync::Arc;

pub fn layout(ui: &Ui, text: &dyn TextBuffer, _wrap_width: f32) -> Arc<Galley> {
    let job = highlight(text.as_str());
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}

pub(super) fn highlight(sql: &str) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    job.text.reserve(sql.len());
    let format = |color| TextFormat {
        font_id: mono(17.),
        line_height: Some(25.),
        color,
        ..Default::default()
    };

    // Merge consecutive equal colors, including interstitial whitespace.
    // Retain every original byte for TextEdit's cursor and selection indices.
    let mut rest = sql.trim_start();
    let mut run_start = 0;
    let mut color = FG;
    let mut expect_table = false;
    while !rest.is_empty() {
        let (len, next) = token(rest, &mut expect_table);
        if color != next {
            let here = sql.len() - rest.len();
            if here > run_start {
                job.append(&sql[run_start..here], 0., format(color));
            }
            color = next;
            run_start = here;
        }
        rest = rest[len..].trim_start();
    }
    job.append(&sql[run_start..], 0., format(color));
    job
}

fn token(s: &str, expect_table: &mut bool) -> (usize, Color32) {
    if s.starts_with("--") {
        return (s.find(['\n', '\r']).unwrap_or(s.len()), DIM);
    }
    if let Some(comment) = s.strip_prefix("/*") {
        return (comment.find("*/").map_or(s.len(), |i| i + 4), DIM);
    }
    let table = std::mem::take(expect_table);
    let first = s.chars().next().unwrap();
    if matches!(first, '\'' | '"' | '`') {
        let color = match first {
            '\'' => GOLD,
            _ if table => ACC,
            _ => FG,
        };
        let mut i = 1;
        while let Some(end) = s[i..].find(first) {
            i += end + 1;
            if !s[i..].starts_with(first) {
                return (i, color);
            }
            i += 1; // doubled delimiter
        }
        return (s.len(), color);
    }
    if first.is_ascii_digit()
        || (first == '.' && s.as_bytes().get(1).is_some_and(u8::is_ascii_digit))
    {
        let digits = |c: char| c.is_ascii_digit();
        let mut tail = s.trim_start_matches(digits);
        if let Some(fraction) = tail.strip_prefix('.') {
            tail = fraction.trim_start_matches(digits);
        }
        if let Some(exponent) = tail.strip_prefix(['e', 'E']) {
            tail = exponent
                .strip_prefix(['+', '-'])
                .unwrap_or(exponent)
                .trim_start_matches(digits);
        }
        return (s.len() - tail.len(), GOLD);
    }
    if !first.is_alphabetic() && first != '_' {
        return (first.len_utf8(), MUTED);
    }
    let len = s
        .find(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
        .unwrap_or(s.len());
    let word = &s[..len];
    let color = match word.to_ascii_uppercase().as_str() {
        "IF" | "NOT" | "EXISTS" if table => {
            *expect_table = true;
            BLUE
        }
        _ if table => ACC,
        "FROM" | "JOIN" | "INTO" | "UPDATE" | "TABLE" | "DESCRIBE" => {
            *expect_table = true;
            BLUE
        }
        "NULL" | "TRUE" | "FALSE" => GOLD,
        "COUNT" | "SUM" | "MIN" | "MAX" | "AVG" if s[len..].trim_start().starts_with('(') => ACC,
        "SELECT" | "ALL" | "DISTINCT" | "WHERE" | "GROUP" | "BY" | "ORDER" | "LIMIT" | "OFFSET"
        | "ASC" | "DESC" | "LEFT" | "INNER" | "OUTER" | "ON" | "AS" | "AND" | "OR" | "NOT"
        | "IS" | "LIKE" | "INSERT" | "VALUES" | "SET" | "DELETE" | "CREATE" | "DROP" | "INDEX"
        | "IF" | "EXISTS" | "UNIQUE" | "PRIMARY" | "KEY" | "INT" | "INTEGER" | "BIGINT"
        | "TEXT" | "VARCHAR" | "STRING" | "REAL" | "FLOAT" | "DOUBLE" | "PRECISION" | "BOOLEAN"
        | "BOOL" | "EXPLAIN" | "SHOW" | "TABLES" | "BEGIN" | "START" | "TRANSACTION" | "COMMIT"
        | "ROLLBACK" => BLUE,
        _ => FG,
    };
    (len, color)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_input_including_open_quotes_and_comments() {
        let sql = " SELECT count(*), 'a''--', .5e+3 FROM /* x */ \"Über\"\"sicht\"\n-- x\nWHERE city = 'Kö";
        for (i, _) in sql.char_indices() {
            assert_eq!(highlight(&sql[..i]).text, &sql[..i]);
        }
        let job = highlight(sql);
        assert_eq!(job.text, sql);
        for (needle, color) in [
            ("SELECT", BLUE),
            ("count", ACC),
            ("'a''--'", GOLD),
            (".5e+3", GOLD),
            ("/* x */", DIM),
            ("\"Über\"\"sicht\"", ACC),
            ("-- x", DIM),
            ("city", FG),
            ("'Kö", GOLD),
        ] {
            let i = sql.find(needle).unwrap();
            assert!(
                job.sections
                    .iter()
                    .any(|section| section.format.color == color
                        && section.byte_range.start <= i
                        && section.byte_range.end >= i + needle.len())
            );
        }
    }
}
