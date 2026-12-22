use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{Duration, timeout},
};

const VIEWER: &str = concat!(
    "3497b1ef8c502ad63497b1ef8c502ad6",
    "84ca23179fd0e65b84ca23179fd0e65b"
);
const WRITER: &str = concat!(
    "84ca23179fd0e65b84ca23179fd0e65b",
    "3497b1ef8c502ad63497b1ef8c502ad6"
);

#[test]
fn secrets_are_distinct_and_writer_is_opt_in() {
    assert!(Credentials::new("x".into(), None).is_err());
    assert!(Credentials::new("a".repeat(64), None).is_err());
    assert!(Credentials::new(VIEWER.into(), Some(VIEWER.into())).is_err());
    let c = Credentials::new(VIEWER.into(), None).unwrap();
    assert_eq!(c.verify("viewer", VIEWER.as_bytes()), Some(Role::Viewer));
    assert_eq!(c.verify("writer", VIEWER.as_bytes()), None);
    assert_eq!(c.verify("unknown", VIEWER.as_bytes()), None);
    assert!(
        Credentials::new(
            generate_password().unwrap(),
            Some(generate_password().unwrap())
        )
        .is_ok()
    );
}

fn server() -> Arc<Server> {
    let db = Database::memory();
    db.execute("CREATE TABLE notes (id INTEGER PRIMARY KEY, label TEXT);INSERT INTO notes VALUES(1,'hello')").unwrap();
    Arc::new(Server {
        db,
        credentials: Credentials::new(VIEWER.into(), Some(WRITER.into())).unwrap(),
        queries: Arc::new(Semaphore::new(1)),
    })
}

async fn connect(server: &Arc<Server>) -> TcpStream {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let socket = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    socket.set_nodelay(true).unwrap();
    let (stream, _) = listener.accept().await.unwrap();
    tokio::spawn(wire::serve(
        stream,
        server.clone(),
        tokio::time::Instant::now(),
    ));
    socket
}

async fn send(socket: &mut TcpStream, kind: u8, payload: &[u8]) {
    let mut buf = Vec::new();
    wire::frame(&mut buf, kind, payload);
    socket
        .write_all(if kind == 0 { &buf[1..] } else { &buf })
        .await
        .unwrap();
}

async fn recv(socket: &mut TcpStream, kind: u8) -> Vec<u8> {
    timeout(Duration::from_secs(3), async {
        assert_eq!(socket.read_u8().await.unwrap(), kind);
        let n = socket.read_u32().await.unwrap() as usize;
        assert!((4..=8192).contains(&n));
        let mut data = vec![0; n - 4];
        socket.read_exact(&mut data).await.unwrap();
        data
    })
    .await
    .unwrap()
}

async fn error(socket: &mut TcpStream, code: &str) {
    let payload = recv(socket, b'E').await;
    let text = std::str::from_utf8(&payload).unwrap();
    assert!(text.contains(&format!("C{code}\0")));
    assert!(!text.contains(VIEWER) && !text.contains(WRITER));
}

async fn send_login(socket: &mut TcpStream, user: &str, password: &str) {
    send(socket, 0, &80877103u32.to_be_bytes()).await;
    assert_eq!(socket.read_u8().await.unwrap(), b'N');
    let packet = format!("\0\x03\0\0user\0{user}\0database\0oxigindb\0client_encoding\0UTF8\0\0");
    send(socket, 0, packet.as_bytes()).await;
    assert_eq!(recv(socket, b'R').await, 3u32.to_be_bytes());
    send(socket, b'p', format!("{password}\0").as_bytes()).await;
}

async fn login(socket: &mut TcpStream, user: &str, password: &str) {
    send_login(socket, user, password).await;
    assert_eq!(recv(socket, b'R').await, 0u32.to_be_bytes());
    for _ in 0..6 {
        recv(socket, b'S').await;
    }
    assert_eq!(recv(socket, b'Z').await, b"I");
}

#[tokio::test]
async fn reject_bad_authentication_and_malformed_startup() {
    let s = server();
    let mut c = connect(&s).await;
    send_login(&mut c, "writer", VIEWER).await;
    error(&mut c, "28P01").await;
    assert_eq!(c.read(&mut [0]).await.unwrap(), 0);
    for (fields, code) in [
        ("user\0viewer\0database\0other\0\0", "3D000"),
        (
            "user\0viewer\0user\0writer\0database\0oxigindb\0\0",
            "08P01",
        ),
        ("user\0viewer\0database\0oxigindb\0", "08P01"),
        (
            "user\0viewer\0database\0oxigindb\0application_name\0a\0application_name\0b\0\0",
            "08P01",
        ),
        (
            "user\0viewer\0database\0oxigindb\0client_encoding\0LATIN1\0\0",
            "22023",
        ),
    ] {
        let mut c = connect(&s).await;
        send(&mut c, 0, format!("\0\x03\0\0{fields}").as_bytes()).await;
        error(&mut c, code).await;
    }
}

#[tokio::test]
async fn invalid_negotiation_and_control_frames_fail_before_execution() {
    let s = server();
    let mut c = connect(&s).await;
    send(&mut c, 0, &80877103u32.to_be_bytes()).await;
    assert_eq!(c.read_u8().await.unwrap(), b'N');
    send(&mut c, 0, &80877103u32.to_be_bytes()).await;
    error(&mut c, "08P01").await;

    let mut c = connect(&s).await;
    login(&mut c, "writer", WRITER).await;
    // A Sync message has no body. It is rejected at the header alone.
    c.write_all(b"S\0\0\0\x05").await.unwrap();
    error(&mut c, "08P01").await;
    assert_eq!(c.read(&mut [0]).await.unwrap(), 0);
    assert_eq!(s.db.execute("SELECT id FROM notes").unwrap().rows.len(), 1);
}

#[tokio::test]
async fn simple_queries_enforce_roles_and_recover_at_sync() {
    let s = server();
    let mut c = connect(&s).await;
    login(&mut c, "viewer", VIEWER).await;
    for (sql, state) in [
        ("-- read\nDELETE FROM notes\0", "42501"),
        ("SHOW TABLES; DELETE FROM notes\0", "0A000"),
        ("BEGIN\0", "0A000"),
        ("SELECT FROM\0", "42601"),
    ] {
        send(&mut c, b'Q', sql.as_bytes()).await;
        error(&mut c, state).await;
        recv(&mut c, b'Z').await;
    }
    send(&mut c, b'Q', b"-- empty\n;\0").await;
    assert!(recv(&mut c, b'I').await.is_empty());
    recv(&mut c, b'Z').await;
    let mut w = connect(&s).await;
    login(&mut w, "writer", WRITER).await;
    send(&mut w, b'P', b"\0DELETE FROM notes\0\0\0").await;
    error(&mut w, "0A000").await;
    send(&mut w, b'Q', b"DELETE FROM notes\0").await;
    send(&mut w, b'S', b"").await;
    recv(&mut w, b'Z').await;
    send(&mut w, b'Q', b"UPDATE notes SET label=NULL WHERE id=1\0").await;
    assert_eq!(recv(&mut w, b'C').await, b"UPDATE 1\0");
    recv(&mut w, b'Z').await;
    send(&mut c, b'Q', b"SELECT label FROM notes\0").await;
    recv(&mut c, b'T').await;
    assert_eq!(recv(&mut c, b'D').await, b"\0\x01\xff\xff\xff\xff");
    assert_eq!(recv(&mut c, b'C').await, b"SELECT 1\0");
    recv(&mut c, b'Z').await;
    send(&mut c, b'X', b"").await;
    assert_eq!(c.read(&mut [0]).await.unwrap(), 0);
}

#[tokio::test]
async fn reject_oversized_packets_invalid_strings_and_busy_queries() {
    let s = server();
    let _busy = s.queries.acquire().await.unwrap();
    for len in [0u32, 3, u32::MAX] {
        let mut c = connect(&s).await;
        c.write_u32(len).await.unwrap();
        error(&mut c, "08P01").await;
    }
    let mut c = connect(&s).await;
    login(&mut c, "writer", WRITER).await;
    send(&mut c, b'Q', b"DELETE FROM notes\0").await;
    error(&mut c, "53300").await;
    recv(&mut c, b'Z').await;
    send(&mut c, b'Q', b"DELETE FROM notes\0SHOW TABLES\0").await;
    error(&mut c, "08P01").await;
    assert_eq!(s.db.execute("SELECT id FROM notes").unwrap().rows.len(), 1);
}

#[test]
fn results_are_bounded_and_never_partially_sent() {
    let db = Database::memory();
    let sql = format!(
        "CREATE TABLE t(id INTEGER);INSERT INTO t VALUES {}(1)",
        "(1),".repeat(10_000)
    );
    db.execute(&sql).unwrap();
    assert_eq!(
        sql::execute(&db, Role::Viewer, b"SELECT id FROM t")
            .unwrap_err()
            .0,
        "54000"
    );
    assert!(sql::execute(&db, Role::Viewer, b"SELECT id FROM t LIMIT 2").is_ok());
    assert_eq!(
        sql::execute(&db, Role::Viewer, b"\xff").unwrap_err().0,
        "22021"
    );
    db.execute(&format!(
        "CREATE TABLE words (id INT, body TEXT);INSERT INTO words VALUES (1,'{}')",
        "a".repeat(4096)
    ))
    .unwrap();
    assert_eq!(
        sql::execute(
            &db,
            Role::Viewer,
            b"SELECT body FROM t JOIN words ON t.id=words.id LIMIT 1100"
        )
        .unwrap_err()
        .0,
        "54000"
    );
}

#[tokio::test]
async fn inferred_oids_text_bind_mixed_formats_and_suspended_portal() {
    let s = server();
    s.db.execute("INSERT INTO notes VALUES (2,'two')").unwrap();
    let mut c = connect(&s).await;
    login(&mut c, "viewer", VIEWER).await;
    let parse=b"find\0SELECT id, label AS \"a$4\" FROM notes WHERE label <> '$3''?' AND label<>$2 AND (id>=$1 OR id=$1) /* $5 */ ORDER BY id -- $6\n\0\0\0";
    send(&mut c, b'P', parse).await;
    recv(&mut c, b'1').await;
    send(&mut c, b'D', b"Sfind\0").await;
    assert_eq!(recv(&mut c, b't').await, b"\0\x02\0\0\0\x14\0\0\0\x19");
    let desc = recv(&mut c, b'T').await;
    assert_eq!(&desc[..5], b"\0\x02id\0");
    assert_eq!(&desc[21..27], b"\0\0a$4\0");
    send(&mut c, b'S', b"").await;
    recv(&mut c, b'Z').await;

    send(
        &mut c,
        b'B',
        b"page\0find\0\0\0\0\x02\0\0\0\x011\0\0\0\x01x\0\x02\0\x01\0\0",
    )
    .await;
    recv(&mut c, b'2').await;
    send(&mut c, b'D', b"Ppage\0").await;
    let portal = recv(&mut c, b'T').await;
    assert_eq!(&portal[21..23], b"\0\x01");
    send(&mut c, b'E', b"page\0\0\0\0\x01").await;
    let row = recv(&mut c, b'D').await;
    assert_eq!(&row[6..14], &1i64.to_be_bytes());
    assert_eq!(&row[18..], b"hello");
    recv(&mut c, b's').await;
    s.db.execute("UPDATE notes SET label='changed' WHERE id=2")
        .unwrap();
    send(&mut c, b'E', b"page\0\0\0\0\0").await;
    let row = recv(&mut c, b'D').await;
    assert_eq!(&row[6..14], &2i64.to_be_bytes());
    assert_eq!(&row[18..], b"two");
    assert_eq!(recv(&mut c, b'C').await, b"SELECT 2\0");
    send(&mut c, b'C', b"Sfind\0").await;
    recv(&mut c, b'3').await;
    send(&mut c, b'D', b"Ppage\0").await;
    error(&mut c, "34000").await;
    send(&mut c, b'S', b"").await;
    recv(&mut c, b'Z').await;
}

#[test]
fn extended_errors_and_session_limits() {
    let s = server();
    let mut session = extended::Extended::default();
    let mut call = |kind, body: &[u8]| session.handle(&s.db, Role::Viewer, kind, body);
    for (parse, expected) in [
        ("BEGIN", "0A000"),
        ("SELECT id FROM notes WHERE id=$0", "42P02"),
        ("SELECT id FROM notes WHERE id=$2", "42P02"),
        ("SELECT id FROM notes WHERE id=$1 AND label=$1", "42804"),
        ("SELECT id FROM notes WHERE $1 IS NULL", "42P18"),
        ("SELECT id FROM notes WHERE label=?", "42P02"),
        ("DELETE FROM notes WHERE id=$1", "42501"),
        ("SELECT id FROM notes;DELETE FROM notes", "42601"),
    ] {
        let body = format!("\0{parse}\0\0\0");
        assert_eq!(
            call(b'P', body.as_bytes()).unwrap_err().0,
            expected,
            "{parse}"
        );
    }
    let mut parse = b"\0SELECT id FROM notes WHERE id=$1\0\0\x01".to_vec();
    parse.extend_from_slice(&17u32.to_be_bytes());
    assert_eq!(call(b'P', &parse).unwrap_err().0, "0A000");
    call(b'P', b"\0SELECT id FROM notes WHERE id=$1\0\0\0").unwrap();
    assert_eq!(call(b'B', b"\0\0\0\0\0\0\0\0").unwrap_err().0, "08P01");
    assert_eq!(
        call(b'B', b"\0\0\0\x01\0\x01\0\x01\0\0\0\x01x\0\0")
            .unwrap_err()
            .0,
        "22P03"
    );
    assert_eq!(
        call(b'B', b"\0\0\0\0\0\x01\xff\xff\xff\xfe\0\0")
            .unwrap_err()
            .0,
        "08P01"
    );
    assert_eq!(
        call(b'B', b"\0\0\0\0\0\x01\0\0\0\x01x\0\0").unwrap_err().0,
        "22P02"
    );
    call(b'C', b"S\0").unwrap();
    for i in 0..32 {
        call(b'P', format!("{i}\0SELECT id FROM notes\0\0\0").as_bytes()).unwrap();
    }
    assert_eq!(
        call(b'P', b"1\0SELECT id FROM notes\0\0\0").unwrap_err().0,
        "42P05"
    );
    assert_eq!(
        call(b'P', b"new\0SELECT id FROM notes\0\0\0")
            .unwrap_err()
            .0,
        "54000"
    );
    assert_eq!(s.db.execute("SELECT id FROM notes").unwrap().rows.len(), 1);
}

#[test]
fn binary_parameters_are_bound_as_values_and_nulls_retain_column_types() {
    let s = server();
    s.db.execute(
        "CREATE TABLE flags (n REAL, ok BOOL, info TEXT);INSERT INTO flags VALUES (1.25,TRUE,NULL)",
    )
    .unwrap();
    let mut session = extended::Extended::default();
    let mut call = |kind, body: &[u8]| session.handle(&s.db, Role::Viewer, kind, body);
    call(
        b'P',
        b"\0SELECT n,ok,info FROM flags WHERE n=$1 AND ok=$2\0\0\0",
    )
    .unwrap();
    let bind = |n: f64| {
        let mut bytes = b"\0\0\0\x01\0\x01\0\x02\0\0\0\x08".to_vec();
        bytes.extend(n.to_be_bytes());
        bytes.extend_from_slice(b"\0\0\0\x01\x01\0\x01\0\x01");
        bytes
    };
    assert_eq!(call(b'B', &bind(f64::NAN)).unwrap_err().0, "22P03");
    call(b'B', &bind(1.25)).unwrap();
    let row = call(b'E', b"\0\0\0\0\0").unwrap();
    assert_eq!(row[0], b'D');
    assert_eq!(&row[11..19], &1.25f64.to_be_bytes());
    assert_eq!(&row[19..28], b"\0\0\0\x01\x01\xff\xff\xff\xff");
    session.simple();
    assert_eq!(
        session
            .handle(&s.db, Role::Viewer, b'D', b"S\0")
            .unwrap_err()
            .0,
        "26000"
    );
}
