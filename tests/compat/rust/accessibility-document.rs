//! Public native API used by two accessibility elements sharing a text revision.
use std::sync::Arc;

use nsh_core::{Accessibility, AccessibilityDocument};

pub(crate) fn retained_revision() {
    let storage: Arc<[u16]> = "a🦀尾".encode_utf16().collect();
    let lifetime = Arc::downgrade(&storage);
    let revision = AccessibilityDocument::new(storage.len(), move |range| storage[range].to_vec());
    assert_eq!(revision.character_count(), None);
    let revision = revision.with_character_count(3);
    let first = Accessibility {
        document: Some(revision),
        ..Default::default()
    };
    let mut second = first.clone();
    drop(first);
    let reader = second.document.take().unwrap();
    assert!(lifetime.upgrade().is_some());
    assert_eq!(reader.character_count(), Some(3));
    assert_eq!(reader.len_utf16(), 4);
    let units = std::thread::spawn(move || reader.units(1, 2).unwrap())
        .join()
        .unwrap();
    assert_eq!(String::from_utf16(&units).unwrap(), "🦀");
    assert!(lifetime.upgrade().is_none());
}
