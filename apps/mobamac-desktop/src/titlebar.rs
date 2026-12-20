use gpui::{prelude::*, *};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gesture {
    Move,
    DoubleClick,
}

// Keep both edges outside the scroll viewport, even when many tabs are open.
pub(crate) fn frame(
    controls: impl IntoElement,
    handle: impl Fn(Gesture, &mut Window, &mut App) + 'static,
) -> Div {
    let space = |name: &'static str| {
        div()
            .debug_selector(move || name.to_owned())
            .h_full()
            .window_control_area(WindowControlArea::Drag)
    };
    div()
        .flex()
        .h(px(36.))
        .flex_shrink_0()
        .bg(rgb(0x1b2028))
        .when(cfg!(target_os = "macos"), |d| {
            d.on_mouse_down(MouseButton::Left, move |event, window, cx| {
                let gesture = match event.click_count {
                    1 => Gesture::Move,
                    2 => Gesture::DoubleClick,
                    _ => return,
                };
                cx.stop_propagation();
                handle(gesture, window, cx);
            })
        })
        .child(space("titlebar-left").w(px(80.)).flex_shrink_0())
        .child(controls)
        .child(space("titlebar-right").min_w(px(16.)).flex_1())
}

pub(crate) fn handle(gesture: Gesture, window: &mut Window, cx: &mut App) {
    match gesture {
        Gesture::Move => start_move(window, cx),
        Gesture::DoubleClick => window.titlebar_double_click(),
    }
}

#[cfg(target_os = "macos")]
fn start_move(window: &Window, cx: &App) {
    use objc2_app_kit::{NSEvent, NSEventType, NSView};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    struct Defer<F: FnOnce()>(Option<F>);
    impl<F: FnOnce()> Drop for Defer<F> {
        fn drop(&mut self) {
            if let Some(f) = self.0.take() {
                f();
            }
        }
    }

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // GPUI lends its live NSView on the AppKit thread for this mouse-down callback.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let Some(native) = view.window() else {
        return;
    };
    let Some(event) = native.currentEvent() else {
        return;
    };
    if event.r#type() != NSEventType::LeftMouseDown {
        return;
    }
    // Defer performWindowDragWithEvent until after GPUI finishes mouse-down dispatch
    // so AppKit's modal drag loop cannot re-enter a borrowed AppCell on windowDidMove.
    cx.foreground_executor()
        .spawn(async move {
            if (NSEvent::pressedMouseButtons() & 1) == 0 {
                return;
            }
            native.setMovable(true);
            let _restore = Defer(Some(|| native.setMovable(false)));
            native.performWindowDragWithEvent(&event);
        })
        .detach();
}

#[cfg(not(target_os = "macos"))]
fn start_move(window: &Window, _: &App) {
    window.start_window_move();
}
