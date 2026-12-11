//! Native file snapshots use anonymous pages for large inputs. The descriptor
//! is read normally, so truncating or replacing a file cannot invalidate a view.
use std::io::{self, Read};

use memmap2::MmapMut;

use super::{fs::ReadBuffer, text_file::Storage};
use crate::element::JsError;

const MAP_THRESHOLD: usize = 1024 * 1024;

pub(super) enum SnapshotRead {
    Heap(Vec<u8>),
    Mapped { pages: MmapMut, len: usize },
}

impl ReadBuffer for SnapshotRead {
    fn with_size(size: usize) -> Self {
        Self::Heap(Vec::with_capacity(if size < MAP_THRESHOLD {
            size
        } else {
            0
        }))
    }

    fn len(&self) -> usize {
        match self {
            Self::Heap(bytes) => bytes.len(),
            Self::Mapped { len, .. } => *len,
        }
    }

    fn read_reserved(&mut self, reader: &mut impl Read, reserved: usize) -> io::Result<bool> {
        let limit = reserved + 1; // One byte distinguishes EOF from further growth.
        if let Self::Heap(bytes) = self {
            if reserved < MAP_THRESHOLD {
                return bytes.read_reserved(reader, reserved);
            }
            let mut pages = MmapMut::map_anon(limit)?;
            pages[..bytes.len()].copy_from_slice(bytes);
            *self = Self::Mapped {
                pages,
                len: bytes.len(),
            };
        }
        let Self::Mapped { pages, len } = self else {
            unreachable!()
        };
        if limit > pages.len() {
            // A growing file can require many quota reservations. Grow the address
            // range geometrically, touching only the bytes reserved for this read.
            let size = limit.max((2 * pages.len()).min(super::fs::MAX_READ + 2));
            let mut next = MmapMut::map_anon(size)?;
            next[..*len].copy_from_slice(&pages[..*len]);
            *pages = next;
        }
        while *len < limit {
            match reader.read(&mut pages[*len..limit]) {
                Ok(0) => return Ok(false),
                Ok(n) => *len += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(true)
    }
}

impl SnapshotRead {
    pub(super) fn finish(
        self,
        invalid: impl FnOnce(std::str::Utf8Error) -> JsError,
    ) -> Result<Storage, JsError> {
        match self {
            Self::Heap(bytes) => String::from_utf8(bytes)
                .map(Storage::from)
                .map_err(|e| invalid(e.utf8_error())),
            Self::Mapped { mut pages, len } => {
                if len < MAP_THRESHOLD {
                    return String::from_utf8(pages[..len].to_vec())
                        .map(Storage::from)
                        .map_err(|e| invalid(e.utf8_error()));
                }
                if pages.len() > len + 1 {
                    // A concurrent resize can leave a much larger reservation.
                    let mut final_pages =
                        MmapMut::map_anon(len).map_err(|e| JsError::Error(e.to_string()))?;
                    final_pages.copy_from_slice(&pages[..len]);
                    pages = final_pages;
                }
                let pages = pages
                    .make_read_only()
                    .map_err(|e| JsError::Error(e.to_string()))?;
                Storage::from_mapping(pages, len).map_err(invalid)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn snapshots_use_the_final_file_length_at_the_mapping_threshold() {
        for (reported, actual) in [
            (MAP_THRESHOLD, MAP_THRESHOLD - 1),
            (MAP_THRESHOLD - 1, MAP_THRESHOLD),
            (MAP_THRESHOLD, MAP_THRESHOLD + 5),
            (MAP_THRESHOLD + 7, MAP_THRESHOLD),
        ] {
            let mut input = io::repeat(b'x').take(actual as u64);
            let mut bytes = SnapshotRead::with_size(reported);
            if bytes.read_reserved(&mut input, reported).unwrap() {
                assert!(!bytes.read_reserved(&mut input, actual).unwrap());
            }
            let text = bytes.finish(|e| JsError::Error(e.to_string())).unwrap();
            assert_eq!(text.as_str().len(), actual);
            assert!(text.as_str().bytes().all(|b| b == b'x'));
        }
        let mut input = io::repeat(b'x')
            .take((MAP_THRESHOLD - 1) as u64)
            .chain(Cursor::new([0xff]));
        let mut bytes = SnapshotRead::with_size(MAP_THRESHOLD);
        assert!(!bytes.read_reserved(&mut input, MAP_THRESHOLD).unwrap());
        assert!(
            bytes
                .finish(|e| {
                    assert_eq!(e.valid_up_to(), MAP_THRESHOLD - 1);
                    JsError::Error(e.to_string())
                })
                .is_err()
        );
    }
}
