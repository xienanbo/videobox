//! BCrypt 增量 SHA-256，用于校验安装包。

use std::ptr::null_mut;

use windows_sys::Win32::Security::Cryptography::*;

pub(super) struct Sha256 {
    alg: BCRYPT_ALG_HANDLE,
    hash: BCRYPT_HASH_HANDLE,
}

impl Drop for Sha256 {
    fn drop(&mut self) {
        unsafe {
            if !self.hash.is_null() {
                BCryptDestroyHash(self.hash);
            }
            if !self.alg.is_null() {
                BCryptCloseAlgorithmProvider(self.alg, 0);
            }
        }
    }
}

impl Sha256 {
    pub(super) fn new() -> Result<Self, String> {
        unsafe {
            let mut alg: BCRYPT_ALG_HANDLE = null_mut();
            let st =
                BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_SHA256_ALGORITHM, std::ptr::null(), 0);
            if st < 0 {
                return Err(format!("BCryptOpenAlgorithmProvider: 0x{:08X}", st as u32));
            }
            let mut hash: BCRYPT_HASH_HANDLE = null_mut();
            let st = BCryptCreateHash(alg, &mut hash, null_mut(), 0, std::ptr::null(), 0, 0);
            if st < 0 {
                BCryptCloseAlgorithmProvider(alg, 0);
                return Err(format!("BCryptCreateHash: 0x{:08X}", st as u32));
            }
            Ok(Self { alg, hash })
        }
    }

    pub(super) fn update(&mut self, data: &[u8]) -> Result<(), String> {
        unsafe {
            let st = BCryptHashData(self.hash, data.as_ptr(), data.len() as u32, 0);
            if st < 0 {
                return Err(format!("BCryptHashData: 0x{:08X}", st as u32));
            }
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<String, String> {
        unsafe {
            let mut out = [0u8; 32];
            let st = BCryptFinishHash(self.hash, out.as_mut_ptr(), out.len() as u32, 0);
            if st < 0 {
                return Err(format!("BCryptFinishHash: 0x{:08X}", st as u32));
            }
            BCryptDestroyHash(self.hash);
            self.hash = null_mut();
            Ok(hex(&out))
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}
