//! A read-only preview is the only route to a reviewed migration.
//! Studio never collects connection strings or logs source locations.
use super::*;
use oxigindb::migration::{self, Plan, Report, Source};
use workspace::Job;

const SOURCES: [Source; 3] = [Source::MySql, Source::Postgres, Source::Bundle];

fn source_name(source: Source, lang: Lang) -> &'static str {
    match source {
        Source::MySql => "MySQL",
        Source::Postgres => "PostgreSQL",
        Source::Bundle => lang.text("Local bundle", "Lokales Datenpaket"),
    }
}
fn variable(source: Source) -> &'static str {
    match source {
        Source::MySql => "OXIGIN_MIGRATE_MYSQL_URL",
        Source::Postgres => "OXIGIN_MIGRATE_POSTGRES_URL",
        Source::Bundle => "OXIGIN_IMPORT_BUNDLE",
    }
}
fn supported(source: Source) -> bool {
    cfg!(feature = "mysql") || source == Source::Bundle
}
fn configured(source: Source) -> bool {
    supported(source) && std::env::var_os(variable(source)).is_some_and(|s| !s.is_empty())
}

enum Step {
    Choose,
    Review {
        plan: Plan,
        selected: usize,
        approved: bool,
    },
    Done {
        report: Report,
        path: PathBuf,
    },
}
enum Action {
    Preview,
    Back,
    Import,
    Open(PathBuf),
}

pub(super) struct Wizard {
    source: Source,
    step: Step,
    job: Option<Job<Step>>,
    error: Option<String>,
}

impl Wizard {
    fn new() -> Self {
        Self {
            source: SOURCES
                .into_iter()
                .find(|&s| configured(s))
                .unwrap_or(Source::Bundle),
            step: Step::Choose,
            job: None,
            error: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn preview(&mut self, lang: Lang) {
        if self.busy() {
            return;
        }
        self.error = None;
        let source = self.source;
        self.job = Some(Job::spawn(move || {
            let plan = migration::preview(source)?;
            if plan.source != source || plan.tables.is_empty() {
                return Err(lang
                    .text(
                        "No matching tables to import.",
                        "Keine passenden Tabellen für den Import.",
                    )
                    .into());
            }
            Ok(Step::Review {
                plan,
                selected: 0,
                approved: false,
            })
        }));
    }

    fn import(&mut self, path: PathBuf, lang: Lang) -> Result<(), String> {
        if self.busy()
            || !matches!(&self.step,Step::Review{plan,approved:true,..} if plan.source==self.source && !plan.tables.is_empty())
        {
            return Err(lang
                .text(
                    "Review and approve the plan first.",
                    "Prüfe und bestätige zuerst den Plan.",
                )
                .into());
        }
        if !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("oxdb"))
            || !matches!(path.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
        {
            return Err(lang
                .text(
                    "Choose a new .oxdb file. Existing files are never replaced.",
                    "Wähle eine neue .oxdb-Datei. Vorhandene Dateien bleiben unverändert.",
                )
                .into());
        }
        let Step::Review { plan, .. } = std::mem::replace(&mut self.step, Step::Choose) else {
            unreachable!()
        };
        self.error = None;
        let source = self.source;
        self.job = Some(Job::spawn(move || {
            let report = migration::migrate(source, &plan, &path)?;
            Ok(Step::Done { report, path })
        }));
        Ok(())
    }

    fn poll(&mut self, ctx: &Context, lang: Lang) {
        let Some(result) = self.job.as_ref().and_then(|job| job.poll(ctx, lang)) else {
            return;
        };
        self.job = None;
        match result {
            Ok(step) => self.step = step,
            Err(error) => {
                self.step = Step::Choose;
                self.error = Some(format!(
                    "{}  ·  {error}",
                    lang.text("Migration stopped", "Migration angehalten")
                ));
            }
        }
    }

    fn show(&mut self, ui: &mut Ui, lang: Lang) -> Option<Action> {
        ui.set_width(680.);
        workspace::title(
            ui,
            Icon::Download,
            lang.text("Migrate data", "Daten migrieren"),
        );
        let num = match self.step {
            Step::Choose => 0,
            Step::Review { .. } => 1,
            Step::Done { .. } => 2,
        };
        ui.add_space(2.);
        let (_, band) = ui.allocate_space(vec2(ui.available_width(), 34.));
        for (i, name) in [
            lang.text("Source", "Quelle"),
            lang.text("Review", "Prüfen"),
            lang.text("Report", "Bericht"),
        ]
        .into_iter()
        .enumerate()
        {
            let x = band.left() + band.width() / 3. * i as f32;
            let col = if i <= num { ACC } else { MUTED };
            label(
                ui,
                x,
                band.top() + 11.,
                format!("{}   {name}", i + 1),
                bold(14.),
                col,
            );
            fill(
                ui,
                rect(x, band.bottom() - 3., band.width() / 3. - 5., 3.),
                if i <= num { ACC } else { LINE },
            );
        }
        ui.add_space(5.);
        let mut action = None;
        match &mut self.step {
            Step::Choose => {
                if choose_source(ui, &mut self.source, lang) {
                    self.error = None;
                }
            }
            Step::Review {
                plan,
                selected,
                approved,
            } => review(ui, plan, selected, approved, lang),
            Step::Done { report, path } => summary(ui, report, path, lang),
        }
        if let Some(error) = &self.error {
            workspace::error(ui, error);
        }
        ui.add_space(4.);
        ui.separator();
        ui.add_space(3.);
        ui.horizontal(|ui| {
            if num == 1 && ui.button(lang.text("Back", "Zurück")).clicked() {
                action = Some(Action::Back);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                match &self.step {
                    Step::Choose => {
                        if workspace::primary(
                            ui,
                            configured(self.source),
                            lang.text("Preview migration", "Vorschau anzeigen"),
                        ) {
                            action = Some(Action::Preview);
                        }
                    }
                    Step::Review { approved, .. } => {
                        if workspace::primary(
                            ui,
                            *approved,
                            lang.text("Choose new file…", "Neue Datei wählen…"),
                        ) {
                            action = Some(Action::Import);
                        }
                    }
                    Step::Done { path, .. } => {
                        if workspace::primary(
                            ui,
                            true,
                            lang.text("Open database", "Datenbank öffnen"),
                        ) {
                            action = Some(Action::Open(path.clone()));
                        }
                    }
                }
                if ui
                    .button(if num == 2 {
                        lang.text("Close", "Schließen")
                    } else {
                        lang.text("Cancel", "Abbrechen")
                    })
                    .clicked()
                {
                    ui.close();
                }
            });
        });
        action
    }
}

fn choose_source(ui: &mut Ui, source: &mut Source, lang: Lang) -> bool {
    ui.label(lang.text(
        "Choose a configured source. Preview reads the source without creating a database.",
        "Wähle eine konfigurierte Quelle. Die Vorschau liest Daten, ohne eine Datenbank anzulegen.",
    ));
    let before = *source;
    for s in SOURCES {
        let ready = configured(s);
        let (_, r) = ui.allocate_space(vec2(ui.available_width(), 64.));
        let resp = ui.interact(
            r.with_max_x(r.right() - 45.),
            ui.id().with(variable(s)),
            Sense::click(),
        );
        if resp.clicked() && supported(s) {
            *source = s;
        }
        let selected = s == *source;
        let active = resp.hovered() || resp.has_focus();
        let border = if active {
            BLUE
        } else if selected {
            ACC
        } else {
            BORDER
        };
        ui.painter().rect(
            r,
            7.,
            if selected {
                TINT
            } else if active {
                SOFT
            } else {
                PANEL
            },
            Stroke::new(1_f32, border),
            StrokeKind::Inside,
        );
        let center = r.min + vec2(23., 32.);
        ui.painter().circle_stroke(
            center,
            8.,
            Stroke::new(1.5_f32, if selected { ACC } else { DIM }),
        );
        if selected {
            ui.painter().circle_filled(center, 4.5, ACC);
        }
        label(
            ui,
            r.left() + 44.,
            r.top() + 21.,
            source_name(s, lang),
            bold(15.),
            FG,
        );
        label(
            ui,
            r.left() + 44.,
            r.top() + 43.,
            variable(s),
            mono(12.5),
            MUTED,
        );
        let status = if !supported(s) {
            lang.text("Connector unavailable", "Treiber fehlt")
        } else if ready {
            lang.text("Configured", "Konfiguriert")
        } else {
            lang.text("Not configured", "Nicht konfiguriert")
        };
        end(
            ui,
            r.right() - 55.,
            r.center().y,
            status,
            bold(13.),
            if ready { ACC } else { MUTED },
        );
        let id = ui.id().with(("copy-variable", variable(s)));
        let copied = ui
            .data(|d| d.get_temp::<Instant>(id))
            .is_some_and(|at| at.elapsed() < Duration::from_secs(2));
        if tool(
            ui,
            rect(r.right() - 41., r.center().y - 15., 30., 30.),
            id,
            if copied { Icon::Check } else { Icon::Copy },
            "",
            lang.text("Copy variable name", "Variablennamen kopieren"),
        ) {
            ui.ctx().copy_text(variable(s).to_owned());
            ui.data_mut(|d| d.insert_temp(id, Instant::now()));
            ui.ctx().request_repaint_after(Duration::from_secs(2));
        }
        resp.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::RadioButton,
                supported(s),
                selected,
                source_name(s, lang),
            )
        });
        if supported(s) {
            resp.on_hover_cursor(CursorIcon::PointingHand);
        }
    }
    ui.add_space(4.);
    ui.colored_label(MUTED,lang.text(
        "Set the source variable before launching Studio. Use a read-only account for live databases or a local bundle file. Keep credentials out of SQL.",
        "Setze die Quellvariable vor dem Start von Studio. Nutze ein Konto mit Leserechten oder ein lokales Datenpaket. Zugangsdaten gehören nicht ins SQL."));
    *source != before
}

fn review(ui: &mut Ui, plan: &Plan, selected: &mut usize, approved: &mut bool, lang: Lang) {
    let indexes: usize = plan.tables.iter().map(|t| t.indexes.len()).sum();
    ui.label(
        RichText::new(format!(
            "{}   →   {}   ·   {} {}   ·   {} {}",
            source_name(plan.source, lang),
            lang.text("New Paged file", "Neue Paged-Datei"),
            plan.tables.len(),
            if plan.tables.len() == 1 {
                lang.text("table", "Tabelle")
            } else {
                lang.text("tables", "Tabellen")
            },
            indexes,
            if indexes == 1 {
                lang.text("index", "Index")
            } else {
                lang.text("indexes", "Indizes")
            }
        ))
        .font(bold(15.)),
    );
    ui.colored_label(MUTED,lang.text("All listed tables and their rows will be copied. Select a table to inspect its columns.",
        "Alle aufgeführten Tabellen und Zeilen werden kopiert. Wähle eine Tabelle, um die Spalten zu prüfen."));
    let height = (ui.ctx().content_rect().height() - 440.).clamp(125., 245.);
    ui.columns(2, |cols| {
        let [left, right] = cols else {
            return;
        };
        ScrollArea::vertical()
            .id_salt("tables")
            .auto_shrink(false)
            .max_height(height)
            .show_rows(left, 26., plan.tables.len(), |ui, range| {
                for i in range {
                    let name = &plan.tables[i].name;
                    let (r, resp) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 26.), Sense::click());
                    if resp.clicked() {
                        *selected = i;
                    }
                    if *selected == i || resp.hovered() || resp.has_focus() {
                        ui.painter()
                            .rect_filled(r, 5., if *selected == i { TINT } else { SOFT });
                    }
                    icon(ui, r.left() + 15., r.center().y, Icon::Table, MUTED);
                    ellipsis(
                        ui,
                        r.with_min_x(r.left() + 34.),
                        name,
                        bold(14.),
                        if *selected == i { ACC } else { FG },
                    );
                    resp.on_hover_text(name)
                        .on_hover_cursor(CursorIcon::PointingHand);
                }
            });
        let table = &plan.tables[*selected];
        ScrollArea::vertical()
            .id_salt(("shape", *selected))
            .auto_shrink(false)
            .max_height(height)
            .show_rows(
                right,
                26.,
                table.columns.len() + table.indexes.len(),
                |ui, range| {
                    for i in range {
                        let text = if let Some(c) = table.columns.get(i) {
                            let key = if c.primary {
                                "  PK"
                            } else if !c.nullable {
                                "  NOT NULL"
                            } else {
                                ""
                            };
                            format!("{}   ·   {}{key}", c.name, c.ty)
                        } else {
                            let (name, column, unique) = &table.indexes[i - table.columns.len()];
                            format!(
                                "{}INDEX {name}  ·  {column}",
                                if *unique { "UNIQUE " } else { "" }
                            )
                        };
                        let (r, resp) =
                            ui.allocate_exact_size(vec2(ui.available_width(), 26.), Sense::hover());
                        ellipsis(ui, r, &text, mono(13.), BLUE);
                        resp.on_hover_text(text);
                    }
                },
            );
    });
    if plan.warnings.is_empty() {
        ui.colored_label(
            MUTED,
            lang.text("No warnings reported.", "Keine Warnungen gemeldet."),
        );
    } else {
        ui.colored_label(
            GOLD,
            format!(
                "{}   ·   {}",
                lang.text("Warnings", "Warnungen"),
                plan.warnings.len()
            ),
        );
        ScrollArea::vertical()
            .id_salt("warnings")
            .max_height(52.)
            .show(ui, |ui| {
                for warning in &plan.warnings {
                    ui.label(warning);
                }
            });
    }
    ui.checkbox(
        approved,
        lang.text(
            "I approve this plan and the import into a new Paged file.",
            "Ich bestätige diesen Plan und den Import in eine neue Paged-Datei.",
        ),
    );
}

fn summary(ui: &mut Ui, report: &Report, path: &Path, lang: Lang) {
    ui.label(
        RichText::new(lang.text("Migration complete", "Migration abgeschlossen"))
            .font(bold(18.))
            .color(ACC),
    );
    ui.add_space(8.);
    ui.columns(3, |cols| {
        for (ui, (n, name)) in cols.iter_mut().zip([
            (report.tables.to_string(), lang.text("Tables", "Tabellen")),
            (report.rows.to_string(), lang.text("Rows", "Zeilen")),
            (
                report.indexes.to_string(),
                lang.text("Secondary indexes", "Sekundärindizes"),
            ),
        ]) {
            ui.label(RichText::new(n).font(bold(23.)));
            ui.colored_label(MUTED, name);
        }
    });
    ui.add_space(10.);
    ui.colored_label(MUTED, lang.text("New Paged file", "Neue Paged-Datei"));
    ScrollArea::vertical().max_height(80.).show(ui, |ui| {
        ui.monospace(path.display().to_string());
    });
}

impl Studio {
    pub(super) fn open_migration(&mut self) {
        if self.pending.is_some() {
            self.notify(self.lang.text(
                "Wait for the query to finish.",
                "Bitte das Ende der Abfrage abwarten.",
            ));
            return;
        }
        self.migration = Some(Wizard::new());
    }
    pub(super) fn migration_modal(&mut self, ctx: &Context) {
        let Some(mut wizard) = self.migration.take() else {
            return;
        };
        let lang = self.lang;
        wizard.poll(ctx, lang);
        if wizard.busy() {
            workspace::dialog("migration-running").show(ctx, |ui| {
                workspace::progress(
                    ui,
                    lang.text(
                        "Reading and verifying data…",
                        "Daten werden gelesen und geprüft…",
                    ),
                );
                ui.colored_label(
                    MUTED,
                    lang.text(
                        "Keep Studio open until this finishes.",
                        "Lass Studio bis zum Abschluss geöffnet.",
                    ),
                );
            });
        } else {
            let modal = workspace::dialog("migration").show(ctx, |ui| wizard.show(ui, lang));
            if modal.should_close() {
                return;
            }
            match modal.inner {
                Some(Action::Preview) => wizard.preview(lang),
                Some(Action::Back) => {
                    wizard.step = Step::Choose;
                    wizard.error = None;
                }
                Some(Action::Open(path)) => {
                    if self.begin_open(path, None) {
                        return;
                    }
                }
                Some(Action::Import) => {
                    if let Some(path) = FileDialog::new()
                        .set_title(lang.text(
                            "Save a new Paged database",
                            "Neue Paged-Datenbank speichern",
                        ))
                        .set_file_name("Import.oxdb")
                        .add_filter("OxiginDB", &["oxdb"])
                        .save_file()
                        && let Err(error) = wizard.import(path, lang)
                    {
                        wizard.error = Some(error);
                    }
                }
                None => (),
            }
            if wizard.busy() {
                ctx.request_repaint();
            }
        }
        self.migration = Some(wizard);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(wizard: &mut Wizard) {
        let ctx = Context::default();
        let start = Instant::now();
        while wizard.busy() {
            assert!(start.elapsed() < Duration::from_secs(8));
            wizard.poll(&ctx, Lang::En);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn synthetic_bundle_workflow() {
        const CHILD: &str = "OXIGIN_STUDIO_TEST_BUNDLE_CHILD";
        const FIXTURE: &str = r#"{"version":1,"tables":[{"name":"people","columns":[{"name":"id","ty":"Int","nullable":false,"primary":true}],"indexes":[]}]}
{"table":"people","rows":[[{"Int":1}]]}
{"end":true,"counts":[1]}
"#;
        let dir = tempfile::tempdir().unwrap();
        // Isolate configuration in a child test process, never mutate an
        // environment shared with other Rust test threads.
        if std::env::var(CHILD).as_deref() != Ok("fixture") {
            let bundle = dir.path().join("private-settings.jsonl");
            std::fs::write(&bundle, FIXTURE).unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "migrate::tests::synthetic_bundle_workflow",
                    "--nocapture",
                ])
                .env(CHILD, "fixture")
                .env(variable(Source::Bundle), bundle)
                .env_remove(variable(Source::MySql))
                .env_remove(variable(Source::Postgres))
                .output()
                .unwrap();
            assert!(
                out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
                "{out:?}"
            );
            return;
        }
        assert_eq!(
            std::fs::read_to_string(std::env::var_os(variable(Source::Bundle)).unwrap()).unwrap(),
            FIXTURE
        );
        let path = dir.path().join("new.oxdb");
        let mut wizard = Wizard::new();
        assert_eq!(wizard.source, Source::Bundle);
        assert!(wizard.import(path.clone(), Lang::En).is_err());
        wizard.preview(Lang::En);
        wait(&mut wizard);
        assert!(wizard.error.is_none(), "{:?}", wizard.error);
        assert!(wizard.import(path.clone(), Lang::En).is_err());
        assert!(!path.exists());
        let Step::Review { plan, approved, .. } = &mut wizard.step else {
            panic!()
        };
        assert_eq!(plan.tables[0].name, "people");
        assert!(!*approved);
        *approved = true;
        plan.tables[0].name = "stale".into();
        wizard.import(path.clone(), Lang::En).unwrap();
        wait(&mut wizard);
        assert!(wizard.error.is_some() && !path.exists());
        wizard.preview(Lang::En);
        wait(&mut wizard);
        let Step::Review { approved, .. } = &mut wizard.step else {
            panic!()
        };
        assert!(!*approved);
        *approved = true;
        let existing = dir.path().join("existing.oxdb");
        std::fs::write(&existing, b"keep").unwrap();
        assert!(wizard.import(existing.clone(), Lang::En).is_err());
        assert_eq!(std::fs::read(existing).unwrap(), b"keep");
        wizard.import(path.clone(), Lang::En).unwrap();
        wait(&mut wizard);
        let Step::Done { report, .. } = wizard.step else {
            panic!("{:?}", wizard.error)
        };
        assert_eq!((report.tables, report.rows, report.indexes), (1, 1, 0));
        let db = Database::open_existing(path).unwrap();
        assert!(db.is_paged());
        assert_eq!(
            db.execute("SELECT id FROM people").unwrap().rows,
            vec![vec![Value::Int(1)]]
        );
    }

    #[test]
    fn review_shows_real_names_and_warnings_in_small_and_large_windows() {
        let ctx = Context::default();
        configure(&ctx);
        let mut wizard = Wizard::new();
        let plan = Plan {
            source: Source::Bundle,
            warnings: vec!["Sample conversion".into()],
            tables: vec![migration::TablePlan {
                name: "inventory".into(),
                columns: vec![oxigindb::Column {
                    name: "code".into(),
                    ty: oxigindb::DataType::Text,
                    primary: true,
                    nullable: false,
                }],
                indexes: vec![],
            }],
        };
        wizard.step = Step::Review {
            plan,
            approved: false,
            selected: 0,
        };
        for lang in [Lang::En, Lang::De] {
            for (w, h) in [(880., 590.), (1320., 850.)] {
                let bounds = rect(0., 0., w, h);
                let mut render = || {
                    ctx.run(
                        RawInput {
                            screen_rect: Some(bounds),
                            ..Default::default()
                        },
                        |ctx| {
                            workspace::dialog("migration").show(ctx, |ui| wizard.show(ui, lang));
                        },
                    )
                };
                let _ = render();
                let labels = render()
                    .shapes
                    .into_iter()
                    .filter_map(|s| {
                        if let Shape::Text(t) = s.shape {
                            Some((
                                t.galley.text().to_owned(),
                                Rect::from_min_size(t.pos, t.galley.size()),
                            ))
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>();
                for name in [
                    "inventory",
                    "code",
                    "Sample conversion",
                    lang.text("I approve", "Ich bestätige"),
                    lang.text("Choose new file…", "Neue Datei wählen…"),
                ] {
                    let (_, r) = labels
                        .iter()
                        .find(|(t, _)| t.contains(name))
                        .unwrap_or_else(|| panic!("Missing {name} in {labels:?}"));
                    assert!(
                        bounds.contains_rect(*r),
                        "{name} outside the window at {r:?}"
                    );
                }
            }
        }
    }
}
