//! 同步目录状态与 GitHub 令牌的本机保存。
//!
//! 令牌用 Windows DPAPI（当前用户作用域）加密后写到 `<配置目录>\.srf-sync\token`。
//! 注册表或别的机器拿走这个文件也解不开；配置文件 `config.toml` 里没有令牌字段。

use crate::SyncError;
use std::path::{Path, PathBuf};

/// 同步状态目录：和 `config.toml` 放在同一层，搬配置目录时一起搬走。
pub fn state_dir(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join(".srf-sync")
}

pub fn token_path(config_path: &Path) -> PathBuf {
    state_dir(config_path).join("token")
}

/// 校验令牌字符串：只允许可打印 ASCII，防止把换行/引号塞进 curl 配置。
pub fn validate_token(token: &str) -> Result<String, SyncError> {
    let token = token.trim();
    if token.is_empty() {
        return Err(SyncError::MissingToken);
    }
    let ok = token
        .bytes()
        .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\');
    if !ok {
        return Err(SyncError::Message(
            "访问令牌只能包含可见 ASCII 字符，不要带空格或换行".into(),
        ));
    }
    Ok(token.to_string())
}

pub fn save_token(config_path: &Path, token: &str) -> Result<(), SyncError> {
    let token = validate_token(token)?;
    let dir = state_dir(config_path);
    std::fs::create_dir_all(&dir)?;
    let blob = protect(token.as_bytes())?;
    let path = token_path(config_path);
    let tmp = dir.join("token.tmp");
    std::fs::write(&tmp, blob)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// 读取本机保存的令牌；文件不存在返回 `Ok(None)`。
pub fn load_token(config_path: &Path) -> Result<Option<String>, SyncError> {
    let path = token_path(config_path);
    let blob = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let plain = unprotect(&blob)?;
    let token = String::from_utf8(plain)
        .map_err(|_| SyncError::Message("本机保存的访问令牌损坏，请重新设置".into()))?;
    Ok(Some(token))
}

pub fn clear_token(config_path: &Path) -> Result<(), SyncError> {
    let path = token_path(config_path);
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(windows)]
fn entropy() -> windows::Win32::Security::Cryptography::CRYPT_INTEGER_BLOB {
    // DPAPI 的附加熵只是防止同一用户下其他程序拿同名数据直接解开，不是密钥。
    static SALT: &[u8] = b"DLZ-SRF sync token v1";
    windows::Win32::Security::Cryptography::CRYPT_INTEGER_BLOB {
        cbData: SALT.len() as u32,
        pbData: SALT.as_ptr() as *mut u8,
    }
}

#[cfg(windows)]
fn protect(data: &[u8]) -> Result<Vec<u8>, SyncError> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptProtectData};
    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let entropy = entropy();
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            windows::core::PCWSTR::null(),
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| SyncError::Message(format!("DPAPI 加密令牌失败：{e}")))?;
        let out = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData as *mut core::ffi::c_void)));
        Ok(out)
    }
}

#[cfg(windows)]
fn unprotect(data: &[u8]) -> Result<Vec<u8>, SyncError> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptUnprotectData};
    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let entropy = entropy();
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| {
            SyncError::Message(format!("DPAPI 解密令牌失败（换了 Windows 用户？）：{e}"))
        })?;
        let out = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData as *mut core::ffi::c_void)));
        Ok(out)
    }
}

#[cfg(not(windows))]
fn protect(data: &[u8]) -> Result<Vec<u8>, SyncError> {
    Ok(data.to_vec())
}

#[cfg(not(windows))]
fn unprotect(data: &[u8]) -> Result<Vec<u8>, SyncError> {
    Ok(data.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_roundtrip_is_encrypted_at_rest() {
        let dir = std::env::temp_dir().join(format!(
            "srf-sync-token-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.toml");
        assert!(matches!(load_token(&cfg).unwrap(), None));
        save_token(&cfg, "  ghp_test_token_123456  ").unwrap();
        assert_eq!(
            load_token(&cfg).unwrap().as_deref(),
            Some("ghp_test_token_123456")
        );
        let raw = std::fs::read(token_path(&cfg)).unwrap();
        assert!(!raw.windows(4).any(|w| w == b"ghp_"), "落盘内容不应是明文");
        clear_token(&cfg).unwrap();
        assert!(matches!(load_token(&cfg).unwrap(), None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_bad_token() {
        assert!(validate_token("   ").is_err());
        assert!(validate_token("ghp_x\ny").is_err());
        assert!(validate_token("ghp_x\"y").is_err());
    }
}
