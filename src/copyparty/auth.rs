//! Authentication, session cookies, and constant-time credential verification.

use super::config::AccountSpec;
use crate::account::AccountStore;
use hmac::Hmac;
use pbkdf2::pbkdf2;
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::RwLock;

#[derive(Clone)]
struct StoredAccount {
    username: String,
    kind: SecretKind,
}

#[derive(Clone)]
enum SecretKind {
    PlainSha256([u8; 32]),
    Pbkdf2 {
        iterations: u32,
        salt: [u8; 32],
        digest: [u8; 32],
    },
}

pub struct AuthManager {
    accounts: Vec<StoredAccount>,
    dropbear_store: Option<AccountStore>,
    /// Opaque cookie session token -> username.
    sessions: RwLock<HashMap<String, String>>,
    /// Per-instance random key for share unlock cookies.
    cookie_key: [u8; 32],
}

impl AuthManager {
    pub fn new(
        specs: &[AccountSpec],
        reuse_dropbear: bool,
        dropbear_data_dir: Option<PathBuf>,
    ) -> Result<Self, String> {
        let mut accounts = Vec::with_capacity(specs.len());
        for spec in specs {
            let kind = if spec.secret.starts_with("pbkdf2-sha256$") {
                let (iterations, salt, digest) = parse_pbkdf2(&spec.secret)?;
                SecretKind::Pbkdf2 {
                    iterations,
                    salt,
                    digest,
                }
            } else {
                let d = Sha256::digest(spec.secret.as_bytes());
                let mut arr = [0u8; 32];
                arr.copy_from_slice(&d);
                SecretKind::PlainSha256(arr)
            };
            accounts.push(StoredAccount {
                username: spec.username.clone(),
                kind,
            });
        }
        let dropbear_store = if reuse_dropbear {
            let store = AccountStore::new(dropbear_data_dir)?;
            let _ = store.load_account()?;
            Some(store)
        } else {
            None
        };
        let mut cookie_key = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut cookie_key);
        Ok(Self {
            accounts,
            dropbear_store,
            sessions: RwLock::new(HashMap::new()),
            cookie_key,
        })
    }

    pub fn has_accounts(&self) -> bool {
        !self.accounts.is_empty() || self.dropbear_store.is_some()
    }

    pub fn is_dropbear_user(&self, username: &str) -> bool {
        if let Some(ref store) = self.dropbear_store {
            if let Ok(rec) = store.load_account() {
                return ct_eq(rec.username.as_bytes(), username.as_bytes());
            }
        }
        false
    }

    pub fn dropbear_username(&self) -> Option<String> {
        self.dropbear_store
            .as_ref()
            .and_then(|s| s.load_account().ok())
            .map(|r| r.username)
    }

    pub fn verify_credentials(&self, username: &str, password: &str) -> bool {
        let mut matched = false;
        for acc in &self.accounts {
            if ct_eq(acc.username.as_bytes(), username.as_bytes()) {
                matched = match &acc.kind {
                    SecretKind::PlainSha256(expected) => {
                        let got = Sha256::digest(password.as_bytes());
                        ct_eq(&got, expected)
                    }
                    SecretKind::Pbkdf2 {
                        iterations,
                        salt,
                        digest,
                    } => {
                        let mut derived = [0u8; 32];
                        pbkdf2::<Hmac<Sha256>>(
                            password.as_bytes(),
                            salt,
                            *iterations,
                            &mut derived,
                        )
                        .is_ok()
                            && ct_eq(&derived, digest)
                    }
                };
                if matched {
                    return true;
                }
            }
        }
        if let Some(ref store) = self.dropbear_store {
            if let Ok(rec) = store.load_account() {
                if ct_eq(rec.username.as_bytes(), username.as_bytes()) {
                    let mut derived = [0u8; 32];
                    if pbkdf2::<Hmac<Sha256>>(
                        password.as_bytes(),
                        &rec.salt,
                        rec.iterations,
                        &mut derived,
                    )
                    .is_ok()
                    {
                        return ct_eq(&derived, &rec.digest);
                    }
                }
            }
        }
        matched
    }

    /// Authenticate a `user:pass` or raw password (when single-account fallback applies).
    pub fn verify_combined_secret(&self, combined: &str) -> Option<String> {
        if let Some((u, p)) = combined.split_once(':') {
            if self.verify_credentials(u, p) {
                return Some(u.to_string());
            }
            return None;
        }
        // Single-account password-only login support (like copyparty without --usernames).
        if self.accounts.len() == 1 && self.dropbear_store.is_none() {
            let u = &self.accounts[0].username;
            if self.verify_credentials(u, combined) {
                return Some(u.clone());
            }
        } else if self.accounts.is_empty() {
            if let Some(ref store) = self.dropbear_store {
                if let Ok(rec) = store.load_account() {
                    if self.verify_credentials(&rec.username, combined) {
                        return Some(rec.username);
                    }
                }
            }
        }
        None
    }

    pub fn create_session(&self, username: &str) -> String {
        let mut raw = [0u8; 24];
        rand::thread_rng().fill_bytes(&mut raw);
        let token = format!("s_{}", hex::encode(raw));
        if let Ok(mut guard) = self.sessions.write() {
            if guard.len() > 4096 {
                guard.clear();
            }
            guard.insert(token.clone(), username.to_string());
        }
        token
    }

    pub fn lookup_session(&self, token: &str) -> Option<String> {
        self.sessions.read().ok()?.get(token).cloned()
    }

    pub fn revoke_user_sessions(&self, username: &str) {
        if let Ok(mut guard) = self.sessions.write() {
            guard.retain(|_, v| v != username);
        }
    }

    pub fn hash_share_password(&self, password: &str) -> String {
        if password.is_empty() {
            return String::new();
        }
        let mut h = Sha256::new();
        h.update(self.cookie_key);
        h.update(b":share:");
        h.update(password.as_bytes());
        hex::encode(h.finalize())
    }

    pub fn make_share_token(&self, share_key: &str, pw_hash: &str) -> String {
        let mut h = Sha256::new();
        h.update(self.cookie_key);
        h.update(b":shr_tok:");
        h.update(share_key.as_bytes());
        h.update(b":");
        h.update(pw_hash.as_bytes());
        hex::encode(&h.finalize()[..16])
    }

    pub fn verify_share_pw_or_token(&self, share_key: &str, expected_hash: &str, candidate: &str) -> bool {
        if expected_hash.is_empty() {
            return true;
        }
        let expected_tok = self.make_share_token(share_key, expected_hash);
        if ct_eq(candidate.as_bytes(), expected_tok.as_bytes()) {
            return true;
        }
        let got_hash = self.hash_share_password(candidate);
        ct_eq(got_hash.as_bytes(), expected_hash.as_bytes())
    }

    pub fn authenticate_request(
        &self,
        headers: &HashMap<String, String>,
        cookies: &HashMap<String, String>,
        query: &HashMap<String, String>,
    ) -> String {
        if let Some(auth) = headers.get("authorization") {
            if let Some(b64) = auth.strip_prefix("Basic ").or_else(|| auth.strip_prefix("basic ")) {
                if let Ok(decoded) = crate::qjs::b64_decode(b64.trim()) {
                    if let Ok(text) = String::from_utf8(decoded) {
                        if let Some(u) = self.verify_combined_secret(&text) {
                            return u;
                        }
                    }
                }
            }
        }
        if let Some(pw) = headers.get("pw").or_else(|| query.get("pw")) {
            if pw != "x" {
                if let Some(u) = self.verify_combined_secret(pw) {
                    return u;
                }
                if let Some(u) = self.lookup_session(pw) {
                    return u;
                }
            }
        }
        if let Some(ck) = cookies.get("cppwd") {
            if ck != "x" {
                if let Some(u) = self.lookup_session(ck) {
                    return u;
                }
            }
        }
        "*".to_string()
    }

    pub fn cookie_key(&self) -> &[u8; 32] {
        &self.cookie_key
    }
}

pub fn hash_password_salted(salt: &str, password: &str) -> String {
    if password.is_empty() {
        return String::new();
    }
    let mut h = Sha256::new();
    h.update(salt.as_bytes());
    h.update(b":cp_shr:");
    h.update(password.as_bytes());
    hex::encode(h.finalize())
}

pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn parse_pbkdf2(line: &str) -> Result<(u32, [u8; 32], [u8; 32]), String> {
    let parts: Vec<&str> = line.split('$').collect();
    if parts.len() != 4 || parts[0] != "pbkdf2-sha256" {
        return Err("invalid pbkdf2-sha256 hash format".to_string());
    }
    let iterations: u32 = parts[1].parse().map_err(|_| "invalid pbkdf2 iterations")?;
    if !(10_000..=2_000_000).contains(&iterations) {
        return Err(format!("pbkdf2 iterations out of bounds: {}", iterations));
    }
    let salt_v = hex::decode(parts[2]).map_err(|_| "invalid pbkdf2 salt hex")?;
    let dig_v = hex::decode(parts[3]).map_err(|_| "invalid pbkdf2 digest hex")?;
    if salt_v.len() != 32 || dig_v.len() != 32 {
        return Err("pbkdf2 salt and digest must be 32 bytes each".to_string());
    }
    let mut salt = [0u8; 32];
    let mut digest = [0u8; 32];
    salt.copy_from_slice(&salt_v);
    digest.copy_from_slice(&dig_v);
    Ok((iterations, salt, digest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_auth_verify_and_session() {
        let specs = vec![AccountSpec {
            username: "admin".into(),
            secret: "s3cr3t".into(),
        }];
        let auth = AuthManager::new(&specs, false, None).unwrap();
        assert!(auth.verify_credentials("admin", "s3cr3t"));
        assert!(!auth.verify_credentials("admin", "wrong"));
        assert!(!auth.verify_credentials("other", "s3cr3t"));
        assert_eq!(auth.verify_combined_secret("admin:s3cr3t").as_deref(), Some("admin"));
        assert_eq!(auth.verify_combined_secret("s3cr3t").as_deref(), Some("admin"));
        let tok = auth.create_session("admin");
        assert_eq!(auth.lookup_session(&tok).as_deref(), Some("admin"));
        auth.revoke_user_sessions("admin");
        assert_eq!(auth.lookup_session(&tok), None);
    }

    #[test]
    fn test_auth_reuses_dropbear_account_conf() {
        let dir = std::env::temp_dir().join(format!("cp-auth-db-{:016x}", rand::random::<u64>()));
        let store = AccountStore::new(Some(dir.clone())).unwrap();
        store.write_account("ops", "pass1234").unwrap();
        let auth = AuthManager::new(&[], true, Some(dir.clone())).unwrap();
        assert!(auth.verify_credentials("ops", "pass1234"));
        assert!(!auth.verify_credentials("ops", "bad"));
        assert!(auth.is_dropbear_user("ops"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
