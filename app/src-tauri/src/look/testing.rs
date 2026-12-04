#![cfg(test)]
//! Test support for the look layer: a scratch directory, file writing and a numeric JSON
//! comparison. Nothing here touches a real herdr folder or the real app data directory.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// A new directory `<parent>/<prefix>-<8 random hex digits>`, mode 0700. As with `mkdtemp`, a
/// name that exists is retried, never reused. A copy of the one in `state::testing`: `state` is
/// a peer layer.
fn fresh_dir(parent: &Path, prefix: &str) -> PathBuf {
    use std::hash::{BuildHasher, Hasher};
    use std::os::unix::fs::DirBuilderExt;
    for _ in 0..16 {
        let suffix = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish() as u32;
        let path = parent.join(format!("{prefix}-{suffix:08x}"));
        match std::fs::DirBuilder::new().mode(0o700).create(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            created => {
                created.unwrap_or_else(|error| panic!("creating {}: {error}", path.display()));
                return path;
            }
        }
    }
    panic!("no free {prefix}-* name under {}", parent.display());
}

pub struct TestDir(PathBuf);

impl Default for TestDir {
    fn default() -> Self {
        Self::new()
    }
}

impl TestDir {
    pub fn new() -> Self {
        TestDir(fresh_dir(&std::env::temp_dir(), "combine-look"))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Writes `text` to `<home>/<rel>`, making the folders in between.
pub fn write(home: &Path, rel: &str, text: &str) {
    let path = home.join(rel);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).expect("create dirs");
    }
    fs::write(path, text).expect("write file");
}

/// Equal as JSON, with numbers compared by value: 500 and 500.0 are the same number.
pub fn same_json(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_json(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(key, x)| y.get(key).is_some_and(|y| same_json(x, y)))
        }
        _ => a == b,
    }
}
