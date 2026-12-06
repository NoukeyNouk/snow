#![allow(dead_code)]
use std::{
    fs::{self, DirBuilder},
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
};

pub struct Temp(pub PathBuf);
impl Temp {
    pub fn new() -> Self {
        let path = std::env::temp_dir().join(format!("snow-client-test-{}", uuid::Uuid::new_v4()));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
    pub fn data(&self) -> PathBuf {
        self.0.join("data")
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// Synthetic credentials only. These never identify a real server or account.
pub const HY2: &str = "hysteria2://SYNTHETIC_PASSWORD@example.invalid:443?sni=example.invalid#Test";
pub const VLESS: &str = "vless://11111111-2222-4333-8444-555555555555@example.invalid:443?security=tls&type=tcp&sni=example.invalid#Vless";
