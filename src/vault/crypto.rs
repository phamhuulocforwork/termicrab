use aes_gcm::{
    aead::{Aead, AeadCore, KeyInit, OsRng},
    Aes256Gcm, Key, Nonce,
};
use anyhow::{anyhow, Result};
use argon2::Argon2;
use rand::RngCore;
use zeroize::Zeroizing;

pub const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12; // Aes256Gcm's nonce size

/// Derive a 256-bit key from the master password + a stored salt.
/// Argon2id's default params in this crate are already tuned to be slow
/// (memory-hard) on purpose -- that's what makes brute-forcing the master
/// password expensive even if the vault file leaks.
pub fn derive_key(master_password: &str, salt_bytes: &[u8; SALT_LEN]) -> Result<Zeroizing<[u8; 32]>> {
    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::default()
        .hash_password_into(master_password.as_bytes(), salt_bytes, key.as_mut())
        .map_err(|e| anyhow!("key derivation failed: {e}"))?;
    Ok(key)
}

pub fn generate_salt() -> [u8; SALT_LEN] {
    let mut salt = [0u8; SALT_LEN];
    OsRng.fill_bytes(&mut salt);
    salt
}

/// Encrypt `plaintext` under `key`. The random nonce is prepended to the
/// returned bytes so `decrypt` can pull it back out -- nothing else needs
/// to track it separately.
pub fn encrypt(key: &Zeroizing<[u8; 32]>, plaintext: &[u8]) -> Result<Vec<u8>> {
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key.as_ref()));
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let ciphertext = cipher
        .encrypt(&nonce, plaintext)
        .map_err(|e| anyhow!("encryption failed: {e}"))?;

    let mut out = Vec::with_capacity(NONCE_LEN + ciphertext.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

pub fn decrypt(key: &Zeroizing<[u8; 32]>, data: &[u8]) -> Result<Vec<u8>> {
    if data.len() < NONCE_LEN {
        return Err(anyhow!("ciphertext too short"));
    }
    let (nonce_bytes, ciphertext) = data.split_at(NONCE_LEN);
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key.as_ref()));
    let nonce = Nonce::from_slice(nonce_bytes);
    cipher
        .decrypt(nonce, ciphertext)
        // AES-GCM is authenticated, so a wrong password reliably fails here
        // rather than silently returning garbage -- use this to show
        // "wrong master password" in the unlock screen.
        .map_err(|e| anyhow!("decryption failed -- wrong master password? ({e})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypt_decrypt_round_trip() {
        let key = Zeroizing::new([7u8; 32]);
        let plaintext = b"host list";
        let ciphertext = encrypt(&key, plaintext).unwrap();
        let decrypted = decrypt(&key, &ciphertext).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn wrong_key_fails() {
        let ciphertext = encrypt(&Zeroizing::new([1u8; 32]), b"secret").unwrap();
        assert!(decrypt(&Zeroizing::new([2u8; 32]), &ciphertext).is_err());
    }

    #[test]
    fn short_ciphertext_fails() {
        assert!(decrypt(&Zeroizing::new([0u8; 32]), &[1, 2, 3]).is_err());
    }

    #[test]
    fn derive_key_is_deterministic() {
        let salt = [9u8; SALT_LEN];
        let first = derive_key("secret", &salt).unwrap();
        let second = derive_key("secret", &salt).unwrap();
        assert_eq!(first, second);
        let other = derive_key("other", &salt).unwrap();
        assert_ne!(first, other);
    }
}
