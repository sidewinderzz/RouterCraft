//! Which web pages may drive RouterCraft.
//!
//! A browser lets any page on the internet open a WebSocket to `localhost` or to a computer on
//! the shop network, so the server has to look at where a page came from. A program that isn't a
//! browser sends no Origin and is let through to the login (if there is one).

use std::net::IpAddr;

/// "RouterCraft.local:8095" -> ("routercraft.local", Some("8095")); "[::1]:80" -> ("::1", Some("80")).
fn split(h: &str) -> (String, Option<String>) {
    let h = h.trim().trim_end_matches('/').to_ascii_lowercase();
    if let Some((name, rest)) = h.strip_prefix('[').and_then(|r| r.split_once(']')) {
        return (name.to_string(), rest.strip_prefix(':').map(String::from));
    }
    match h.rsplit_once(':') {
        Some((name, port)) if !name.contains(':') => (name.to_string(), Some(port.to_string())),
        _ => (h, None),
    }
}

fn is_loopback(name: &str) -> bool {
    name == "localhost" || name.ends_with(".localhost") || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// May a page from `origin` open the socket of a server it reached as `host`?
pub fn origin_ok(origin: Option<&str>, host: Option<&str>) -> bool {
    let Some(origin) = origin else { return true };
    // RouterCraft's own desktop window driving a RouterCraft on the network.
    if matches!(origin, "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost") {
        return true;
    }
    let Some((scheme, from)) = origin.split_once("://") else { return false };
    let usual = match scheme {
        "http" => "80",
        "https" => "443",
        _ => return false,
    };
    let Some(host) = host else { return false };
    let ((from, from_port), (to, to_port)) = (split(from), split(host));
    // The page this server handed out itself, or one on the same computer (Vite while developing).
    let port = |p: Option<String>| p.unwrap_or_else(|| usual.to_string());
    (from == to && port(from_port) == port(to_port)) || (is_loopback(&from) && is_loopback(&to))
}

/// Is `host` a name only this network can answer for? A page can point a name of its own at an
/// address in the shop after it has loaded (DNS rebinding), and would then pass `origin_ok`.
/// It can't do that with an address, a bare name or a `.local` name. `extra` are names the
/// person running the server allowed.
pub fn host_ok(host: Option<&str>, extra: &[String]) -> bool {
    let Some(host) = host else { return true };
    let (name, _) = split(host);
    let name = name.trim_end_matches('.');
    is_loopback(name)
        || name.parse::<IpAddr>().is_ok()
        || !name.contains('.')
        || [".local", ".lan", ".home", ".home.arpa", ".internal", ".localdomain"].iter().any(|e| name.ends_with(e))
        || extra.iter().any(|x| x.eq_ignore_ascii_case(name))
}

/// Sent with every page and file.
pub const HEADERS: &[(&str, &str)] = &[
    (
        "content-security-policy",
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; \
         worker-src 'self' blob:; frame-src blob:; connect-src 'self' ws: wss:; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
    ),
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
    ("referrer-policy", "no-referrer"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_own_pages_may_connect() {
        let ok = |o: &str, h: &str| origin_ok(Some(o), Some(h));
        assert!(origin_ok(None, Some("localhost:8095")), "a program, not a page");
        assert!(ok("http://localhost:8095", "localhost:8095"));
        assert!(ok("http://routercraft.local:8095", "RouterCraft.local:8095"));
        assert!(ok("http://192.168.1.20:8095", "192.168.1.20:8095"));
        assert!(ok("http://[::1]:8095", "[::1]:8095"));
        assert!(ok("https://shop.example.com", "shop.example.com"), "behind a TLS proxy");
        assert!(ok("http://localhost:5173", "localhost:8095"), "Vite");
        assert!(ok("http://127.0.0.1:5199", "localhost:8095"), "Vite by address");
        assert!(ok("tauri://localhost", "routercraft.local:8095"));
        assert!(ok("http://tauri.localhost", "routercraft.local:8095"));

        assert!(!ok("https://evil.example", "localhost:8095"));
        assert!(!ok("http://evil.example:8095", "routercraft.local:8095"));
        assert!(!ok("http://routercraft.local", "routercraft.local:8095"), "another service on the same computer");
        assert!(!ok("http://localhost:3000", "routercraft.local:8095"));
        assert!(!ok("http://localhost.evil.example", "localhost:8095"));
        assert!(!ok("null", "localhost:8095"), "a file or a sandboxed frame");
        assert!(!ok("file://", "localhost:8095"));
        assert!(!ok("", ""));
        assert!(!origin_ok(Some("http://localhost:8095"), None));
    }

    #[test]
    fn names_from_the_internet_are_refused() {
        for h in ["localhost:8095", "127.0.0.1:8095", "[::1]:8095", "192.168.1.20", "routercraft.local:8095", "gantry:8095", "shop-pc.lan", "routercraft.local."] {
            assert!(host_ok(Some(h), &[]), "{h}");
        }
        for h in ["evil.example:8095", "192.168.1.20.nip.example", "localhost.evil.example", "xlocal.com"] {
            assert!(!host_ok(Some(h), &[]), "{h}");
        }
        assert!(host_ok(Some("Shop.Example.com:8095"), &["shop.example.com".into()]));
    }
}
