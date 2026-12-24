use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;

/// All sockets are loopback-only; no GitHub or campus requests are made.
fn serve_once(status: u16, body: &'static str) -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let worker = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "mock was not contacted"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("mock accept failed: {e}"),
            }
        };
        // Windows inherits the listener's nonblocking mode. The client may
        // still be writing its headers, so use the bounded blocking I/O below.
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
            assert!(request.len() < 16384);
        }
        write!(
            stream,
            "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        String::from_utf8(request)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .to_string()
    });
    (url, worker)
}

#[tokio::test]
async fn connection_errors_keep_the_cause_without_the_request_url() {
    // Hold a local port without accepting connections: a short read timeout
    // produces a real reqwest error with a nested cause, independent of locale.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://{}/asset?private-query",
        listener.local_addr().unwrap()
    );
    let error = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(100))
        .build()
        .unwrap()
        .get(&url)
        .send()
        .await
        .unwrap_err();
    let cause = std::error::Error::source(&error).unwrap().to_string();
    let message = format_http_error(error);
    assert!(message.contains(&cause), "missing cause: {message}");
    assert!(!message.contains("private-query"));
    assert!(!message.contains("127.0.0.1"));
}

#[test]
fn proxy_failure_falls_back_to_direct_and_preserves_both_errors() {
    const CHILD: &str = "CNET_UPDATE_NETWORK_TEST_CHILD";
    if let Ok(url) = std::env::var(CHILD) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let result = runtime.block_on(download_asset(&url));
        if std::env::var("CNET_UPDATE_NETWORK_TEST_SUCCESS").unwrap() == "true" {
            assert_eq!(result.unwrap(), b"direct response");
        } else {
            let message = result.unwrap_err();
            assert!(
                message.contains("HTTP 407"),
                "missing proxy error: {message}"
            );
            assert!(
                message.contains("HTTP 503"),
                "missing direct error: {message}"
            );
        }
        return;
    }

    for status in [200, 503] {
        let (proxy_url, proxy) = serve_once(407, "");
        let (origin_url, origin) = serve_once(status, "direct response");
        // Isolate environment variables in a child test process; parallel tests
        // and the user's proxy configuration remain untouched.
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "service::update::network_tests::proxy_failure_falls_back_to_direct_and_preserves_both_errors",
                "--nocapture",
            ])
            .env(CHILD, format!("{origin_url}/asset"))
            .env("CNET_UPDATE_NETWORK_TEST_SUCCESS", (status == 200).to_string());
        for key in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "NO_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "no_proxy",
            "REQUEST_METHOD",
        ] {
            command.env_remove(key);
        }
        // A nonempty unrelated bypass list prevents Windows ProxyOverride from
        // bypassing the loopback mock on machines with a static system proxy.
        command
            .env("HTTP_PROXY", &proxy_url)
            .env("NO_PROXY", "unused.invalid");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let output = command.output().unwrap();
        assert_eq!(
            proxy.join().unwrap(),
            format!("GET {origin_url}/asset HTTP/1.1")
        );
        assert_eq!(origin.join().unwrap(), "GET /asset HTTP/1.1");
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
