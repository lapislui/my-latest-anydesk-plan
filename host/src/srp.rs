//! SRP-6a password login (RFC 5054 2048-bit group, SHA-256), bound to the host's TLS key.
//!
//! The phone proves it knows the account's PIN or password, and the host proves it holds the
//! matching verifier, without either sending the secret. Someone in the middle learns nothing they
//! can guess offline, so even a 6-digit PIN only allows online guessing (which the host limits).
//! The certificate fingerprint the phone saw is mixed into both proofs, so a fake PC in the middle
//! is caught too.
//!
//!   PAD(n)  = n as 256 big-endian bytes
//!   x  = H(salt | H(lowercase(user) ":" secret))        v = g^x mod N
//!   k  = H(PAD(N) | PAD(g))
//!   A  = g^a mod N                                       B = (k*v + g^b) mod N
//!   u  = H(PAD(A) | PAD(B))
//!   S  = (B - k*g^x)^(a + u*x) mod N  (phone)  = (A * v^u)^b mod N  (host)
//!   K  = H(PAD(S))
//!   M1 = H(PAD(A) | PAD(B) | K | F)    phone -> host, F = SHA-256 of the host certificate (32 bytes)
//!   M2 = H(PAD(A) | M1 | K | F)        host -> phone

use num_bigint::BigUint;
use ring::digest::{Context, SHA256};
use ring::rand::{SecureRandom, SystemRandom};

const N_HEX: &str = "AC6BDB41324A9A9BF166DE5E1389582FAF72B6651987EE07FC3192943DB56050A37329CBB4A099ED8193E0757767A13DD52312AB4B03310DCD7F48A9DA04FD50E8083969EDB767B0CF6095179A163AB3661A05FBD5FAAAE82918A9962F0B93B855F97993EC975EEAA80D740ADBF4FF747359D041D5C33EA71D281E446B14773BCA97B43A23FB801676BD207A436C6481F1D2B9078717461A5B9D32E688F87748544523B524B0D57D5EA77A2775D2ECFA032CFBDBF52FB3786160279004E57AE6AF874E7303CE53299CCC041C7BC308D82A5698F3A8D0C38271AE35F8E9DBFBB694B5C803D89F7AE435DE236D525F54759B65E372FCD68EF20FA7111F9E4AFF73";
pub const LEN: usize = 256;
pub const SALT_LEN: usize = 16;

fn n() -> BigUint {
    BigUint::parse_bytes(N_HEX.as_bytes(), 16).expect("valid N")
}

fn g() -> BigUint {
    BigUint::from(2u32)
}

fn pad(x: &BigUint) -> [u8; LEN] {
    let b = x.to_bytes_be();
    let mut out = [0u8; LEN];
    out[LEN - b.len()..].copy_from_slice(&b);
    out
}

fn h(parts: &[&[u8]]) -> [u8; 32] {
    let mut c = Context::new(&SHA256);
    for p in parts {
        c.update(p);
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(c.finish().as_ref());
    out
}

fn int(b: &[u8]) -> BigUint {
    BigUint::from_bytes_be(b)
}

fn k() -> BigUint {
    int(&h(&[&pad(&n()), &pad(&g())]))
}

fn x(user: &str, secret: &str, salt: &[u8]) -> BigUint {
    let inner = h(&[format!("{}:{secret}", user.to_lowercase()).as_bytes()]);
    int(&h(&[salt, &inner]))
}

/// The verifier the host stores for an account (never the PIN or password itself).
pub fn verifier(user: &str, secret: &str, salt: &[u8]) -> [u8; LEN] {
    pad(&g().modpow(&x(user, secret, salt), &n()))
}

pub fn random_bytes<const L: usize>() -> [u8; L] {
    let mut b = [0u8; L];
    SystemRandom::new().fill(&mut b).expect("system random");
    b
}

/// Host side of one login attempt.
pub struct Server {
    b: BigUint,
    v: BigUint,
    pub public_b: [u8; LEN],
}

impl Server {
    pub fn new(verifier: &[u8]) -> Server {
        Server::with_secret(verifier, &random_bytes::<32>())
    }

    fn with_secret(verifier: &[u8], b: &[u8]) -> Server {
        let (n, v, b) = (n(), int(verifier), int(b));
        let public = (k() * &v + g().modpow(&b, &n)) % &n;
        Server { b, v, public_b: pad(&public) }
    }

    /// Checks the phone's proof. Returns M2 to send back if it is right.
    pub fn verify(&self, public_a: &[u8], m1: &[u8], fingerprint: &[u8; 32]) -> Option<[u8; 32]> {
        let n = n();
        let a = int(public_a);
        if public_a.len() != LEN || (&a % &n) == BigUint::from(0u32) {
            return None;
        }
        let pa = pad(&a);
        let u = int(&h(&[&pa, &self.public_b]));
        if u == BigUint::from(0u32) {
            return None;
        }
        let s = ((a * self.v.modpow(&u, &n)) % &n).modpow(&self.b, &n);
        let key = h(&[&pad(&s)]);
        let expected = h(&[&pa, &self.public_b, &key, fingerprint]);
        if m1.len() != 32 || expected.iter().zip(m1).fold(0u8, |d, (x, y)| d | (x ^ y)) != 0 {
            return None;
        }
        Some(h(&[&pa, &expected, &key, fingerprint]))
    }
}

/// Phone side (used by the PC client and the tests).
pub struct Client {
    a: BigUint,
    pub public_a: [u8; LEN],
}

impl Client {
    pub fn new() -> Client {
        Client::with_secret(&random_bytes::<32>())
    }

    fn with_secret(a: &[u8]) -> Client {
        let a = int(a);
        let public = g().modpow(&a, &n());
        Client { a, public_a: pad(&public) }
    }

    /// Returns (M1 to send, M2 the host must answer with), or None if B is invalid.
    pub fn proofs(&self, user: &str, secret: &str, salt: &[u8], public_b: &[u8], fingerprint: &[u8; 32]) -> Option<([u8; 32], [u8; 32])> {
        let n = n();
        let b = int(public_b);
        if public_b.len() != LEN || (&b % &n) == BigUint::from(0u32) {
            return None;
        }
        let pb = pad(&b);
        let u = int(&h(&[&self.public_a, &pb]));
        let x = x(user, secret, salt);
        let kgx = (k() * g().modpow(&x, &n)) % &n;
        let base = ((&b + &n) - kgx) % &n;
        let s = base.modpow(&(&self.a + u * x), &n);
        let key = h(&[&pad(&s)]);
        let m1 = h(&[&self.public_a, &pb, &key, fingerprint]);
        let m2 = h(&[&self.public_a, &m1, &key, fingerprint]);
        Some((m1, m2))
    }
}

impl Default for Client {
    fn default() -> Self {
        Client::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    /// Same values as the test vector in docs/ai-studio-prompt.md (made with an independent
    /// Python implementation of the formulas above).
    #[test]
    fn matches_reference_vector() {
        let salt: Vec<u8> = (0u8..16).collect();
        let fp = [0xabu8; 32];
        let v = verifier("Keval", "123456", &salt);
        assert_eq!(hex(&v), "48936c761651069fcb801fe1c53e8941b0c70ae47a86930f4de2c4c87c940e12e055e421ee0bfbe3d0346536eb4ae6a48801734b0849b93b051e39a33e1d42b0147def707480db456f2e81a28c8d4028358ff40bde9e2a3d3f8f849734a7c985dc864b7c2bf6cdaef4504775b4568930ff3fd8c5ecc5462f2ed4ff7e327d527e2c40403d6649ac2b6453d2533520a3cf62a81cb17ed7935f42870b9e2e70197901e9702404b3576d36e5e3a4b031024efdd90a5e7083b94b5e18607197b25d9e4ffec9597dd07a2eb1fd8e201dc72d1c2417d4fe9a6ead03abed24d7dc1edb4ff8e7272825eb75ac1a835eb3e48219d7e2507088574ca9908c2d76d8b6a655bf");
        let server = Server::with_secret(&v, &[2u8; 32]);
        assert_eq!(hex(&server.public_b), "3af722d715db53c970c3ea4ebb07319a2b0dac9caa2346d8e2afa0f76eb3f4756aba9864574b429734ab0136b2f21fbb5e8d763ab87f23ddfa8f434e1fdf1b2b478a68a8e147e04221e668a5e04fee53fe2d095b72b8a6064400f1387c0dbc5a9c2490de2cf9a88d6b04dd424ff4a52efec4685f7397d59ac144bac32be4ade91c0d4bdfae758dce6cd2514db06ef63710580a6b54ee9f6193024d552fd132ff420a91b5a4aa3731ea9bb91a7ac405864b6bcdb4365c5c4fd539c7670e7edf37d8bb8b65c01578a972d3301a091dc8163657b1a620e56d5e21ce345940ace7c5c2511c64bc2f8cfb9c710283d6beb28d9c97c9690cde11de873fdbcb884755c9");
        let client = Client::with_secret(&[1u8; 32]);
        let (m1, m2) = client.proofs("keval", "123456", &salt, &server.public_b, &fp).unwrap();
        assert_eq!(hex(&m1), "86513656b165a0bd2a150aca3319b8562784bbf347ce5f6f4c450e871826ddb6");
        assert_eq!(hex(&m2), "b6b2a92b0f50be5d201aae8db57674246576b62851d88a34c17abb0c462aaf97");
        assert_eq!(server.verify(&client.public_a, &m1, &fp), Some(m2));
    }

    #[test]
    fn wrong_pin_or_fake_pc_fails() {
        let salt = random_bytes::<16>();
        let fp = [7u8; 32];
        let v = verifier("me", "246810", &salt);
        let server = Server::new(&v);
        let client = Client::new();
        let (bad, _) = client.proofs("me", "246811", &salt, &server.public_b, &fp).unwrap();
        assert!(server.verify(&client.public_a, &bad, &fp).is_none());
        // Right PIN, but the phone saw a different certificate (someone in the middle).
        let (m1, _) = client.proofs("me", "246810", &salt, &server.public_b, &[8u8; 32]).unwrap();
        assert!(server.verify(&client.public_a, &m1, &fp).is_none());
        let (m1, m2) = client.proofs("me", "246810", &salt, &server.public_b, &fp).unwrap();
        assert_eq!(server.verify(&client.public_a, &m1, &fp), Some(m2));
        assert!(server.verify(&[0u8; LEN], &m1, &fp).is_none());
    }
}
