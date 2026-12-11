//! GTK requests characters, while native document snapshots address UTF-16 units.
//! Index only positions a reader visits. Cached checkpoints contain no document text.
use std::{cell::RefCell, ops::Range};

use gtk4::AccessibleTextGranularity;
use nsh_core::AccessibilityDocument;
use unicode_segmentation::UnicodeSegmentation;

const CHUNK: usize = 4096;

#[derive(Clone, Copy, Default)]
struct Position {
    units: usize,
    chars: usize,
}

impl Position {
    fn advance(self, character: char) -> Self {
        Self {
            units: self.units + character.len_utf16(),
            chars: self.chars + 1,
        }
    }
}

pub(super) struct Text {
    pub(super) document: AccessibilityDocument,
    checkpoints: RefCell<Vec<Position>>,
}

impl Text {
    pub(super) fn new(document: AccessibilityDocument) -> Self {
        Self {
            document,
            checkpoints: RefCell::default(),
        }
    }

    /// Read a complete chunk, leaving a trailing high surrogate for the next one.
    fn chunk(&self, start: usize) -> Option<Vec<u16>> {
        let size = self.document.len_utf16();
        let count = CHUNK.min(size.checked_sub(start)?);
        let mut units = self.document.units(start, count)?;
        if units.len() != count || units.is_empty() {
            return None;
        }
        if start + count < size && units.last().is_some_and(|u| (0xD800..=0xDBFF).contains(u)) {
            units.pop();
        }
        Some(units)
    }

    fn locate(&self, offset: usize, axis: fn(Position) -> usize) -> Option<Position> {
        let length = self.document.len_utf16();
        if let Some(count) = self.document.character_count() {
            let end = Position {
                units: length,
                chars: count,
            };
            if axis(end) <= offset {
                return Some(end);
            }
            // Each UTF-16 code unit is a character when there are no surrogate pairs.
            if count == length {
                return Some(Position {
                    units: offset,
                    chars: offset,
                });
            }
        }
        let mut pos = {
            let checkpoints = self.checkpoints.borrow();
            let index = checkpoints.partition_point(|p| axis(*p) <= offset);
            index
                .checked_sub(1)
                .map_or(Position::default(), |i| checkpoints[i])
        };
        while axis(pos) < offset && pos.units < self.document.len_utf16() {
            for c in char::decode_utf16(self.chunk(pos.units)?) {
                let next = pos.advance(c.unwrap_or(char::REPLACEMENT_CHARACTER));
                if axis(next) > offset {
                    return Some(pos);
                }
                pos = next;
                if axis(pos) == offset && pos.units < length {
                    return Some(pos);
                }
            }
            let mut checkpoints = self.checkpoints.borrow_mut();
            if checkpoints.last().is_none_or(|p| p.units < pos.units) {
                checkpoints.push(pos);
            }
        }
        Some(pos)
    }

    pub(super) fn character(&self, units: usize) -> usize {
        self.locate(units, |p| p.units).map_or(0, |p| p.chars)
    }

    pub(super) fn range(&self, start: u32, end: u32) -> Option<String> {
        let from = self.locate(start as usize, |p| p.chars)?;
        let through = if end == u32::MAX {
            self.document.len_utf16()
        } else {
            self.locate(start.max(end) as usize, |p| p.chars)?.units
        };
        self.string(from.units..through)
    }

    fn string(&self, units: Range<usize>) -> Option<String> {
        let text = self.document.units(units.start, units.len())?;
        (text.len() == units.len()).then(|| String::from_utf16_lossy(&text))
    }

    /// A newline belongs to the line preceding it.
    fn line(&self, at: usize) -> Option<Range<usize>> {
        // GTK treats CRLF as a single terminator, including when the reader
        // points at its LF. Unicode line/paragraph separators also end a row.
        let at = if at > 0 && self.document.units(at - 1, 2)?.as_slice() == [13, 10] {
            at - 1
        } else {
            at
        };
        let terminator = |u: &u16| matches!(*u, 10 | 13 | 0x85 | 0x2028 | 0x2029);
        let mut start = at;
        while start > 0 {
            let base = start.saturating_sub(CHUNK);
            let part = self.document.units(base, start - base)?;
            if let Some(i) = part.iter().rposition(terminator) {
                start = base + i + 1;
                break;
            }
            start = base;
        }
        let mut end = at;
        while end < self.document.len_utf16() {
            let n = CHUNK.min(self.document.len_utf16() - end);
            let part = self.document.units(end, n)?;
            if let Some(i) = part.iter().position(terminator) {
                end += i + 1;
                if part[i] == 13
                    && end < self.document.len_utf16()
                    && self.document.units(end, 1)?[0] == 10
                {
                    end += 1;
                }
                break;
            }
            end += n;
        }
        Some(start..end)
    }

    pub(super) fn at(
        &self,
        offset: u32,
        unit: AccessibleTextGranularity,
    ) -> Option<(usize, String)> {
        let at = self.locate(offset as usize, |p| p.chars)?;
        if at.units == self.document.len_utf16() {
            return Some((at.chars, String::new()));
        }
        if unit == AccessibleTextGranularity::Character {
            return Some((at.chars, self.range(offset, offset.saturating_add(1))?));
        }
        let line = self.line(at.units)?;
        let first = self.locate(line.start, |p| p.units)?.chars;
        let text = self.string(line)?;
        if matches!(
            unit,
            AccessibleTextGranularity::Line | AccessibleTextGranularity::Paragraph
        ) {
            return Some((first, text));
        }
        let (byte, _) = text.char_indices().nth(at.chars - first)?;
        let contains = |(start, s): &(usize, &str)| (*start..*start + s.len()).contains(&byte);
        let (start, part) = match unit {
            AccessibleTextGranularity::Word => text.split_word_bound_indices().find(contains)?,
            AccessibleTextGranularity::Sentence => {
                text.split_sentence_bound_indices().find(contains)?
            }
            _ => return None,
        };
        Some((first + text[..start].chars().count(), part.to_owned()))
    }
}
