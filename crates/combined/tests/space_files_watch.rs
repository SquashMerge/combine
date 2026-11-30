#![cfg(feature = "test-support")]
//! The in-memory store reports writes to a space's settings and lockfile.

use combined::model::SpaceId;
use combined::ports::{FileChange, FileStore};
use combined::testing::MemoryFileStore;
use futures::StreamExt;

#[tokio::test]
async fn memory_store_reports_space_file_writes() {
    let store = MemoryFileStore::new();
    let space = SpaceId("/work/p".to_string());
    store.watch(&space).await.unwrap();
    let mut changes = store.changes();
    store
        .write(&space, "settings.json", b"{}".to_vec())
        .await
        .unwrap();
    store.write_outside(&space, "plugins.lock.json", b"{}".to_vec());
    for path in ["settings.json", "plugins.lock.json"] {
        let change = changes.next().await.unwrap();
        assert_eq!(
            change,
            FileChange {
                space: space.clone(),
                path: path.to_string()
            }
        );
    }
    let other = SpaceId("/work/unwatched".to_string());
    store
        .write(&other, "settings.json", b"{}".to_vec())
        .await
        .unwrap();
    store
        .write(&space, "layout.json", b"{}".to_vec())
        .await
        .unwrap();
    assert_eq!(changes.next().await.unwrap().path, "layout.json");
}
