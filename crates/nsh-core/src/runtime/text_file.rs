//! Immutable UTF-8 snapshots shared by native consumers of `fs/promises`.
use std::{
    fmt,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

use crate::element::{
    Arg, Instance, JsError, JsHost, JsIn, JsOwned, JsValue, Local, PropError, Ret, TsTypes, codes,
};

/// The immutable contents of a file returned by `fs/promises.readTextFile`.
/// Clones share the validated UTF-8 allocation and can be sent to a worker.
/// A native component can accept this type as a prop and borrow its text.
#[derive(Clone)]
#[non_exhaustive]
pub struct TextFile(Arc<Contents>);

struct Contents {
    text: Box<str>,
    utf16_length: OnceLock<usize>,
    retained: Arc<AtomicUsize>,
}

impl Drop for Contents {
    fn drop(&mut self) {
        self.retained.fetch_sub(self.text.len(), Ordering::Relaxed);
    }
}

impl TextFile {
    /// Borrows the snapshot's UTF-8 bytes as text, including after the JS handle is released.
    pub fn as_str(&self) -> &str {
        &self.0.text
    }

    fn utf16_length(&self) -> usize {
        *self.0.utf16_length.get_or_init(|| {
            // Each UTF-8 leading byte starts a scalar; a four-byte scalar
            // needs a second UTF-16 code unit for its surrogate pair.
            self.as_str()
                .bytes()
                .map(|b| usize::from(b & 0xc0 != 0x80) + usize::from(b >= 0xf0))
                .sum()
        })
    }

    fn capture(handle: Instance<handle::TextFile>) -> Result<Self, PropError> {
        if handle.is_disposed() {
            return Err(PropError("TextFile has been disposed".into()));
        }
        Ok(handle.with(|value| value.contents.clone()))
    }
}

impl PartialEq for TextFile {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for TextFile {}

impl fmt::Debug for TextFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextFile")
            .field("bytes", &self.0.text.len())
            .finish_non_exhaustive()
    }
}

impl JsValue for TextFile {
    fn ts_type(_: &mut TsTypes) -> String {
        // The value can be a prop of a component in a different JS module.
        r#"import("fs/promises").TextFile"#.into()
    }
    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        Self::capture(<Instance<handle::TextFile> as Arg>::from_js(value)?)
    }
    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        handle::TextFile {
            contents: self.clone(),
        }
        .into_js(host)
    }
}

// JS holds only a small object; its heap accounting cannot see the native
// file bytes. The charge follows the shared snapshot through its last owner.
#[derive(Default)]
pub(super) struct Snapshots(Arc<AtomicUsize>);
impl Local for Snapshots {}

impl Snapshots {
    pub(super) fn retain(&self, text: String, limit: usize) -> Result<handle::TextFile, JsError> {
        self.0
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |bytes| {
                bytes.checked_add(text.len()).filter(|&sum| sum <= limit)
            })
            .map_err(|_| {
                JsError::Error(format!("retained text files would exceed {limit} bytes"))
                    .with_code(codes::QUOTA_EXCEEDED)
            })?;
        Ok(handle::TextFile {
            contents: TextFile(Arc::new(Contents {
                // A file can shrink during a read. Drop any unused read capacity
                // so the retained allocation matches the charge.
                text: text.into_boxed_str(),
                utf16_length: OnceLock::new(),
                retained: self.0.clone(),
            })),
        })
    }
}

pub(super) mod handle {
    use crate::element::class;

    /// An immutable UTF-8 file snapshot for native components.
    // Interface getters are materialized as own properties at publication.
    // A class keeps length on its prototype until a caller asks for it.
    #[class]
    pub(crate) struct TextFile {
        pub(super) contents: super::TextFile,
    }

    #[class]
    impl TextFile {
        /// Number of UTF-16 code units, as for a JS string. Computed on first access.
        #[getter]
        pub(crate) fn length(&self) -> f64 {
            self.contents.utf16_length() as f64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_file_length_is_lazy_and_matches_utf16() {
        let snapshots = Snapshots::default();
        for text in ["", "plain ASCII", "éß", "中段", "A🌱", "𐀀\u{10ffff}"] {
            let file = snapshots.retain(text.to_owned(), 64).unwrap();
            assert!(file.contents.0.utf16_length.get().is_none());
            let units = text.encode_utf16().count();
            assert_eq!(file.length(), units as f64);
            assert_eq!(file.contents.0.utf16_length.get(), Some(&units));
            assert_eq!(file.length(), units as f64);
        }
    }

    #[test]
    fn text_file_budget_counts_distinct_snapshots_per_runtime() {
        let first = Snapshots::default();
        let second = Snapshots::default();
        let file = first.retain("ab".into(), 3).unwrap();
        let other = first.retain("c".into(), 3).unwrap();
        assert_eq!(
            first.retain("d".into(), 3).err().unwrap().code(),
            Some(codes::QUOTA_EXCEEDED)
        );
        let independent = second.retain("xyz".into(), 3).unwrap();
        drop(file);
        let replacement = first.retain("xy".into(), 3).unwrap();
        assert_eq!(first.0.load(Ordering::Relaxed), 3);
        drop((independent, replacement, other));
        assert_eq!(first.0.load(Ordering::Relaxed), 0);
        assert_eq!(second.0.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn text_file_consumers_keep_one_allocation_after_disposal() {
        let snapshots = Snapshots::default();
        let source = "A🌱".to_owned();
        let len = source.len();
        let original = source.as_ptr();
        let handle = Instance::new(snapshots.retain(source, len).unwrap());
        let first = TextFile::capture(handle.clone()).unwrap();
        let second = TextFile::capture(handle.clone()).unwrap();
        assert_eq!(first.as_str().as_ptr(), original);
        assert_eq!(first, second);
        handle.dispose();
        assert!(TextFile::capture(handle).is_err());
        assert!(first.0.utf16_length.get().is_none());
        assert_eq!(first.as_str(), "A🌱");
        drop(first);
        assert_eq!(snapshots.0.load(Ordering::Relaxed), len);
        assert_eq!(
            snapshots.retain("x".into(), len).err().unwrap().code(),
            Some(codes::QUOTA_EXCEEDED)
        );
        std::thread::spawn(move || assert_eq!(second.as_str(), "A🌱"))
            .join()
            .unwrap();
        assert_eq!(snapshots.0.load(Ordering::Relaxed), 0);
    }
}
