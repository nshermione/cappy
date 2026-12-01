//! Requests for another OS window. The context queues them. A host drains the queue and creates
//! the window. This module does not know which window manager that host uses.

use crate::Context;
use crate::element::{Element, IntoElement};
use crate::reactive::{Signal, runtime};

/// Identifies one popup surface requested from a [`Context`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SurfaceId(u64);

/// How a host should open a popup window.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceOptions {
    pub title: String,
    pub logical_size: (f64, f64),
    /// Logical offset from the owner window's outer top-left corner.
    pub offset: (f64, f64),
}

impl SurfaceOptions {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            logical_size: (360.0, 240.0),
            offset: (32.0, 32.0),
        }
    }

    #[must_use]
    pub fn with_size(mut self, width: f64, height: f64) -> Self {
        self.logical_size = (width, height);
        self
    }

    #[must_use]
    pub fn with_offset(mut self, x: f64, y: f64) -> Self {
        self.offset = (x, y);
        self
    }
}

/// One open or close, in the order [`Context::open_surface`] and [`Context::close_surface`] ran.
#[derive(Debug)]
pub enum SurfaceCommand {
    Open {
        id: SurfaceId,
        options: SurfaceOptions,
        root: Element,
    },
    Close(SurfaceId),
}

impl Context {
    /// Queues a popup window and wakes the host.
    ///
    /// `build` receives the id so the popup can close itself. It returns an [`Element`] or a
    /// [`Component`](crate::Component). The element is mounted later, on the new [`crate::Ui`].
    /// Calling this again opens another window.
    pub fn open_surface<Build, Node>(&self, options: SurfaceOptions, build: Build) -> SurfaceId
    where
        Build: FnOnce(SurfaceId) -> Node,
        Node: IntoElement,
    {
        let _ = self;
        let id = Self::allocate_surface();
        let root = build(id).into_element();
        let runtime = runtime();
        runtime
            .surfaces
            .borrow_mut()
            .push(SurfaceCommand::Open { id, options, root });
        runtime.wake_host();
        id
    }

    /// Queues a close for a popup opened with [`Context::open_surface`].
    ///
    /// Closing an id the host has already dropped does nothing.
    pub fn close_surface(&self, id: SurfaceId) {
        let _ = self;
        let runtime = runtime();
        runtime
            .surfaces
            .borrow_mut()
            .push(SurfaceCommand::Close(id));
        runtime.wake_host();
    }

    /// Takes every queued open and close. The next call is empty until another request arrives.
    pub fn drain_surfaces(&self) -> Vec<SurfaceCommand> {
        let _ = self;
        std::mem::take(&mut *runtime().surfaces.borrow_mut())
    }

    /// `true` after a fullscreen request until the host leaves fullscreen.
    ///
    /// A read inside a binding runs that binding again when fullscreen changes.
    pub fn is_fullscreen(&self) -> bool {
        let _ = self;
        fullscreen_slot().get()
    }

    /// Asks the host to fill the monitor. The video covers that screen.
    pub fn request_fullscreen(&self, on: bool) {
        let _ = self;
        set_fullscreen(on);
        let runtime = runtime();
        runtime.fullscreen_request.set(Some(on));
        runtime.wake_host();
    }

    /// The host calls this when fullscreen changes outside a UI request, such as Escape.
    pub fn note_fullscreen(&self, on: bool) {
        let _ = self;
        set_fullscreen(on);
        runtime().wake_host();
    }

    /// One pending fullscreen change, if the UI asked for one.
    pub fn take_fullscreen_request(&self) -> Option<bool> {
        let _ = self;
        runtime().fullscreen_request.take()
    }

    fn allocate_surface() -> SurfaceId {
        let runtime = runtime();
        let id = runtime.next_surface.get().wrapping_add(1);
        runtime.next_surface.set(id);
        SurfaceId(id)
    }
}

fn fullscreen_slot() -> Signal<bool> {
    let runtime = runtime();
    if let Some(signal) = *runtime.fullscreen_watch.borrow() {
        return signal;
    }
    let signal = Signal::create_rooted(runtime.fullscreen.get());
    *runtime.fullscreen_watch.borrow_mut() = Some(signal);
    signal
}

fn set_fullscreen(on: bool) {
    let runtime = runtime();
    runtime.fullscreen.set(on);
    let signal = fullscreen_slot();
    if signal.get_untracked() != on {
        signal.set(on);
    }
}

#[cfg(test)]
mod tests {
    use crate::{Application, Context, Display, FrameInput, Theme, Ui, show, text};

    #[test]
    fn a_bound_fullscreen_read_hides_when_the_window_fills_the_screen() {
        let _app = Application::new();
        let mut ui = Ui::new(
            show(
                || !Context::current().is_fullscreen(),
                || text("F12 toggles the repaint overlay").key("hint"),
            ),
            Theme::light(),
        );
        let viewport = FrameInput::new(200, 100, 1.0);
        ui.update(viewport);
        let hint = ui.find_by_key("hint").expect("hint");
        assert_ne!(
            ui.node_style(hint).expect("style").layout.display,
            Display::None
        );

        Context::current().request_fullscreen(true);
        ui.update(viewport);
        let hint = ui.find_by_key("hint").expect("hint stays mounted");
        let rect = ui.node_rect(hint).expect("rect");
        assert!(
            rect.width <= 0.5 && rect.height <= 0.5,
            "the hint should leave the fullscreen picture, got {rect:?}"
        );

        Context::current().note_fullscreen(false);
        ui.update(viewport);
        let hint = ui.find_by_key("hint").expect("hint");
        let rect = ui.node_rect(hint).expect("rect");
        assert!(rect.width > 1.0, "the hint should return, got {rect:?}");
    }
}
