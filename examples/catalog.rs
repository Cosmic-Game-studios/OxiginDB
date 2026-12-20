use oxigindb::Database;
use serde_json::json;

fn main() -> Result<(), String> {
    let db = Database::memory();
    db.kv_set("session:42", "active", Some(900))?;
    for item in db.kv_list("session:", 25)? {
        println!("{} = {}", item.key, item.value);
    }

    let product = json!({
        "title": "Field notebook",
        "stock": {"available": true},
        "colors": ["blue", "green"]
    });
    db.doc_put("products", "P-102", &product)?;
    let available = db.doc_list("products", Some(("stock.available", &json!(true))), 20)?;
    for item in available {
        println!("{} {}", item.id, item.document["title"]);
    }
    Ok(())
}
