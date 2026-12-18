//! The handshake of the local connection on Windows (DESIGN.md section 11a), as pure functions: the
//! daemon and the command (`smurg_daemon::local::tcp`) both build on these, so there is one
//! definition of it. (Up to 0.10.0 the desktop app's shell was a third user.)
//!
//! The daemon writes a private address file (`run/daemon.sock`) that names a port on `127.0.0.1`, a key
//! of this daemon run and the daemon's process ([`Endpoint`]). Each connection starts with three lines
//! (`nc`, `ns`: 16 random bytes in hex; a proof: BLAKE2s-256 over the key, a label, both nonces and the
//! rest of the line, in hex):
//!
//! ```text
//! client: smurg-local 1 <nc>
//! daemon: <ns> <proof "daemon">
//! client: <pid> <proof "client">
//! ```
//!
//! The client checks the daemon's proof before it sends anything else, so a program that only holds the
//! port gets one random number. The daemon checks the client's proof before it reads a request. Neither
//! end sends the key. Reading and writing the lines is the caller's: this module has no I/O.

use blake2::{Blake2s256, Digest};

/// The key of one daemon run.
pub type Key = [u8; 32];

/// The first words of the client's first line.
pub const HELLO: &str = "smurg-local 1";

/// The longest handshake line, without its newline.
pub const MAX_LINE: usize = 256;

/// Why a handshake or an address file was refused.
pub type Refusal = &'static str;

/// The address file's content: where the daemon listens and the key of this run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// The port on `127.0.0.1`.
    pub port: u16,
    /// The key.
    pub key: Key,
    /// The daemon's process.
    pub pid: u32,
}

impl Endpoint {
    /// Reads the text of an address file.
    pub fn parse(text: &str) -> Result<Endpoint, Refusal> {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|_| "not an address file")?;
        let port = v
            .get("port")
            .and_then(serde_json::Value::as_u64)
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p != 0)
            .ok_or("the address file names no port")?;
        let key = v
            .get("key")
            .and_then(serde_json::Value::as_str)
            .and_then(|k| hex::decode(k).ok())
            .and_then(|k| Key::try_from(k).ok())
            .ok_or("the address file holds no key")?;
        let pid = v
            .get("pid")
            .and_then(serde_json::Value::as_u64)
            .and_then(|p| u32::try_from(p).ok())
            .filter(|p| *p != 0)
            .ok_or("the address file names no process")?;
        Ok(Endpoint { port, key, pid })
    }

    /// The text of the address file, with its newline.
    pub fn to_text(&self) -> String {
        let text = serde_json::json!({ "port": self.port, "key": hex::encode(self.key), "pid": self.pid });
        format!("{text}\n")
    }
}

/// The proof of `role` for the nonces `nc` and `ns` and the text `rest`.
pub fn proof(key: &Key, role: &str, nc: &str, ns: &str, rest: &str) -> String {
    let mut h = Blake2s256::new();
    for part in [
        key.as_slice(),
        role.as_bytes(),
        nc.as_bytes(),
        ns.as_bytes(),
        rest.as_bytes(),
    ] {
        // Each part with its length, so that no two different inputs give the same bytes.
        h.update((part.len() as u64).to_le_bytes());
        h.update(part);
    }
    hex::encode(h.finalize())
}

/// True for a nonce: 32 hex digits.
pub fn is_nonce(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A fresh nonce from the operating system's RNG.
#[cfg(feature = "rand")]
pub fn nonce() -> crate::Result<String> {
    Ok(hex::encode(crate::hash::random::<16>()?))
}

/// A fresh key from the operating system's RNG.
#[cfg(feature = "rand")]
pub fn new_key() -> crate::Result<Key> {
    crate::hash::random::<32>()
}

/// Compares two secrets in time independent of where they differ.
pub fn secret_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The client's first line (with its newline), for its nonce `nc`.
pub fn hello_line(nc: &str) -> String {
    format!("{HELLO} {nc}\n")
}

/// The client checks the daemon's answer (a line without its newline) and returns the daemon's nonce.
/// Refused when what answers does not know the key.
pub fn check_daemon<'a>(key: &Key, nc: &str, answer: &'a str) -> Result<&'a str, Refusal> {
    let (ns, theirs) = answer.split_once(' ').ok_or("not a daemon's answer")?;
    if !is_nonce(ns) || !secret_eq(theirs, &proof(key, "daemon", nc, ns, "")) {
        return Err("what answers on the port is not this account's daemon");
    }
    Ok(ns)
}

/// The client's last line (with its newline): it names its process `pid` and proves the key.
pub fn client_line(key: &Key, nc: &str, ns: &str, pid: u32) -> String {
    let pid = pid.to_string();
    let mine = proof(key, "client", nc, ns, &pid);
    format!("{pid} {mine}\n")
}

/// The daemon reads the client's first line (without its newline) and returns the client's nonce.
pub fn check_hello(line: &str) -> Result<&str, Refusal> {
    line.strip_prefix(HELLO)
        .and_then(|r| r.strip_prefix(' '))
        .filter(|n| is_nonce(n))
        .ok_or("not a smurg client")
}

/// The daemon's answer (with its newline) for the client's nonce `nc` and its own `ns`.
pub fn daemon_line(key: &Key, nc: &str, ns: &str) -> String {
    format!("{ns} {}\n", proof(key, "daemon", nc, ns, ""))
}

/// The daemon checks the client's last line (without its newline) and returns the process the client
/// named (none when it named none that fits). Refused when the client does not know the key.
pub fn check_client(key: &Key, nc: &str, ns: &str, line: &str) -> Result<Option<i32>, Refusal> {
    let (pid, theirs) = line.split_once(' ').ok_or("not a client's proof")?;
    if !secret_eq(theirs, &proof(key, "client", nc, ns, pid)) {
        return Err("the client does not know the key");
    }
    Ok(pid.parse::<i32>().ok().filter(|p| *p > 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proof_depends_on_every_part() {
        let k = [3u8; 32];
        let p = proof(&k, "daemon", "aa", "bb", "");
        assert_eq!(p.len(), 64);
        assert_ne!(p, proof(&[4u8; 32], "daemon", "aa", "bb", ""));
        assert_ne!(p, proof(&k, "client", "aa", "bb", ""));
        assert_ne!(p, proof(&k, "daemon", "aab", "b", ""));
        assert_ne!(p, proof(&k, "daemon", "aa", "bb", "1"));
    }

    #[test]
    fn both_ends_agree_and_another_key_is_refused() {
        let key = [5u8; 32];
        let nc = "0123456789abcdef0123456789abcdef";
        let ns = "fedcba9876543210fedcba9876543210";
        let hello = hello_line(nc);
        assert_eq!(check_hello(hello.trim_end()), Ok(nc));
        let answer = daemon_line(&key, nc, ns);
        assert_eq!(check_daemon(&key, nc, answer.trim_end()), Ok(ns));
        assert!(check_daemon(&[6u8; 32], nc, answer.trim_end()).is_err());
        let last = client_line(&key, nc, ns, 4242);
        assert_eq!(check_client(&key, nc, ns, last.trim_end()), Ok(Some(4242)));
        assert!(check_client(&[6u8; 32], nc, ns, last.trim_end()).is_err());
        // A proof for other nonces does not fit.
        assert!(check_client(&key, ns, nc, last.trim_end()).is_err());
        assert!(check_hello("GET / HTTP/1.1").is_err());
        assert!(check_hello("smurg-local 1 xyz").is_err());
        assert!(check_daemon(&key, nc, "no-space").is_err());
    }

    #[test]
    fn an_address_file_that_is_not_one_is_refused() {
        let key = "01".repeat(32);
        for text in [
            String::new(),
            "{}".to_string(),
            format!("{{\"port\":0,\"key\":\"{key}\",\"pid\":4}}"),
            format!("{{\"port\":70000,\"key\":\"{key}\",\"pid\":4}}"),
            "{\"port\":5,\"key\":\"zz\",\"pid\":4}".to_string(),
            format!("{{\"port\":5,\"key\":\"{key}\"}}"),
        ] {
            assert!(Endpoint::parse(&text).is_err(), "{text}");
        }
        let end = Endpoint {
            port: 5,
            key: [1u8; 32],
            pid: 4,
        };
        assert_eq!(Endpoint::parse(&end.to_text()), Ok(end));
    }

    #[test]
    fn secrets_compare_whole() {
        assert!(secret_eq("abc", "abc"));
        assert!(!secret_eq("abc", "abd"));
        assert!(!secret_eq("abc", "abcd"));
    }
}
