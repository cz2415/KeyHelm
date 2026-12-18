//! 通过 Windows CNG 验证发行者的 ECDSA P-256 插件签名。

use windows::core::PCWSTR;
use windows::Win32::Security::Cryptography::*;

pub(super) const LENGTH: usize = 64;
const DOMAIN: &[u8] = b"KeyHelm-Plugin-v1\0";
const PUBLIC_KEY: Option<&str> = option_env!("KEYHELM_PLUGIN_PUBLIC_KEY");

/// 发行版配置公钥后只接受正确签名。开发版本允许在本地构建无签名的包。
pub(super) fn required() -> bool {
    PUBLIC_KEY.is_some()
}

/// 校验发行者签署的原始清单和插件二进制。
pub(super) fn verify(manifest: &[u8], dll: &[u8], signature: Option<&[u8]>) -> bool {
    PUBLIC_KEY.is_none_or(|key| {
        signature.is_some_and(|signature| verify_with_key(key, manifest, dll, signature))
    })
}

/// 验证固定长度公钥和签名。CNG 的 ECC 公钥 Blob 使用大端 X、Y 坐标。
fn verify_with_key(key: &str, manifest: &[u8], dll: &[u8], signature: &[u8]) -> bool {
    if signature.len() != LENGTH
        || key.len() != 128
        || !key.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return false;
    }
    let mut blob = [0u8; 72];
    blob[..4].copy_from_slice(&BCRYPT_ECDSA_PUBLIC_P256_MAGIC.to_le_bytes());
    blob[4..8].copy_from_slice(&32u32.to_le_bytes());
    for (index, coordinate) in blob[8..].iter_mut().enumerate() {
        let offset = index * 2;
        let Ok(byte) = u8::from_str_radix(&key[offset..offset + 2], 16) else {
            return false;
        };
        *coordinate = byte;
    }
    let Some(hash) = digest(manifest, dll) else {
        return false;
    };
    let Some(provider) = Provider::open(BCRYPT_ECDSA_P256_ALGORITHM) else {
        return false;
    };
    let mut imported = BCRYPT_KEY_HANDLE::default();
    let status = unsafe {
        BCryptImportKeyPair(
            provider.0,
            None,
            BCRYPT_ECCPUBLIC_BLOB,
            &mut imported,
            &blob,
            0,
        )
    };
    if !status.is_ok() {
        return false;
    }
    let verified =
        unsafe { BCryptVerifySignature(imported, None, &hash, signature, BCRYPT_FLAGS(0)) }.is_ok();
    let _ = unsafe { BCryptDestroyKey(imported) };
    verified
}

/// 域与清单长度作为边界，避免两段内容以不同切分方式得出相同的签名输入。
fn digest(manifest: &[u8], dll: &[u8]) -> Option<[u8; 32]> {
    let provider = Provider::open(BCRYPT_SHA256_ALGORITHM)?;
    let mut hash = BCRYPT_HASH_HANDLE::default();
    if !unsafe { BCryptCreateHash(provider.0, &mut hash, None, None, 0) }.is_ok() {
        return None;
    }
    let mut digest = [0; 32];
    let length = (manifest.len() as u32).to_le_bytes();
    let hashed = [DOMAIN, length.as_slice(), manifest, dll]
        .into_iter()
        .all(|bytes| unsafe { BCryptHashData(hash, bytes, 0) }.is_ok());
    let finished = hashed && unsafe { BCryptFinishHash(hash, &mut digest, 0) }.is_ok();
    let _ = unsafe { BCryptDestroyHash(hash) };
    finished.then_some(digest)
}

/// 在验签结束时关闭算法提供程序句柄。
struct Provider(BCRYPT_ALG_HANDLE);

impl Provider {
    /// 打开系统默认的指定算法提供程序。
    fn open(name: PCWSTR) -> Option<Self> {
        let mut provider = BCRYPT_ALG_HANDLE::default();
        unsafe {
            BCryptOpenAlgorithmProvider(
                &mut provider,
                name,
                PCWSTR::null(),
                BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
            )
        }
        .is_ok()
        .then_some(Self(provider))
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        let _ = unsafe { BCryptCloseAlgorithmProvider(self.0, 0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_release_builder_vector_and_rejects_tampering() {
        // 此向量由发布脚本的 .NET 签名函数生成，只保存公钥和签名。
        const KEY: &str = concat!(
            "609A4B4FC19E5E7397B45A6731207843A72DC9CA8F4D8E1667D3342DFFE57AFCF",
            "C44B55780306867E20CE7067FE3E0182D2FFE7715B1EFF5BD50B5A34BDECDE0",
        );
        let mut signature = [
            0x45, 0xfa, 0xb8, 0x56, 0x6c, 0x42, 0x67, 0xf6, 0xef, 0xa9, 0xa2, 0x65, 0x32, 0xd9,
            0xb7, 0x36, 0x36, 0xde, 0xd2, 0x29, 0x77, 0xe0, 0x3c, 0x6c, 0x66, 0xe3, 0xd8, 0xf7,
            0x6d, 0x5b, 0x4d, 0x26, 0x06, 0x5b, 0x30, 0xee, 0x09, 0x8a, 0x5e, 0xc0, 0xa8, 0x0b,
            0x01, 0x3d, 0x98, 0x25, 0x3b, 0xe4, 0xd7, 0xce, 0x4e, 0x7c, 0xba, 0x2f, 0xaa, 0xd5,
            0x0b, 0x54, 0x62, 0x60, 0x47, 0x3d, 0x13, 0x74,
        ];
        assert!(verify_with_key(
            KEY,
            b"fixture manifest",
            b"fixture DLL",
            &signature
        ));
        assert!(!verify_with_key(
            KEY,
            b"fixture manifeste",
            b"fixture DLL",
            &signature
        ));
        assert!(!verify_with_key(
            KEY,
            b"fixture manifes",
            b"tfixture DLL",
            &signature
        ));
        assert!(!verify_with_key(
            KEY,
            b"fixture manifest",
            b"fixture XX",
            &signature
        ));
        signature[0] ^= 1;
        assert!(!verify_with_key(
            KEY,
            b"fixture manifest",
            b"fixture DLL",
            &signature
        ));
    }
}
