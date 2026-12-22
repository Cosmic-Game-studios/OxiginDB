//! Scalar extrema can use different indexes without a filter. With WHERE,
//! one exact span must describe every row contributing to every endpoint.
use super::*;

const PLAN: &str = "Paged Index Extrema";

pub(super) fn select(
    tx: &Tx<'_>,
    name: &str,
    scan: &Scan<'_>,
    out: &Output,
    q: &Select,
    explain: bool,
) -> Db<Option<QueryResult>> {
    if q.join.is_some() || !out.grouped || !out.groups.is_empty() {
        return Ok(None);
    }
    let mut first = None;
    let mut count = false;
    for field in &out.fields {
        match (field.agg, field.col) {
            (Some(Agg::Min | Agg::Max), Some(i)) if scan.table.indexed(i) => {
                if *first.get_or_insert(i) != i && scan.predicate.is_some() {
                    return Ok(None);
                }
            }
            (Some(Agg::Count), _) => count = true,
            _ => return Ok(None),
        }
    }
    let Some(col) = first else { return Ok(None) };
    let span = ordered::Span::new(scan, col);
    if !span.exact {
        return Ok(None);
    }
    let filtered = scan.predicate.is_some();
    if filtered
        && out.fields.iter().any(|f| {
            f.col
                .is_some_and(|i| i != col && scan.table.columns[i].nullable)
        })
    {
        return Ok(None);
    }

    let mut result = QueryResult {
        plan: PLAN.into(),
        ..Default::default()
    };
    if explain {
        result.columns = vec!["Step".into(), "Operation".into(), "Details".into()];
        let detail = if filtered {
            format!("{name}.{} · exact bounds", scan.table.columns[col].name)
        } else {
            format!("{name} · non-null endpoints")
        };
        result.rows.push(vec![
            Value::Int(1),
            Value::Text(PLAN.into()),
            Value::Text(detail),
        ]);
        return Ok(Some(result));
    }
    result.columns = out.names.clone();
    if q.limit == Some(0) || q.offset != 0 {
        return Ok(Some(result));
    }

    let null_only = matches!(span.hi, Bound::Included(Value::Null));
    let empty = span.empty || null_only;
    let nonnull = Bound::Excluded(Value::Null);
    let lo = if span.lo == Bound::Unbounded {
        &nonnull
    } else {
        &span.lo
    };
    let range = tx.bounds(name, col, lo, &span.hi)?;
    // A range COUNT may touch all matching postings, but only once, and
    // never fetches table rows. Full and NULL-only counts use the catalog.
    let matched = if !filtered || !count || span.empty {
        0
    } else if null_only {
        tx.total(name, None)?.0 - tx.total(name, Some(col))?.0
    } else if *lo == nonnull && span.hi == Bound::Unbounded {
        tx.total(name, Some(col))?.0
    } else {
        tx.index_count(&range)?
    };

    let mut row = Row::with_capacity(out.fields.len());
    let mut used = 0;
    charge(&mut used, bytes(&row))?;
    for f in &out.fields {
        let value = match (f.agg, f.col) {
            (Some(Agg::Count), c) => Value::Int(if !filtered {
                tx.total(name, c)?.0
            } else if null_only && c == Some(col) {
                0
            } else {
                matched
            }),
            (Some(Agg::Min | Agg::Max), Some(i)) => {
                let high = f.agg == Some(Agg::Max);
                let reserve = |n| charge(&mut used, n);
                if empty {
                    Value::Null
                } else if i == col {
                    tx.edge(name, i, &range, high, reserve)?
                } else {
                    let other = tx.bounds(name, i, &nonnull, &Bound::Unbounded)?;
                    tx.edge(name, i, &other, high, reserve)?
                }
            }
            _ => unreachable!("checked above"),
        };
        row.push(value);
    }
    row.truncate(out.names.len());
    result.rows.push(row);
    Ok(Some(result))
}
