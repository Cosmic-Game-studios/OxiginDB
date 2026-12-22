//! A scripted, one-client loopback fixture for SQLx. No installed MySQL,
//! environment credentials, TLS certificates or persistent data are used.
use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

async fn packet(socket: &mut TcpStream, seq: u8, body: &[u8]) {
    assert!(body.len() < 256);
    socket
        .write_all(&[body.len() as u8, 0, 0, seq])
        .await
        .unwrap();
    socket.write_all(body).await.unwrap();
}

async fn receive(socket: &mut TcpStream) -> Vec<u8> {
    let size = socket.read_u32_le().await.unwrap() & 0x00ff_ffff;
    assert!(size < 4096);
    let mut payload = vec![0; size as usize];
    socket.read_exact(&mut payload).await.unwrap();
    payload
}

const EOF: &[u8] = b"\xfe\0\0\x02\0";

async fn fields(socket: &mut TcpStream, seq: &mut u8, n: usize) {
    // ColumnDefinition41, UTF8MB4_GENERAL_CI, VAR_STRING.
    for _ in 0..n {
        packet(
            socket,
            *seq,
            b"\x03def\0\0\0\x01v\x01v\x0c\x2d\0\x80\0\0\0\xfd\0\0\0\0\0",
        )
        .await;
        *seq += 1;
    }
    if n > 0 {
        packet(socket, *seq, EOF).await;
        *seq += 1;
    }
}

async fn result(socket: &mut TcpStream, binary: bool, values: &[&str]) {
    packet(socket, 1, &[values.len() as u8]).await;
    let mut seq = 2;
    fields(socket, &mut seq, values.len()).await;
    let mut row = if binary {
        vec![0; 1 + (values.len() + 2).div_ceil(8)]
    } else {
        vec![]
    };
    for value in values {
        row.push(value.len() as u8);
        row.extend_from_slice(value.as_bytes());
    }
    packet(socket, seq, &row).await;
    packet(socket, seq + 1, EOF).await;
}

async fn select(socket: &mut TcpStream, id: u8, params: u8, marker: &str, values: &[&str]) {
    let prepare = receive(socket).await;
    assert_eq!(prepare[0], 0x16);
    let sql = std::str::from_utf8(&prepare[1..]).unwrap();
    assert!(sql.trim_start().starts_with("SELECT ") && sql.contains(marker));
    packet(
        socket,
        1,
        &[0, id, 0, 0, 0, values.len() as u8, 0, params, 0, 0, 0, 0],
    )
    .await;
    let mut seq = 2;
    fields(socket, &mut seq, params as usize).await;
    fields(socket, &mut seq, values.len()).await;
    let execute = receive(socket).await;
    assert_eq!(&execute[..2], &[0x17, id]);
    result(socket, true, values).await;
}

async fn script(listener: TcpListener, op: Option<Operation>) {
    let (mut socket, _) = listener.accept().await.unwrap();
    socket.set_nodelay(true).unwrap();
    // Minimal protocol 4.1 greeting. Discard the fixture client's response.
    packet(&mut socket,0,b"\x0a8.4.0\0\x01\0\0\0abcdefgh\0\x0d\xa2\x2d\x02\0\0\0\0\0\0\0\0\0\0\0\0\0\0abcdefghijkl\0").await;
    drop(receive(&mut socket).await);
    packet(&mut socket, 2, b"\0\0\0\x02\0\0\0").await;
    select(&mut socket, 1, 0, "DATABASE()", &["demo", "utf8mb4"]).await;
    select(
        &mut socket,
        2,
        2,
        "INFORMATION_SCHEMA.TABLES",
        &["orders", "InnoDB", "130", "8388608", "32768", "0", "1"],
    )
    .await;
    if let Some(op) = op {
        let query = receive(&mut socket).await;
        assert_eq!(query[0], 3);
        assert_eq!(
            &query[1..],
            maintenance_sql("demo", "orders", op).unwrap().as_bytes()
        );
        result(
            &mut socket,
            false,
            &["demo.orders", op.keyword(), "status", "OK"],
        )
        .await;
    }
    // Dry run sends no SQL after the metadata read. Applied operations are
    // sent only once, including OPTIMIZE on an InnoDB table.
    assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
}

#[tokio::test]
async fn complete_sqlx_dry_run_and_confirmed_operations() {
    for op in [None, Some(Operation::Analyze), Some(Operation::Optimize)] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("mysql://fixture@{}/demo", listener.local_addr().unwrap());
        let opts = Options {
            table: Some("orders".into()),
            operation: op,
            apply: op.is_some(),
            ca: None,
        };
        let ((), result) = timeout(Duration::from_secs(3), async {
            tokio::join!(script(listener, op), run(opts, &url))
        })
        .await
        .unwrap();
        result.unwrap();
    }
}
