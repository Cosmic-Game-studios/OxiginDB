//! Closed-loop Paged workload. See benchmarks/contention/README.md.
//! Each timed call is one prepared statement on an Arc<Database>.
use oxigindb::{Database, Prepared, Value, Value::Int};
use std::fmt::Write as _;
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, String>;
const CACHE: usize = 16 << 20;
const ROWS: usize = 16_384;
const WARMUP: usize = 256;
const WRITES: usize = 3_072;

#[derive(Clone, Copy, PartialEq)]
enum Workload {
    Read,
    Insert,
    Update,
    Mixed,
}

impl Workload {
    fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Insert => "insert",
            Self::Update => "update",
            Self::Mixed => "mixed",
        }
    }

    fn requests(self) -> usize {
        match self {
            Self::Read => 8 * WRITES,
            Self::Mixed => 2 * WRITES,
            _ => WRITES,
        }
    }

    // Interleaving the clients by ordinal gives each writer a disjoint
    // slice of the same key set for every concurrency level.
    fn request(self, client: usize, clients: usize, step: usize) -> Request {
        let n = step * clients + client;
        let read = |rows| {
            let x = (n as u64).wrapping_mul(6364136223846793005).wrapping_add(1);
            Request::Read((x >> 24) as usize % rows)
        };
        let permute = |k, rows| (k * 4051 + 31) % rows;
        match self {
            Self::Read => read(ROWS),
            Self::Insert => Request::Insert(ROWS + n),
            Self::Update => Request::Update(permute(n, ROWS)),
            Self::Mixed if (step + client).is_multiple_of(4) => {
                let ordinal = (step / 4) * clients + client;
                Request::Update(ROWS / 2 + permute(ordinal, ROWS / 2))
            }
            Self::Mixed => read(ROWS / 2),
        }
    }
}

enum Request {
    Read(usize),
    Insert(usize),
    Update(usize),
}

fn label(id: usize) -> String {
    format!("item-{id:08}-aisle-{:02}", id % 64)
}

fn qty(id: usize) -> i64 {
    (id % 257) as i64
}

struct Statements {
    read: Prepared,
    insert: Prepared,
    update: Prepared,
}

impl Statements {
    fn prepare(db: &Database) -> Result<Self> {
        Ok(Self {
            read: db.prepare("SELECT qty, label FROM items WHERE id = ?")?,
            insert: db.prepare("INSERT INTO items VALUES (?, ?, ?)")?,
            update: db.prepare("UPDATE items SET qty = ? WHERE id = ?")?,
        })
    }

    fn execute(&self, db: &Database, request: Request) -> Result<Sample> {
        let (stmt, args): (&Prepared, &[Value]) = match request {
            Request::Read(id) => (&self.read, &[Int(id as i64)]),
            Request::Insert(id) => (
                &self.insert,
                &[Int(id as i64), Int(qty(id)), Value::Text(label(id))],
            ),
            Request::Update(id) => (&self.update, &[Int(qty(id) + 1000), Int(id as i64)]),
        };
        let start = Instant::now();
        let result = stmt.execute(db, args)?;
        let latency = start.elapsed();
        if let Request::Read(id) = request {
            assert_eq!(result.rows.len(), 1);
            assert_eq!(result.rows[0][0], Int(qty(id)));
            assert_eq!(result.rows[0][1], Value::Text(label(id)));
        } else {
            assert_eq!(result.affected, 1);
        }
        Ok(Sample {
            latency,
            write: !matches!(request, Request::Read(_)),
        })
    }
}

struct Sample {
    latency: Duration,
    write: bool,
}

fn phase(
    db: &Arc<Database>,
    sql: &Statements,
    case: Workload,
    clients: usize,
    offset: usize,
    count: usize,
) -> Result<(Duration, Vec<Sample>)> {
    assert!(offset.is_multiple_of(4 * clients) && count.is_multiple_of(4 * clients));
    let gate = Barrier::new(clients + 1);
    std::thread::scope(|scope| {
        let jobs = (0..clients)
            .map(|client| {
                let (db, gate) = (Arc::clone(db), &gate);
                scope.spawn(move || -> Result<_> {
                    let mut samples = Vec::with_capacity(count / clients);
                    gate.wait(); // All clients are ready.
                    gate.wait(); // Release after the wall clock starts.
                    for step in offset / clients..(offset + count) / clients {
                        samples.push(sql.execute(&db, case.request(client, clients, step))?);
                    }
                    Ok((Instant::now(), samples))
                })
            })
            .collect::<Vec<_>>();
        let mut samples = Vec::with_capacity(count);
        gate.wait();
        let start = Instant::now();
        gate.wait();
        let mut end = start;
        for job in jobs {
            let (done, local) = job.join().unwrap()?;
            end = end.max(done);
            samples.extend(local);
        }
        Ok((end - start, samples))
    })
}

fn seed(db: &Database) -> Result<()> {
    db.execute("CREATE TABLE items(id INT PRIMARY KEY, qty INT, label TEXT)")?;
    for base in (0..ROWS).step_by(512) {
        let mut sql = String::from("INSERT INTO items VALUES ");
        for id in base..base + 512 {
            if id != base {
                sql.push(',');
            }
            write!(sql, "({id},{},'{}')", qty(id), label(id)).unwrap();
        }
        assert_eq!(db.execute(&sql)?.affected, 512);
    }
    Ok(())
}

fn verify(db: &Database, case: Workload, count: usize) -> Result<()> {
    let rows = ROWS + if case == Workload::Insert { count } else { 0 };
    let (base, updates) = match case {
        Workload::Update => (0, count),
        Workload::Mixed => (ROWS / 2, count / 4),
        _ => (0, 0),
    };
    let mut expected = (0..rows).map(qty).collect::<Vec<_>>();
    for k in 0..updates {
        let id = base + (k * 4051 + 31) % (ROWS - base);
        assert_eq!(expected[id], qty(id));
        expected[id] += 1000;
    }
    let totals = db.execute("SELECT COUNT(*), SUM(qty) FROM items")?;
    assert_eq!(
        totals.rows,
        [vec![Int(rows as i64), Int(expected.iter().sum())]]
    );
    let all = db.execute("SELECT id, qty, label FROM items ORDER BY id")?;
    assert_eq!(all.rows.len(), rows);
    for (id, row) in all.rows.iter().enumerate() {
        assert_eq!(row[0], Int(id as i64));
        assert_eq!(row[1], Int(expected[id]));
        assert_eq!(row[2], Value::Text(label(id)));
    }
    Ok(())
}

fn trial(case: Workload, clients: usize, count: usize) -> Result<()> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let path = dir.path().join("items.oxdb");
    let db = Arc::new(Database::create_paged(&path, CACHE)?);
    seed(&db)?;
    let sql = Statements::prepare(&db)?;
    phase(&db, &sql, case, clients, 0, WARMUP)?;
    let before = db.commit_stats()?;
    let (elapsed, samples) = phase(&db, &sql, case, clients, WARMUP, count)?;
    let after = db.commit_stats()?;
    let tx = after.transactions - before.transactions;
    let syncs = after.syncs - before.syncs;
    let grouped = after.grouped_syncs - before.grouped_syncs;
    assert_eq!(samples.len(), count);
    assert_eq!(samples.iter().filter(|s| s.write).count() as u64, tx);
    assert!(grouped <= syncs && syncs <= tx && (tx == 0 || syncs > 0));
    drop(db);
    verify(&Database::open_paged(path, CACHE)?, case, count + WARMUP)?;

    let report = |name: &str, subset: Option<bool>| {
        let mut times = samples
            .iter()
            .filter(|s| subset.is_none_or(|write| s.write == write))
            .map(|s| s.latency.as_nanos())
            .collect::<Vec<_>>();
        times.sort_unstable();
        let n = times.len();
        let percentile = |p: usize| times[(n * p).div_ceil(100) - 1];
        let throughput = n as f64 / elapsed.as_secs_f64();
        let mean = times.iter().sum::<u128>() as f64 / n as f64;
        println!(
            "{name},{clients},{n},{},{throughput:.2},{mean:.2},{},{},{},{},{tx},{syncs},{grouped}",
            elapsed.as_nanos(),
            percentile(50),
            percentile(95),
            percentile(99),
            percentile(100),
        );
    };
    report(case.name(), None);
    if case == Workload::Mixed {
        report("mixed_read", Some(false));
        report("mixed_update", Some(true));
    }
    Ok(())
}

fn main() -> Result<()> {
    let smoke = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [arg] if arg == "--smoke" => true,
        _ => return Err("Usage: contention [--smoke]".into()),
    };
    println!(
        "case,clients,requests,elapsed_ns,ops_per_s,mean_ns,p50_ns,p95_ns,p99_ns,max_ns,transactions,syncs,grouped_syncs"
    );
    for case in [
        Workload::Read,
        Workload::Insert,
        Workload::Update,
        Workload::Mixed,
    ] {
        for clients in [1, 4, 8] {
            trial(case, clients, if smoke { 256 } else { case.requests() })?;
        }
    }
    Ok(())
}
