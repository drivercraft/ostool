use anyhow::{Context, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use rand::RngCore;
use ring::aead;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use totp_rs::{Algorithm, TOTP, TotpUrlError};

pub fn random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}
pub fn hash(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}
pub fn proof_hash(purpose: &str, id: uuid::Uuid, code: &str) -> String {
    hash(&format!("ostool:{purpose}:{id}:{code}"))
}
pub fn equal(a: &str, b: &str) -> bool {
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}
pub fn validate_password(password: &str) -> anyhow::Result<()> {
    ensure!(
        !password.contains(char::is_whitespace),
        "密码不能包含空白字符"
    );
    ensure!(
        password.chars().count() >= 8 && password.len() <= 1024,
        "密码需要至少 8 个字符，且不超过 1024 字节"
    );
    let lower = password.to_lowercase();
    ensure!(
        ![
            "passwordpassword",
            "123456789012345",
            "qwertyuiopasdfgh",
            "adminadminadmin"
        ]
        .iter()
        .any(|p| lower == *p)
            && !password.chars().all(|c| password.starts_with(c)),
        "请使用不易猜测的密码或长口令"
    );
    Ok(())
}
pub fn seal(key: &str, context: &str, plaintext: &[u8]) -> anyhow::Result<String> {
    let key = STANDARD.decode(key)?;
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_256_GCM, &key)
            .map_err(|_| anyhow::anyhow!("invalid MFA encryption key"))?,
    );
    let mut nonce = [0u8; 12];
    rand::rng().fill_bytes(&mut nonce);
    let mut ciphertext = plaintext.to_vec();
    key.seal_in_place_append_tag(
        aead::Nonce::assume_unique_for_key(nonce),
        aead::Aad::from(context.as_bytes()),
        &mut ciphertext,
    )
    .map_err(|_| anyhow::anyhow!("cannot encrypt MFA secret"))?;
    let mut output = nonce.to_vec();
    output.extend(ciphertext);
    Ok(format!("v1:{}", STANDARD.encode(output)))
}
pub fn open(key: &str, context: &str, value: &str) -> anyhow::Result<Vec<u8>> {
    let mut bytes = STANDARD.decode(
        value
            .strip_prefix("v1:")
            .context("unsupported MFA secret version")?,
    )?;
    ensure!(bytes.len() >= 28, "invalid encrypted MFA secret");
    let nonce: [u8; 12] = bytes[..12].try_into()?;
    let key = STANDARD.decode(key)?;
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_256_GCM, &key)
            .map_err(|_| anyhow::anyhow!("invalid MFA encryption key"))?,
    );
    Ok(key
        .open_in_place(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(context.as_bytes()),
            &mut bytes[12..],
        )
        .map_err(|_| anyhow::anyhow!("cannot decrypt MFA secret"))?
        .to_vec())
}
pub fn verify_totp(
    secret: &[u8],
    code: &str,
    now: i64,
    last: i64,
) -> Result<Option<i64>, TotpUrlError> {
    if now < 0 || code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    // Keep the replay window here so the transaction records the step that
    // actually matched, including when a device clock runs ahead.
    const PERIOD: i64 = 30;
    let totp = TOTP::new(Algorithm::SHA1, 6, 0, PERIOD as u64, secret.to_vec())?;
    let current = now / PERIOD;
    Ok(((current - 1)..=(current + 1))
        .filter(|&step| step >= 0 && step > last)
        .find(|&step| equal(&totp.generate(step as u64 * totp.step), code)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn totp_matches_rfc6238_sha1_vectors_and_rejects_replay() {
        let secret = b"12345678901234567890";
        for (seconds, code) in [
            (59, "287082"),
            (1111111109, "081804"),
            (1111111111, "050471"),
            (1234567890, "005924"),
            (2000000000, "279037"),
            (20000000000, "353130"),
        ] {
            let step = seconds / 30;
            assert_eq!(verify_totp(secret, code, seconds, -1).unwrap(), Some(step));
            assert_eq!(verify_totp(secret, code, seconds, step).unwrap(), None);
        }
    }

    #[test]
    fn totp_matches_adjacent_steps_once_and_rejects_invalid_inputs() {
        let secret = b"12345678901234567890";
        let time = 1_111_111_109;
        let step = time / 30;
        for offset in [-1, 1] {
            let now = time + 30 * offset;
            assert_eq!(
                verify_totp(secret, "081804", now, step - 1).unwrap(),
                Some(step)
            );
            assert_eq!(verify_totp(secret, "081804", now, step).unwrap(), None);
            assert_eq!(
                verify_totp(secret, "081804", now + 30 * offset, -1).unwrap(),
                None
            );
        }
        for invalid in ["", "81804", "0081804", " 81804", "08180a", "１２"] {
            assert_eq!(verify_totp(secret, invalid, time, -1).unwrap(), None);
        }
        assert!(verify_totp(b"short", "081804", time, -1).is_err());
        assert_eq!(verify_totp(secret, "081804", -1, -1).unwrap(), None);
    }

    #[test]
    fn encryption_is_randomized_authenticated_and_bound_to_its_owner() {
        let key = STANDARD.encode([1u8; 32]);
        let encrypted = seal(&key, "user-one", b"top-secret-seed").unwrap();
        assert_eq!(
            open(&key, "user-one", &encrypted).unwrap(),
            b"top-secret-seed"
        );
        assert_ne!(
            encrypted,
            seal(&key, "user-one", b"top-secret-seed").unwrap()
        );
        assert!(open(&key, "user-two", &encrypted).is_err());
        assert!(open(&STANDARD.encode([2u8; 32]), "user-one", &encrypted).is_err());
    }
    #[test]
    fn password_length_counts_characters_and_rejects_whitespace() {
        assert!(validate_password("Abc123!").is_err());
        assert!(validate_password("Abc123!@").is_ok());
        assert!(validate_password("一二三四五六七").is_err());
        assert!(validate_password("一二三四五六七八").is_ok());
        for password in [
            " Abc123!@",
            "Abc 123!@",
            "Abc123!@ ",
            "Abc\t123!@",
            "Abc　123!@",
        ] {
            assert!(validate_password(password).is_err());
        }
        assert!(validate_password(&"x".repeat(20)).is_err());
        assert!(validate_password(&"ab".repeat(512)).is_ok());
        assert!(validate_password(&"ab".repeat(513)).is_err());
    }
}
