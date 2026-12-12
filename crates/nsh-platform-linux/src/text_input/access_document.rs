//! The native multiline input can expose an immutable document independently
//! of the small buffer used for keyboard and input-method events.

use std::cell::RefCell;

use gtk4::{self as gtk, glib, prelude::*, subclass::prelude::*};
use nsh_core::AccessibilityDocument;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct DocumentTextView {
        pub(super) document: RefCell<Option<AccessibilityDocument>>,
        pub(super) readback: RefCell<Option<gtk::TextBuffer>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DocumentTextView {
        const NAME: &'static str = "NshDocumentTextView";
        type Type = super::DocumentTextView;
        type ParentType = gtk::TextView;
        type Interfaces = (gtk::AccessibleText,);
    }

    impl ObjectImpl for DocumentTextView {}
    impl WidgetImpl for DocumentTextView {}
    impl TextViewImpl for DocumentTextView {}

    impl DocumentTextView {
        pub(super) fn document_buffer(&self) -> Option<gtk::TextBuffer> {
            if let Some(buffer) = self.readback.borrow().as_ref() {
                return Some(buffer.clone());
            }
            let document = self.document.borrow().clone()?;
            let units = document.units(0, document.length)?;
            let text = String::from_utf16_lossy(&units);
            // AT-SPI strings cannot carry an embedded NUL.
            let text = if text.contains('\0') {
                text.replace('\0', "�")
            } else {
                text
            };
            let buffer = gtk::TextBuffer::new(None);
            buffer.set_text(&text);
            self.readback.replace(Some(buffer.clone()));
            Some(buffer)
        }
    }

    impl AccessibleTextImpl for DocumentTextView {
        fn contents(&self, start: u32, end: u32) -> Option<glib::Bytes> {
            let Some(buffer) = self.document_buffer() else {
                return self.parent_contents(start, end);
            };
            let count = buffer.char_count() as u32;
            let start = start.min(count);
            let end = end.clamp(start, count);
            let text = buffer.text(
                &buffer.iter_at_offset(start as i32),
                &buffer.iter_at_offset(end as i32),
                true,
            );
            Some(glib::Bytes::from(text.as_bytes()))
        }

        fn contents_at(
            &self,
            offset: u32,
            granularity: gtk::AccessibleTextGranularity,
        ) -> Option<(u32, u32, glib::Bytes)> {
            let Some(buffer) = self.document_buffer() else {
                return self.parent_contents_at(offset, granularity);
            };
            let mut from = buffer.iter_at_offset(offset.min(buffer.char_count() as u32) as i32);
            let mut to = buffer.iter_at_offset(from.offset());
            use gtk::AccessibleTextGranularity::{Character, Line, Paragraph, Sentence, Word};
            match granularity {
                Character => {
                    to.forward_char();
                }
                Word => {
                    if !from.starts_word() {
                        from.backward_word_start();
                    }
                    to.forward_word_end();
                }
                Sentence => {
                    if !from.starts_sentence() {
                        from.backward_sentence_start();
                    }
                    to.forward_sentence_end();
                }
                Line | Paragraph => {
                    from.set_line_offset(0);
                    to.forward_line();
                }
                _ => return None,
            }
            let text = buffer.text(&from, &to, true);
            Some((
                from.offset() as u32,
                to.offset() as u32,
                glib::Bytes::from(text.as_bytes()),
            ))
        }
    }
}

glib::wrapper! {
    pub struct DocumentTextView(ObjectSubclass<imp::DocumentTextView>)
        @extends gtk::TextView, gtk::Widget,
        @implements gtk::Accessible, gtk::AccessibleText, gtk::Buildable, gtk::ConstraintTarget, gtk::Scrollable;
}

impl DocumentTextView {
    pub(super) fn new() -> Self {
        glib::Object::new()
    }

    pub(super) fn set_document(&self, document: Option<AccessibilityDocument>) {
        let imp = self.imp();
        if *imp.document.borrow() == document {
            return;
        }
        // The first accessibility query owns the cost of reading the text.
        // Only refresh an accessibility buffer clients have already read.
        let old_count = imp
            .readback
            .borrow()
            .as_ref()
            .map(|buffer| buffer.char_count() as u32);
        use gtk::AccessibleTextContentChange::{Insert, Remove};
        if let Some(count) = old_count.filter(|&count| count != 0) {
            self.update_contents(Remove, 0, count);
        }
        imp.readback.take();
        imp.document.replace(document);
        if old_count.is_some()
            && let Some(buffer) = imp.document_buffer()
        {
            let count = buffer.char_count() as u32;
            if count != 0 {
                self.update_contents(Insert, 0, count);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use super::*;

    #[test]
    fn accessible_document_is_read_on_demand_in_character_ranges() {
        crate::gtk_test::run(|| {
            let view = DocumentTextView::new();
            view.buffer().set_text("keyboard");
            let document: Vec<_> = "a🌟\n終".encode_utf16().collect();
            let read_count = Arc::new(AtomicUsize::new(0));
            let reads = read_count.clone();
            view.set_document(Some(AccessibilityDocument::new(
                document.len(),
                move |range| {
                    reads.fetch_add(1, Ordering::Relaxed);
                    document[range].to_vec()
                },
            )));
            assert_eq!(read_count.load(Ordering::Relaxed), 0);
            let whole = view.imp().contents(0, u32::MAX).unwrap();
            assert_eq!(whole.as_ref(), "a🌟\n終".as_bytes());
            let star = view.imp().contents(1, 2).unwrap();
            assert_eq!(star.as_ref(), "🌟".as_bytes());
            assert_eq!(read_count.load(Ordering::Relaxed), 1);
            assert_eq!(view.buffer().char_count(), 8);

            let replacement = [u16::from(b'x')];
            view.set_document(Some(AccessibilityDocument::new(1, move |range| {
                replacement[range].to_vec()
            })));
            assert_eq!(view.imp().contents(0, u32::MAX).unwrap().as_ref(), b"x");
            view.set_document(None);
            let sink = view.imp().contents(0, u32::MAX).unwrap();
            assert_eq!(
                sink.as_ref().strip_suffix(&[0]).unwrap_or(sink.as_ref()),
                b"keyboard"
            );
        });
    }
}
