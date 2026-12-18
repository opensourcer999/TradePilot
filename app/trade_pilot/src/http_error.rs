//! The HTTP client of the app and the texts for the log and the screens about a failed request, without the address: `ureq` writes the
//! address into some errors, a webhook address carries its secret, and the translation service gets the text and an optional contact
//! address in the query. None of that belongs in a log.

use std::time::Duration;

/// A client whose requests end after `limit`, the reading of the answer included. It connects directly: proxy variables of the
/// environment are ignored, so a signal to the receiver on this computer never takes a detour.
#[must_use]
pub fn client(limit: Duration) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(limit)).proxy(None).build().new_agent()
}

/// The reason a request failed, in words and without the address: `HTTP 429` for an answer with an error status, the kind of the
/// failure (and what it says) for a connection that did not work.
#[must_use]
pub fn error_text(error: &ureq::Error) -> String {
    match error {
        ureq::Error::StatusCode(code) => format!("HTTP {code}"),
        ureq::Error::BadUri(_) | ureq::Error::RequireHttpsOnly(_) => "the address is not valid".to_string(),
        // The part after the colon can hold the address of a redirect.
        ureq::Error::Protocol(reason) => format!("protocol: {}", reason.to_string().split(':').next().unwrap_or_default()),
        ureq::Error::Io(reason) => format!("network error: {reason}"),
        other => other.to_string(),
    }
}

/// The host of an address (`hooks.slack.com` of `https://hooks.slack.com/services/T0/B0/secret`): without scheme, login, port, path and
/// query, so it names the target without giving away what only the owner of the address should know.
#[must_use]
pub fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    host.split_once(':').map_or(host, |(name, _)| name)
}

/// Whether `url` sends in plain text to another computer: `http://` to a host that is not this computer (`localhost` or a loopback
/// address). What goes there can be read on the way.
#[must_use]
pub fn plain_text_to_another_computer(url: &str) -> bool {
    let url = url.trim();
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    if !scheme.eq_ignore_ascii_case("http") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    // An IPv6 address stands in brackets, as its colons would read as the port.
    let host = match authority.strip_prefix('[') {
        Some(bracketed) => bracketed.split_once(']').map_or(bracketed, |(address, _)| address),
        None => host_of(url),
    };
    let local = host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|address| address.is_loopback());
    !local
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_http_to_another_computer_is_named() {
        assert!(plain_text_to_another_computer("http://hooks.example.com/trade"));
        assert!(plain_text_to_another_computer(" HTTP://192.168.1.20:8080/x "));
        assert!(!plain_text_to_another_computer("https://hooks.example.com/trade"));
        assert!(!plain_text_to_another_computer("http://localhost:5000/hook"));
        assert!(!plain_text_to_another_computer("http://127.0.0.1/hook"));
        assert!(!plain_text_to_another_computer("http://[::1]:8080/hook"));
        assert!(plain_text_to_another_computer("http://[2001:db8::1]/hook"));
        assert!(!plain_text_to_another_computer(""));
    }

    /// A server on this computer that gives one request the answer `answer`; the result is its port.
    fn answering(answer: &'static str) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
        let port = listener.local_addr().expect("its address").port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buffer = [0_u8; 1024];
                let _ = stream.read(&mut buffer);
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        port
    }

    #[test]
    fn a_failed_connection_is_described_without_its_address_and_query() {
        let error = client(Duration::from_secs(5))
            .get("http://127.0.0.1:9/get")
            .query("q", "SECRET NEWS TEXT")
            .query("de", "private@example.com")
            .call()
            .expect_err("nothing listens on the port");
        let text = error_text(&error);
        for secret in ["SECRET", "private", "127.0.0.1", "q=", "http"] {
            assert!(!text.contains(secret), "{text}");
        }
        assert_ne!(text, "");
    }

    #[test]
    fn an_answer_with_an_error_status_is_described_by_its_code() {
        let port = answering("HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let error = client(Duration::from_secs(2)).get(format!("http://127.0.0.1:{port}/get?q=SECRET")).call().expect_err("the answer is an error");
        assert_eq!(error_text(&error), "HTTP 429");
    }

    #[test]
    fn an_invalid_address_is_not_repeated_in_the_text() {
        for address in ["hooks.example.com/SECRET", "/SECRET", "ftp://example.com/SECRET", "https://exa mple.com/SECRET", ""] {
            let error = client(Duration::from_secs(2)).post(address).send("{}").expect_err("the address is not valid");
            let text = error_text(&error);
            assert!(!text.is_empty() && !text.contains("SECRET") && !text.contains("example"), "{address}: {text}");
        }
    }

    #[test]
    fn the_target_of_a_malformed_redirect_is_not_repeated_in_the_text() {
        let port = answering("HTTP/1.1 302 Found\r\nLocation: http://exa mple.com/SECRET\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let error = client(Duration::from_secs(2)).get(format!("http://127.0.0.1:{port}/")).call().expect_err("the redirect leads nowhere");
        let text = error_text(&error);
        assert!(!text.contains("SECRET"), "{text}");
    }

    #[test]
    fn a_server_that_does_not_answer_ends_in_a_timeout() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
        let port = listener.local_addr().expect("its address").port();
        let error = client(Duration::from_millis(200)).get(format!("http://127.0.0.1:{port}/")).call().expect_err("nobody answers");
        assert!(error_text(&error).contains("timeout"), "{}", error_text(&error));
    }

    /// Needs the internet: `cargo test -- --ignored https`.
    #[test]
    #[ignore = "needs the internet"]
    fn an_https_address_can_be_read() {
        let answer = client(Duration::from_secs(10)).get("https://example.com/").call().expect("the site answers");
        assert_eq!(answer.status().as_u16(), 200);
    }

    #[test]
    fn only_the_host_of_an_address_is_named() {
        assert_eq!(host_of("https://hooks.slack.com/services/T0/B0/secret"), "hooks.slack.com");
        assert_eq!(host_of("https://user:pass@example.org:8443/path?token=abc#x"), "example.org");
        assert_eq!(host_of("http://127.0.0.1:8080/signal"), "127.0.0.1");
        assert_eq!(host_of("example.com/hook"), "example.com");
        assert_eq!(host_of(""), "");
    }
}
