//! Two editable panes over one document.
//!
//! Each pane is its own `EditorState`, so each keeps its own selections, scroll
//! position and IME composition. The parent view owns the document's undo
//! history: it mirrors every committed edit of one pane into the other, and on
//! Undo and Redo it replays its own history into both panes.
//!
//! The `max-undos` feature builds the panes with `max_undos(0)`, the proposed
//! API. Without it the example uses only what the kit has today.

use std::ops::Range;

use gpui_kit::{
    Context, Entity, IntoElement, Render, Subscription, Window,
    base::UndoHistory,
    component::input::{Editor, EditorState, InputEditsEvent, Redo, Rope, Undo},
    div,
    prelude::*,
};

/// Where the parent view listens for Undo and Redo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Routing {
    /// After the focused pane, the path Undo and Redo take when the pane has
    /// no step of its own to replay.
    Bubble,
    /// Before the focused pane, which then never replays its own steps.
    Capture,
}

/// One document edit, enough to apply it and to reverse it.
#[derive(Clone, Debug)]
struct Edit {
    start: usize,
    old: String,
    new: String,
}

impl Edit {
    /// Keep only what changed: a committed composition reports the whole text.
    fn trimmed(start: usize, old: &str, new: &str) -> Self {
        let prefix: usize = old
            .chars()
            .zip(new.chars())
            .take_while(|(old, new)| old == new)
            .map(|(old, _)| old.len_utf8())
            .sum();
        let (old, new) = (&old[prefix..], &new[prefix..]);
        let suffix: usize = old
            .chars()
            .rev()
            .zip(new.chars().rev())
            .take_while(|(old, new)| old == new)
            .map(|(old, _)| old.len_utf8())
            .sum();
        Self {
            start: start + prefix,
            old: old[..old.len() - suffix].to_owned(),
            new: new[..new.len() - suffix].to_owned(),
        }
    }

    /// The same edit once `other`, made without it, is in the text. Of two
    /// insertions at one offset, the `last` one goes after. The two must not
    /// overlap.
    fn after(&self, other: &Edit, last: bool) -> Self {
        let mut edit = self.clone();
        if other.start + other.old.len() <= edit.start
            && (other.start < edit.start || last || !edit.old.is_empty())
        {
            edit.start = edit.start - other.old.len() + other.new.len();
        }
        edit
    }
}

pub struct SplitEditor {
    panes: [Entity<EditorState>; 2],
    history: UndoHistory<Edit>,
    routing: Routing,
    /// Shows the second pane read-only, as a mirror of the first.
    mirror: bool,
    /// The text each pane last reported, which leaves a composition out.
    committed: [Rope; 2],
    /// Edit events each pane still owes for edits this view applied to it.
    echoes: [usize; 2],
    /// Edits held back from a pane until it finishes composing.
    waiting: [Vec<Edit>; 2],
    /// Undo and Redo actions that reached this view.
    reached: usize,
    _subscriptions: Vec<Subscription>,
}

impl SplitEditor {
    pub fn new(text: &str, routing: Routing, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let panes = [(); 2].map(|_| {
            cx.new(|cx| {
                let pane = EditorState::new(window, cx).default_value(text.to_owned());
                #[cfg(feature = "max-undos")]
                let pane = pane.max_undos(0);
                pane
            })
        });
        let _subscriptions = (0..2)
            .flat_map(|ix| {
                [
                    cx.subscribe_in(&panes[ix], window, move |this, _, event, window, cx| {
                        this.mirror(ix, event, window, cx)
                    }),
                    // A canceled composition reports no edit, only a change of state.
                    cx.observe_in(&panes[ix], window, move |this, _, window, cx| {
                        this.release(ix, window, cx)
                    }),
                ]
            })
            .collect();
        Self {
            committed: [0, 1].map(|ix: usize| panes[ix].read(cx).text().clone()),
            panes,
            history: UndoHistory::new(),
            routing,
            mirror: false,
            echoes: [0; 2],
            waiting: Default::default(),
            reached: 0,
            _subscriptions,
        }
    }

    pub fn pane(&self, ix: usize) -> &Entity<EditorState> {
        &self.panes[ix]
    }

    fn is_composing(&self, cx: &Context<Self>) -> bool {
        self.panes.iter().any(|pane| pane.read(cx).is_composing())
    }

    pub fn reached(&self) -> usize {
        self.reached
    }

    pub fn set_routing(&mut self, routing: Routing, cx: &mut Context<Self>) {
        self.routing = routing;
        cx.notify();
    }

    pub fn set_mirror(&mut self, mirror: bool, cx: &mut Context<Self>) {
        self.mirror = mirror;
        cx.notify();
    }

    /// Record an edit committed in one pane and apply it to the other.
    fn mirror(
        &mut self,
        from: usize,
        event: &InputEditsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let echo = self.echoes[from] > 0;
        if echo {
            self.echoes[from] -= 1;
        }
        for (ix, (edit, after)) in event.edits().iter().enumerate() {
            let before = std::mem::replace(&mut self.committed[from], after.clone());
            if echo {
                continue;
            }
            let mut edit = Edit::trimmed(
                edit.start_byte,
                &before.slice(edit.start_byte..edit.old_end_byte).to_string(),
                &after.slice(edit.start_byte..edit.new_end_byte).to_string(),
            );
            // The document already has the edits this pane is still waiting for.
            for waiting in &mut self.waiting[from] {
                let moved = edit.after(waiting, true);
                *waiting = waiting.after(&edit, false);
                edit = moved;
            }
            // One event is one step of the document, however many edits it holds.
            if ix == 1 {
                self.history.start_grouping();
            }
            self.history.push(edit.clone());
            self.waiting[1 - from].push(edit);
        }
        self.history.end_grouping();
        self.release(from, window, cx);
        self.release(1 - from, window, cx);
    }

    /// Apply the edits a pane is waiting for, unless it is composing: `replace`
    /// would land on the marked text and end the composition.
    fn release(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.panes[ix].read(cx);
        // Text the pane has not reported yet is a composition it just committed.
        if pane.is_composing() || (self.echoes[ix] == 0 && *pane.text() != self.committed[ix]) {
            return;
        }
        for edit in std::mem::take(&mut self.waiting[ix]) {
            let range = edit.start..edit.start + edit.old.len();
            self.apply(ix, range, &edit.new, window, cx);
        }
    }

    /// Replace `range` with `text` in one pane and keep its selections where they were.
    fn apply(
        &mut self,
        ix: usize,
        range: Range<usize>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.echoes[ix] += 1;
        self.panes[ix].update(cx, |pane, cx| {
            let selections = pane
                .selections()
                .into_iter()
                .map(|(selection, reversed)| (shift(selection, &range, text.len()), reversed))
                .collect();
            pane.set_selected_range(range, cx);
            pane.replace(text.to_owned(), window, cx);
            pane.set_selections(selections, cx);
        });
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        self.reached += 1;
        cx.stop_propagation();
        if self.is_composing(cx) {
            return;
        }
        for edit in self.history.undo().unwrap_or_default() {
            for ix in 0..2 {
                let range = edit.start..edit.start + edit.new.len();
                self.apply(ix, range, &edit.old, window, cx);
            }
        }
    }

    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        self.reached += 1;
        cx.stop_propagation();
        if self.is_composing(cx) {
            return;
        }
        for edit in self.history.redo().unwrap_or_default() {
            for ix in 0..2 {
                let range = edit.start..edit.start + edit.old.len();
                self.apply(ix, range, &edit.new, window, cx);
            }
        }
    }
}

/// Where a selection ends up after `edit` is replaced by `inserted` bytes.
fn shift(selection: Range<usize>, edit: &Range<usize>, inserted: usize) -> Range<usize> {
    let offset = |offset: usize| {
        if offset <= edit.start {
            offset
        } else if offset >= edit.end {
            offset - edit.len() + inserted
        } else {
            edit.start + inserted
        }
    };
    offset(selection.start)..offset(selection.end)
}

impl Render for SplitEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .gap_2()
            .p_2()
            .map(|this| match self.routing {
                Routing::Bubble => this
                    .on_action(cx.listener(Self::undo))
                    .on_action(cx.listener(Self::redo)),
                Routing::Capture => this
                    .capture_action(cx.listener(Self::undo))
                    .capture_action(cx.listener(Self::redo)),
            })
            .child(Editor::new(&self.panes[0]).flex_1().h_full())
            .child(
                Editor::new(&self.panes[1])
                    .flex_1()
                    .h_full()
                    .readonly(self.mirror),
            )
    }
}
