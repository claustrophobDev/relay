use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use hmac::{Hmac, Mac};
use rand::{RngCore, rngs::OsRng};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    net::IpAddr,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

#[derive(Clone)]
pub struct Vault(XChaCha20Poly1305);

impl Vault {
    pub fn new(encoded: &str) -> Result<Self, &'static str> {
        let bytes = STANDARD
            .decode(encoded)
            .map_err(|_| "RELAY_MASTER_KEY must be base64")?;
        XChaCha20Poly1305::new_from_slice(&bytes)
            .map(Self)
            .map_err(|_| "RELAY_MASTER_KEY must encode 32 bytes")
    }

    pub fn seal(
        &self,
        scope: &str,
        tenant: Uuid,
        id: Uuid,
        value: &[u8],
    ) -> Result<Vec<u8>, &'static str> {
        let nonce = random_bytes::<24>();
        let aad = format!("relay:{scope}:{tenant}:{id}");
        let encrypted = self
            .0
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: value,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| "Encryption failed")?;
        Ok([nonce.as_slice(), encrypted.as_slice()].concat())
    }

    pub fn open(
        &self,
        scope: &str,
        tenant: Uuid,
        id: Uuid,
        value: &[u8],
    ) -> Result<Vec<u8>, &'static str> {
        let (nonce, encrypted) = value.split_at_checked(24).ok_or("Invalid encrypted data")?;
        let aad = format!("relay:{scope}:{tenant}:{id}");
        self.0
            .decrypt(
                XNonce::from_slice(nonce),
                Payload {
                    msg: encrypted,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| "Decryption failed")
    }
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

pub fn token() -> String {
    URL_SAFE_NO_PAD.encode(random_bytes::<32>())
}

pub fn digest(value: &str) -> Vec<u8> {
    Sha256::digest(value.as_bytes()).to_vec()
}

pub fn verify_signature(
    secret: &[u8],
    timestamp: &str,
    signature: &str,
    body: &[u8],
) -> Option<Vec<u8>> {
    if timestamp.is_empty()
        || timestamp.len() > 12
        || !timestamp.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let time: u64 = timestamp.parse().ok()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    if now.abs_diff(time) > 300 {
        return None;
    }
    let signature = signature.strip_prefix("sha256=")?;
    if signature.len() != 64 || !signature.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let signature = (0..64)
        .step_by(2)
        .map(|i| u8::from_str_radix(&signature[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret).ok()?;
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body);
    mac.verify_slice(&signature).ok()?;
    Some(signature)
}

pub fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, d] = ip.octets();
            !((a, b, c, d) == (168, 63, 129, 16)
                || a == 0
                || a >= 224
                || a == 127
                || a == 10
                || (a == 100 && (64..128).contains(&b))
                || (a == 169 && b == 254)
                || (a == 172 && (16..32).contains(&b))
                || (a == 192
                    && (b == 168 || (b == 0 && (c == 0 || c == 2)) || (b == 88 && c == 99)))
                || (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
                || (a == 203 && b == 0 && c == 113))
        }
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return public_ip(IpAddr::V4(mapped));
            }
            let [a, b, ..] = ip.segments();
            (0x2000..0x4000).contains(&a)
                && a != 0x2002
                && a != 0x3fff
                && !(a == 0x2001 && (b < 0x200 || b == 0x0db8))
        }
    }
}

#[derive(Default)]
pub struct Redactor {
    values: Vec<String>,
}

impl Redactor {
    fn remember(&mut self, data: &Value, sensitive: bool) {
        if self.values.len() >= 64 {
            return;
        }
        match data {
            Value::Object(fields) => {
                for (key, value) in fields {
                    self.remember(value, sensitive || secret_key(key));
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.remember(item, sensitive);
                }
            }
            Value::String(text) if sensitive || credential_text(text) => {
                let token = text
                    .strip_prefix("Bearer ")
                    .or_else(|| text.strip_prefix("Basic "))
                    .unwrap_or(text);
                if (6..=8192).contains(&token.len())
                    && !self.values.iter().any(|value| value == token)
                {
                    self.values.push(token.to_owned());
                    self.values
                        .sort_unstable_by_key(|value| std::cmp::Reverse(value.len()));
                }
            }
            _ => {}
        }
    }

    pub fn redact(&mut self, data: &mut Value) {
        self.remember(data, false);
        self.mask(data);
    }

    fn mask(&self, data: &mut Value) {
        match data {
            Value::Object(fields) => {
                for (key, value) in fields {
                    if secret_key(key) {
                        *value = Value::String("[masked]".into());
                    } else {
                        self.mask(value);
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| self.mask(item)),
            Value::String(text) if credential_text(text) => *text = "[masked]".into(),
            Value::String(text) => {
                for secret in &self.values {
                    if text.contains(secret) {
                        *text = text.replace(secret, "[masked]");
                    }
                }
            }
            _ => {}
        }
    }
}

fn credential_text(text: &str) -> bool {
    text.contains("api.telegram.org/bot")
        || text.contains("discord.com/api/webhooks/")
        || text.starts_with("Bearer ")
        || text.starts_with("Basic ")
}

fn secret_key(key: &str) -> bool {
    let name: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    [
        "token",
        "secret",
        "password",
        "authorization",
        "apikey",
        "cookie",
        "credential",
        "privatekey",
        "webhook",
        "signature",
    ]
    .iter()
    .any(|part| name.contains(part))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_public_addresses() {
        for address in [
            "127.0.0.1",
            "10.20.1.4",
            "192.168.0.1",
            "100.64.2.1",
            "169.254.169.254",
            "0.0.0.0",
            "198.18.0.1",
            "203.0.113.5",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "fc00::1",
            "fe80::1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
            "2001:db8::1",
        ] {
            assert!(!public_ip(address.parse().unwrap()), "{address}");
        }
        assert!(public_ip("8.8.8.8".parse().unwrap()));
        assert!(public_ip("2606:4700::1111".parse().unwrap()));
    }

    #[test]
    fn opens_only_in_its_original_context() {
        let vault = Vault::new(&STANDARD.encode([42; 32])).unwrap();
        let tenant = Uuid::new_v4();
        let id = Uuid::new_v4();
        let value = vault
            .seal("integration", tenant, id, b"sample secret")
            .unwrap();
        assert_eq!(
            vault.open("integration", tenant, id, &value).unwrap(),
            b"sample secret"
        );
        assert!(
            vault
                .open("integration", Uuid::new_v4(), id, &value)
                .is_err()
        );
        assert!(vault.open("webhook", tenant, id, &value).is_err());
    }

    #[test]
    fn signs_raw_body_and_masks_nested_credentials() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .to_string();
        let mut hmac = <Hmac<Sha256> as Mac>::new_from_slice(b"sample key").unwrap();
        hmac.update(format!("{now}.{{}}").as_bytes());
        let signature = format!("sha256={:x}", hmac.finalize().into_bytes());
        assert!(verify_signature(b"sample key", &now, &signature, b"{}").is_some());
        assert!(verify_signature(b"sample key", &now, &signature, b"{ }").is_none());
        assert!(verify_signature(b"sample key", "0", &signature, b"{}").is_none());
        let mut event = serde_json::json!({"items":[{"access_token":"hidden","ok":true}],"Authorization":"hidden"});
        let mut redactor = Redactor::default();
        redactor.redact(&mut event);
        assert_eq!(
            event,
            serde_json::json!({"items":[{"access_token":"[masked]","ok":true}],"Authorization":"[masked]"})
        );
        let mut output = serde_json::json!({"message":"Token was hidden"});
        redactor.redact(&mut output);
        assert_eq!(output["message"], "Token was [masked]");
    }
}
