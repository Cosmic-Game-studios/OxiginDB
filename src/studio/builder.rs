//! A single-table SELECT composer. Only schema identifiers and typed values
//! enter the generated statement. Opening it in a tab never executes SQL.
use super::*;
use oxigindb::{DataType, TableInfo};

const MAX_FILTERS: usize = 8;
const OPERATORS: &[&str] = &[
    "=",
    "<>",
    "<",
    "<=",
    ">",
    ">=",
    "IS NULL",
    "IS NOT NULL",
    "LIKE",
];

#[derive(Default)]
struct Filter {
    column: usize,
    operator: usize,
    value: String,
}

pub(super) struct Builder {
    table: usize,
    columns: Vec<bool>,
    filters: Vec<Filter>,
    any: bool,
    order: Option<usize>,
    descending: bool,
    limit: usize,
}

impl Builder {
    fn new(index: usize, schema: &Schema) -> Self {
        Self {
            table: index,
            columns: vec![true; schema.tables[index].columns.len()],
            filters: Vec::new(),
            any: false,
            order: None,
            descending: false,
            limit: 100,
        }
    }

    fn sql(&self, schema: &Schema, lang: Lang) -> Result<String, String> {
        let table = &schema.tables[self.table];
        let fields: Vec<_> = table
            .columns
            .iter()
            .zip(&self.columns)
            .filter(|(_, chosen)| **chosen)
            .map(|(col, _)| ident(&col.name))
            .collect();
        if fields.is_empty() {
            return Err(lang
                .text(
                    "Select at least one column.",
                    "Wähle mindestens eine Spalte.",
                )
                .into());
        }
        let projection = if fields.len() == table.columns.len() {
            "*".to_owned()
        } else {
            fields.join(", ")
        };
        let mut sql = format!("SELECT {projection}\nFROM {}", ident(&table.name));
        for (i, f) in self.filters.iter().enumerate() {
            let col = &table.columns[f.column];
            let op = OPERATORS[f.operator];
            let prefix = match i {
                0 => "WHERE",
                _ if self.any => "   OR",
                _ => "  AND",
            };
            sql.push_str(&format!("\n{prefix} {} {op}", ident(&col.name)));
            if matches!(op, "IS NULL" | "IS NOT NULL") {
                continue;
            }
            let raw = f.value.trim();
            let literal = match col.ty {
                DataType::Text => Some(format!("'{}'", f.value.replace('\'', "''"))),
                DataType::Int => raw.parse::<i64>().ok().map(|n| n.to_string()),
                DataType::Real => raw
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .map(|n| format!("{n:?}")),
                DataType::Bool => raw
                    .to_ascii_lowercase()
                    .parse::<bool>()
                    .ok()
                    .map(|b| b.to_string().to_uppercase()),
            }
            .ok_or_else(|| {
                format!(
                    "{} {} · {} {}",
                    lang.text("Filter", "Filter"),
                    i + 1,
                    lang.text("Enter a value of type", "Erwarteter Typ"),
                    col.ty
                )
            })?;
            sql.push(' ');
            sql.push_str(&literal);
        }
        if let Some(idx) = self.order {
            let name = &table.columns[idx].name;
            let field = if name.parse::<usize>().is_ok() {
                format!("{}.{}", ident(&table.name), ident(name))
            } else {
                ident(name)
            };
            sql.push_str(&format!(
                "\nORDER BY {field} {}",
                if self.descending { "DESC" } else { "ASC" }
            ));
        }
        sql.push_str(&format!("\nLIMIT {};", self.limit));
        let batch = SqlBatch::parse(&sql)?;
        if !matches!(batch.statements(), [Statement::Select(_)]) {
            return Err(lang
                .text(
                    "Expected one SELECT query.",
                    "Eine SELECT-Abfrage erwartet.",
                )
                .into());
        }
        Ok(sql)
    }

    fn columns(&mut self, ui: &mut Ui, area: Rect, schema: &Schema, lang: Lang) {
        let mut panel = child(ui, area, "source");
        let ui = &mut panel;
        section(
            ui,
            area.left(),
            area.top() + 12.,
            lang.text("TABLE", "TABELLE"),
        );
        let mut picker = child(
            ui,
            rect(area.left(), area.top() + 32., area.width(), 34.),
            "table",
        );
        let mut table_id = self.table;
        combo(
            &mut picker,
            "source",
            area.width() - 1.,
            &schema.tables[self.table].name,
            |ui| {
                for (i, table) in schema.tables.iter().enumerate() {
                    ui.selectable_value(&mut table_id, i, &table.name);
                }
            },
        );
        if table_id != self.table {
            *self = Self::new(table_id, schema);
        }
        let table = &schema.tables[self.table];
        let y = area.top() + 91.;
        let selected = self.columns.iter().filter(|c| **c).count();
        section(ui, area.left(), y, lang.text("COLUMNS", "SPALTEN"));
        let all = selected == self.columns.len();
        let toggle = rect(area.right() - 71., y - 13., 70., 26.);
        let action = hit(ui, toggle, "all");
        if action.hovered() {
            ui.painter().rect_filled(toggle, 5., SOFT);
        }
        end(
            ui,
            toggle.right() - 4.,
            y,
            if all {
                lang.text("Clear", "Leeren")
            } else {
                lang.text("Select all", "Alle")
            },
            bold(12.5),
            ACC,
        );
        if action.clicked() {
            self.columns.fill(!all);
        }
        let mut list = child(ui, area.with_min_y(y + 21.), "fields");
        list.spacing_mut().item_spacing = Vec2::ZERO;
        ScrollArea::vertical()
            .id_salt(("cols", self.table))
            .auto_shrink(false)
            .show_rows(&mut list, 34., table.columns.len(), |ui, range| {
                for i in range {
                    let col = &table.columns[i];
                    let (_, r) = ui.allocate_space(vec2(area.width() - 8., 34.));
                    let toggle = hit(ui, r, i).on_hover_text(&col.name);
                    if toggle.clicked() {
                        self.columns[i] = !self.columns[i];
                    }
                    if toggle.hovered() {
                        ui.painter().rect_filled(r, 5., SOFT);
                    }
                    let checked = self.columns[i];
                    let t = rect(r.left() + 2., r.center().y - 8., 16., 16.);
                    ui.painter().rect(
                        t,
                        4.,
                        if checked { ACC } else { BG },
                        Stroke::new(1_f32, if checked { ACC } else { BORDER }),
                        StrokeKind::Inside,
                    );
                    if checked {
                        icon(ui, t.center().x, t.center().y, Icon::Check, DARK);
                    }
                    ellipsis(
                        ui,
                        rect(r.left() + 28., r.top(), r.width() - 91., 34.),
                        &col.name,
                        font(14.),
                        if checked { FG } else { MUTED },
                    );
                    end(
                        ui,
                        r.right() - 2.,
                        r.center().y,
                        col.ty,
                        mono(11.5),
                        if col.primary { GOLD } else { DIM },
                    );
                }
            });
    }

    fn conditions(&mut self, ui: &mut Ui, area: Rect, table: &TableInfo, lang: Lang) {
        let y = area.top() + 13.;
        section(ui, area.left(), y, lang.text("FILTERS", "FILTER"));
        if self.filters.len() >= 2 {
            let mut mode = child(ui, rect(area.left() + 74., area.top(), 147., 29.), "logic");
            mode.spacing_mut().button_padding = vec2(8., 4.);
            mode.horizontal(|ui| {
                ui.selectable_value(&mut self.any, false, "AND");
                ui.selectable_value(&mut self.any, true, "OR");
            });
        }
        if self.filters.len() < MAX_FILTERS
            && tool(
                ui,
                rect(area.right() - 115., y - 14., 115., 28.),
                "add-filter",
                Icon::Plus,
                lang.text("Add filter", "Neuer Filter"),
                lang.text("Add a condition", "Bedingung hinzufügen"),
            )
        {
            let mut filter = Filter::default();
            if table.columns[0].ty == DataType::Bool {
                filter.value = "true".into();
            }
            self.filters.push(filter);
        }
        let content = area.with_min_y(y + 20.);
        if self.filters.is_empty() {
            ui.painter().rect_filled(content, 7., PANEL);
            middle(
                ui,
                content,
                lang.text(
                    "All rows match. Add a filter to narrow the results.",
                    "Ohne Filter werden alle Zeilen berücksichtigt.",
                ),
                font(13.5),
                MUTED,
            );
            return;
        }
        let mut list = child(ui, content, "filters");
        let mut remove = None;
        let width = (content.width() - 182.) / 2.;
        ScrollArea::vertical()
            .id_salt("conditions")
            .auto_shrink(false)
            .show(&mut list, |ui| {
                for (i, filter) in self.filters.iter_mut().enumerate() {
                    ui.push_id(i, |ui| {
                        ui.horizontal(|ui| {
                            let initial = filter.column;
                            combo(
                                ui,
                                "column",
                                width,
                                &table.columns[filter.column].name,
                                |ui| {
                                    for (i, col) in table.columns.iter().enumerate() {
                                        ui.selectable_value(&mut filter.column, i, &col.name);
                                    }
                                },
                            );
                            let ty = table.columns[filter.column].ty;
                            if initial != filter.column {
                                filter.operator = 0;
                                filter.value = if ty == DataType::Bool {
                                    "true".into()
                                } else {
                                    String::new()
                                };
                            }
                            combo(ui, "op", 116., OPERATORS[filter.operator], |ui| {
                                for (i, op) in OPERATORS.iter().enumerate() {
                                    if *op != "LIKE" || ty == DataType::Text {
                                        ui.selectable_value(&mut filter.operator, i, *op);
                                    }
                                }
                            });
                            if matches!(OPERATORS[filter.operator], "IS NULL" | "IS NOT NULL") {
                                ui.allocate_space(vec2(width, 28.));
                            } else if ty == DataType::Bool {
                                let selected = filter.value.clone();
                                combo(ui, "bool", width, &selected, |ui| {
                                    for v in ["true", "false"] {
                                        ui.selectable_value(&mut filter.value, v.into(), v);
                                    }
                                });
                            } else {
                                let hint = if OPERATORS[filter.operator] == "LIKE" {
                                    "%text%".to_string()
                                } else {
                                    ty.to_string()
                                };
                                ui.add_sized(
                                    [width, 28.],
                                    TextEdit::singleline(&mut filter.value)
                                        .hint_text(hint)
                                        .desired_width(width - 12.),
                                );
                            }
                            let (_, r) = ui.allocate_space(vec2(27., 28.));
                            if tool(
                                ui,
                                r,
                                "remove",
                                Icon::Close,
                                "",
                                lang.text("Remove filter", "Filter entfernen"),
                            ) {
                                remove = Some(i);
                            }
                        });
                    });
                }
            });
        if let Some(i) = remove {
            self.filters.remove(i);
        }
    }

    fn sort(&mut self, ui: &mut Ui, area: Rect, table: &TableInfo, lang: Lang) {
        let x = area.left();
        let y = area.top();
        section(ui, x, y + 11., lang.text("ORDER BY", "SORTIERUNG"));
        section(
            ui,
            area.right() - 107.,
            y + 11.,
            lang.text("ROW LIMIT", "ZEILENLIMIT"),
        );
        let mut line = child(ui, area.with_min_y(y + 28.), "sort");
        line.horizontal(|ui| {
            let selected = self
                .order
                .map_or(lang.text("No sorting", "Keine Sortierung"), |i| {
                    table.columns[i].name.as_str()
                });
            combo(ui, "order", area.width() - 251., selected, |ui| {
                ui.selectable_value(
                    &mut self.order,
                    None,
                    lang.text("No sorting", "Keine Sortierung"),
                );
                for (i, col) in table.columns.iter().enumerate() {
                    ui.selectable_value(&mut self.order, Some(i), &col.name);
                }
            });
            ui.add_enabled_ui(self.order.is_some(), |ui| {
                combo(
                    ui,
                    "direction",
                    118.,
                    if self.descending { "DESC" } else { "ASC" },
                    |ui| {
                        ui.selectable_value(&mut self.descending, false, "ASC");
                        ui.selectable_value(&mut self.descending, true, "DESC");
                    },
                );
            });
            ui.add_space(8.);
            ui.add_sized(
                [105., 28.],
                DragValue::new(&mut self.limit).range(1..=100_000),
            )
            .on_hover_text(lang.text(
                "Click to type or drag to adjust",
                "Klicken zum Eingeben oder ziehen",
            ));
        });
    }
}

fn section(ui: &Ui, x: f32, y: f32, title: &str) {
    label(ui, x, y, title, bold(12.), MUTED);
}
fn combo(ui: &mut Ui, id: &str, w: f32, title: &str, items: impl FnOnce(&mut Ui)) {
    ui.spacing_mut().interact_size.y = 28.;
    ui.spacing_mut().button_padding = vec2(8., 5.);
    ComboBox::from_id_salt(id)
        .width(w)
        .height(190.)
        .truncate()
        .selected_text(title)
        .show_ui(ui, items);
}

impl Studio {
    #[cfg(feature = "screenshot")]
    pub(super) fn builder_example(&mut self) {
        self.open_builder();
        let Some(table) = self
            .schema
            .tables
            .iter()
            .position(|t| t.name == "bestellungen" && t.columns.len() == 5)
        else {
            return;
        };
        let mut form = Builder::new(table, &self.schema);
        form.columns[1] = false;
        form.filters = vec![
            Filter {
                column: 2,
                operator: 0,
                value: "Bezahlt".to_owned(),
            },
            Filter {
                column: 3,
                operator: 5,
                value: "100".to_owned(),
            },
        ];
        form.order = Some(3);
        form.descending = true;
        form.limit = 25;
        self.builder = Some(form);
    }
    pub(super) fn open_builder(&mut self) {
        if self.pending.is_some() {
            self.notify(self.lang.text(
                "Wait for the query to finish.",
                "Bitte das Ende der Abfrage abwarten.",
            ));
            return;
        }
        if self.schema.tables.is_empty() {
            self.notify(
                self.lang
                    .text("Create a table first.", "Zuerst eine Tabelle erstellen."),
            );
            return;
        }
        let idx = self
            .schema
            .tables
            .iter()
            .position(|t| Some(&t.name) == self.expanded.as_ref())
            .unwrap_or(0);
        self.tabs[self.active].completion.open = false;
        self.builder = Some(Builder::new(idx, &self.schema));
    }

    pub(super) fn builder_modal(&mut self, ctx: &Context) {
        let Some(mut form) = self.builder.take() else {
            return;
        };
        let lang = self.lang;
        let id = Id::new("builder");
        let mut open = None;
        let response = Modal::new(id)
            .area(Modal::default_area(id).fade_in(false))
            .frame(
                Frame::window(&ctx.style())
                    .fill(TOP)
                    .inner_margin(22)
                    .corner_radius(12.),
            )
            .show(ctx, |ui| {
                let width = (ctx.content_rect().width() - 90.).clamp(694., 856.);
                let height = (ctx.content_rect().height() - 110.).clamp(428., 550.);
                let (_, r) = ui.allocate_space(vec2(width, height));
                let x = r.left();
                let y = r.top();
                icon(ui, x + 10., y + 15., Icon::Plan, ACC);
                label(
                    ui,
                    x + 32.,
                    y + 14.,
                    lang.text("Query builder", "SQL-Builder"),
                    bold(21.),
                    FG,
                );
                end(
                    ui,
                    r.right(),
                    y + 14.,
                    lang.text(
                        "Opens a draft without running SQL",
                        "Öffnet einen Entwurf ohne Ausführung",
                    ),
                    font(13.),
                    MUTED,
                );
                line(ui, x, y + 43., width, 0.);
                let body = rect(x, y + 59., width, height - 121.);
                let split = x + width * 0.302;
                line(ui, split, body.top(), 0., body.height());
                form.columns(ui, body.with_max_x(split - 18.), &self.schema, lang);
                let right = body.with_min_x(split + 20.);
                let table = &self.schema.tables[form.table];
                let filters = right.with_max_y(right.top() + (right.height() * 0.36).round());
                form.conditions(ui, filters, table, lang);
                let sort = rect(right.left(), filters.bottom() + 13., right.width(), 63.);
                form.sort(ui, sort, table, lang);
                let preview = right.with_min_y(sort.bottom() + 41.);
                section(
                    ui,
                    preview.left(),
                    preview.top() - 17.,
                    lang.text("SQL PREVIEW", "SQL-VORSCHAU"),
                );
                let sql = form.sql(&self.schema, lang);
                if let Ok(q) = &sql
                    && tool(
                        ui,
                        rect(preview.right() - 110., preview.top() - 32., 110., 27.),
                        "copy",
                        Icon::Copy,
                        lang.text("Copy SQL", "Kopieren"),
                        lang.text("Copy SQL to clipboard", "SQL kopieren"),
                    )
                {
                    ctx.copy_text(q.to_owned());
                }
                ui.painter().rect_filled(preview, 7., BG);
                let mut code = child(ui, preview.shrink(11.), "sql");
                ScrollArea::both()
                    .auto_shrink(false)
                    .show(&mut code, |ui| match &sql {
                        Ok(q) => {
                            let mut job = highlight::highlight(q);
                            for section in &mut job.sections {
                                section.format.font_id = mono(14.);
                                section.format.line_height = Some(20.);
                            }
                            ui.add(Label::new(job).extend());
                        }
                        Err(error) => {
                            ui.colored_label(GOLD, error);
                        }
                    });
                line(ui, x, r.bottom() - 46., width, 0.);
                let mut footer = child(ui, rect(x, r.bottom() - 34., width, 34.), "footer");
                footer.horizontal_centered(|ui| {
                    if ui.button(lang.text("Reset", "Zurücksetzen")).clicked() {
                        form = Builder::new(form.table, &self.schema);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let submit = Button::new(
                            RichText::new(lang.text("Open in editor", "Im Editor öffnen"))
                                .color(DARK)
                                .font(bold(14.)),
                        )
                        .fill(ACC);
                        if ui.add_enabled(sql.is_ok(), submit).clicked() {
                            open = sql.ok();
                        }
                        if ui.button(lang.text("Cancel", "Abbrechen")).clicked() {
                            ui.close();
                        }
                    });
                });
            });
        if let Some(sql) = open {
            self.add_named("Built query", "SQL-Entwurf", &sql);
            self.tabs[self.active].dirty = true;
            self.focus = true;
        } else if !response.should_close() {
            self.builder = Some(form);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_filters_and_quoted_names_stay_in_one_select() {
        let db = Database::memory();
        db.execute(
            r#"CREATE TABLE "a""b" ("na""me" TEXT, id INTEGER, amount REAL, active BOOLEAN);
            INSERT INTO "a""b" VALUES ('O''Reilly', 1, 3.5, TRUE), ('O''Reilly', 2, 4.5, TRUE)"#,
        )
        .unwrap();
        let schema = db.schema().unwrap();
        let mut b = Builder::new(0, &schema);
        b.columns = vec![true, true, false, false];
        b.order = Some(1);
        b.descending = true;
        b.limit = 1;
        b.filters = ["O'Reilly", "1", "3.25", "TRUE"]
            .into_iter()
            .enumerate()
            .map(|(column, s)| Filter {
                column,
                operator: if column == 1 || column == 2 { 5 } else { 0 },
                value: s.into(),
            })
            .collect();
        let sql = b.sql(&schema, Lang::En).unwrap();
        let result = db.execute(&sql).unwrap();
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.rows[0][1].to_string(), "2");
        b.filters[0].value = "x'; DROP TABLE books; --".into();
        assert!(
            db.execute(&b.sql(&schema, Lang::De).unwrap())
                .unwrap()
                .rows
                .is_empty()
        );
        b.filters[1].value = "1; DELETE FROM books".into();
        assert!(b.sql(&schema, Lang::En).is_err());
        b.filters[1].operator = 6;
        b.any = true;
        assert!(
            b.sql(&schema, Lang::En)
                .unwrap()
                .contains("OR \"id\" IS NULL")
        );
        b.columns.fill(false);
        assert!(b.sql(&schema, Lang::De).is_err());
    }
}
