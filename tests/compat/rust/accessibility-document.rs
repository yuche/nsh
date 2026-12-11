//! Public native API used by two accessibility elements sharing a text revision.
use nsh_core::{Accessibility, AccessibilityDocument};
use std::sync::Arc;

pub(crate) fn retained_revision() {
    let storage: Arc<[u16]> = "a🦀尾".encode_utf16().collect();
    let lifetime = Arc::downgrade(&storage);
    let revision = AccessibilityDocument::new(storage.len(), move |range| storage[range].to_vec());
    let first = Accessibility {
        document: Some(revision),
        ..Default::default()
    };
    let mut second = first.clone();
    drop(first);
    let reader = second.document.take().unwrap();
    assert!(lifetime.upgrade().is_some());
    let units = std::thread::spawn(move || reader.units(1, 2).unwrap())
        .join()
        .unwrap();
    assert_eq!(String::from_utf16(&units).unwrap(), "🦀");
    assert!(lifetime.upgrade().is_none());
}
