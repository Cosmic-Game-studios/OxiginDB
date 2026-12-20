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
         WHERE paid = TRUE GROUP BY region ORDER BY sales DESC",
    )?;
    println!("{:?}", totals.rows);
    Ok(())
}
