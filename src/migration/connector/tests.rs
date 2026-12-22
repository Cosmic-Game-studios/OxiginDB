use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

#[test]
fn url_checks_do_not_echo_passwords_or_allow_weaker_remote_tls() {
    for (source, url) in [
        (
            Source::Postgres,
            "postgres://u:secret@remote/db?sslmode=disable",
        ),
        (Source::MySql, "mysql://u:secret@remote/db?socket=file"),
        (Source::Postgres, "postgresql://u:secret@%2Frun%2Fpg/db"),
        (Source::MySql, "mysql://u:secret@localhost/mysql"),
        (Source::Postgres, "postgres://u:secret@host:0/db"),
        (Source::MySql, "mysql://u:secret@host:3306/"),
        (Source::MySql, "mysql://u:secret@host:3306/sales#debug"),
        (Source::Postgres, "postgres://u@remote/db"),
        (Source::MySql, "mysql://u:secret%00@remote/db"),
    ] {
        let Err(error) = settings(source, url) else {
            panic!("Accepted a restricted URL")
        };
        assert!(!error.contains("secret"));
    }
    let Settings::Postgres(pg) = settings(
        Source::Postgres,
        "postgres://reader:s%40fe@example.invalid/archive",
    )
    .unwrap() else {
        panic!()
    };
    assert!(matches!(pg.get_ssl_mode(), PgSslMode::VerifyFull));
    assert_eq!(pg.get_port(), 5432);
    let Settings::MySql(my) = settings(
        Source::MySql,
        "mysql://reader:s%40fe@example.invalid/archive",
    )
    .unwrap() else {
        panic!()
    };
    assert!(matches!(my.get_ssl_mode(), MySqlSslMode::VerifyIdentity));
    let Settings::MySql(my) =
        settings(Source::MySql, "mysql://reader:s%40fe@localhost/archive").unwrap()
    else {
        panic!()
    };
    assert_eq!(my.get_host(), "127.0.0.1");
}

fn column<'a>(name: &'a str, ty: &'a str) -> [Option<&'a str>; 6] {
    [
        Some("ledger"),
        Some(name),
        Some(ty),
        Some("0"),
        Some("plain"),
        Some(""),
    ]
}

#[test]
fn types_indexes_and_delimiters_fail_closed() {
    use Source::*;
    assert_eq!(
        dialect::table(Postgres, "a\";--").unwrap(),
        "public.\"a\"\";--\""
    );
    assert_eq!(
        dialect::table(MySql, "a\x60;--").unwrap(),
        "\x60a\x60\x60;--\x60"
    );
    for name in ["", "schema.name", "a\0b", "*", "x\ny"] {
        assert!(dialect::quote(MySql, name).is_err());
    }
    for source in [MySql, Postgres] {
        let mut catalog = catalog::Catalog::new(source);
        for issue in [
            "view",
            "foreign",
            "trigger",
            "constraint",
            "engine",
            "partition",
            "rls",
        ] {
            assert!(catalog.table(&[Some("ledger"), Some(issue)]).is_err());
        }
        catalog.table(&[Some("ledger"), Some("ok")]).unwrap();
        for ty in [
            "binary", "bytea", "enum", "char", "bpchar", "blob", "custom",
        ] {
            assert!(catalog.column(&column("payload", ty)).is_err());
        }
        let mut generated = column("payload", "text");
        generated[4] = Some("generated");
        assert!(catalog.column(&generated).is_err());
        assert!(
            catalog
                .index(&[Some("ledger"), Some("ix"), Some(""), Some("unsupported")])
                .is_err()
        );
        let types = if source == MySql {
            ["bigint unsigned", "decimal", "float", "double"]
        } else {
            ["uuid", "numeric", "float4", "float8"]
        };
        for (i, ty) in types.iter().enumerate() {
            catalog.column(&column(&format!("v{i}"), ty)).unwrap();
        }
        let (_, scans) = catalog.finish().unwrap();
        let wire = [
            Some("18446744073709551615"),
            Some("123456789012345678.1200"),
            Some("0.1"),
            Some("0.1"),
        ];
        let (row, size) = scans[0].decode(&wire).unwrap();
        assert_eq!(size, 128 + 20 + 23);
        assert_eq!(row[0], Value::Text(wire[0].unwrap().into()));
        assert_eq!(row[1], Value::Text(wire[1].unwrap().into()));
        assert_eq!(row[2], Value::Real((0.1f32 as f64).into()));
        assert_eq!(row[3], Value::Real(0.1.into()));
        for bad in ["NaN", "-Infinity", "1e-500", "value-that-must-not-leak"] {
            let mut wire = wire;
            wire[2] = Some(bad);
            assert!(!scans[0].decode(&wire).unwrap_err().contains(bad));
        }
    }
}

// Scripted SQLx peers use the actual text protocols. No external service,
// inherited source credentials, or writes to a database server are involved.
struct Reply {
    command: String,
    count: usize,
    rows: Vec<Vec<Option<String>>>,
}

fn reply<const N: usize>(command: &str, rows: &[[&str; N]]) -> Reply {
    Reply {
        command: command.into(),
        count: N,
        rows: rows
            .iter()
            .map(|r| r.iter().map(|s| Some((*s).into())).collect())
            .collect(),
    }
}
fn command(sql: &str) -> Reply {
    reply::<0>(sql, &[])
}

fn script(source: Source, preview: bool, bad_count: bool) -> Vec<Reply> {
    let mysql = source == Source::MySql;
    let q = dialect::queries(source).unwrap();
    let mut replies = Vec::new();
    if mysql {
        replies.push(command("SET time_zone='+00:00',NAMES utf8mb4;"));
    }
    replies.extend(q.begin.iter().map(|stmt| command(stmt)));
    assert!(replies.iter().any(|r| r.command.contains("READ ONLY")));
    assert!(
        replies
            .iter()
            .any(|r| r.command.contains("REPEATABLE READ"))
    );
    let check = if mysql {
        [
            "fixture",
            "8.4.0",
            "utf8mb4",
            "utf8mb4",
            "+00:00",
            "REPEATABLE-READ",
        ]
    } else {
        ["fixture", "170000", "UTF8", "on", "UTC", "repeatable read"]
    };
    replies.push(reply(q.verify, &[check]));
    replies.push(reply(q.tables, &[["ledger", "ok"]]));
    let table = dialect::table(source, "ledger").unwrap();
    replies.push(reply::<3>(&format!("SELECT * FROM {table} LIMIT 0"), &[]));
    replies.push(reply(
        q.columns,
        &[
            [
                "ledger",
                "id",
                if mysql { "bigint" } else { "int8" },
                "0",
                "default",
                "",
            ],
            [
                "ledger",
                "label",
                "varchar",
                "1",
                "plain",
                "source_collation",
            ],
            [
                "ledger",
                "price",
                if mysql { "decimal" } else { "numeric" },
                "0",
                "plain",
                "",
            ],
        ],
    ));
    replies.push(reply(
        q.indexes,
        &[
            ["ledger", "pk", "id", "primary"],
            ["ledger", "label_index", "label", "index"],
        ],
    ));
    if !preview {
        let rows_sql = if mysql {
            "SELECT \x60id\x60, \x60label\x60, CAST(\x60price\x60 AS CHAR CHARACTER SET utf8mb4) FROM \x60ledger\x60"
        } else {
            "SELECT \"id\"::text, \"label\"::text, \"price\"::text FROM public.\"ledger\""
        };
        let mut values = reply::<3>(rows_sql, &[]);
        for i in 1..=1025 {
            values.rows.push(vec![
                Some(i.to_string()),
                (i % 2 == 1).then(|| "Köln 'quoted'".into()),
                Some("9876543210123456789.0100".into()),
            ]);
        }
        replies.push(values);
        replies.push(reply(
            &format!("SELECT COUNT(*) FROM {table}"),
            &[[if bad_count { "1024" } else { "1025" }]],
        ));
    }
    if !bad_count {
        replies.push(command("ROLLBACK"));
    }
    replies
}

async fn mysql_recv(socket: &mut TcpStream) -> Vec<u8> {
    let size = socket.read_u32_le().await.unwrap() & 0x00ff_ffff;
    assert!(size < 16 * 1024);
    let mut data = vec![0; size as usize];
    socket.read_exact(&mut data).await.unwrap();
    data
}

fn packet(out: &mut Vec<u8>, n: usize, body: &[u8]) {
    assert!(body.len() < 256);
    out.extend([body.len() as u8, 0, 0, n as u8]);
    out.extend(body);
}

async fn mysql(socket: &mut TcpStream, replies: Vec<Reply>) {
    let mut buf = Vec::new();
    packet(
        &mut buf,
        0,
        b"\x0a8.4.0\0\x01\0\0\0abcdefgh\0\x0d\xa2\x2d\x02\0\0\0\0\0\0\0\0\0\0\0\0\0\0abcdefghijkl\0",
    );
    socket.write_all(&buf).await.unwrap();
    drop(mysql_recv(socket).await);
    buf.clear();
    const OK: &[u8] = b"\0\0\0\x02\0\0\0";
    const EOF: &[u8] = b"\xfe\0\0\x02\0";
    packet(&mut buf, 2, OK);
    socket.write_all(&buf).await.unwrap();
    for r in replies {
        let data = mysql_recv(socket).await;
        assert_eq!(data[0], 3);
        assert_eq!(std::str::from_utf8(&data[1..]).unwrap(), r.command);
        buf.clear();
        if r.count == 0 {
            packet(&mut buf, 1, OK);
        } else {
            packet(&mut buf, 1, &[r.count as u8]);
            for i in 0..r.count {
                packet(
                    &mut buf,
                    i + 2,
                    b"\x03def\0\0\0\x01v\x01v\x0c\x2d\0\x80\0\0\0\xfd\0\0\0\0\0",
                );
            }
            packet(&mut buf, r.count + 2, EOF);
            let mut seq = r.count + 3;
            for row in r.rows {
                let mut data = Vec::new();
                for cell in row {
                    if let Some(s) = cell {
                        data.push(s.len() as u8);
                        data.extend(s.bytes());
                    } else {
                        data.push(0xfb);
                    }
                }
                packet(&mut buf, seq, &data);
                seq += 1;
            }
            packet(&mut buf, seq, EOF);
        }
        socket.write_all(&buf).await.unwrap();
    }
}

fn frame(out: &mut Vec<u8>, kind: u8, body: &[u8]) {
    out.push(kind);
    out.extend(((body.len() + 4) as u32).to_be_bytes());
    out.extend(body);
}

async fn pg_recv(socket: &mut TcpStream) -> Vec<u8> {
    let size = socket.read_u32().await.unwrap();
    assert!((4..16384).contains(&size));
    let mut data = vec![0; size as usize - 4];
    socket.read_exact(&mut data).await.unwrap();
    data
}

async fn postgres(socket: &mut TcpStream, replies: Vec<Reply>) {
    let startup = pg_recv(socket).await;
    assert_eq!(&startup[..4], &196608u32.to_be_bytes());
    let mut buf = Vec::new();
    frame(&mut buf, b'R', &0u32.to_be_bytes());
    frame(&mut buf, b'Z', b"I");
    socket.write_all(&buf).await.unwrap();
    for r in replies {
        assert_eq!(socket.read_u8().await.unwrap(), b'Q');
        let data = pg_recv(socket).await;
        assert_eq!(
            std::str::from_utf8(&data[..data.len() - 1]).unwrap(),
            r.command
        );
        buf.clear();
        if r.count > 0 {
            let mut desc = (r.count as i16).to_be_bytes().to_vec();
            for _ in 0..r.count {
                desc.extend(b"v\0\0\0\0\0\0\0\0\0\0\x19\xff\xff\xff\xff\xff\xff\0\0");
            }
            frame(&mut buf, b'T', &desc);
            for row in r.rows {
                let mut data = (r.count as i16).to_be_bytes().to_vec();
                for cell in row {
                    if let Some(s) = cell {
                        data.extend((s.len() as i32).to_be_bytes());
                        data.extend(s.bytes());
                    } else {
                        data.extend((-1i32).to_be_bytes());
                    }
                }
                frame(&mut buf, b'D', &data);
            }
        }
        frame(&mut buf, b'C', b"SELECT 0\0");
        frame(
            &mut buf,
            b'Z',
            if r.command == "ROLLBACK" { b"I" } else { b"T" },
        );
        socket.write_all(&buf).await.unwrap();
    }
}

struct Capture {
    preview: bool,
    plans: usize,
    batches: Vec<usize>,
    db: crate::Database,
}

impl Sink for Capture {
    fn plan(&mut self, plan: Plan) -> Result<bool> {
        self.plans += 1;
        assert_eq!(plan.tables.len(), 1);
        let t = &plan.tables[0];
        assert!(t.columns[0].primary);
        assert_eq!(
            t.indexes,
            vec![("label_index".into(), "label".into(), false)]
        );
        assert!(plan.warnings.iter().any(|w| w.contains("source_collation")));
        if !self.preview {
            self.db.execute_parsed(&[crate::Statement::CreateTable {
                table: t.name.clone(),
                columns: t.columns.clone(),
                if_not_exists: false,
            }])?;
        }
        Ok(!self.preview)
    }
    fn rows(&mut self, table: &str, rows: Vec<Row>) -> Result<()> {
        self.batches.push(rows.len());
        self.db.execute_parsed(&[crate::Statement::Insert {
            table: table.into(),
            columns: vec![],
            rows,
        }])?;
        Ok(())
    }
}

#[tokio::test]
async fn streamed_sqlx_transfers_both_protocols() {
    for source in [Source::MySql, Source::Postgres] {
        for (preview, bad_count) in [(true, false), (false, false), (false, true)] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let scheme = if source == Source::MySql {
                "mysql"
            } else {
                "postgres"
            };
            let url = format!("{scheme}://user:fixture-only@{addr}/fixture");
            let mut sink = Capture {
                preview,
                plans: 0,
                batches: vec![],
                db: crate::Database::memory(),
            };
            let serve = async {
                let (mut socket, _) = listener.accept().await.unwrap();
                socket.set_nodelay(true).unwrap();
                let replies = script(source, preview, bad_count);
                if source == Source::MySql {
                    mysql(&mut socket, replies).await
                } else {
                    postgres(&mut socket, replies).await
                }
            };
            let (_, result) = timeout(Duration::from_secs(8), async {
                tokio::join!(serve, transfer(source, &url, &mut sink))
            })
            .await
            .unwrap();
            if bad_count {
                assert!(result.unwrap_err().contains("row count mismatch"))
            } else {
                result.unwrap()
            }
            assert_eq!(sink.plans, 1);
            if preview {
                assert!(sink.batches.is_empty());
            } else {
                assert_eq!(sink.batches, [1024, 1]);
                let rows = sink
                    .db
                    .execute("SELECT id,label,price FROM ledger ORDER BY id")
                    .unwrap()
                    .rows;
                assert_eq!(rows.len(), 1025);
                assert_eq!(rows[0][1], Value::Text("Köln 'quoted'".into()));
                assert_eq!(rows[1][1], Value::Null);
                assert_eq!(
                    rows[1024][2],
                    Value::Text("9876543210123456789.0100".into())
                );
            }
        }
    }
}
