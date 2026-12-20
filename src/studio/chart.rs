//! A chart of the current table view. Sorting and filtering stay in the grid.
use super::Lang;
use super::style::*;
use eframe::egui::*;
use oxigindb::{QueryResult, Value};

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Int(n) => Some(*n as f64),
        Value::Real(x) if x.is_finite() => Some(x.0),
        _ => None,
    }
}

fn decimal(v: f64, euros: bool, lang: Lang) -> String {
    let text = if v.abs() >= 1e8 || (v != 0. && v.abs() < 0.001) {
        format!("{v:.3e}")
    } else if euros {
        format!("{v:.2}")
    } else {
        format!("{v:.4}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    };
    let text = lang.number(text);
    if euros { format!("{text} €") } else { text }
}

fn caption(v: &Value) -> String {
    match v {
        Value::Text(s) => s
            .chars()
            .take(512)
            .collect::<String>()
            .replace(['\n', '\r'], " "),
        _ => v.to_string(),
    }
}

fn choose(
    ui: &mut Ui,
    area: Rect,
    title: &str,
    index: &mut usize,
    names: &[String],
    choices: impl Iterator<Item = usize>,
    lang: Lang,
) {
    let mut bar = child(ui, area, title);
    bar.spacing_mut().button_padding = vec2(10., 5.);
    bar.spacing_mut().interact_size.y = 28.;
    ComboBox::from_id_salt(title)
        .width(area.width() - 2.)
        .selected_text(&names[*index])
        .truncate()
        .icon(|ui, r, style, _| {
            icon(
                ui,
                r.center().x,
                r.center().y,
                Icon::Down,
                style.fg_stroke.color,
            )
        })
        .show_ui(&mut bar, |ui| {
            for col in choices {
                ui.selectable_value(index, col, &names[col]);
            }
        })
        .response
        .on_hover_text(if lang == Lang::En {
            format!("Choose {}", title.to_lowercase())
        } else {
            format!("{title} wählen")
        });
}

// Keep coordinates finite even when the data includes both -f64::MAX and f64::MAX.
// The domain always includes the origin, with grid lines on readable multiples.
struct Scale {
    unit: f64,
    start: i32,
    stop: i32,
}

impl Scale {
    fn new(min: f64, max: f64, width: f32, integers: bool) -> Self {
        let target = (width / 90.).floor().clamp(2., 8.) as f64;
        let raw = max / target - min / target;
        let unit = if (min == 0. && max == 0.) || (integers && raw < 1.) {
            1.
        } else if raw == 0. {
            min.abs().max(max)
        } else {
            let base = 10f64.powf(raw.log10().floor());
            [1., 2., 2.5, 5., 10.]
                .into_iter()
                .map(|n| n * base)
                .find(|v| v.is_finite() && *v >= raw)
                .unwrap_or(raw)
        };
        let start = (min / unit).floor() as i32;
        let stop = ((max / unit).ceil() as i32).max(start + 1);
        Self { unit, start, stop }
    }

    fn x(&self, bounds: Rect, tick: f64) -> f32 {
        let t = (tick - self.start as f64) / (self.stop - self.start) as f64;
        bounds.left() + t as f32 * bounds.width()
    }
}

pub fn show(
    ui: &mut Ui,
    r: Rect,
    result: &QueryResult,
    order: &[usize],
    axes: &mut Option<(usize, usize)>,
    lang: Lang,
) {
    let ui = &mut child(ui, r, "chart");
    if order.is_empty() || result.columns.is_empty() {
        middle(
            ui,
            r,
            lang.text("No rows to chart", "Keine Zeilen für das Diagramm"),
            font(15.),
            MUTED,
        );
        return;
    }
    let names = &result.columns;
    let mut text = None;
    let mut numbers = Vec::new();
    for (col, _) in names.iter().enumerate() {
        let kind = order
            .iter()
            .map(|i| &result.rows[*i][col])
            .find(|v| !matches!(v, Value::Null));
        match kind {
            Some(Value::Text(_)) if text.is_none() => text = Some(col),
            Some(v) if number(v).is_some() => numbers.push(col),
            _ => {}
        }
    }
    let Some(&last) = numbers.last() else {
        icon(ui, r.center().x, r.center().y - 16., Icon::Chart, DIM);
        middle(
            ui,
            r.translate(vec2(0., 11.)),
            lang.text(
                "Include at least one numeric column in the query.",
                "Die Abfrage muss mindestens eine Zahl liefern.",
            ),
            font(14.),
            MUTED,
        );
        return;
    };
    if r.height() < 104. || r.width() < 320. {
        middle(
            ui,
            r,
            lang.text(
                "Expand results to see the chart",
                "Ergebnisbereich vergrößern",
            ),
            font(14.),
            MUTED,
        );
        return;
    }
    let (category, metric) = axes.get_or_insert((text.unwrap_or(0), last));
    if *category >= names.len() {
        *category = text.unwrap_or(0);
    }
    if !numbers.contains(metric) {
        *metric = last;
    }

    let inner = r.shrink2(vec2(18., 0.));
    let y = inner.top() + 11.;
    let content_h = inner.height() - 88.;
    let count = ((content_h / 25.).floor() as usize)
        .clamp(1, 10)
        .min(order.len());
    let note = if count == order.len() {
        lang.rows(count)
    } else {
        format!("1–{count} {} {}", lang.text("of", "von"), order.len())
    };
    end(ui, inner.right(), y + 14., note, font(13.), MUTED);
    let room = inner.width() - 128.;
    let wide = room >= 345.;
    let width = ((room - if wide { 135. } else { 12. }) * 0.5).min(188.);
    let mut x = inner.left();
    if wide {
        label(
            ui,
            x,
            y + 14.,
            lang.text("Category", "Kategorie"),
            font(13.),
            MUTED,
        );
        x += 68.;
    }
    choose(
        ui,
        rect(x, y, width, 32.),
        lang.text("Category", "Kategorie"),
        category,
        names,
        0..names.len(),
        lang,
    );
    x += width + 12.;
    if wide {
        label(ui, x, y + 14., lang.text("Value", "Wert"), font(13.), MUTED);
        x += 40.;
    }
    choose(
        ui,
        rect(x, y, width, 32.),
        lang.text("Value", "Wert"),
        metric,
        names,
        numbers.into_iter(),
        lang,
    );
    line(ui, r.left(), r.top() + 49., r.width(), 0.);

    let rows = &order[..count];
    let values = rows.iter().map(|i| &result.rows[*i][*metric]);
    let integers = values.clone().all(|v| !matches!(v, Value::Real(_)));
    let (min, max) = values
        .filter_map(number)
        .fold((0f64, 0f64), |(lo, hi), n| (lo.min(n), hi.max(n)));
    let euro = names[*metric].to_lowercase().ends_with("_eur");
    let step = (content_h / count as f32).min(54.);
    let name_width = (inner.width() * 0.22).min(210.);
    let plot = rect(
        inner.left() + name_width,
        inner.top() + 58.,
        inner.width() - name_width - 130.,
        step * count as f32,
    );
    let scale = Scale::new(min, max, plot.width(), integers);
    let origin = scale.x(plot, 0.);
    let p = ui.painter();
    let mut previous = f32::NEG_INFINITY;
    for tick in scale.start..=scale.stop {
        let x = scale.x(plot, tick as f64);
        let value = tick as f64 * scale.unit;
        p.vline(
            x,
            plot.y_range(),
            Stroke::new(1.0_f32, if tick == 0 { BORDER } else { LINE }),
        );
        if value.is_finite()
            && (x - previous > 76. || tick == 0)
            && (tick == 0 || (x - origin).abs() > 76.)
        {
            p.text(
                pos2(x, plot.bottom() + 14.),
                Align2::CENTER_CENTER,
                decimal(value, false, lang),
                mono(12.),
                DIM,
            );
            previous = x;
        }
    }
    for (row, &i) in rows.iter().enumerate() {
        let data = &result.rows[i];
        let cell = &data[*metric];
        let area = rect(
            inner.left(),
            plot.top() + row as f32 * step,
            inner.width(),
            step,
        );
        let y = area.center().y;
        let response = ui.interact(area, ui.id().with(("row", row)), Sense::hover());
        let hovered = response.hovered();
        if hovered {
            p.rect_filled(
                area.expand2(vec2(7., 0.)),
                5.,
                Color32::from_white_alpha(12),
            );
        }
        let name = caption(&data[*category]);
        ellipsis(
            ui,
            rect(area.left(), area.top(), name_width - 20., step),
            &name,
            font(14.),
            if hovered { Color32::WHITE } else { FG },
        );
        if let Some(value) = number(cell) {
            let x = scale.x(plot, value / scale.unit);
            let h = (step * 0.52).min(19.);
            let color = if value < 0. { RED } else { ACC };
            if value != 0. {
                let bar = rect(x.min(origin), y - h * 0.5, (x - origin).abs().max(1.), h);
                let radius = if value < 0. {
                    CornerRadius {
                        nw: 4,
                        sw: 4,
                        ne: 0,
                        se: 0,
                    }
                } else {
                    CornerRadius {
                        nw: 0,
                        sw: 0,
                        ne: 4,
                        se: 4,
                    }
                };
                p.rect_filled(
                    bar,
                    radius,
                    if hovered {
                        color
                    } else {
                        color.gamma_multiply(0.85)
                    },
                );
            } else {
                p.circle_filled(pos2(origin, y), 2.5, MUTED);
            }
            end(
                ui,
                inner.right(),
                y,
                decimal(value, euro, lang),
                mono(13.5),
                if hovered || value < 0. { color } else { FG },
            );
        } else {
            end(ui, inner.right(), y, "NULL", mono(13.5), DIM);
        }
        response.on_hover_ui(|ui| {
            ui.set_max_width(320.);
            ui.label(RichText::new(name).font(bold(14.)));
            ui.label(format!("{}   {}", names[*metric], caption(cell)));
            ui.label(
                RichText::new(format!(
                    "{} {}",
                    lang.text("Result row", "Ergebniszeile"),
                    i + 1
                ))
                .color(MUTED),
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_and_extreme_ranges_fit_the_plot() {
        let plot = rect(40., 10., 480., 200.);
        for (min, max) in [
            (0., 0.),
            (-73., 0.),
            (-2., 5.),
            (0., f64::from_bits(1)),
            (-f64::MAX, f64::MAX),
        ] {
            let scale = Scale::new(min, max, plot.width(), false);
            assert!(scale.unit > 0. && scale.unit.is_finite());
            assert!(scale.start <= 0 && scale.stop >= 0);
            for value in [min, 0., max] {
                let x = scale.x(plot, value / scale.unit);
                assert!(x >= plot.left() && x <= plot.right());
            }
        }
    }
}
