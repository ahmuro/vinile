//! Who a device is: a pair of Ed25519 keys it made itself. The public one is its name towards
//! others, and it proves that it has the other one each time it connects (see [`crate::secure`]).

use std::fmt;
use std::str::FromStr;

use data_encoding::BASE32_NOPAD;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair};

/// What comes before the 32 bytes of a public key (SubjectPublicKeyInfo, RFC 8410)…
const PUBLIC: [u8; 12] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];
/// …and of a secret one (PKCS #8).
const SECRET: [u8; 16] = [0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20];

/// A device's public key. As text, 52 letters and digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key(pub(crate) [u8; 32]);

impl Key {
    pub(crate) fn der(&self) -> Vec<u8> {
        [&PUBLIC[..], &self.0].concat()
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&BASE32_NOPAD.encode(&self.0))
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Key({self})")
    }
}

fn bytes(text: &str) -> anyhow::Result<[u8; 32]> {
    let v = BASE32_NOPAD.decode(text.as_bytes()).ok().and_then(|v| v.try_into().ok());
    v.ok_or_else(|| anyhow::anyhow!("that isn't a key"))
}

impl FromStr for Key {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> anyhow::Result<Key> {
        Ok(Key(bytes(s)?))
    }
}

/// Both keys of a device. The secret one never leaves it (but for the one in a pairing code,
/// which is used once).
#[derive(Clone)]
pub struct Identity {
    secret: [u8; 32],
    key: Key,
}

impl Identity {
    pub fn new() -> anyhow::Result<Identity> {
        let mut secret = [0; 32];
        SystemRandom::new().fill(&mut secret).map_err(|_| anyhow::anyhow!("the system gives no random numbers"))?;
        Identity::from_bytes(secret)
    }

    pub(crate) fn from_bytes(secret: [u8; 32]) -> anyhow::Result<Identity> {
        let pair = Ed25519KeyPair::from_seed_unchecked(&secret).map_err(|_| anyhow::anyhow!("that isn't a secret key"))?;
        Ok(Identity { secret, key: Key(pair.public_key().as_ref().try_into()?) })
    }

    /// From [`Identity::secret`].
    pub fn from_secret(text: &str) -> anyhow::Result<Identity> {
        Identity::from_bytes(bytes(text)?)
    }

    /// To be kept where only Vinile can read it.
    pub fn secret(&self) -> String {
        BASE32_NOPAD.encode(&self.secret)
    }

    pub(crate) fn secret_bytes(&self) -> &[u8; 32] {
        &self.secret
    }

    pub fn key(&self) -> Key {
        self.key
    }

    pub(crate) fn der(&self) -> Vec<u8> {
        [&SECRET[..], &self.secret].concat()
    }
}

/// Without the secret: this may end up in a log.
impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Identity({})", self.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_as_text_and_back() {
        let me = Identity::new().unwrap();
        assert_ne!(me.key(), Identity::new().unwrap().key());
        assert_eq!(me.key().to_string().parse::<Key>().unwrap(), me.key());
        assert_eq!(Identity::from_secret(&me.secret()).unwrap().key(), me.key());
        assert!(!format!("{me:?}").contains(&me.secret()));
        for bad in ["", "A", "not a key", &me.key().to_string()[1..], &me.key().to_string().to_lowercase()] {
            assert!(bad.parse::<Key>().is_err(), "{bad}");
        }
    }

    /// The test vector of RFC 8032, 7.1: a secret key gives the public key it should.
    #[test]
    fn the_right_public_key() {
        let hex = |s: &str| data_encoding::HEXLOWER.decode(s.as_bytes()).unwrap().try_into().unwrap();
        let me = Identity::from_bytes(hex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")).unwrap();
        assert_eq!(me.key().0, hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"));
    }
}
