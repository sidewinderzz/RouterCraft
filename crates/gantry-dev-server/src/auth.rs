//! Password login for the WebSocket, for a RouterCraft server on the shop network (`--auth <file>`).
//!
//! The password file is JSON `{"hash": "<rounds>$<salt hex>$<pbkdf2-sha256 hex>"}`, the same
//! format the Raspberry Pi setup page writes, so one password opens both. (Without the rounds, as
//! older setup pages wrote it, they are 60 000.) It is read at every login, so a new password
//! applies at once, and sessions made with the old one end.
//!
//! A browser or the desktop app logs in once over the socket (`auth_login`), keeps the random
//! 128-bit session token and shows it on the next connect (`auth_hello`). Five wrong passwords
//! from one address lock it out for 30 seconds, and each further round doubles that.
//! Connections from this computer itself need no login.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const ROUNDS: u32 = 600_000;
const OLD_ROUNDS: u32 = 60_000;
const MAX_SESSIONS: usize = 20;

pub struct Auth {
    file: PathBuf,
    sessions_file: PathBuf,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    tag: String,
    tokens: Vec<String>,
    /// Wrong passwords by address, so one device guessing can't lock the owner out.
    fails: HashMap<IpAddr, Fails>,
}

struct Fails {
    count: u32,
    last: Instant,
    locked_until: Option<Instant>,
}

/// Compare without stopping at the first different byte.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// Ask for a password on the terminal and write its file.
pub fn set_password(file: &std::path::Path) -> Result<(), String> {
    use std::io::Write;
    print!("New password (8 characters or more, shown as you type): ");
    let _ = std::io::stdout().flush();
    let mut pw = String::new();
    std::io::stdin().read_line(&mut pw).map_err(|e| e.to_string())?;
    let pw = pw.trim_end_matches(['\r', '\n']);
    if pw.chars().count() < 8 {
        return Err("The password needs 8 characters or more.".into());
    }
    let text = json!({ "hash": hash_password(pw, ROUNDS) }).to_string();
    gantry_core::files::save_private(file, text).map_err(|e| format!("Couldn't write {}: {e}", file.display()))
}

/// `rounds$salt$hash`, the setup page's format.
fn hash_password(password: &str, rounds: u32) -> String {
    let mut salt = [0u8; 16];
    getrandom::getrandom(&mut salt).expect("random numbers");
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, rounds, &mut out);
    format!("{rounds}${}${}", hex(&salt), hex(&out))
}

fn check(stored: &str, password: &str) -> bool {
    let parts: Vec<&str> = stored.split('$').collect();
    let (rounds, s, d) = match parts[..] {
        [s, d] => (Some(OLD_ROUNDS), s, d),
        [n, s, d] => (n.parse().ok().filter(|n| (1..=10_000_000).contains(n)), s, d),
        _ => return false,
    };
    let (Some(rounds), Some(salt), Some(want)) = (rounds, unhex(s), unhex(d)) else { return false };
    if want.len() < 16 {
        return false;
    }
    let mut got = vec![0u8; want.len()];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, rounds, &mut got);
    same(&got, &want)
}

impl Auth {
    pub fn new(file: PathBuf, data_dir: &std::path::Path) -> Self {
        let sessions_file = data_dir.join("sessions.json");
        let mut inner = Inner::default();
        if let Some(v) = gantry_core::files::read_text(&sessions_file).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
            inner.tag = v.get("tag").and_then(Value::as_str).unwrap_or("").to_string();
            inner.tokens = v.get("tokens").and_then(|t| serde_json::from_value(t.clone()).ok()).unwrap_or_default();
        }
        Self { file, sessions_file, inner: Mutex::new(inner) }
    }

    fn stored_hash(&self) -> Option<String> {
        let v: Value = serde_json::from_str(&gantry_core::files::read_text(&self.file).ok()?).ok()?;
        v.get("hash").and_then(Value::as_str).filter(|h| h.contains('$')).map(str::to_string)
    }

    /// Changes whenever the password does; sessions carry it.
    fn tag_of(hash: &str) -> String {
        hex(&Sha256::digest(hash.as_bytes())[..8])
    }

    fn save(&self, i: &Inner) {
        let _ = gantry_core::files::save_private(&self.sessions_file, json!({ "tag": i.tag, "tokens": i.tokens }).to_string());
    }

    /// A session token from an earlier login, still good for the current password.
    pub fn token_ok(&self, token: &str) -> bool {
        let Some(hash) = self.stored_hash() else { return false };
        let i = self.inner.lock().unwrap();
        i.tag == Self::tag_of(&hash) && i.tokens.iter().any(|t| same(t.as_bytes(), token.as_bytes()))
    }

    pub fn login(&self, password: &str, from: IpAddr) -> Result<String, String> {
        // One guess at a time, whoever makes it.
        let mut i = self.inner.lock().unwrap();
        let now = Instant::now();
        i.fails.retain(|_, f| f.last.elapsed() < Duration::from_secs(3600));
        if let Some(until) = i.fails.get(&from).and_then(|f| f.locked_until).filter(|t| *t > now) {
            return Err(format!("Too many wrong passwords. Wait {} seconds and try again.", (until - now).as_secs() + 1));
        }
        let Some(hash) = self.stored_hash() else {
            return Err("No password is set on this RouterCraft server yet. Set one on the Pi's setup page, or with --set-password.".into());
        };
        if !check(&hash, password) {
            let f = i.fails.entry(from).or_insert(Fails { count: 0, last: now, locked_until: None });
            f.count += 1;
            f.last = now;
            if f.count % 5 == 0 {
                // 30 s, 1 min, 2 min ... up to 32 min.
                f.locked_until = Some(now + Duration::from_secs(30 << (f.count / 5 - 1).min(6)));
            }
            return Err("Wrong password.".into());
        }
        i.fails.remove(&from);
        let tag = Self::tag_of(&hash);
        if i.tag != tag {
            // New password: earlier sessions end.
            i.tag = tag;
            i.tokens.clear();
        }
        let mut b = [0u8; 16];
        getrandom::getrandom(&mut b).map_err(|e| e.to_string())?;
        let token = hex(&b);
        i.tokens.push(token.clone());
        if i.tokens.len() > MAX_SESSIONS {
            i.tokens.remove(0);
        }
        self.save(&i);
        Ok(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_flow() {
        let dir = std::env::temp_dir().join(format!("gantry-auth-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("auth.json");
        std::fs::write(&file, json!({ "hash": hash_password("shop-pass-1", 1000) }).to_string()).unwrap();
        let a = Auth::new(file.clone(), &dir);
        let (pc, phone): (IpAddr, IpAddr) = ("192.168.1.10".parse().unwrap(), "192.168.1.11".parse().unwrap());
        assert!(a.login("nope", pc).is_err());
        let t = a.login("shop-pass-1", pc).unwrap();
        assert!(a.token_ok(&t));
        assert!(!a.token_ok("0123"));
        // A new password ends the old sessions.
        std::fs::write(&file, json!({ "hash": hash_password("shop-pass-2", 1000) }).to_string()).unwrap();
        assert!(!a.token_ok(&t));
        for _ in 0..5 {
            let _ = a.login("wrong", phone);
        }
        assert!(a.login("shop-pass-2", phone).unwrap_err().contains("Too many"));
        assert!(a.login("shop-pass-2", pc).is_ok(), "someone else guessing must not lock the owner out");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn matches_python_setup_page() {
        // hashlib.pbkdf2_hmac('sha256', b'gantry-test', bytes(16), 60000).hex()
        let stored = format!("{}${}", "00".repeat(16), PY_HASH);
        assert!(check(&stored, "gantry-test"));
        assert!(!check(&stored, "gantry-tesT"));
        assert!(check(&format!("60000${stored}"), "gantry-test"));
        // A damaged file opens for nobody.
        for bad in ["", "$", "$$", "0$00$00", "60000$zz$00", "1$$", "x$00$8797e87ecf0efdeacafdd9689138192f"] {
            assert!(!check(bad, "") && !check(bad, "gantry-test"), "{bad}");
        }
    }
    const PY_HASH: &str = "8797e87ecf0efdeacafdd9689138192f568f56dd633fa7ab875643fcfb7654b7";
}
