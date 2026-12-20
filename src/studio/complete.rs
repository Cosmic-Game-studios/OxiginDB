//! Explicit SQL completion. Keep the focus and character cursor in TextEdit.
use super::*;
use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::text_edit::TextEditOutput;

const KEYWORDS: &[&str] = &[
    "SELECT",
    "SELECT * FROM",
    "FROM",
    "WHERE",
    "ORDER BY",
    "LIMIT",
    "INSERT INTO",
    "VALUES",
    "CREATE TABLE",
    "CREATE INDEX",
    "UPDATE",
    "SET",
    "DELETE FROM",
    "DROP TABLE",
    "JOIN",
    "ON",
    "LEFT JOIN",
    "GROUP BY",
    "AS",
    "DESC",
    "ASC",
    "AND",
    "OR",
    "LIKE",
    "NOT",
    "IS NULL",
    "IS NOT NULL",
    "COUNT(*)",
    "SUM(",
    "AVG(",
    "MIN(",
    "MAX(",
    "SHOW TABLES",
    "DESCRIBE",
    "EXPLAIN",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "PRIMARY KEY",
    "INTEGER",
    "TEXT",
    "REAL",
    "BOOLEAN",
    "NOT NULL",
];

#[derive(Default)]
pub struct Completion {
    pub open: bool,
    index: usize,
    accept: bool,
    prev: Option<Rect>,
}

fn identifier(s: &str) -> String {
    if s.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && s.chars().all(|c| c == '_' || c.is_alphanumeric())
        && s == s.to_lowercase()
        && !KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(s))
    {
        s.into()
    } else {
        ident(s)
    }
}

fn choices(
    schema: &Schema,
    text: &str,
    caret: usize,
) -> (std::ops::Range<usize>, Vec<(String, String)>) {
    let pos = text
        .char_indices()
        .nth(caret)
        .map_or(text.len(), |(i, _)| i);
    let delim = |c: char| !c.is_alphanumeric() && c != '_';
    let prev = text[..pos].trim_end_matches(|c| !delim(c));
    let end = text[pos..].find(delim).map_or(text.len(), |i| pos + i);
    let prefix = text[prev.len()..pos].to_lowercase();
    let mut list = vec![];
    let table_only = matches!(
        prev.split_whitespace()
            .next_back()
            .unwrap_or("")
            .to_ascii_uppercase()
            .as_str(),
        "FROM" | "JOIN" | "INTO" | "UPDATE" | "DESCRIBE" | "TABLE"
    );
    let matches = |v: &str| v.to_lowercase().starts_with(&prefix);
    let qualified = prev.ends_with('.');
    if !qualified {
        for table in &schema.tables {
            if matches(&table.name) {
                list.push((identifier(&table.name), "Table".to_owned()));
            }
        }
        if !table_only {
            list.extend(
                KEYWORDS
                    .iter()
                    .filter(|k| matches(k))
                    .map(|k| (k.to_string(), "SQL".to_owned())),
            );
        }
    }
    if !table_only {
        for table in &schema.tables {
            for col in &table.columns {
                if matches(&col.name) {
                    let name = identifier(&col.name);
                    if !list.iter().any(|(s, _)| *s == name) {
                        list.push((name, col.ty.to_string()));
                    }
                }
            }
        }
    }
    (prev.len()..end, list)
}
impl Completion {
    pub fn keys(&mut self, ctx: &Context, focused: bool) {
        if !focused {
            self.open = false;
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Space)) {
            self.open = true;
            self.index = 0;
        }
        self.accept = false;
        if !self.open {
            return;
        }
        if ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !self.prev.is_some_and(|r| r.contains(p)))
        }) {
            self.open = false;
            return;
        }
        let key = |k| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        if key(Key::Escape) {
            self.open = false;
        }
        if key(Key::ArrowUp) {
            self.index = self.index.saturating_sub(1);
        }
        if key(Key::ArrowDown) {
            self.index += 1;
        }
        self.accept = key(Key::Enter) || key(Key::Tab);
    }
    pub fn show(
        &mut self,
        ctx: &Context,
        schema: &Schema,
        sql: &mut String,
        out: &TextEditOutput,
        lang: Lang,
    ) -> bool {
        if !self.open {
            return false;
        }
        if out.response.changed() {
            self.index = 0;
        }
        let caret = out
            .state
            .cursor
            .char_range()
            .map_or_else(|| CCursor::new(sql.chars().count()), |r| r.primary);
        let cursor = out
            .galley
            .pos_from_cursor(caret)
            .translate(out.galley_pos.to_vec2());
        let (range, items) = choices(schema, sql, caret.index);
        if items.is_empty() {
            self.open = false;
            return false;
        }
        self.index = self.index.min(items.len() - 1);
        let start = (self.index / 6) * 6;
        let mut pick = self.accept.then_some(self.index);
        let area = Area::new(Id::new("sql-hints"))
            .order(Order::Foreground)
            .movable(false)
            .fade_in(false)
            .fixed_pos(cursor.left_bottom() + vec2(0., 2.))
            .show(ctx, |ui| {
                Frame::popup(ui.style())
                    .fill(TOP)
                    .inner_margin(5.)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        for (idx, (value, kind)) in items.iter().enumerate().skip(start).take(6) {
                            let (r, response) =
                                ui.allocate_exact_size(vec2(275., 29.), Sense::click());
                            if self.index == idx || response.hovered() {
                                ui.painter().rect_filled(
                                    r,
                                    4.,
                                    if self.index == idx { TINT } else { LINE },
                                );
                            }
                            let col = match kind.as_str() {
                                "SQL" => BLUE,
                                "Table" => ACC,
                                _ => FG,
                            };
                            ellipsis(
                                ui,
                                rect(r.left() + 9., r.top(), 186., 29.),
                                value,
                                mono(14.),
                                col,
                            );
                            let kind = if kind == "Table" {
                                lang.text("Table", "Tabelle")
                            } else {
                                kind.as_str()
                            };
                            end(ui, r.right() - 10., r.center().y, kind, font(12.), MUTED);
                            if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                                pick = Some(idx);
                            }
                        }
                    });
            });
        self.prev = Some(area.response.rect);
        if let Some(idx) = pick {
            let value = &items[idx].0;
            let pos = sql[..range.start].chars().count() + value.chars().count();
            sql.replace_range(range, value);
            let mut state = out.state.clone();
            state
                .cursor
                .set_char_range(Some(CCursorRange::one(CCursor::new(pos))));
            state.store(ctx, out.response.id);
            self.open = false;
            out.response.request_focus();
            ctx.request_repaint();
            return true;
        }
        false
    }
}
