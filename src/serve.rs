use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use anyhow::Result;

pub struct Share {
    pub port: u16,
    pub token: String,
}

pub fn start(body: Vec<u8>) -> Result<Share> {
    let token = token();
    let listener = TcpListener::bind("0.0.0.0:0")?;
    let port = listener.local_addr()?.port();
    let expected = format!("/{token}/Install-Shuttle.ps1");
    thread::spawn(move || {
        for stream in listener.incoming().take(32) {
            if let Ok(stream) = stream {
                let _ = answer(stream, &expected, &body);
            }
        }
    });
    Ok(Share { port, token })
}

fn answer(mut stream: TcpStream, expected: &str, body: &[u8]) -> Result<()> {
    let mut buf = [0u8; 1024];
    let n = stream.read(&mut buf).unwrap_or(0);
    let request = String::from_utf8_lossy(&buf[..n]);
    let path = request.split_whitespace().nth(1).unwrap_or("");
    if path != expected {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return Ok(());
    }
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=Install-Shuttle.ps1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    Ok(())
}

fn token() -> String {
    let mut bytes = [0u8; 6];
    if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
        use std::io::Read as _;
        let _ = file.read_exact(&mut bytes);
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
