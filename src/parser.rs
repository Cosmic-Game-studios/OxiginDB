//! A single-token lookahead keeps large INSERT batches from allocating a second
//! copy of the input in a token vector. Positions are UTF-8 byte offsets.

use crate::model::*;

type Parsed<T> = Result<T, String>;

// Keep parser recursion bounded independently from the depth of the AST.
// The WAL also needs room for the surrounding statement and JSON wrappers.
const MAX_CONDITION_DEPTH: u8 = 32;
const MAX_LOGICAL_OPERATORS: usize = 48;

/// Parse complete statements before any of the batch is executed.
pub fn parse(sql: &str) -> Parsed<Vec<Statement>> {
    parse_batch(sql, None)
}

/// Record parameter positions in SQL literal order, independently of their
/// placeholder values. An ordinary SQL NULL must never become a parameter.
pub(crate) fn parse_prepared(sql: &str) -> Parsed<(Statement, Vec<usize>)> {
    let mut positions = Vec::new();
    let mut statements = parse_batch(sql, Some(&mut positions))?;
    let statement = statements
        .pop()
        .ok_or("prepare requires exactly one SQL statement.")?;
    if matches!(
        statement,
        Statement::Begin | Statement::Commit | Statement::Rollback
    ) {
        return Err("Transaction control statements cannot be prepared individually.".into());
    }
    Ok((statement, positions))
}

fn parse_batch(sql: &str, positions: Option<&mut Vec<usize>>) -> Parsed<Vec<Statement>> {
    let mut p = Parser {
        sql,
        start: 0,
        token: "",
        positions,
        ordinal: 0,
    };
    p.bump()?;
    let mut statements = Vec::new();
    while !p.token.is_empty() {
        if p.eat(";")? {
            continue;
        }
        if p.positions.is_some() && !statements.is_empty() {
            return Err(p.error(
                "prepare requires exactly one SQL statement. Prepare each statement separately",
            ));
        }
        statements.push(p.statement()?);
        if !p.token.is_empty() && !p.eat(";")? {
            return Err(p.error(format!(
                "Unexpected {}. Expected a semicolon or the end of the statement",
                p.found()
            )));
        }
    }
    Ok(statements)
}

struct Parser<'s> {
    sql: &'s str,
    start: usize,
    token: &'s str,
    positions: Option<&'s mut Vec<usize>>,
    ordinal: usize,
}

fn word_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn number_len(input: &[u8]) -> usize {
    let mut i = 0;
    while input.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    if input.get(i) == Some(&b'.') {
        i += 1;
        while input.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    if matches!(input.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(input.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        while input.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    i
}

fn unquote(token: &str) -> String {
    let raw = &token[1..token.len() - 1];
    match token.as_bytes()[0] {
        b'\'' => raw.replace("''", "'"),
        b'"' => raw.replace("\"\"", "\""),
        _ => raw.replace("``", "`"),
    }
}

impl<'s> Parser<'s> {
    fn error(&self, message: impl std::fmt::Display) -> String {
        self.error_at(self.start, message)
    }

    fn error_at(&self, offset: usize, message: impl std::fmt::Display) -> String {
        let prefix = &self.sql[..offset];
        let mut line = 1;
        let mut line_start = 0;
        for (i, newline) in prefix.match_indices(['\r', '\n']) {
            // Treat CRLF as one line break while accepting standalone CR or LF.
            if newline != "\n" || i == 0 || prefix.as_bytes()[i - 1] != b'\r' {
                line += 1;
            }
            line_start = i + 1;
        }
        let col = prefix[line_start..].chars().count() + 1;
        format!("Line {line}, column {col}: {message}")
    }

    // Keep diagnostics short and avoid echoing the contents of text literals.
    fn found(&self) -> String {
        match self.token.chars().next() {
            None => "end of input".into(),
            Some('\'') => "a text literal".into(),
            Some('"' | '`') => "a quoted identifier".into(),
            Some(_) => {
                let mut chars = self.token.chars();
                let mut snippet: String = chars.by_ref().take(32).collect();
                if chars.next().is_some() {
                    snippet.push('…');
                }
                format!("'{}'", snippet.escape_debug())
            }
        }
    }

    fn bump(&mut self) -> Parsed<()> {
        self.start += self.token.len();
        let tail = loop {
            let rest = self.sql[self.start..].trim_start();
            self.start = self.sql.len() - rest.len();
            if rest.starts_with("--") {
                self.start += rest.find(['\n', '\r']).unwrap_or(rest.len());
            } else if let Some(comment) = rest.strip_prefix("/*") {
                let end = comment
                    .find("*/")
                    .ok_or_else(|| self.error("Unterminated block comment"))?;
                if let Some(inner) = comment[..end].find("/*") {
                    return Err(self.error_at(
                        self.start + 2 + inner,
                        "Nested block comments are not supported",
                    ));
                }
                self.start += end + 4;
            } else {
                break rest;
            }
        };
        let Some(first) = tail.chars().next() else {
            self.token = "";
            return Ok(());
        };
        let n = if word_start(first) {
            tail.find(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
                .unwrap_or(tail.len())
        } else if first.is_ascii_digit()
            || (first == '.' && tail.as_bytes().get(1).is_some_and(u8::is_ascii_digit))
        {
            number_len(tail.as_bytes())
        } else if matches!(first, '\'' | '"' | '`') {
            let mut end = 1;
            loop {
                end += tail[end..]
                    .find(first)
                    .ok_or_else(|| self.error("Missing closing quote"))?
                    + 1;
                if tail.as_bytes().get(end) != Some(&(first as u8)) {
                    break end;
                }
                end += 1;
            }
        } else if matches!(tail.get(..2), Some("<=" | ">=" | "!=" | "<>")) {
            2
        } else {
            first.len_utf8()
        };
        self.token = &tail[..n];
        Ok(())
    }

    fn at(&self, text: &str) -> bool {
        self.token.eq_ignore_ascii_case(text)
    }

    fn eat(&mut self, text: &str) -> Parsed<bool> {
        let yes = self.at(text);
        if yes {
            self.bump()?;
        }
        Ok(yes)
    }

    fn expect(&mut self, text: &str) -> Parsed<()> {
        if self.eat(text)? {
            Ok(())
        } else {
            Err(self.error(format!("Expected '{text}', found {}", self.found())))
        }
    }

    fn list<T>(&mut self, mut parse_one: impl FnMut(&mut Self) -> Parsed<T>) -> Parsed<Vec<T>> {
        let mut values = vec![parse_one(self)?];
        while self.eat(",")? {
            values.push(parse_one(self)?);
        }
        Ok(values)
    }

    fn unsigned(&mut self) -> Parsed<usize> {
        let value = self
            .token
            .parse()
            .map_err(|_| self.error("Expected a nonnegative integer"))?;
        self.bump()?;
        Ok(value)
    }

    fn is_ident(&self) -> bool {
        self.token.starts_with(['"', '`']) || self.token.starts_with(word_start)
    }

    fn ident(&mut self) -> Parsed<String> {
        let name = if self.token.starts_with(['"', '`']) {
            let name = unquote(self.token);
            if name.is_empty() || name.contains(['.', '*']) || name.contains(char::is_control) {
                return Err(self.error(
                    "Invalid identifier. Periods, asterisks and control characters are not allowed",
                ));
            }
            name
        } else if self.is_ident() && !self.at("NULL") && !self.at("TRUE") && !self.at("FALSE") {
            self.token.to_lowercase()
        } else {
            return Err(self.error(format!("Expected an identifier, found {}", self.found())));
        };
        self.bump()?;
        Ok(name)
    }

    fn value(&mut self) -> Parsed<Value> {
        if self.token == "?" {
            let Some(positions) = &mut self.positions else {
                return Err(self.error("Use prepare to bind '?' parameters"));
            };
            positions.push(self.ordinal);
            self.ordinal += 1;
            self.bump()?;
            return Ok(Value::Null);
        }
        self.ordinal += 1;
        if self.eat("NULL")? {
            return Ok(Value::Null);
        }
        if self.eat("TRUE")? {
            return Ok(Value::Bool(true));
        }
        if self.eat("FALSE")? {
            return Ok(Value::Bool(false));
        }
        if self.token.starts_with('\'') {
            let text = unquote(self.token);
            self.bump()?;
            return Ok(Value::Text(text));
        }
        let negative = self.eat("-")?;
        if !negative {
            self.eat("+")?;
        }
        if !self
            .token
            .starts_with(|c: char| c.is_ascii_digit() || c == '.')
        {
            return Err(self.error("Expected a value. Enclose text in single quotes"));
        }
        let signed;
        let number = if negative {
            signed = format!("-{}", self.token);
            &signed
        } else {
            self.token
        };
        let value = if number.contains(['.', 'e', 'E']) {
            let x = number
                .parse::<f64>()
                .map_err(|_| self.error("Invalid decimal number"))?;
            if !x.is_finite() {
                return Err(self.error("Number out of range for REAL"));
            }
            // f64::from_str rounds very small values to zero. Reject a
            // nonzero mantissa here so an equality filter cannot match zero.
            if x == 0.0
                && number
                    .bytes()
                    .take_while(|b| !matches!(b, b'e' | b'E'))
                    .any(|b| matches!(b, b'1'..=b'9'))
            {
                return Err(self.error("Number too small for REAL. It would round to zero"));
            }
            Value::Real(x.into())
        } else {
            Value::Int(
                number
                    .parse()
                    .map_err(|_| self.error("Number out of range for INTEGER"))?,
            )
        };
        self.bump()?;
        Ok(value)
    }

    fn column_name(&mut self) -> Parsed<String> {
        let mut name = self.ident()?;
        if self.eat(".")? {
            name.push('.');
            name.push_str(&self.ident()?);
        }
        Ok(name)
    }

    fn operand(&mut self) -> Parsed<Operand> {
        if self.is_ident() && !self.at("TRUE") && !self.at("FALSE") && !self.at("NULL") {
            Ok(Operand::Column(self.column_name()?))
        } else {
            Ok(Operand::Literal(self.value()?))
        }
    }

    fn comparison(&mut self) -> Parsed<Expr> {
        let lhs = self.operand()?;
        if self.eat("IS")? {
            let negated = self.eat("NOT")?;
            self.expect("NULL")?;
            return Ok(Expr::IsNull(lhs, negated));
        }
        let op = if self.eat("NOT")? {
            self.expect("LIKE")?;
            Op::NotLike
        } else if self.eat("LIKE")? {
            Op::Like
        } else {
            let op = match self.token {
                "=" => Op::Eq,
                "!=" | "<>" => Op::Ne,
                "<" => Op::Lt,
                "<=" => Op::Le,
                ">" => Op::Gt,
                ">=" => Op::Ge,
                _ => return Err(self.error("Expected a comparison operator, LIKE or IS NULL")),
            };
            self.bump()?;
            op
        };
        Ok(Expr::Compare(lhs, op, self.operand()?))
    }

    fn filter(&mut self) -> Parsed<Option<Expr>> {
        if !self.eat("WHERE")? {
            return Ok(None);
        }
        // A flat chain of ANDs also creates a recursive tree in the log.
        let mut budget = MAX_LOGICAL_OPERATORS;
        self.expression(0, 0, &mut budget).map(Some)
    }

    fn logical_operator(&mut self, budget: &mut usize) -> Parsed<()> {
        *budget = budget.checked_sub(1).ok_or_else(|| {
            self.error(format!(
                "Too many logical operators. Use at most {MAX_LOGICAL_OPERATORS} per WHERE clause"
            ))
        })?;
        self.bump()
    }

    fn expression(&mut self, min_precedence: u8, depth: u8, budget: &mut usize) -> Parsed<Expr> {
        if depth > MAX_CONDITION_DEPTH {
            return Err(self.error(format!(
                "Condition nested too deeply. Simplify the WHERE clause to {MAX_CONDITION_DEPTH} levels or fewer"
            )));
        }
        let mut lhs = if self.eat("(")? {
            let inner = self.expression(0, depth + 1, budget)?;
            self.expect(")")?;
            inner
        } else if self.at("NOT") {
            self.logical_operator(budget)?;
            Expr::Not(Box::new(self.expression(3, depth + 1, budget)?))
        } else {
            self.comparison()?
        };
        loop {
            let precedence = if self.at("AND") {
                2
            } else if self.at("OR") {
                1
            } else {
                break;
            };
            if precedence < min_precedence {
                break;
            }
            self.logical_operator(budget)?;
            let rhs = self.expression(precedence + 1, depth + 1, budget)?;
            lhs = if precedence == 2 {
                Expr::And(Box::new(lhs), Box::new(rhs))
            } else {
                Expr::Or(Box::new(lhs), Box::new(rhs))
            };
        }
        Ok(lhs)
    }

    fn alias(&mut self) -> Parsed<Option<String>> {
        // A bare alias may follow an expression or a source, but may never
        // swallow a clause boundary, including the start of unsupported joins.
        const STOP: &[&str] = &[
            "FROM",
            "WHERE",
            "GROUP",
            "HAVING",
            "ORDER",
            "OFFSET",
            "LIMIT",
            "FETCH",
            "JOIN",
            "ON",
            "USING",
            "INNER",
            "OUTER",
            "FULL",
            "LEFT",
            "RIGHT",
            "NATURAL",
            "CROSS",
            "UNION",
            "INTERSECT",
            "EXCEPT",
            "FOR",
            "WINDOW",
            "INTO",
            "RETURNING",
            "SELECT",
            "INSERT",
            "UPDATE",
            "DELETE",
            "CREATE",
            "DROP",
            "BEGIN",
            "COMMIT",
            "ROLLBACK",
        ];
        if self.eat("AS")? || (self.is_ident() && !STOP.iter().any(|w| self.at(w))) {
            self.ident().map(Some)
        } else {
            Ok(None)
        }
    }

    fn source(&mut self) -> Parsed<Source> {
        Ok(Source {
            table: self.ident()?,
            alias: self.alias()?,
        })
    }

    fn field(&mut self) -> Parsed<(Option<Agg>, String)> {
        if self.eat("*")? {
            return Ok((None, "*".into()));
        }
        let start = self.start;
        let name = self.ident()?;
        if self.eat("(")? {
            let agg = match name.as_str() {
                "count" => Agg::Count,
                "sum" => Agg::Sum,
                "min" => Agg::Min,
                "max" => Agg::Max,
                "avg" => Agg::Avg,
                _ => {
                    return Err(
                        self.error_at(start, "Unknown function. Use COUNT, SUM, MIN, MAX or AVG")
                    );
                }
            };
            let column = if agg == Agg::Count && self.eat("*")? {
                "*".into()
            } else {
                self.column_name()?
            };
            self.expect(")")?;
            Ok((Some(agg), column))
        } else if self.eat(".")? {
            let column = if self.eat("*")? {
                "*".into()
            } else {
                self.ident()?
            };
            Ok((None, format!("{name}.{column}")))
        } else {
            Ok((None, name))
        }
    }

    fn projection(&mut self) -> Parsed<Projection> {
        let (agg, column) = self.field()?;
        let alias = self.alias()?;
        if column.ends_with('*') && agg.is_none() && alias.is_some() {
            return Err(self.error("A wildcard cannot have an alias"));
        }
        Ok(Projection { column, agg, alias })
    }

    fn order_item(&mut self) -> Parsed<(String, bool)> {
        let start = self.start;
        let key = if self.token.starts_with(|c: char| c.is_ascii_digit()) {
            let position = self.unsigned()?;
            if position == 0 {
                return Err(self.error_at(start, "Column positions start at 1"));
            }
            position.to_string()
        } else {
            let (agg, column) = self.field()?;
            if let Some(agg) = agg {
                format!("{}({column})", format!("{agg:?}").to_ascii_uppercase())
            } else if column.ends_with('*') {
                return Err(self.error_at(start, "Expected a sort column"));
            } else {
                column
            }
        };
        let descending = self.eat("DESC")?;
        if !descending {
            self.eat("ASC")?;
        }
        Ok((key, descending))
    }

    fn join(&mut self) -> Parsed<Option<Join>> {
        let left = self.eat("LEFT")?;
        if left {
            self.eat("OUTER")?;
        } else if !self.eat("INNER")? && !self.at("JOIN") {
            return Ok(None);
        }
        self.expect("JOIN")?;
        let source = self.source()?;
        self.expect("ON")?;
        let lhs = self.column_name()?;
        self.expect("=")?;
        let rhs = self.column_name()?;
        Ok(Some(Join {
            source,
            left,
            lhs,
            rhs,
        }))
    }

    fn select(&mut self) -> Parsed<Select> {
        self.expect("SELECT")?;
        if self.at("DISTINCT") {
            return Err(self.error("DISTINCT is not supported"));
        }
        self.eat("ALL")?;
        let fields = self.list(Self::projection)?;
        self.expect("FROM")?;
        let from = self.source()?;
        let join = self.join()?;
        let filter = self.filter()?;
        let group_by = if self.eat("GROUP")? {
            self.expect("BY")?;
            self.list(Self::column_name)?
        } else {
            Vec::new()
        };
        let order_by = if self.eat("ORDER")? {
            self.expect("BY")?;
            self.list(Self::order_item)?
        } else {
            Vec::new()
        };
        let mut limit = if self.eat("LIMIT")? {
            Some(self.unsigned()?)
        } else {
            None
        };
        let offset = if self.eat("OFFSET")? {
            self.unsigned()?
        } else if let Some(n) = limit
            && self.eat(",")?
        {
            limit = Some(self.unsigned()?);
            n
        } else {
            0
        };
        Ok(Select {
            fields,
            from,
            join,
            filter,
            group_by,
            order_by,
            limit,
            offset,
        })
    }

    fn data_type(&mut self) -> Parsed<DataType> {
        let ty = match self.token.to_ascii_uppercase().as_str() {
            "INT" | "BIGINT" | "INTEGER" => DataType::Int,
            "FLOAT" | "REAL" | "DOUBLE" => DataType::Real,
            "TEXT" | "VARCHAR" | "STRING" => DataType::Text,
            "BOOLEAN" | "BOOL" => DataType::Bool,
            _ => return Err(self.error("Expected the data type INTEGER, REAL, TEXT or BOOLEAN")),
        };
        let double = self.at("DOUBLE");
        self.bump()?;
        if double {
            self.eat("PRECISION")?;
        }
        if self.at("(") {
            return Err(self.error("Type length and precision specifications are not supported"));
        }
        Ok(ty)
    }

    fn table_columns(&mut self) -> Parsed<Vec<Column>> {
        self.expect("(")?;
        let mut columns = Vec::new();
        let mut primary: Option<String> = None;
        let mut explicit_null = std::collections::HashSet::new();
        loop {
            if self.eat("PRIMARY")? {
                self.expect("KEY")?;
                self.expect("(")?;
                let name = self.ident()?;
                if primary.replace(name).is_some() || self.at(",") {
                    return Err(self.error("Only one single-column primary key is supported"));
                }
                self.expect(")")?;
            } else {
                let name = self.ident()?;
                let ty = self.data_type()?;
                let mut nullable = None;
                loop {
                    if self.eat("PRIMARY")? {
                        self.expect("KEY")?;
                        if primary.replace(name.clone()).is_some() {
                            return Err(self.error("Only one primary key is allowed"));
                        }
                    } else if self.at("NOT") || self.at("NULL") {
                        let not = self.eat("NOT")?;
                        self.expect("NULL")?;
                        if nullable.replace(!not).is_some() {
                            return Err(self.error("NULL or NOT NULL specified more than once"));
                        }
                    } else if self.at("UNIQUE") {
                        return Err(self.error("Use CREATE UNIQUE INDEX to enforce unique values"));
                    } else {
                        break;
                    }
                }
                if nullable == Some(true) {
                    explicit_null.insert(name.clone());
                }
                columns.push(Column {
                    name,
                    ty,
                    primary: false,
                    nullable: nullable.unwrap_or(true),
                });
            }
            if !self.eat(",")? {
                break;
            }
        }
        if let Some(key) = primary {
            let col = columns
                .iter_mut()
                .find(|c| c.name == key)
                .ok_or_else(|| self.error(format!("Unknown primary key column '{key}'")))?;
            if explicit_null.contains(&key) {
                return Err(self.error("The primary key cannot be NULL"));
            }
            col.primary = true;
            col.nullable = false;
        }
        self.expect(")")?;
        Ok(columns)
    }

    fn create(&mut self) -> Parsed<Statement> {
        let table_stmt = self.eat("TABLE")?;
        let mut unique = false;
        if !table_stmt {
            unique = self.eat("UNIQUE")?;
            self.expect("INDEX")?;
        }
        let if_not_exists = self.eat("IF")?;
        if if_not_exists {
            self.expect("NOT")?;
            self.expect("EXISTS")?;
        }
        let name = self.ident()?;
        if table_stmt {
            let columns = self.table_columns()?;
            Ok(Statement::CreateTable {
                table: name,
                columns,
                if_not_exists,
            })
        } else {
            self.expect("ON")?;
            let table = self.ident()?;
            self.expect("(")?;
            let column = self.ident()?;
            self.expect(")")?;
            Ok(Statement::CreateIndex {
                name,
                table,
                column,
                unique,
                if_not_exists,
            })
        }
    }

    fn drop_object(&mut self) -> Parsed<Statement> {
        let table_stmt = self.eat("TABLE")?;
        if !table_stmt {
            self.expect("INDEX")?;
        }
        let if_exists = self.eat("IF")?;
        if if_exists {
            self.expect("EXISTS")?;
        }
        let name = self.ident()?;
        if table_stmt {
            Ok(Statement::DropTable {
                table: name,
                if_exists,
            })
        } else {
            Ok(Statement::DropIndex { name, if_exists })
        }
    }

    fn insert(&mut self) -> Parsed<Statement> {
        self.expect("INTO")?;
        let table = self.ident()?;
        let columns = if self.eat("(")? {
            let names = self.list(Self::ident)?;
            self.expect(")")?;
            names
        } else {
            Vec::new()
        };
        self.expect("VALUES")?;
        let rows = self.list(|p| {
            p.expect("(")?;
            let row = p.list(Self::value)?;
            p.expect(")")?;
            Ok(row)
        })?;
        Ok(Statement::Insert {
            table,
            columns,
            rows,
        })
    }

    fn update(&mut self) -> Parsed<Statement> {
        let table = self.ident()?;
        self.expect("SET")?;
        let assignments = self.list(|p| {
            let name = p.ident()?;
            p.expect("=")?;
            Ok((name, p.value()?))
        })?;
        let filter = self.filter()?;
        Ok(Statement::Update {
            table,
            assignments,
            filter,
        })
    }

    fn statement(&mut self) -> Parsed<Statement> {
        if self.at("SELECT") {
            self.select().map(Statement::Select)
        } else if self.eat("INSERT")? {
            self.insert()
        } else if self.eat("UPDATE")? {
            self.update()
        } else if self.eat("DELETE")? {
            self.expect("FROM")?;
            Ok(Statement::Delete {
                table: self.ident()?,
                filter: self.filter()?,
            })
        } else if self.eat("CREATE")? {
            self.create()
        } else if self.eat("DROP")? {
            self.drop_object()
        } else if self.eat("EXPLAIN")? {
            self.select().map(Statement::Explain)
        } else if self.eat("SHOW")? {
            self.expect("TABLES")?;
            Ok(Statement::ShowTables)
        } else if self.eat("DESCRIBE")? || self.eat("DESC")? {
            self.ident().map(Statement::Describe)
        } else if self.eat("START")? {
            self.expect("TRANSACTION")?;
            Ok(Statement::Begin)
        } else if self.eat("BEGIN")? {
            self.eat("TRANSACTION")?;
            Ok(Statement::Begin)
        } else if self.eat("COMMIT")? {
            self.eat("TRANSACTION")?;
            Ok(Statement::Commit)
        } else if self.eat("ROLLBACK")? {
            self.eat("TRANSACTION")?;
            Ok(Statement::Rollback)
        } else {
            Err(self.error(format!(
                "Unknown SQL statement starting with {}. Try SHOW TABLES",
                self.found()
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_quotes_and_literals() {
        let stmts = parse(
            r#"
          ; -- Empty statement
          BEGIN TRANSACTION; /* ; ' */
          InSeRt INTO "T""X" (x, y, `Aktiv`, straße) VALUES
            (-9223372036854775808, +.5e+1, TRUE, 'Grüße; -- O''Neil'),
            (42, -4.25, FALSE, NULL);
          COMMIT; -- done"#,
        )
        .unwrap();
        let [
            Statement::Begin,
            Statement::Insert {
                table,
                columns,
                rows,
            },
            Statement::Commit,
        ] = stmts.as_slice()
        else {
            panic!("{stmts:?}")
        };
        assert_eq!(table, "T\"X");
        assert_eq!(columns, &["x", "y", "Aktiv", "straße"]);
        assert_eq!(
            rows[0],
            [
                Value::Int(i64::MIN),
                Value::Real(5.0.into()),
                Value::Bool(true),
                Value::Text("Grüße; -- O'Neil".into())
            ]
        );
        assert_eq!(
            rows[1],
            [
                Value::Int(42),
                Value::Real((-4.25).into()),
                Value::Bool(false),
                Value::Null
            ]
        );
    }

    #[test]
    fn table_and_index_ddl() {
        let stmts = parse(
            "CREATE TABLE IF NOT EXISTS People (
            id INT, email TEXT NOT NULL, score DOUBLE PRECISION, PRIMARY KEY (id));
            CREATE UNIQUE INDEX IF NOT EXISTS ix ON People(email);
            DESCRIBE People; SHOW TABLES;
            DROP INDEX IF EXISTS ix; DROP TABLE IF EXISTS people;",
        )
        .unwrap();
        let [
            Statement::CreateTable {
                table,
                columns,
                if_not_exists: true,
            },
            Statement::CreateIndex {
                name,
                unique: true,
                if_not_exists: true,
                ..
            },
            Statement::Describe(desc),
            Statement::ShowTables,
            Statement::DropIndex {
                if_exists: true, ..
            },
            Statement::DropTable {
                if_exists: true, ..
            },
        ] = stmts.as_slice()
        else {
            panic!("{stmts:?}")
        };
        assert_eq!(table, "people");
        assert_eq!(desc, table);
        assert_eq!(name, "ix");
        assert!(columns[0].primary && !columns[0].nullable);
        assert!(!columns[1].nullable);
        assert_eq!(columns[2].ty, DataType::Real);
        assert!(columns[2].nullable);
    }

    #[test]
    fn explain_join_and_grouping() {
        let stmts = parse(
            "EXPLAIN SELECT a.city, SUM(o.amount) total, COUNT(*) AS n
            FROM Accounts AS a LEFT OUTER JOIN orders o ON a.id=o.owner
            WHERE a.name NOT LIKE 't%' AND a.status IS NOT NULL
            GROUP BY a.city ORDER BY COUNT(*) DESC, 1 ASC LIMIT 20 OFFSET 2;",
        )
        .unwrap();
        let Statement::Explain(q) = &stmts[0] else {
            panic!()
        };
        assert_eq!(q.from.alias.as_deref(), Some("a"));
        assert_eq!(q.fields[1].agg, Some(Agg::Sum));
        assert_eq!(q.fields[1].alias.as_deref(), Some("total"));
        assert_eq!(q.fields[2].alias.as_deref(), Some("n"));
        let join = q.join.as_ref().unwrap();
        assert!(join.left);
        assert_eq!(join.rhs, "o.owner");
        assert_eq!(q.group_by, ["a.city"]);
        assert_eq!(q.order_by, [("COUNT(*)".into(), true), ("1".into(), false)]);
        assert_eq!((q.limit, q.offset), (Some(20), 2));
    }

    #[test]
    fn boolean_precedence() {
        let s = parse(
            "UPDATE t SET x = -2 WHERE a=1 OR NOT b IS NULL AND (c < 8 OR c >= 11);
                       DELETE FROM t WHERE x<>5;",
        )
        .unwrap();
        let Statement::Update {
            filter: Some(Expr::Or(_, rhs)),
            ..
        } = &s[0]
        else {
            panic!()
        };
        let Expr::And(a, b) = &**rhs else { panic!() };
        assert!(matches!(&**a, Expr::Not(_)));
        assert!(matches!(&**b, Expr::Or(..)));
        assert!(matches!(
            &s[1],
            Statement::Delete {
                filter: Some(Expr::Compare(_, Op::Ne, _)),
                ..
            }
        ));
    }

    #[test]
    fn rejects_invalid_and_unsupported_sql_instead_of_truncating() {
        for sql in [
            "CREATE TABLE t(id INT PRIMARY KEY, b BOOL PRIMARY KEY)",
            "CREATE TABLE t(id INTEGER NULL PRIMARY KEY)",
            "CREATE TABLE t(id INT, PRIMARY KEY (other))",
            "CREATE TABLE t(x VARCHAR(5))",
            "INSERT INTO t VALUES (1e9999)",
            "INSERT INTO t VALUES (9223372036854775808)",
            "INSERT INTO t VALUES ('open)",
            "SELECT * FROM t LIMIT -1",
            "SELECT * FROM t WHERE x = 1 OR",
            "SELECT * FROM t RIGHT JOIN u ON t.x = u.x",
            "SELECT SUM(*) FROM t",
            "UPDATE t SET x=1 + 1",
            "DELETE FROM t WHRE id = 1",
            "DELETE FROM t /*",
            "SHOW TABLES DELETE FROM t",
        ] {
            assert!(parse(sql).is_err(), "{sql}");
        }
        let err = parse("SHOW TABLES;\nDESC ÜÄ ?").unwrap_err();
        assert!(err.starts_with("Line 2, column 9:"), "{err}");
    }

    #[test]
    fn tiny_real_literals_never_match_zero_by_accident() {
        let db = crate::Database::memory();
        db.execute("CREATE TABLE t(x REAL); INSERT INTO t VALUES (0.0), (-0E+99), (5e-324)")
            .unwrap();
        for literal in ["1e-500", "-2.4e-324", "+.001E-900"] {
            let sql = format!("DELETE FROM t WHERE x = {literal}");
            let err = db.execute(&sql).unwrap_err();
            assert!(err.contains("round to zero"), "{err}");
            assert!(db.prepare(&sql).is_err());
        }
        assert_eq!(
            db.execute("SELECT COUNT(*) FROM t WHERE x=0e-500")
                .unwrap()
                .rows,
            vec![vec![Value::Int(2)]]
        );
        assert_eq!(
            db.execute("SELECT x FROM t WHERE x>0").unwrap().rows,
            vec![vec![Value::Real(f64::from_bits(1).into())]]
        );
    }

    #[test]
    fn diagnostics_point_to_the_bad_token_across_unicode_and_newlines() {
        for newline in ["\r", "\n", "\r\n"] {
            let sql = format!("-- ignored{newline}SHOW TABLES;{newline}DESC \"α🙂\" ?");
            let message = parse(&sql).unwrap_err();
            assert!(
                message.starts_with("Line 3, column 11: Unexpected '?'"),
                "{message}"
            );
        }
        for (sql, location) in [
            ("SELECT * FROM t ORDER BY 0 DESC", "Line 1, column 26:"),
            ("SELECT\n  mystery(x) FROM t", "Line 2, column 3:"),
            (
                "SELECT * /* comment\n /* nested */ FROM t",
                "Line 2, column 2:",
            ),
            ("INSERT INTO t VALUES (\n  'unclosed", "Line 2, column 3:"),
        ] {
            let err = parse(sql).unwrap_err();
            assert!(err.starts_with(location), "{err}");
        }
        let err = parse_prepared("SHOW TABLES;\r\n  SELECT * FROM t").unwrap_err();
        assert!(err.starts_with("Line 2, column 3:"), "{err}");
    }

    #[test]
    fn diagnostics_bound_unknown_words_and_omit_literal_contents() {
        let word = "λ".repeat(10_000);
        let err = parse(&word).unwrap_err();
        assert!(err.len() < 200 && err.contains("λλλ"), "{err}");
        let err = parse("SHOW 'private value'").unwrap_err();
        assert!(
            err.contains("Expected 'TABLES'") && !err.contains("private value"),
            "{err}"
        );
        assert!(parse("SELECT id").unwrap_err().contains("end of input"));
    }

    #[test]
    fn nested_not_stops_at_the_parser_depth_boundary() {
        let expression = |n| format!("SELECT * FROM t WHERE {}id=1", "NOT ".repeat(n));
        assert!(parse(&expression(usize::from(MAX_CONDITION_DEPTH))).is_ok());
        let err = parse(&expression(100_000)).unwrap_err();
        assert!(err.contains("nested too deeply"), "{err}");
    }

    #[test]
    fn bounds_stack_and_log_depth() {
        let nested = format!(
            "DELETE FROM t WHERE {}a=1{}",
            "(".repeat(1024),
            ")".repeat(1024)
        );
        assert!(parse(&nested).is_err());
        let chain = format!("DELETE FROM t WHERE a=1{}", " OR a=2".repeat(48));
        assert!(parse(&format!("{chain} AND a=3")).is_err());
        let batch = parse(&chain).unwrap();
        let json = serde_json::to_vec(&batch).unwrap();
        assert_eq!(
            serde_json::from_slice::<Vec<Statement>>(&json).unwrap(),
            batch
        );
    }
}
