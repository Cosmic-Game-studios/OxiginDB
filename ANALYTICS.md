# Import CSV data and profile a table

The Rust API creates a table and inserts its rows in one transaction. Each profile reads a consistent view of the table and returns one row per column in schema order.

## Try it in Rust

Run the [complete example](examples/profile.rs) in a checkout. It operates in memory and leaves no data file behind.

```sh
cargo run --locked --no-default-features --example profile
```

```rust
use oxigindb::{Database, Value};

fn main() -> Result<(), String> {
    let db = Database::memory();
    let csv = "order_id,region,amount,paid\n\
               1,West,12.5,true\n\
               2,East,,false\n\
               3,West,7.5,true\n";

    let imported = db.import_csv("orders", csv)?;
    assert_eq!(imported.affected, 3);

    let stats = db.profile("orders")?;
    assert_eq!(stats.rows[2][6], Value::Real(10.0.into()));

    let totals = db.execute(
        "SELECT region, SUM(amount) AS sales FROM orders
         WHERE paid = TRUE GROUP BY region ORDER BY sales DESC"
    )?;
    println!("{:?}", totals.rows);
    Ok(())
}
```

The profile for this example is shown below. The paid orders total 20 in the West region.

| column | type | count | nulls | min | max | avg | distinct |
|---|---|---:|---:|---|---|---:|---:|
| order_id | INTEGER | 3 | 0 | 1 | 3 | 2 | 3 |
| region | TEXT | 3 | 0 | East | West | NULL | 2 |
| amount | REAL | 2 | 1 | 7.5 | 12.5 | 10 | 2 |
| paid | BOOLEAN | 3 | 0 | false | true | NULL | 2 |

Use `Database::open("sales.oxdb")?` for persistence. The import summary contains `table`, `rows` and `columns`. An existing table keeps its contents and the import returns an error.

## CSV format and inference

- Supply UTF-8 text with a header, comma separators and LF, CRLF or CR line endings. A leading UTF-8 byte order mark is accepted. A header alone creates an empty table.
- Quote fields containing commas, line breaks or double quotes. Inside a quoted field, write a literal double quote as `""`. Each record must have the same number of fields as the header. Error positions count logical records starting at the header.
- An unquoted empty field is SQL `NULL`. A quoted empty field is empty text. The word `NULL` is text. Data values retain surrounding whitespace.
- The importer trims and lowercases table and column names. Empty names, duplicate columns, dots, asterisks and control characters are rejected. Use double quotes in SQL for names with spaces. The names `__oxigin_kv_v1`, `__oxigin_documents_v1` and `__oxigin_vectors_v1` are reserved for internal stores.
- Every column is nullable. Type inference checks all rows, ignoring missing values. It recognizes case-insensitive `true` and `false`, signed 64-bit integers and finite floating-point values with a decimal point or exponent. Quotes alone do not force a numeric field to text.
- Integer and real values combine as `REAL` unless an integer has magnitude above 2⁵³. In that case the mixed column becomes `TEXT` to preserve the original digits. Leading zeros on codes such as `00123`, incompatible types and all-empty columns also yield `TEXT`. Real values use binary floating-point precision.

## Cost and limits

The importer makes two passes over the input before taking the write lock. It retains the input, decoded rows and space for the new table during the operation. For a file-backed database, the serialized transaction must fit the 128 MiB log record limit. Encoded size can exceed the CSV file size.

Profiling counts non-null values in `count` and `distinct`. Missing values appear separately in `nulls`. Minimum and maximum ignore missing values. Only numeric columns with at least one value have an average.

At 4,096 cells or more, multiple columns can run concurrently in the Rayon worker pool. Smaller tables and single-column tables use a sequential scan. Primary keys and unique indexes give the distinct count directly from the non-null count. Other columns use exact hash sets of borrowed values. Memory use grows with the number of distinct values in concurrently scanned columns. Other readers can continue during profiling. Writers wait for the read lock to be released.
