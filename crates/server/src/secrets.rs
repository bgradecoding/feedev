//! 맡아 둔 비밀(Git 토큰)을 DB에 넣기 전에 암호화한다.
//! 열쇠는 DB와 따로 둔다: 환경 변수 `FEEDEV_SECRET_KEY`(base64, 32바이트)로 주거나, 주지 않으면 자료 폴더의 `secret.key`를 만들어 쓴다.
//! DB만 읽은 사람은 토큰을 얻지 못한다. 서버를 AWS로 옮기면 이 열쇠를 KMS·Secrets Manager에서 받게 바꾼다.

use std::path::Path;

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use rand::RngCore;

const PREFIX: &str = "v1.";

pub struct SecretBox {
    cipher: Aes256Gcm,
}

impl SecretBox {
    pub fn load(data_dir: &Path, from_env: Option<String>) -> Result<Self> {
        let key = match from_env.filter(|k| !k.trim().is_empty()) {
            Some(encoded) => STANDARD.decode(encoded.trim()).context("FEEDEV_SECRET_KEY 는 base64 여야 합니다")?,
            None => {
                let file = data_dir.join("secret.key");
                match std::fs::read_to_string(&file) {
                    Ok(text) => STANDARD.decode(text.trim()).with_context(|| format!("열쇠 파일을 읽지 못했습니다: {}", file.display()))?,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        let mut key = [0u8; 32];
                        rand::rngs::OsRng.fill_bytes(&mut key);
                        write_private(&file, &STANDARD.encode(key)).with_context(|| format!("열쇠 파일을 만들지 못했습니다: {}", file.display()))?;
                        key.to_vec()
                    }
                    Err(err) => return Err(err).with_context(|| format!("열쇠 파일을 읽지 못했습니다: {}", file.display())),
                }
            }
        };
        if key.len() != 32 {
            bail!("암호화 열쇠는 32바이트여야 합니다(지금 {}바이트)", key.len());
        }
        Ok(Self { cipher: Aes256Gcm::new_from_slice(&key).map_err(|_| anyhow!("암호화 열쇠가 맞지 않습니다"))? })
    }

    /// `context`는 이 값이 놓이는 자리(예: `git-connection:<번호>`)다. 다른 줄에 옮겨 붙인 값은 풀리지 않는다.
    pub fn seal(&self, plaintext: &str, context: &str) -> Result<String> {
        let mut nonce = [0u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        let sealed = self
            .cipher
            .encrypt(&Nonce::try_from(&nonce[..]).map_err(|_| anyhow!("nonce"))?, Payload { msg: plaintext.as_bytes(), aad: context.as_bytes() })
            .map_err(|_| anyhow!("암호화하지 못했습니다"))?;
        let mut out = nonce.to_vec();
        out.extend(sealed);
        Ok(format!("{PREFIX}{}", STANDARD.encode(out)))
    }

    pub fn open(&self, sealed: &str, context: &str) -> Result<String> {
        let bytes = STANDARD.decode(sealed.strip_prefix(PREFIX).ok_or_else(|| anyhow!("맡아 둔 값의 형식이 맞지 않습니다"))?).context("맡아 둔 값의 형식이 맞지 않습니다")?;
        if bytes.len() < 12 + 16 {
            bail!("맡아 둔 값의 형식이 맞지 않습니다");
        }
        let (nonce, body) = bytes.split_at(12);
        let plain = self
            .cipher
            .decrypt(&Nonce::try_from(nonce).map_err(|_| anyhow!("nonce"))?, Payload { msg: body, aad: context.as_bytes() })
            .map_err(|_| anyhow!("맡아 둔 값을 풀지 못했습니다. 암호화 열쇠가 바뀌었는지 확인하십시오"))?;
        String::from_utf8(plain).context("맡아 둔 값의 형식이 맞지 않습니다")
    }
}

/// 서버를 돌리는 계정만 읽을 수 있게 만든다
fn write_private(file: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(file)?.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("feedev-secret-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn seals_and_opens_only_in_the_same_place() {
        let dir = fresh("roundtrip");
        let secrets = SecretBox::load(&dir, None).unwrap();
        let sealed = secrets.seal("glpat-example-token", "git-connection:1").unwrap();
        assert!(!sealed.contains("glpat"));
        assert_eq!(secrets.open(&sealed, "git-connection:1").unwrap(), "glpat-example-token");
        // 다른 자리로 옮기면 풀리지 않는다
        assert!(secrets.open(&sealed, "git-connection:2").is_err());
        // 같은 값도 매번 다르게 암호화된다
        assert_ne!(sealed, secrets.seal("glpat-example-token", "git-connection:1").unwrap());
    }

    #[test]
    fn key_file_is_reused_and_private() {
        let dir = fresh("keyfile");
        let sealed = SecretBox::load(&dir, None).unwrap().seal("x", "c").unwrap();
        // 다시 띄워도 같은 열쇠를 쓴다
        assert_eq!(SecretBox::load(&dir, None).unwrap().open(&sealed, "c").unwrap(), "x");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.join("secret.key")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // 다른 열쇠로는 풀리지 않는다
        let other = STANDARD.encode([7u8; 32]);
        assert!(SecretBox::load(&dir, Some(other)).unwrap().open(&sealed, "c").is_err());
    }

    #[test]
    fn rejects_short_keys() {
        assert!(SecretBox::load(&fresh("short"), Some(STANDARD.encode([1u8; 16]))).is_err());
    }
}
