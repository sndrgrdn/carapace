#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use gary_wm::cli::{Bundle, Environment};

pub struct Scratch(pub PathBuf);
impl Scratch {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "dk{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        drop(std::fs::remove_dir_all(&dir));
        for sub in ["home", "cwd"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        Self(dir)
    }
    pub fn env(&self) -> Environment {
        Environment {
            home: self.0.join("home"),
            temp_dir: self.0.clone(),
            current_dir: self.0.join("cwd"),
            bundle: Bundle::default(),
        }
    }
    pub fn socket(&self) -> PathBuf {
        self.0.join("gary-wm.sock")
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}
