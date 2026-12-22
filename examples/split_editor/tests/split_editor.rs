//! What two panes over one document can and cannot do, with today's API and,
//! under the `max-undos` feature, with panes that keep no undo steps.
//!
//! The panes are real `Editor` components under the window `Root`; typing,
//! Undo, Redo and Paste go through the keyboard bindings.
use gpui_kit::{
    App, AppContext, ClipboardItem, ElementId, ElementInputHandler, Entity, TestAppContext, Window,
    WindowHandle,
    base::Root,
    test::{TestInput, TestWindowExt},
};
use split_editor::{Routing, SplitEditor};

#[cfg(target_os = "macos")]
const UNDO: &str = "cmd-z";
#[cfg(not(target_os = "macos"))]
const UNDO: &str = "ctrl-z";
#[cfg(target_os = "macos")]
const REDO: &str = "cmd-shift-z";
#[cfg(not(target_os = "macos"))]
const REDO: &str = "ctrl-y";
#[cfg(target_os = "macos")]
const PASTE: &str = "cmd-v";
#[cfg(not(target_os = "macos"))]
const PASTE: &str = "ctrl-v";
#[cfg(target_os = "macos")]
const END: &str = "cmd-down";
#[cfg(not(target_os = "macos"))]
const END: &str = "ctrl-end";

/// A window with the two panes, driven one event at a time so each edit event
/// reaches the parent view before the next key.
struct Split<'a> {
    cx: &'a mut TestAppContext,
    handle: WindowHandle<Root>,
    view: Entity<SplitEditor>,
}

impl<'a> Split<'a> {
    fn open(cx: &'a mut TestAppContext, text: &str, routing: Routing) -> Self {
        cx.update(gpui_kit::init);
        let mut content = None;
        let handle = cx.add_window(|window, cx| {
            let view = cx.new(|cx| SplitEditor::new(text, routing, window, cx));
            content = Some(view.clone());
            Root::new(view, window, cx)
        });
        let view = content.expect("the window ran its builder");
        Self { cx, handle, view }
    }

    fn act<R>(&mut self, f: impl FnOnce(&Entity<SplitEditor>, &mut Window, &mut App) -> R) -> R {
        let view = self.view.clone();
        self.cx
            .update_window(self.handle.into(), |_, window, cx| f(&view, window, cx))
            .unwrap()
    }

    /// Focus a pane and put its caret at the end of the document.
    fn focus(&mut self, ix: usize) {
        self.act(|view, window, cx| window.click(pane(view, ix, cx), cx));
        self.press(END);
    }

    fn input(&mut self, text: &str) {
        self.act(|_, window, cx| window.input(text, cx));
    }

    fn press(&mut self, key: &str) {
        self.act(|_, window, cx| window.press(key, cx));
    }

    fn texts(&mut self) -> [String; 2] {
        self.act(|view, _, cx| [0, 1].map(|ix| view.read(cx).pane(ix).read(cx).value().to_string()))
    }

    fn reached(&mut self) -> usize {
        self.act(|view, _, cx| view.read(cx).reached())
    }

    /// Send IME calls to a pane, as the platform does.
    fn compose(&mut self, ix: usize, f: impl FnOnce(&mut TestInput, &mut App)) {
        self.act(|view, window, cx| {
            let state = view.read(cx).pane(ix).clone();
            let bounds = window.find(pane(view, ix, cx)).bounds();
            f(
                &mut TestInput::new(ElementInputHandler::new(bounds, state), window),
                cx,
            );
        });
    }

    fn is_composing(&mut self, ix: usize) -> bool {
        self.act(|view, _, cx| view.read(cx).pane(ix).read(cx).is_composing())
    }

    /// Edit a pane from code, with the calls the parent mirrors with.
    fn insert_at_start(&mut self, ix: usize, text: &str) {
        self.act(|view, window, cx| {
            view.read(cx).pane(ix).clone().update(cx, |pane, cx| {
                pane.set_selected_range(0..0, cx);
                pane.replace(text.to_owned(), window, cx);
            })
        });
    }

    /// The undo steps a pane holds for itself, counted by pressing Undo in it
    /// until the action reaches the parent view instead.
    fn local_steps(&mut self, ix: usize) -> usize {
        self.act(|view, window, cx| {
            view.update(cx, |view, cx| view.set_routing(Routing::Bubble, cx));
            window.render_frame(cx);
        });
        self.focus(ix);
        let reached = self.reached();
        let mut presses = 0;
        while self.reached() == reached {
            self.press(UNDO);
            presses += 1;
            assert!(presses <= 2_000, "the pane never passed Undo on");
        }
        presses - 1
    }

    /// Typing in both panes, a 64 KiB paste, and Undo and Redo of the document.
    fn edit_both_panes(&mut self) {
        for round in 0..10 {
            self.focus(0);
            self.input(&format!("left{round} "));
            self.focus(1);
            self.input(&format!("right{round} "));
        }
        self.focus(0);
        self.cx
            .write_to_clipboard(ClipboardItem::new_string("x".repeat(64 * 1024)));
        self.press(PASTE);
        self.focus(1);
        self.press(UNDO);
        self.press(UNDO);
        self.press(REDO);
    }
}

fn pane(view: &Entity<SplitEditor>, ix: usize, cx: &App) -> ElementId {
    ("input", view.read(cx).pane(ix).entity_id()).into()
}

#[gpui_kit::test]
fn capturing_undo_keeps_one_history_for_both_panes(cx: &mut TestAppContext) {
    let mut split = Split::open(cx, "", Routing::Capture);
    split.focus(0);
    split.input("ab");
    split.focus(1);
    split.input("cd");
    assert_eq!(split.texts(), ["abcd", "abcd"]);

    split.press(UNDO);
    assert_eq!(split.texts(), ["abc", "abc"]);
    split.focus(0);
    split.press(UNDO);
    split.press(UNDO);
    assert_eq!(split.texts(), ["a", "a"]);
    split.focus(1);
    split.press(REDO);
    assert_eq!(split.texts(), ["ab", "ab"]);
    assert_eq!(split.reached(), 4);
}

#[gpui_kit::test]
fn a_read_only_mirror_keeps_no_steps_and_takes_no_typing(cx: &mut TestAppContext) {
    let mut split = Split::open(cx, "base", Routing::Bubble);
    split.act(|view, window, cx| {
        view.update(cx, |view, cx| view.set_mirror(true, cx));
        window.render_frame(cx);
    });
    split.focus(0);
    split.input(" one");
    assert_eq!(split.texts(), ["base one", "base one"]);

    split.focus(1);
    split.input(" two");
    assert_eq!(split.texts(), ["base one", "base one"]);
    split.press(UNDO);
    assert_eq!(split.reached(), 1);
}

#[gpui_kit::test]
fn undo_and_redo_reach_the_parent_from_either_pane(cx: &mut TestAppContext) {
    let mut split = Split::open(cx, "", Routing::Bubble);
    split.focus(0);
    split.input("a");
    split.focus(1);
    split.press(UNDO);
    split.press(REDO);
    split.focus(0);
    split.press(UNDO);
    assert_eq!(
        split.reached(),
        3,
        "the panes replayed steps of their own instead of passing Undo and Redo on"
    );
}

#[gpui_kit::test]
fn undo_in_either_pane_walks_the_same_history(cx: &mut TestAppContext) {
    let mut split = Split::open(cx, "", Routing::Bubble);
    split.focus(0);
    split.input("abc");
    split.focus(1);
    split.press(UNDO);
    assert_eq!(split.texts(), ["ab", "ab"]);
    split.focus(0);
    split.press(UNDO);
    assert_eq!(
        split.texts(),
        ["a", "a"],
        "the second Undo, in the other pane, did not continue the first one"
    );
}

#[gpui_kit::test]
fn panes_keep_no_undo_steps_of_their_own(cx: &mut TestAppContext) {
    let mut steps = [0; 2];
    for (ix, steps) in steps.iter_mut().enumerate() {
        let mut split = Split::open(cx, "", Routing::Capture);
        split.edit_both_panes();
        *steps = split.local_steps(ix);
    }
    let mut split = Split::open(cx, "", Routing::Capture);
    split.focus(0);
    split.input(&"x".repeat(1_100));
    let capped = split.local_steps(1);
    assert_eq!(
        (steps, capped),
        ([0, 0], 0),
        "local steps after editing both panes (left, right), and in the right pane after 1,100 keystrokes in the left"
    );
}

#[gpui_kit::test]
fn an_edit_waits_for_the_other_pane_to_finish_composing(cx: &mut TestAppContext) {
    for (commit, expected) in [(Some("日本"), "// one two日本"), (None, "// one two")] {
        let mut split = Split::open(cx, "one two", Routing::Capture);
        split.focus(1);
        split.compose(1, |input, cx| input.compose_text(None, "に", None, cx));

        // A formatter, or any other code, edits the document through the left pane.
        split.insert_at_start(0, "// ");
        split.press(UNDO);
        assert_eq!(split.texts(), ["// one two", "one twoに"]);
        assert!(split.is_composing(1));

        split.compose(1, |input, cx| match commit {
            Some(text) => input.commit_text(text, cx),
            None => input.compose_text(None, "", None, cx),
        });
        assert_eq!(split.texts(), [expected, expected]);
        split.focus(0);
        for _ in 0..if commit.is_some() { 2 } else { 1 } {
            split.press(UNDO);
        }
        assert_eq!(split.texts(), ["one two", "one two"]);
    }
}

/// Why the parent waits: `replace` takes the marked text, not the selection.
#[gpui_kit::test]
fn replacing_a_selection_while_composing_ends_the_composition(cx: &mut TestAppContext) {
    let mut split = Split::open(cx, "one two", Routing::Capture);
    split.focus(1);
    split.compose(1, |input, cx| input.compose_text(None, "に", None, cx));
    split.insert_at_start(1, "// ");
    assert!(!split.is_composing(1));
    assert_eq!(split.texts()[1], "one two// ");
}
