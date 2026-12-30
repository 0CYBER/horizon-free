use super::*;

/// A frame that comes a byte at a time never completes past the reader's deadline: each byte
/// would restart a plain read timeout, the deadline doesn't move.
#[test]
fn a_frame_trickled_a_byte_at_a_time_ends_at_the_deadline() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let sender = std::thread::spawn(move || {
        let mut client = TcpStream::connect(address).unwrap();
        // A frame of 200 bytes announced, its body sent a byte every 20 ms.
        let _ = client.write_all(&[200, 1]);
        for _ in 0..400 {
            if client.write_all(&[0]).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let (stream, _) = listener.accept().unwrap();
    let mut connection = Connection::from_stream(stream).unwrap();
    let read = Duration::from_secs(30);
    let start = Instant::now();
    connection
        .reader
        .set_deadline(Some(start + Duration::from_millis(300)), read)
        .unwrap();
    let err = connection
        .reader
        .recv()
        .expect_err("no frame within the deadline");
    assert_eq!(err.to_string(), Error::timed_out().to_string());
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    connection.reader.set_deadline(None, read).unwrap();
    drop(connection);
    sender.join().unwrap();
}

/// The same for bytes read with no framing, as the legacy ping reads its answer.
#[test]
fn raw_bytes_trickled_one_at_a_time_end_at_the_deadline() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let sender = std::thread::spawn(move || {
        let mut client = TcpStream::connect(address).unwrap();
        for _ in 0..400 {
            if client.write_all(&[7]).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let (stream, _) = listener.accept().unwrap();
    let mut connection = Connection::from_stream(stream).unwrap();
    let read = Duration::from_secs(30);
    let start = Instant::now();
    connection
        .reader
        .set_deadline(Some(start + Duration::from_millis(300)), read)
        .unwrap();
    assert_eq!(connection.reader.read_raw(3).unwrap(), [7; 3]);
    let err = connection.reader.read_raw(200).expect_err("too slow");
    assert_eq!(err.to_string(), Error::timed_out().to_string());
    let took = start.elapsed();
    assert!(took < Duration::from_secs(2), "{took:?}");
    drop(connection);
    sender.join().unwrap();
}
