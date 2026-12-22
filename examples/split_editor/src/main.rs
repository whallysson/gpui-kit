use gpui_kit::*;
use split_editor::{Routing, SplitEditor};

const TEXT: &str = "Type in either pane: the other one follows.\n\
Undo and Redo walk one history, kept by the parent view.\n";

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);

            // Today each pane records its own undo steps, so the parent has to take
            // Undo and Redo before the focused pane replays one of them.
            let routing = if cfg!(feature = "max-undos") {
                Routing::Bubble
            } else {
                Routing::Capture
            };
            gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
                cx.new(|cx| SplitEditor::new(TEXT, routing, window, cx))
            })
            .detach_and_log_err(cx);
        });
}
