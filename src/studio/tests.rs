use super::*;

#[test]
fn builder_filters_do_not_edit_the_underlying_tab() {
    let mut h = Harness::new();
    h.app.set_language(Lang::En);
    h.key(Modifiers::COMMAND, Key::T);
    h.frame(vec![Event::Text("SELECT 1".into())]);
    let count = h.app.tabs.len();
    h.key(Modifiers::COMMAND, Key::J);
    h.frame(vec![Event::Text("ignored".into())]);
    assert_eq!(h.tab().text, "SELECT 1");
    let click = |h: &mut Harness, name: &str| {
        let output = h.ctx.run(
            RawInput {
                screen_rect: Some(rect(0., 0., 1320., 850.)),
                ..Default::default()
            },
            |ctx| h.app.show(ctx),
        );
        let pos = output
            .shapes
            .into_iter()
            .find_map(|s| match s.shape {
                Shape::Text(t) if t.galley.text() == name => Some(t.pos + t.galley.size() / 2.),
                _ => None,
            })
            .unwrap();
        h.click(pos.x, pos.y);
    };
    click(&mut h, "Add filter");
    // The sample's first column is an integer. A blank numeric filter
    // must keep the action disabled.
    click(&mut h, "Open in editor");
    assert!(h.app.builder.is_some());
    click(&mut h, "Cancel");
    assert!(h.app.builder.is_none());
    assert_eq!(h.app.tabs.len(), count);
    assert_eq!(h.tab().text, "SELECT 1");
}

#[test]
fn builder_opens_a_draft_in_both_languages() {
    for lang in [Lang::En, Lang::De] {
        let mut h = Harness::new();
        h.app.set_language(lang);
        let count = h.app.tabs.len();
        h.key(Modifiers::COMMAND, Key::J);
        assert!(h.app.builder.is_some());
        for (w, height) in [(880., 590.), (1320., 850.)] {
            let screen = rect(0., 0., w, height);
            let mut draw = || {
                h.ctx.run(
                    RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| h.app.show(ctx),
                )
            };
            let _ = draw();
            let pos = draw()
                .shapes
                .into_iter()
                .find_map(|s| match s.shape {
                    Shape::Text(t)
                        if t.galley.text() == lang.text("Open in editor", "Im Editor öffnen") =>
                    {
                        let r = Rect::from_min_size(t.pos, t.galley.size());
                        assert!(screen.contains_rect(r));
                        Some(r.center())
                    }
                    _ => None,
                })
                .unwrap();
            if w > 1000. {
                h.click(pos.x, pos.y);
            }
        }
        assert!(h.app.builder.is_none());
        assert_eq!(h.app.tabs.len(), count + 1);
        assert!(h.tab().dirty && h.tab().text.contains("LIMIT 100;"));
        assert!(h.tab().result.is_none() && h.app.pending.is_none());
    }
}

struct Harness {
    app: Studio,
    ctx: Context,
}
impl Harness {
    fn click_label(&mut self, label: &str) {
        self.frame(vec![]);
        let (_, area) = self
            .labels_at(1320., 850.)
            .into_iter()
            .rev()
            .find(|(t, _)| t == label)
            .unwrap_or_else(|| panic!("Missing {label}"));
        self.click(area.center().x, area.center().y);
    }

    fn wait_job(&mut self) {
        let start = Instant::now();
        while self.app.busy() {
            assert!(start.elapsed() < Duration::from_secs(8));
            self.frame(vec![]);
            std::thread::yield_now();
        }
    }
    fn new() -> Self {
        let ctx = Context::default();
        configure(&ctx);
        let db = Database::memory();
        db.execute(SAMPLE).unwrap();
        let mut h = Self {
            app: Studio::with_database(db, None, true),
            ctx,
        };
        h.frame(vec![]);
        h.frame(vec![]);
        h
    }
    fn frame(&mut self, events: Vec<Event>) {
        let input = RawInput {
            screen_rect: Some(rect(0., 0., 1320., 850.)),
            events,
            ..Default::default()
        };
        let _ = self.ctx.run(input, |ctx| self.app.show(ctx));
    }
    fn labels_at(&mut self, width: f32, height: f32) -> Vec<(String, Rect)> {
        let input = RawInput {
            screen_rect: Some(rect(0., 0., width, height)),
            ..Default::default()
        };
        self.ctx
            .run(input, |ctx| self.app.show(ctx))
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
            .collect()
    }
    fn click(&mut self, x: f32, y: f32) {
        let pos = pos2(x, y);
        for pressed in [true, false] {
            self.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
        self.frame(vec![]);
    }
    fn key(&mut self, modifiers: Modifiers, key: Key) {
        for pressed in [true, false] {
            self.frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            }]);
        }
    }
    fn wait(&mut self) {
        let start = Instant::now();
        while self.app.pending.is_some() {
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(5));
            self.frame(vec![]);
        }
    }
    fn tab(&self) -> &Tab {
        &self.app.tabs[self.app.active]
    }
}

#[test]
fn create_first_table_without_sql_preserves_the_edited_script() {
    let temp = tempfile::tempdir().unwrap();
    for lang in [Lang::En, Lang::De] {
        let mut h = Harness::new();
        h.app.set_language(lang);
        let path = temp.path().join(format!("{lang:?}.oxdb"));
        assert!(h.app.begin_open(path.clone(), Some(Storage::Paged)));
        h.wait_job();
        assert_eq!(h.app.path.as_ref(), Some(&path));
        h.app.tabs[0].text = "SELECT 42".to_owned();
        h.app.tabs[0].dirty = true;
        let create = lang.text("Create table", "Tabelle erstellen");
        h.click_label(create);
        assert!(h.app.guide.is_some());
        for (w, height) in [(880., 590.), (1320., 850.)] {
            h.labels_at(w, height);
            let labels = h.labels_at(w, height);
            for name in [
                lang.text("Primary key", "Primärschlüssel"),
                lang.text("Open as SQL", "Als SQL öffnen"),
                create,
            ] {
                let area = labels
                    .iter()
                    .rev()
                    .find(|(t, _)| t == name)
                    .unwrap_or_else(|| panic!("Missing {name}"))
                    .1;
                assert!(
                    rect(0., 0., w, height).contains_rect(area),
                    "{name} outside the window at {area:?}"
                );
            }
        }
        h.click_label(create);
        h.wait_job();
        assert!(h.app.guide.is_none());
        h.wait();
        assert_eq!(h.app.tabs[0].text, "SELECT 42");
        assert!(h.app.tabs[0].dirty);
        assert_eq!(h.app.schema.tables.len(), 1);
        let t = &h.app.schema.tables[0];
        assert_eq!(t.name, lang.text("projects", "projekte"));
        assert!(t.columns[0].primary && !t.columns[0].nullable);
        assert_eq!(t.rows, 0);
        assert_eq!(h.tab().title, t.name);
    }
}

#[test]
fn shortcuts_and_new_dialog_reach_the_guided_actions() {
    let mut h = Harness::new();
    for lang in [Lang::En, Lang::De] {
        h.app.set_language(lang);
        let keys = Modifiers::COMMAND | Modifiers::SHIFT;
        h.key(keys, Key::T);
        assert!(h.app.guide.is_some());
        h.click_label(lang.text("Open as SQL", "Als SQL öffnen"));
        assert!(h.tab().dirty && h.tab().text.starts_with("CREATE TABLE"));
        assert!(h.tab().result.is_none());
        h.key(keys, Key::M);
        assert!(h.app.migration.is_some());
        h.key(Modifiers::NONE, Key::Escape);
        assert!(h.app.migration.is_none());
        h.key(Modifiers::COMMAND, Key::N);
        h.click_label(lang.text("Migrate…", "Migrieren…"));
        assert!(h.app.migration.is_some() && h.app.new_storage.is_none());
        h.click_label(lang.text("Cancel", "Abbrechen"));
        assert!(h.app.migration.is_none());
    }
}

#[test]
fn preview_rolls_back_without_creating_a_runnable_history_item() {
    let mut h = Harness::new();
    for lang in [Lang::En, Lang::De] {
        h.app.set_language(lang);
        h.key(Modifiers::COMMAND, Key::T);
        h.frame(vec![Event::Text("DELETE FROM kunden".into())]);
        let before = h.app.log.len();
        h.click(500., 324.);
        h.wait();
        assert!(h.tab().preview);
        assert!(h.tab().result.as_ref().unwrap().is_ok());
        assert_eq!(h.app.log.len(), before);
        assert_eq!(
            h.app.db.execute("SELECT * FROM kunden").unwrap().rows.len(),
            24
        );
    }
}

#[test]
fn keyboard_table_search_and_result_filter() {
    let mut h = Harness::new();
    h.key(Modifiers::COMMAND, Key::B);
    h.key(Modifiers::COMMAND, Key::K);
    assert!(h.app.sidebar);
    h.frame(vec![Event::Text("KuN".into())]);
    assert_eq!(h.app.search, "KuN");
    h.key(Modifiers::NONE, Key::Enter);
    h.wait();
    assert_eq!(h.tab().title, "kunden");
    assert_eq!(h.tab().order.len(), 24);
    h.key(Modifiers::COMMAND, Key::F);
    h.frame(vec![Event::Text("Hamburg".into())]);
    assert_eq!(h.tab().order.len(), 3);
    h.key(Modifiers::NONE, Key::Escape);
    assert!(!h.tab().searching);
    assert_eq!(h.tab().order.len(), 24);
    h.key(Modifiers::COMMAND, Key::K);
    h.key(Modifiers::NONE, Key::Escape);
    assert!(h.app.search.is_empty());
    h.key(Modifiers::NONE, Key::F6);
    assert!(h.app.full);
    h.key(Modifiers::COMMAND, Key::E);
    assert!(!h.app.full);
    assert!(h.ctx.memory(|m| m.has_focus(Id::new(("code", h.tab().id)))));
    h.key(Modifiers::COMMAND, Key::W);
    assert_eq!(h.app.tabs.len(), 2);
}

#[test]
fn failed_save_preserves_unsaved_sql_and_empty_selection_never_runs_a_script() {
    let dir = tempfile::tempdir().unwrap();
    let mut tab = Tab::new(1, "Draft", "DELETE FROM orders");
    tab.dirty = true;
    tab.selection = Some(" \n ".into());
    assert!(tab.runnable().is_empty());
    assert!(
        tab.save_to(&dir.path().join("draft.oxdb"), Lang::En)
            .is_err()
    );
    assert!(tab.dirty);
    let path = dir.path().join("draft.sql");
    tab.save_to(&path, Lang::De).unwrap();
    assert!(!tab.dirty);
    assert_eq!(std::fs::read_to_string(path).unwrap(), tab.text);
}

#[test]
fn selection_indicator_fits_both_window_sizes_and_languages() {
    let mut h = Harness::new();
    for (width, height) in [(880., 590.), (1320., 850.)] {
        for lang in [Lang::En, Lang::De] {
            h.app.set_language(lang);
            h.key(Modifiers::COMMAND, Key::E);
            h.key(Modifiers::COMMAND, Key::A);
            assert!(h.tab().selection.is_some());
            let input = RawInput {
                screen_rect: Some(rect(0., 0., width, height)),
                ..Default::default()
            };
            let labels: Vec<_> = h
                .ctx
                .run(input, |ctx| h.app.show(ctx))
                .shapes
                .into_iter()
                .filter_map(|s| {
                    if let Shape::Text(t) = s.shape {
                        Some((
                            t.galley.text().to_owned(),
                            Rect::from_min_size(t.pos, t.galley.size()).intersect(s.clip_rect),
                        ))
                    } else {
                        None
                    }
                })
                .collect();
            let (indicator, area) = labels
                .iter()
                .find(|(t, _)| t.ends_with(lang.text(" selected", " markiert")))
                .expect("selection count");
            assert!(area.width() > 40.);
            for (t, r) in &labels {
                assert!(t == indicator || !area.intersects(*r), "Collision with {t}");
            }
        }
    }
}

#[test]
fn storage_chooser_defaults_to_paged_and_cancel_keeps_the_editor() {
    for lang in [Lang::En, Lang::De] {
        let mut h = Harness::new();
        h.app.set_language(lang);
        h.key(Modifiers::COMMAND, Key::T);
        h.frame(vec![Event::Text("SELECT 123".to_owned())]);
        let count = h.app.tabs.len();
        h.click(1180., 30.);
        assert_eq!(h.app.new_storage, Some(Storage::Paged));
        h.key(Modifiers::COMMAND, Key::T);
        assert_eq!(h.app.tabs.len(), count);
        for (w, height) in [(880., 590.), (1320., 850.)] {
            h.labels_at(w, height);
            let labels = h.labels_at(w, height);
            let find = |name: &str| {
                let area = labels
                    .iter()
                    .find(|(t, _)| t == name)
                    .unwrap_or_else(|| panic!("Missing {name}"))
                    .1;
                assert!(
                    rect(0., 0., w, height).contains_rect(area),
                    "{name} outside the window at {area:?}"
                );
                area
            };
            let paged = find("Paged");
            let classic = find("Classic v1");
            let cancel = find(lang.text("Cancel", "Abbrechen"));
            let choose = find(lang.text("Choose file…", "Datei wählen…"));
            let badge = find(lang.text("Recommended", "Empfohlen"));
            assert!(paged.right() < badge.left() && paged.bottom() < classic.top());
            assert!(classic.bottom() < choose.top() && cancel.right() < choose.left());
            assert!(labels.iter().any(|(t, _)| t.contains("16 MiB")));
            if w > 1000. {
                h.click(classic.center().x, classic.center().y);
                assert_eq!(h.app.new_storage, Some(Storage::Classic));
                h.click(cancel.center().x, cancel.center().y);
            }
        }
        assert!(h.app.new_storage.is_none());
        assert_eq!(h.app.tabs.len(), count);
        assert_eq!(h.tab().text, "SELECT 123");
        assert!(h.tab().dirty);
        assert!(h.app.storage().is_none());
        h.click(1180., 30.);
        assert_eq!(h.app.new_storage, Some(Storage::Paged));
        h.key(Modifiers::NONE, Key::Escape);
        assert!(h.app.new_storage.is_none());
    }
}

#[test]
fn status_tracks_the_opened_format_even_during_notifications() {
    let temp = tempfile::tempdir().unwrap();
    let mut h = Harness::new();
    let paged = temp.path().join("paged.oxdb");
    let classic = temp.path().join("classic.oxdb");
    for (path, mode, create) in [
        (&paged, Storage::Paged, true),
        (&classic, Storage::Classic, true),
        (&paged, Storage::Paged, false),
        (&classic, Storage::Classic, false),
    ] {
        h.app
            .switch_to(path.clone(), create.then_some(mode))
            .unwrap();
        assert_eq!(h.app.storage(), Some(mode));
        assert_eq!(
            h.app.db.cache_bytes(),
            (mode == Storage::Paged).then_some(16 * 1024 * 1024)
        );
        for lang in [Lang::En, Lang::De] {
            h.app.set_language(lang);
            h.app.notify(lang.text(
                "Wait for the query to finish.",
                "Bitte das Ende der Abfrage abwarten.",
            ));
            let labels = h.labels_at(880., 590.);
            let status = format!("{}  ·  {}", lang.text("Local", "Lokal"), mode.name());
            let mode_rect = labels.iter().find(|(t, _)| t == &status).unwrap().1;
            assert!(mode_rect.top() > 560. && mode_rect.right() <= 161.);
            for (text, area) in labels {
                assert!(
                    text == status || !mode_rect.intersects(area),
                    "{status} overlaps {text}"
                );
            }
        }
    }
}

#[test]
fn create_is_exclusive_and_starts_with_an_unexecuted_template() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Atelier.oxdb");
    let occupied = temp.path().join("Existing.oxdb");
    std::fs::write(&occupied, b"sentinel").unwrap();
    let mut h = Harness::new();
    for mode in [Storage::Classic, Storage::Paged] {
        assert!(h.app.switch_to(occupied.clone(), Some(mode)).is_err());
    }
    assert_eq!(std::fs::read(occupied).unwrap(), b"sentinel");
    assert_eq!(h.tab().order.len(), 50);
    assert!(h.app.switch_to(path.clone(), None).is_err());
    assert!(!path.exists());
    h.app
        .switch_to(path.clone(), Some(Storage::default()))
        .unwrap();
    assert_eq!(h.app.storage(), Some(Storage::Paged));
    assert_eq!(h.app.path.as_ref(), Some(&path));
    assert!(!h.app.sample);
    assert!(h.app.schema.tables.is_empty());
    assert!(h.app.log.is_empty());
    assert!(h.tab().result.is_none());
    assert_eq!(h.tab().text, h.app.lang.text(TEMPLATE, TEMPLATE_DE));
    drop(h);

    // Even if this path is later used as the default sample, leave it empty.
    let db = Studio::open(&path, true).unwrap();
    assert!(db.schema().unwrap().tables.is_empty());
    drop(db);
    let mut h = Harness::new();
    h.app.switch_to(path.clone(), None).unwrap();
    assert_eq!(h.app.storage(), Some(Storage::Paged));
    let sql = h.tab().text.clone();
    let batch = SqlBatch::parse(&sql);
    let preview = Finished::execute(&h.app.db, sql, batch, Duration::ZERO, true);
    assert!(preview.result.is_ok(), "{:?}", preview.result);
    assert!(h.app.db.schema().unwrap().tables.is_empty());
    h.key(Modifiers::COMMAND, Key::Enter);
    h.wait();
    assert_eq!(h.app.schema.tables.len(), 1);
    let backup = temp.path().join("backup.oxdb");
    h.app.db.snapshot(&backup).unwrap();
    let copy = Database::open_existing(backup).unwrap();
    assert_eq!(copy.schema().unwrap().tables[0].rows, 1);
    drop(h);
    assert_eq!(
        Database::open_existing(path)
            .unwrap()
            .schema()
            .unwrap()
            .tables[0]
            .rows,
        1
    );
}

#[test]
fn release_is_visible_in_both_languages_at_minimum_size() {
    assert!(window_title().contains(RELEASE));
    assert!(RELEASE.contains("Pre-Preview"));
    let mut h = Harness::new();
    for lang in [Lang::En, Lang::De] {
        h.app.set_language(lang);
        h.app.notify(lang.text(
            "Wait for the query to finish.",
            "Bitte das Ende der Abfrage abwarten.",
        ));
        let render = |h: &mut Harness| {
            let input = RawInput {
                screen_rect: Some(rect(0., 0., 880., 590.)),
                ..Default::default()
            };
            h.ctx
                .run(input, |ctx| h.app.show(ctx))
                .shapes
                .into_iter()
                .filter_map(|s| {
                    if let Shape::Text(t) = s.shape {
                        Some((
                            t.galley.text().to_owned(),
                            Rect::from_min_size(t.pos, t.galley.size()).intersect(s.clip_rect),
                        ))
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
        };
        let text = render(&mut h);
        let (_, area) = text.iter().find(|(t, _)| t.contains(RELEASE)).unwrap();
        assert!(
            area.width() > 100.
                && area.top() >= 561.
                && area.bottom() <= 590.
                && area.right() <= 880.
        );
        for (t, r) in &text {
            assert!(
                t.contains(RELEASE) || !area.intersects(*r),
                "Overlap with {t:?} at {r:?}, version at {area:?}"
            );
        }
        h.app.help = true;
        render(&mut h);
        let help = render(&mut h);
        assert!(help.iter().any(|(t, _)| t.contains(RELEASE)
            && t.contains(lang.text("Local SQL database", "Lokale SQL-Datenbank"))));
        h.app.help = false;
    }
}

#[test]
fn language_switch_preserves_sql_and_user_titles() {
    let mut h = Harness::new();
    h.click(813., 30.);
    assert_eq!(h.app.lang, Lang::En);
    assert_eq!(h.tab().title, "Orders");
    let initial_sql = h.tab().text.clone();
    h.app.add("Orders", "SELECT * FROM kunden;");
    h.frame(vec![]);
    h.click(849., 30.);
    assert_eq!(h.app.lang, Lang::De);
    assert_eq!(h.app.tabs[0].title, "Bestellungen");
    assert_eq!(h.app.tabs[0].text, initial_sql);
    assert_eq!(h.tab().title, "Orders");
    h.key(Modifiers::COMMAND, Key::T);
    h.frame(vec![Event::Text("SELECT * FROM kunden".into())]);
    assert_eq!(h.tab().title, "Abfrage");
    h.click(813., 30.);
    assert_eq!(h.tab().title, "Query");
    assert!(h.tab().dirty);
    assert_eq!(h.tab().text, "SELECT * FROM kunden");
    assert_eq!(h.app.tabs[0].order.len(), 50);
    assert_eq!(h.app.lang.rows(1), "1 row");
    assert_eq!(Lang::De.rows(2), "2 Zeilen");
}

#[test]
fn sql_completion() {
    let mut h = Harness::new();
    h.key(Modifiers::COMMAND, Key::T);
    for (input, expected) in [("Sel", "SELECT"), (" * FROM ku", "SELECT * FROM kunden")] {
        h.frame(vec![Event::Text(input.into())]);
        h.key(Modifiers::COMMAND, Key::Space);
        assert!(h.tab().completion.open);
        h.key(Modifiers::NONE, Key::Enter);
        assert_eq!(h.tab().text, expected);
    }
    h.key(Modifiers::COMMAND, Key::Enter);
    h.wait();
    assert_eq!(h.tab().order.len(), 24);
}

#[test]
fn editor_keyboard_and_errors() {
    let mut h = Harness::new();
    h.key(Modifiers::COMMAND, Key::T);
    assert_eq!(h.app.tabs.len(), 3);
    h.frame(vec![Event::Text("SELECT * FROM kunden;".into())]);
    assert!(h.tab().dirty);
    h.key(Modifiers::COMMAND, Key::Enter);
    h.wait();
    assert_eq!(h.tab().order.len(), 24);
    h.key(Modifiers::COMMAND, Key::T);
    h.frame(vec![Event::Text("SELECT missing FROM kunden".into())]);
    h.click(315., 322.);
    h.wait();
    assert!(h.tab().result.as_ref().unwrap().is_err());
    h.key(Modifiers::COMMAND, Key::B);
    assert!(!h.app.sidebar);
}

#[test]
fn navigation_sorting_filtering_and_history() {
    let mut h = Harness::new();
    assert_eq!(h.tab().order.len(), 50);
    h.click(544., 80.);
    assert!(h.tab().view == View::Chart);
    assert_eq!(h.tab().order.len(), 10);
    h.click(353., 79.);
    h.click(376., 419.);
    assert_eq!(h.tab().sort, Some((0, false)));
    assert_eq!(h.tab().order[0], 49);
    h.click(1141., 375.);
    assert!(h.tab().searching);
    h.frame(vec![Event::Text("hambURG".into())]);
    assert!(h.tab().order.len() < 50 && !h.tab().order.is_empty());
    h.click(555., 376.);
    assert!(h.tab().view == View::Plan);
    h.click(661., 376.);
    assert!(h.tab().view == View::History);
    h.click(415., 421.);
    assert_eq!(h.app.tabs.len(), 3);
    h.click(104., 413.);
    h.wait();
    assert_eq!(h.tab().title, "kunden");
    assert_eq!(h.tab().order.len(), 24);
}

#[test]
fn starter_and_demo_queries_are_executable() {
    let db = Database::memory();
    assert_eq!(db.execute(TEMPLATE).unwrap().rows.len(), 1);
    db.execute(SAMPLE).unwrap();
    let orders = db.execute(ORDERS).unwrap();
    assert_eq!(orders.rows.len(), 50);
    assert_eq!(db.execute(REVENUE).unwrap().rows.len(), 10);
    assert!(
        db.execute(&format!("EXPLAIN {ORDERS}"))
            .unwrap()
            .plan
            .contains("Index Join")
    );
    let q = QueryResult {
        columns: vec!["id".into(), "name".into()],
        rows: vec![
            vec![Value::Int(1), Value::Text("a,\"b\"\nc".into())],
            vec![Value::Int(2), Value::Null],
        ],
        ..Default::default()
    };
    assert_eq!(
        results::delimited(&q, &[1, 0], ','),
        "id,name\r\n2,\r\n1,\"a,\"\"b\"\"\nc\"\r\n"
    );
}
