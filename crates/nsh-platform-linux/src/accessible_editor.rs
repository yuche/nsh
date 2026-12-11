//! A multiline input can expose its document to AT-SPI independently of its keyboard buffer.
use gtk4::{self as gtk, glib, prelude::*, subclass::prelude::*};
use nsh_core::AccessibilityDocument;

use crate::document_text::Text;

mod imp {
    use std::cell::{Cell, RefCell};

    use super::*;

    #[derive(Default)]
    pub struct DocumentView {
        pub(super) text: RefCell<Option<Text>>,
        pub(super) selection: Cell<(u32, u32)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DocumentView {
        const NAME: &'static str = "NshDocumentTextView";
        type Type = super::DocumentView;
        type ParentType = gtk::TextView;
        type Interfaces = (gtk::AccessibleText,);
    }

    impl ObjectImpl for DocumentView {}
    impl WidgetImpl for DocumentView {}
    impl TextViewImpl for DocumentView {}

    impl AccessibleTextImpl for DocumentView {
        fn contents(&self, start: u32, end: u32) -> Option<glib::Bytes> {
            let text = self.text.borrow();
            match text.as_ref() {
                Some(text) => Some(glib::Bytes::from_owned(
                    text.range(start, end)?.into_bytes(),
                )),
                None => self.parent_contents(start, end),
            }
        }

        fn contents_at(
            &self,
            offset: u32,
            granularity: gtk::AccessibleTextGranularity,
        ) -> Option<(u32, u32, glib::Bytes)> {
            let text = self.text.borrow();
            let Some(text) = text.as_ref() else {
                return self.parent_contents_at(offset, granularity);
            };
            let (start, part) = text.at(offset, granularity)?;
            let end = start.checked_add(part.chars().count())?;
            Some((
                start.try_into().ok()?,
                end.try_into().ok()?,
                glib::Bytes::from_owned(part.into_bytes()),
            ))
        }

        fn caret_position(&self) -> u32 {
            let text = self.text.borrow();
            match text.as_ref() {
                Some(text) => text.character(self.selection.get().1 as usize) as u32,
                None => self.parent_caret_position(),
            }
        }

        fn selection(&self) -> Vec<gtk::AccessibleTextRange> {
            let text = self.text.borrow();
            let Some(text) = text.as_ref() else {
                return self.parent_selection();
            };
            let (a, b) = self.selection.get();
            if a == b {
                return Vec::new();
            }
            let start = text.character(a.min(b) as usize);
            let end = text.character(a.max(b) as usize);
            vec![gtk::AccessibleTextRange::new(start, end - start)]
        }

        fn attributes(
            &self,
            offset: u32,
        ) -> Vec<(gtk::AccessibleTextRange, glib::GString, glib::GString)> {
            if self.text.borrow().is_some() {
                Vec::new()
            } else {
                self.parent_attributes(offset)
            }
        }
    }
}

glib::wrapper! {
    pub struct DocumentView(ObjectSubclass<imp::DocumentView>)
        @extends gtk::TextView, gtk::Widget,
        @implements gtk::Accessible, gtk::AccessibleText, gtk::Buildable, gtk::ConstraintTarget, gtk::Scrollable;
}

pub(super) fn new() -> gtk::TextView {
    glib::Object::new::<DocumentView>().upcast()
}

pub(super) fn update(
    widget: &gtk::Widget,
    doc: Option<&AccessibilityDocument>,
    selection: Option<(u32, u32)>,
) {
    let Some(view) = widget.downcast_ref::<DocumentView>() else {
        return;
    };
    let state = view.imp();
    let changed = state.text.borrow().as_ref().map(|t| &t.document) != doc;
    let selection = selection.unwrap_or_default();
    if !changed && (doc.is_none() || state.selection.get() == selection) {
        return;
    }
    // A newly constructed widget publishes its initial state when it is mapped.
    // A replacement in an exposed widget must announce the removed text before
    // the swap, then the inserted text while the new snapshot can be queried.
    let announce = changed && view.is_mapped();
    let count = || {
        state.text.borrow().as_ref().map_or_else(
            || view.buffer().char_count() as u32,
            |text| {
                if text.document.len_utf16() == 0 {
                    return 0;
                }
                // GTK's AT-SPI bridge accepts G_MAXUINT for the whole text. If
                // a listener needs the event it counts the returned UTF-8 there.
                text.document
                    .character_count()
                    .and_then(|n| n.try_into().ok())
                    .unwrap_or(u32::MAX)
            },
        )
    };
    if announce {
        let n = count();
        if n > 0 {
            view.update_contents(gtk::AccessibleTextContentChange::Remove, 0, n);
        }
    }
    if changed {
        state.text.replace(doc.cloned().map(Text::new));
    }
    let old_selection = state.selection.replace(selection);
    if announce {
        let n = count();
        if n > 0 {
            view.update_contents(gtk::AccessibleTextContentChange::Insert, 0, n);
        }
    }
    if view.is_mapped() && (changed || old_selection != selection) {
        view.update_caret_position();
        view.update_selection_bound();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[test]
    fn document_is_read_on_request_and_removing_it_restores_the_native_text() {
        crate::gtk_test::run(|| {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let read_calls = calls.clone();
            // Put a surrogate pair across the translator's first chunk boundary.
            let source = format!("{}😀中e\u{301}\nsecond line\n", "a".repeat(4095));
            let units: Vec<u16> = source.encode_utf16().collect();
            let size = source.chars().count();
            let doc = AccessibilityDocument::new(units.len(), move |range| {
                read_calls.lock().unwrap().push(range.clone());
                units[range].to_vec()
            })
            .with_character_count(size);
            let view: DocumentView = glib::Object::new();
            view.buffer().set_text("keyboard");
            update(view.upcast_ref(), Some(&doc), Some((4098, 4095)));
            assert!(calls.lock().unwrap().is_empty());
            let imp = view.imp();
            assert_eq!(
                imp.contents(4095, 4097).unwrap().as_ref(),
                "😀中".as_bytes()
            );
            assert_eq!(imp.caret_position(), 4095);
            let selection = imp.selection();
            assert_eq!((selection[0].start(), selection[0].length()), (4095, 2));
            let (start, end, part) = imp
                .contents_at(4103, gtk::AccessibleTextGranularity::Word)
                .unwrap();
            assert_eq!(
                (start, end, part.as_ref()),
                (4100, 4106, "second".as_bytes())
            );
            assert_eq!(imp.contents(size as u32, u32::MAX).unwrap().as_ref(), b"");

            let window = gtk::Window::new();
            window.set_child(Some(&view));
            window.present();
            assert!(crate::gtk_test::wait_until(|| view.is_mapped()));
            let crlf: Vec<u16> = "one\r\ntwo\u{2029}three".encode_utf16().collect();
            let replacement = AccessibilityDocument::new(crlf.len(), move |r| crlf[r].to_vec())
                .with_character_count(14);
            update(view.upcast_ref(), Some(&replacement), None);
            for i in [3, 4] {
                let (start, end, part) = imp
                    .contents_at(i, gtk::AccessibleTextGranularity::Line)
                    .unwrap();
                assert_eq!((start, end, part.as_ref()), (0, 5, &b"one\r\n"[..]));
            }
            let (start, end, part) = imp
                .contents_at(6, gtk::AccessibleTextGranularity::Paragraph)
                .unwrap();
            assert_eq!(
                (start, end, part.as_ref()),
                (5, 9, "two\u{2029}".as_bytes())
            );
            update(view.upcast_ref(), None, None);
            // The stock GtkTextView may include a terminating NUL in its GBytes.
            let ordinary = imp.contents(0, 3).unwrap();
            assert_eq!(
                ordinary
                    .as_ref()
                    .strip_suffix(&[0])
                    .unwrap_or(ordinary.as_ref()),
                b"key"
            );
            window.close();
        });
    }
}
