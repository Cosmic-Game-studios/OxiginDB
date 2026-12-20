//! Fictional, repeatable commerce data shared by the SQL, document and key-value views.
use oxigindb::Database;
use serde_json::json;
use std::fmt::Write;

pub const DEMO_QUERY: &str = "SELECT o.id AS order_id, c.name AS customer, city,
       status, amount, order_date
FROM orders AS o
JOIN customers AS c ON o.customer_id = c.id
ORDER BY o.id DESC
LIMIT 100;";

pub const REVENUE_QUERY: &str = "SELECT order_date AS day, SUM(amount) AS revenue
FROM orders
WHERE order_date >= '2026-11-21' AND status <> 'Refunded'
GROUP BY order_date
ORDER BY day ASC;";

const SCHEMA: &str = "
CREATE TABLE customers (id INT PRIMARY KEY, name TEXT NOT NULL, email TEXT NOT NULL,
    city TEXT NOT NULL, country TEXT NOT NULL);
CREATE TABLE products (id INT PRIMARY KEY, name TEXT NOT NULL, category TEXT NOT NULL, price REAL NOT NULL);
CREATE TABLE inventory (product_id INT PRIMARY KEY, stock INT NOT NULL, warehouse TEXT NOT NULL);
CREATE TABLE orders (id INT PRIMARY KEY, customer_id INT NOT NULL, status TEXT NOT NULL,
    amount REAL NOT NULL, order_date TEXT NOT NULL, product_id INT NOT NULL);
";

const INDEXES: &str = "
CREATE UNIQUE INDEX customers_email ON customers(email);
CREATE INDEX orders_customer ON orders(customer_id);
CREATE INDEX orders_product ON orders(product_id);
CREATE INDEX orders_date ON orders(order_date);
CREATE INDEX orders_status ON orders(status);
";

// Each order is for one unit. Prices are authored in USD cents to keep the fixtures exact.
const PRODUCTS: &[(&str, &str, u32)] = &[
    ("Studio Headphones", "Audio", 24900),
    ("Travel USB-C Hub", "Connectivity", 8995),
    ("Mechanical Keyboard", "Workspace", 14950),
    ("Magnetic Charger", "Power", 5900),
    ("Compact Speaker", "Audio", 17900),
    ("Monitor Arm", "Workspace", 12995),
    ("Laptop Sleeve", "Travel", 3950),
    ("Wireless Mouse", "Workspace", 7900),
    ("Portable SSD", "Storage", 19900),
    ("Conference Camera", "Video", 11900),
    ("USB-C Cable", "Connectivity", 1495),
    ("Desk Mat", "Workspace", 3450),
    ("Power Bank", "Power", 6995),
    ("Folding Laptop Stand", "Travel", 6500),
    ("Docking Station", "Connectivity", 22900),
    ("Wireless Earbuds", "Audio", 13500),
    ("Reading Light", "Workspace", 4200),
    ("Camera Tripod", "Video", 9500),
    ("Memory Card", "Storage", 2995),
    ("Podcast Microphone", "Audio", 15900),
];

const CITIES: &[(&str, &str)] = &[
    ("London", "United Kingdom"),
    ("New York", "United States"),
    ("Milan", "Italy"),
    ("Berlin", "Germany"),
    ("Seattle", "United States"),
    ("Lisbon", "Portugal"),
    ("Austin", "United States"),
    ("Oslo", "Norway"),
    ("Paris", "France"),
    ("Chicago", "United States"),
    ("Madrid", "Spain"),
    ("Manchester", "United Kingdom"),
    ("Boston", "United States"),
    ("Vienna", "Austria"),
    ("Dublin", "Ireland"),
    ("Portland", "United States"),
    ("Edinburgh", "United Kingdom"),
    ("Rotterdam", "Netherlands"),
    ("Copenhagen", "Denmark"),
    ("Denver", "United States"),
    ("Bristol", "United Kingdom"),
    ("Stockholm", "Sweden"),
    ("Zurich", "Switzerland"),
    ("San Diego", "United States"),
];

const RECENT: &[(&str, &str)] = &[
    ("Olivia Chen", "Paid"),
    ("Liam Carter", "Shipped"),
    ("Sofia Rossi", "Pending"),
    ("Noah Weber", "Paid"),
    ("Maya Patel", "Shipped"),
    ("Lucas Silva", "Paid"),
    ("Emma Reed", "Refunded"),
    ("Finn Olsen", "Pending"),
    ("Camille Martin", "Shipped"),
    ("Ethan Brooks", "Paid"),
];
const FIRST: [&str; 32] = [
    "Ava", "Daniel", "Clara", "Theo", "Leila", "Marcus", "Nina", "Leo", "Hana", "Felix", "Ella",
    "David", "Grace", "Louis", "Elena", "Owen", "Zoe", "Kai", "Amelia", "Arun", "Aisha", "Mateo",
    "Anna", "Elliot", "Lina", "Jack", "Alma", "Hugo", "Rose", "James", "Isabel", "Victor",
];
const LAST: [&str; 32] = [
    "Fischer", "Wong", "Santos", "Moore", "Evans", "Diaz", "Wu", "Shah", "Park", "Costa", "Davies",
    "Scott", "Hayes", "Jensen", "Dubois", "Singh", "Miller", "Taylor", "Kim", "Wilson", "Lane",
    "Schmidt", "Marshall", "Hughes", "Lopez", "Bailey", "Walker", "Moretti", "Wright", "Novak",
    "King", "Ali",
];
const CUSTOMERS: usize = FIRST.len() * LAST.len();
const ORDERS: usize = 2048;

fn customer(i: usize) -> (String, &'static str, &'static str) {
    let (name, location) = if let Some((name, _)) = RECENT.get(i) {
        (name.to_string(), i)
    } else {
        let first = FIRST[i % FIRST.len()];
        let last = LAST[(i / FIRST.len() + 13 * i) % LAST.len()];
        (format!("{first} {last}"), (17 * i + i / 11) % CITIES.len())
    };
    let (city, country) = CITIES[location];
    (name, city, country)
}

fn usd(cents: u32) -> String {
    format!("{}.{:02}", cents / 100, cents % 100)
}

// The fixed period keeps saved queries and examples reproducible across time zones.
fn date(day: usize) -> String {
    let (month, d) = match day {
        0..=8 => (9, day + 22),
        9..=39 => (10, day - 8),
        40..=69 => (11, day - 39),
        _ => (12, day - 69),
    };
    format!("2026-{month:02}-{d:02}")
}

fn append_orders(sql: &mut String) {
    let mut state = 0x5ca1_ab1e_u32;
    let mut pick = |size: usize| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as usize % size
    };
    // Distribute a fixed number of orders over 90 days with weekly peaks and rising demand.
    let weights: [usize; 90] =
        std::array::from_fn(|day| 11 + day / 5 + [3, 0, 1, 6, 5, 2, 0][day % 7] + pick(6));
    let total: usize = weights.iter().sum();
    let mut elapsed = 0;
    let mut n = 0;
    sql.push_str("INSERT INTO orders VALUES ");
    for (day, weight) in weights.into_iter().enumerate() {
        elapsed += weight;
        let order_date = date(day);
        while n < elapsed * ORDERS / total {
            let recent = ORDERS - 1 - n;
            let (buyer, product, status) = if let Some(&(_, status)) = RECENT.get(recent) {
                (recent, recent, status)
            } else {
                let status = match pick(100) {
                    0..=2 => "Refunded",
                    3..=17 if day >= 85 => "Pending",
                    3..=37 if day >= 80 => "Paid",
                    3..=12 => "Paid",
                    _ => "Shipped",
                };
                (pick(CUSTOMERS), pick(PRODUCTS.len()), status)
            };
            if n > 0 {
                sql.push(',');
            }
            write!(
                sql,
                "({},{},'{status}',{},'{order_date}',{})",
                10001 + n,
                buyer + 1,
                usd(PRODUCTS[product].2),
                product + 1
            )
            .unwrap();
            n += 1;
        }
    }
    sql.push(';');
}

/// Seed an empty demo database. The relational tables and indexes commit as one batch.
pub fn seed(db: &Database) -> Result<(), String> {
    let mut sql = String::from(SCHEMA);
    sql.push_str("INSERT INTO customers VALUES ");
    for i in 0..CUSTOMERS {
        let (name, city, country) = customer(i);
        let email = name.to_lowercase().replace(' ', ".");
        if i > 0 {
            sql.push(',');
        }
        write!(
            sql,
            "({},'{name}','{email}@example.com','{city}','{country}')",
            i + 1
        )
        .unwrap();
    }
    sql.push_str(";INSERT INTO products VALUES ");
    for (i, &(name, category, cents)) in PRODUCTS.iter().enumerate() {
        if i > 0 {
            sql.push(',');
        }
        write!(sql, "({},'{name}','{category}',{})", i + 1, usd(cents)).unwrap();
    }
    sql.push_str(";INSERT INTO inventory VALUES ");
    for i in 0..PRODUCTS.len() {
        let warehouse = ["Rotterdam", "Newark", "Birmingham"][i % 3];
        if i > 0 {
            sql.push(',');
        }
        write!(sql, "({},{},'{warehouse}')", i + 1, (137 + i * 47) % 212).unwrap();
    }
    sql.push(';');
    append_orders(&mut sql);
    sql.push_str(INDEXES);
    db.execute(&sql)?;

    for (i, locale) in ["en-GB", "en-US", "it-IT"].into_iter().enumerate() {
        let (name, city, country) = customer(i);
        let profile = json!({
            "customer_id": i+1, "name": name,
            "location": { "city": city, "country": country },
            "preferences": { "locale": locale, "newsletter": i!=1 },
            "interests": [PRODUCTS[i].1, PRODUCTS[i+8].1]
        });
        db.doc_put("profiles", &(i + 1).to_string(), &profile)?;
    }
    for (k, v) in [
        ("store:currency", "USD"),
        ("store:timezone", "America/New_York"),
        ("checkout:free_shipping_usd", "150"),
    ] {
        db.kv_set(k, v, None)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxigindb::Value::{Int, Text};

    #[test]
    fn commerce_demo_has_matching_prices_and_profiles() -> Result<(), String> {
        let db = Database::memory();
        seed(&db)?;
        let orders = db.execute(DEMO_QUERY)?;
        assert_eq!(
            orders.columns,
            [
                "order_id",
                "customer",
                "city",
                "status",
                "amount",
                "order_date"
            ]
        );
        assert_eq!(orders.rows.len(), 100);
        assert_eq!(orders.rows[0][0], Int(12048));
        assert_eq!(orders.rows[0][1], Text("Olivia Chen".into()));
        for join in [
            "customers c ON o.customer_id=c.id",
            "products p ON o.product_id=p.id WHERE o.amount=p.price",
        ] {
            let result = db.execute(&format!("SELECT COUNT(*) FROM orders o JOIN {join}"))?;
            assert_eq!(result.rows, [vec![Int(ORDERS as i64)]]);
        }
        let days = db.execute("SELECT order_date FROM orders GROUP BY order_date")?;
        assert_eq!(days.rows.len(), 90);
        let revenue = db.execute(REVENUE_QUERY)?;
        assert_eq!(revenue.columns, ["day", "revenue"]);
        assert_eq!(revenue.rows.len(), 30);
        assert_eq!(revenue.rows[0][0], Text("2026-11-21".into()));
        assert_eq!(revenue.rows[29][0], Text("2026-12-20".into()));
        assert_eq!(db.doc_list("profiles", None, 10)?.len(), 3);
        assert_eq!(db.kv_list("", 10)?.len(), 3);
        Ok(())
    }
}
