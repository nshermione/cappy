//! The UI runtime: owns the retained node tree and turns input and signal changes into
//! damaged regions plus a display list. It knows nothing about windows or GPUs.

mod bindings;
mod edit;
pub(crate) mod flow;
mod input;
mod motion;
mod node;
mod passes;
mod scroll;
mod timer;

use crate::time::Instant;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use cappy_layout::{ApproximateTextMeasurer, LayoutTree, Point, Rect, Size, TextMeasurer};
use cappy_style::{Style, Theme};

use crate::clipboard::{Clipboard, MemoryClipboard};
use crate::element::IntoElement;
use crate::event::{Modifiers, PointerButton};
use crate::geometry::GeometryBoard;
use crate::metrics::WindowMetrics;
use crate::paint::{Primitive, RenderFrame};
use crate::reactive::{BindingQueue, Signal};
use crate::{Context, CursorIcon, Damage, DamageTracker, ThemeHandle};
use bindings::{Binding, BindingKind};
pub use motion::{Anim, AnimHandle, Ease, Motion, MotionCtx, Repeat};
pub use node::NodeId;
use node::{Node, NodeContent};

/// How many slots cappy still holds. [`Ui::resources`] fills one of these.
///
/// Length is the slots in use (including disposed slots not yet released). Capacity is the
/// memory reserved for them. A value that returns to an earlier snapshot released what it created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceCensus {
    pub nodes: usize,
    pub node_capacity: usize,
    /// Nodes that have not been disposed. [`Self::nodes`] also counts free slots still in the arena.
    pub live_nodes: usize,
    pub bindings: usize,
    pub binding_capacity: usize,
    pub flows: usize,
    pub flow_capacity: usize,
    /// Component boundaries in the arena, including disposed slots not yet released.
    pub components: usize,
    pub component_capacity: usize,
    /// Boundaries that have not been disposed.
    pub live_components: usize,
    pub layout_nodes: usize,
    pub layout_capacity: usize,
    /// Taffy slots reserved, including ones `remove` has not given back yet.
    pub layout_retained: usize,
    pub binding_sources: usize,
    pub binding_source_capacity: usize,
    pub subscriptions: usize,
    pub display_list: usize,
    pub display_list_capacity: usize,
    pub signal_slots: usize,
    pub signal_capacity: usize,
    pub live_signals: usize,
    pub signal_subscribers: usize,
    pub owners: usize,
    pub owner_capacity: usize,
    pub live_owners: usize,
    pub text_measurements: usize,
    pub listeners: usize,
    pub listener_capacity: usize,
    pub live_listeners: usize,
    pub singletons: usize,
}

/// Size and scale of the surface the UI is drawn on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameInput {
    pub physical_width: u32,
    pub physical_height: u32,
    pub scale_factor: f32,
}

impl FrameInput {
    pub fn new(physical_width: u32, physical_height: u32, scale_factor: f32) -> Self {
        Self {
            physical_width,
            physical_height,
            scale_factor,
        }
    }

    pub fn logical_size(&self) -> Size {
        Size::new(
            self.physical_width as f32 / self.scale_factor,
            self.physical_height as f32 / self.scale_factor,
        )
    }
}

/// Result of [`Ui::update`].
#[derive(Clone, Debug, PartialEq)]
pub enum UpdateOutcome {
    /// Nothing changed on screen; the host does not need to redraw.
    Idle,
    /// Some regions changed; the host should redraw (see [`Ui::prepare_frame`]).
    Redraw { damage: Damage },
}

impl UpdateOutcome {
    pub fn needs_redraw(&self) -> bool {
        matches!(self, Self::Redraw { .. })
    }
}

pub struct Ui {
    nodes: Vec<Node>,
    /// Indexes of disposed nodes, reused by the next mount.
    free_nodes: Vec<u32>,
    root: NodeId,
    bindings: Vec<Binding>,
    /// Indexes of disposed bindings, reused by the next allocation.
    free_bindings: Vec<u32>,
    flows: Vec<flow::FlowState>,
    components: Vec<flow::ComponentRecord>,
    /// Indexes of disposed component boundaries, reused by the next mount.
    free_components: Vec<u32>,
    /// Components that registered [`on_updated`](crate::on_updated).
    ticking: Vec<node::ComponentId>,
    /// Set when the root element is a component that registered hooks.
    root_component: Option<node::ComponentId>,
    queue: Rc<BindingQueue>,
    theme_signal: Signal<ThemeHandle>,
    theme: ThemeHandle,
    layout: LayoutTree<NodeId>,
    measurer: Box<dyn TextMeasurer>,
    /// Logical size of this surface. [`crate::use_metrics`] reads it while this UI is current.
    metrics: Signal<WindowMetrics>,
    viewport: Option<FrameInput>,
    damage: DamageTracker,
    display_list: Arc<Vec<Primitive>>,
    display_list_stale: bool,
    style_dirty: bool,
    layout_dirty: bool,
    /// Child positions must be rewritten from the last taffy result. Scroll changes this
    /// without running taffy again.
    positions_dirty: bool,
    paint_dirty: bool,
    /// Instant of the previous [`Ui::update`], used to ease scroll offsets.
    updated_at: Option<Instant>,
    pointer: Option<Point>,
    /// `pointer-events` changed. The next update rebuilds the hit path without a pointer move.
    pointer_stale: bool,
    hovered: Vec<NodeId>,
    pressed: Option<NodeId>,
    /// Thumb or track drag. The offset follows the pointer until the button is released.
    scrollbar_drag: Option<input::ScrollbarDrag>,
    focused: Option<NodeId>,
    /// Node receiving pointer moves until the primary button is released.
    pointer_capture: Option<NodeId>,
    /// Secondary or middle button held on a focusable node, until that button is released.
    button_capture: Option<(PointerButton, NodeId)>,
    /// `on_focus(false)` deferred until the primary press releases, so a popup can close after
    /// the item click.
    pending_blur: Option<NodeId>,
    /// Nodes whose `on_dismiss` should run after the primary press's click. The press landed
    /// outside each of them.
    pending_dismiss: Vec<NodeId>,
    modifiers: Modifiers,
    /// Previous primary press, used to treat a second press as a double click.
    last_press: Option<(NodeId, Instant)>,
    /// Caret is painted while this is true. It flips on [`Self::caret_deadline`].
    caret_on: bool,
    caret_deadline: Option<Instant>,
    clipboard: Box<dyn Clipboard>,
    /// Keyed rects and scroll offsets bindings can read, and scroll writes they queue.
    board: Rc<GeometryBoard>,
    /// Sequence and parallel groups still waiting on a step.
    anims: Vec<motion::Running>,
    next_anim_owner: u64,
    /// The first UI on this context. It drains motion jobs and publishes the runtime waker.
    primary: bool,
    /// Overlay nodes in paint order (later entries paint and hit above earlier ones).
    overlay_order: RefCell<Vec<NodeId>>,
    /// Roving scopes that became visible and may take focus once style has resolved.
    roving_enter: Vec<NodeId>,
    overlay_order_dirty: Cell<bool>,
    /// One-shot callbacks armed on keyed nodes. Empty while nothing is waiting.
    timers: Vec<timer::ArmedTimer>,
    /// Last caret rect reported to the OS, skipped while the field has not moved.
    ime_caret: Option<input::ImeCaretCache>,
}

impl Ui {
    /// Mounts `root` on the context theme.
    ///
    /// When the context has no themes yet, installs `theme` as the only one. When themes are
    /// already set, `theme` is ignored and the active theme stays. Switch with
    /// [`Context::apply_theme`](crate::Context::apply_theme) or [`Ui::set_theme`].
    ///
    /// The theme signal belongs to the context. Dropping this `Ui` does not dispose it.
    pub fn new(root: impl IntoElement, theme: Theme) -> Self {
        let context = Context::current();
        let runtime = crate::reactive::runtime();
        if !runtime.has_themes() {
            context.set_themes([theme]);
        }
        let theme_signal = context.current_theme().as_signal();
        let initial_theme = theme_signal.get_untracked();
        let board = Rc::new(GeometryBoard::default());
        let metrics = Signal::create_rooted(WindowMetrics::default());
        // Mount evaluates bindings. They subscribe to geometry and metrics only while this UI is current.
        let _metrics_scope = runtime.enter_metrics(metrics);
        let _entered = runtime.enter_board(&board);
        let mut ui = Self {
            nodes: Vec::new(),
            free_nodes: Vec::new(),
            root: NodeId::from_index(0),
            bindings: Vec::new(),
            free_bindings: Vec::new(),
            flows: Vec::new(),
            components: Vec::new(),
            free_components: Vec::new(),
            ticking: Vec::new(),
            root_component: None,
            queue: Rc::new(BindingQueue::new(runtime)),
            theme_signal,
            theme: initial_theme,
            layout: LayoutTree::new(),
            measurer: Box::new(ApproximateTextMeasurer::default()),
            metrics,
            viewport: None,
            damage: DamageTracker::default(),
            display_list: Arc::new(Vec::new()),
            display_list_stale: true,
            style_dirty: true,
            layout_dirty: true,
            positions_dirty: true,
            paint_dirty: true,
            updated_at: None,
            pointer: None,
            pointer_stale: false,
            hovered: Vec::new(),
            pressed: None,
            scrollbar_drag: None,
            focused: None,
            pointer_capture: None,
            button_capture: None,
            pending_blur: None,
            pending_dismiss: Vec::new(),
            modifiers: Modifiers::default(),
            last_press: None,
            caret_on: true,
            caret_deadline: None,
            clipboard: Box::new(MemoryClipboard::new()),
            board,
            anims: Vec::new(),
            next_anim_owner: 0,
            primary: false,
            overlay_order: RefCell::new(Vec::new()),
            overlay_order_dirty: Cell::new(true),
            roving_enter: Vec::new(),
            timers: Vec::new(),
            ime_caret: None,
        };
        ui.root = ui.mount(root.into_element(), None);
        ui.add_binding(ui.root, BindingKind::Theme);
        ui.primary = ui.queue.runtime.attach_ui();
        if ui.primary {
            ui.queue.runtime.set_primary_board(&ui.board);
        }
        ui
    }

    /// Replaces the text measurer (normally the renderer's font system) and re-measures text.
    pub fn set_text_measurer(&mut self, measurer: impl TextMeasurer + 'static) {
        self.measurer = Box::new(measurer);
        self.ime_caret = None;
        for index in 0..self.nodes.len() {
            if self.nodes[index].alive {
                let id = NodeId::new(index as u32, self.nodes[index].generation);
                self.sync_text_leaf(id);
                self.sync_input_leaf(id);
            }
        }
    }

    /// Caret rectangle of the focused input, in logical viewport pixels. `None` when no input is
    /// focused. The rect is cached, so pointer motion does not measure the field again.
    pub fn ime_caret_rect(&mut self) -> Option<Rect> {
        self.cached_ime_caret()
    }

    /// Called whenever a signal change makes the UI need an update, so a host sleeping in an
    /// event loop can wake up. Fires at most once until the next [`Ui::update`].
    pub fn set_waker(&mut self, waker: impl Fn() + 'static) {
        let waker: Rc<dyn Fn()> = Rc::new(waker);
        self.queue.set_waker(Some(Rc::clone(&waker)));
        self.board.set_waker(Some(Rc::clone(&waker)));
        if self.primary {
            self.queue.set_runtime_waker(Some(waker));
        }
    }

    /// Whether a binding is subscribed to [`Context::debug_stats`](crate::Context::debug_stats).
    ///
    /// The host uses this to skip sampling when nothing is listening. The check does not allocate
    /// the stats signal.
    pub fn wants_debug_stats(&self) -> bool {
        let _ = self;
        crate::debug::has_subscribers()
    }

    /// Publishes `stats` to debug subscribers. An unchanged snapshot does not notify them.
    ///
    /// Returns whether a subscriber was woken.
    pub fn publish_debug(&mut self, stats: crate::DebugStats) -> bool {
        let _ = self;
        crate::debug::publish(stats)
    }

    pub fn theme(&self) -> &ThemeHandle {
        &self.theme
    }

    /// The context theme this UI follows. The signal stays alive after this `Ui` drops.
    pub fn theme_signal(&self) -> Signal<ThemeHandle> {
        self.theme_signal
    }

    /// Logical size, orientation, and size class from the last [`Ui::update`].
    ///
    /// Zero until the first update. This read does not subscribe.
    pub fn metrics(&self) -> WindowMetrics {
        self.metrics.get_untracked()
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme_signal.set(ThemeHandle::from(theme));
    }

    /// True when [`Ui::update`] has work to do.
    pub fn needs_update(&self) -> bool {
        self.viewport.is_none()
            || !self.queue.is_empty()
            || self.style_dirty
            || self.layout_dirty
            || self.positions_dirty
            || self.paint_dirty
            || self.scroll_animating()
            || self.motion_animating()
            || self.queue.runtime.has_motions()
            || self.board.has_writes()
            || self.board.has_timer_commands()
            || !self.roving_enter.is_empty()
    }

    /// When the host should update next. `None` once scroll, tweens, timers, and canvases rest.
    /// A visible canvas that is still drawing is due immediately, so the host is not held to the
    /// animation step.
    pub fn frame_deadline(&self, now: Instant) -> Option<Instant> {
        let paced =
            (self.scroll_animating() || self.motion_animating() || !self.ticking.is_empty())
                .then_some(now + scroll::SCROLL_FRAME);
        let image = self.image_frame_deadline(now);
        let video = self.video_frame_deadline(now);
        let caret = self.caret_deadline.filter(|_| self.focused.is_some());
        let timer = self.timer_deadline();
        let canvas = self.canvas_wants_frame().then_some(now);
        [paced, image, video, caret, timer, canvas]
            .into_iter()
            .flatten()
            .min()
    }

    /// Replaces the clipboard. The default keeps text in memory, which is what tests paste from.
    pub fn set_clipboard(&mut self, clipboard: impl Clipboard + 'static) {
        self.clipboard = Box::new(clipboard);
    }

    pub fn clipboard_mut(&mut self) -> &mut dyn Clipboard {
        self.clipboard.as_mut()
    }

    fn scroll_animating(&self) -> bool {
        self.nodes
            .iter()
            .any(|node| node.alive && scroll::scrolling(node.scroll, node.scroll_target))
    }

    /// Applies pending signal changes, restyles, relayouts and collects damage.
    pub fn update(&mut self, input: FrameInput) -> UpdateOutcome {
        self.update_at(input, Instant::now())
    }

    /// [`Ui::update`] at `now`, so tests can step the clock without waiting.
    pub fn update_at(&mut self, input: FrameInput, now: Instant) -> UpdateOutcome {
        let _metrics_scope = self.queue.runtime.enter_metrics(self.metrics);
        let _entered = self.queue.runtime.enter_board(&self.board);
        if self.video_fast_path(input, now) {
            self.updated_at = Some(now);
            self.step_videos(now);
            self.collect_paint_damage();
            self.rebuild_display_list();
            return self.settled_outcome(input);
        }
        if self.canvas_fast_path(input, now) {
            self.updated_at = Some(now);
            self.step_canvases(now);
            self.collect_paint_damage();
            self.rebuild_display_list();
            return self.settled_outcome(input);
        }
        let dt = scroll::scroll_dt(self.updated_at, now);
        self.updated_at = Some(now);
        self.drain_timer_commands(now);
        self.fire_due_timers(now);
        self.apply_viewport(input);
        self.drain_scroll_writes();
        self.process_bindings();
        self.tick_components();
        self.process_bindings();
        self.drain_scroll_writes();
        self.resolve_styles();
        self.refresh_pointer_target();
        self.run_layout();
        // Hover changes caused by layout can restyle nodes again.
        self.resolve_styles();
        self.refresh_pointer_target();
        self.run_layout();
        self.settle_roving_enter();
        self.drain_motions();
        self.step_scroll(dt);
        self.step_motion(now);
        self.poll_image_loads();
        self.step_images(now);
        self.step_videos(now);
        self.step_caret(now);
        self.finish_anims(now);
        self.run_layout();
        self.flush_geometry_bindings();
        self.settle_roving_enter();
        self.step_canvases(now);
        self.collect_paint_damage();
        self.rebuild_display_list();
        self.reclaim_unused();
        self.settled_outcome(input)
    }

    /// A canvas frame when nothing else is due. Style, layout, and bindings stay as they are.
    fn canvas_fast_path(&self, input: FrameInput, now: Instant) -> bool {
        if self.viewport != Some(input)
            || self.needs_update()
            || !self.ticking.is_empty()
            || self.pointer_stale
        {
            return false;
        }
        if self.focused.is_some() && self.caret_deadline.is_some_and(|due| due <= now) {
            return false;
        }
        if self.image_frame_deadline(now).is_some_and(|due| due <= now) {
            return false;
        }
        if self.timer_deadline().is_some_and(|due| due <= now) {
            return false;
        }
        self.canvas_wants_frame()
    }

    /// A video frame when nothing else is due. Style, layout, and bindings stay as they are.
    fn video_fast_path(&self, input: FrameInput, now: Instant) -> bool {
        if self.viewport != Some(input)
            || self.needs_update()
            || !self.ticking.is_empty()
            || self.pointer_stale
            || self.canvas_wants_frame()
        {
            return false;
        }
        if self.focused.is_some() && self.caret_deadline.is_some_and(|due| due <= now) {
            return false;
        }
        if self.image_frame_deadline(now).is_some_and(|due| due <= now) {
            return false;
        }
        if self.timer_deadline().is_some_and(|due| due <= now) {
            return false;
        }
        self.video_frame_deadline(now).is_some_and(|due| due <= now)
    }

    fn settled_outcome(&self, input: FrameInput) -> UpdateOutcome {
        let resting = self.damage.is_empty()
            && !self.scroll_animating()
            && !self.motion_animating()
            && !self.canvas_wants_frame();
        if resting {
            UpdateOutcome::Idle
        } else {
            UpdateOutcome::Redraw {
                damage: self.damage.preview(input.logical_size()),
            }
        }
    }

    /// Hands the current display list and the accumulated damage to a renderer, then resets the
    /// damage. Returns `None` before the first [`Ui::update`].
    pub fn prepare_frame(&mut self) -> Option<RenderFrame> {
        let viewport = self.viewport?;
        self.rebuild_display_list();
        Some(RenderFrame {
            physical_width: viewport.physical_width,
            physical_height: viewport.physical_height,
            scale_factor: viewport.scale_factor,
            primitives: self.display_list.clone(),
            damage: self.damage.take(viewport.logical_size()),
        })
    }

    /// Rebuilds hover after `pointer-events` changes, without waiting for the pointer to move.
    fn refresh_pointer_target(&mut self) {
        if !std::mem::take(&mut self.pointer_stale) || self.pointer.is_none() {
            return;
        }
        self.refresh_hover();
    }

    pub fn cursor(&self) -> CursorIcon {
        for id in self.hovered.iter().rev() {
            if !self.is_current(*id) {
                continue;
            }
            let node = &self.nodes[id.index()];
            if let Some(cursor) = node.style.cursor {
                return cursor;
            }
            let input = matches!(node.content, NodeContent::Input(_));
            if node.on_click.is_some() && !input && !node.disabled {
                return CursorIcon::Pointer;
            }
            if input || (node.is_text() && node.caret.is_some()) {
                return CursorIcon::Text;
            }
        }
        CursorIcon::Default
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    pub fn display_list(&self) -> &[Primitive] {
        &self.display_list
    }

    fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes
            .get(id.index())
            .filter(|node| node.generation == id.generation())
    }

    pub fn find_by_key(&self, key: &str) -> Option<NodeId> {
        self.nodes
            .iter()
            .position(|node| node.alive && node.key.as_deref() == Some(key))
            .map(|index| NodeId::new(index as u32, self.nodes[index].generation))
    }

    pub fn node_rect(&self, id: NodeId) -> Option<Rect> {
        self.node(id).map(|node| node.rect)
    }

    pub fn node_style(&self, id: NodeId) -> Option<&Style> {
        self.node(id).map(|node| &node.style)
    }

    pub fn node_text(&self, id: NodeId) -> Option<&str> {
        self.node(id).and_then(Node::text)
    }

    pub fn node_children(&self, id: NodeId) -> &[NodeId] {
        self.node(id).map_or(&[], |node| &node.children)
    }

    pub fn node_parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).and_then(|node| node.parent)
    }

    fn logical_viewport(&self) -> Size {
        self.viewport
            .map(|viewport| viewport.logical_size())
            .unwrap_or_default()
    }

    fn apply_viewport(&mut self, input: FrameInput) {
        let previous = self.viewport.replace(input);
        if previous == Some(input) {
            return;
        }
        self.damage.add_full();
        let logical = input.logical_size();
        let next = WindowMetrics::from_logical(logical.width, logical.height);
        let current = self.metrics.get_untracked();
        if current != next {
            let class_changed = current.size_class != next.size_class;
            self.metrics.set(next);
            if class_changed {
                self.restyle_all();
            }
        }
        if previous.map(|viewport| viewport.logical_size()) != Some(logical) {
            self.layout_dirty = true;
        }
    }

    #[cfg(test)]
    pub(super) fn node_slots(&self) -> usize {
        self.nodes.len()
    }

    #[cfg(test)]
    pub(super) fn binding_slots(&self) -> usize {
        self.bindings.len()
    }

    /// Releases arena slots that a dispose left at the end, so a shrink returns that memory.
    fn reclaim_unused(&mut self) {
        while self.nodes.last().is_some_and(|node| !node.alive) {
            self.nodes.pop();
        }
        let node_len = self.nodes.len() as u32;
        self.free_nodes.retain(|index| *index < node_len);
        self.nodes.shrink_to_fit();
        self.free_nodes.shrink_to_fit();

        while self.bindings.last().is_some_and(|binding| binding.disposed) {
            self.bindings.pop();
        }
        let binding_len = self.bindings.len() as u32;
        self.free_bindings.retain(|index| *index < binding_len);
        self.bindings.shrink_to_fit();
        self.free_bindings.shrink_to_fit();
        self.queue.shrink_sources(self.bindings.len());

        self.reclaim_disposed_flows();
        self.reclaim_disposed_components();
        self.layout.compact();
        self.layout.shrink_to_fit();
        let hovered = std::mem::take(&mut self.hovered);
        self.hovered = hovered
            .into_iter()
            .filter(|id| self.is_current(*id))
            .collect();
        self.hovered.shrink_to_fit();
        if self.pressed.is_some_and(|id| !self.is_current(id)) {
            self.pressed = None;
        }
        if self
            .scrollbar_drag
            .as_ref()
            .is_some_and(|drag| !self.is_current(drag.id))
        {
            self.scrollbar_drag = None;
        }
        crate::reactive::reclaim_unused_slots(&self.queue.runtime);
    }

    /// Counts the arenas this UI still holds, including signals and owners in its context.
    ///
    /// Take a snapshot, run the operation, and compare. Another `Ui` on another context has its
    /// own counts.
    pub fn resources(&self) -> ResourceCensus {
        let runtime = crate::reactive::runtime_census(&self.queue.runtime);
        ResourceCensus {
            nodes: self.nodes.len(),
            node_capacity: self.nodes.capacity(),
            live_nodes: self.nodes.iter().filter(|node| node.alive).count(),
            bindings: self.bindings.len(),
            binding_capacity: self.bindings.capacity(),
            flows: self.flows.len(),
            flow_capacity: self.flows.capacity(),
            components: self.components.len(),
            component_capacity: self.components.capacity(),
            live_components: self
                .components
                .iter()
                .filter(|record| !record.disposed)
                .count(),
            layout_nodes: self.layout.node_count(),
            layout_capacity: self.layout.node_capacity(),
            layout_retained: self.layout.retained_slots(),
            binding_sources: self.queue.source_slots(),
            binding_source_capacity: self.queue.source_capacity(),
            subscriptions: self.queue.subscription_count(),
            display_list: self.display_list.len(),
            display_list_capacity: self.display_list.capacity(),
            signal_slots: runtime.signal_slots,
            signal_capacity: runtime.signal_capacity,
            live_signals: runtime.live_signals,
            signal_subscribers: runtime.signal_subscribers,
            owners: runtime.owners,
            owner_capacity: runtime.owner_capacity,
            live_owners: runtime.live_owners,
            text_measurements: self.measurer.cached_measurements(),
            listeners: runtime.listeners,
            listener_capacity: runtime.listener_capacity,
            live_listeners: runtime.live_listeners,
            singletons: runtime.singletons,
        }
    }

    /// Applies scroll offsets a component queued with [`Context::set_scroll_offset`].
    fn drain_scroll_writes(&mut self) {
        for (key, offset) in self.board.take_writes() {
            let Some(id) = self.find_by_key(&key) else {
                continue;
            };
            self.jump_scroll(id, false, offset.x);
            self.jump_scroll(id, true, offset.y);
        }
    }

    /// Runs bindings that read a rect or scroll offset which layout just changed, then lays out
    /// once more if those bindings dirtied style. A further geometry change waits for the next update.
    fn flush_geometry_bindings(&mut self) {
        if !self.board.take_notified() {
            return;
        }
        self.drain_scroll_writes();
        self.process_bindings();
        self.resolve_styles();
        self.run_layout();
    }
}

impl Context {
    fn queue_motion(&self, apply: impl FnOnce(&mut MotionCtx) + 'static) {
        crate::reactive::runtime().push_motion(Box::new(move |ui| {
            apply(&mut MotionCtx::new(ui));
        }));
    }

    /// Queues `apply` to run on the next [`Ui::update`](Ui::update), after layout.
    ///
    /// The closure does not run at the call. The first [`Ui`] on this context drains the queue.
    /// A later [`Ui`] leaves the jobs for that first one. A call made before any `Ui` exists
    /// waits for its first update. The host waker set on the first `Ui` fires when the queue
    /// goes from empty to occupied.
    pub fn animate(&self, apply: impl FnOnce(&mut MotionCtx) + 'static) {
        self.queue_motion(apply);
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        let primary = self.primary;
        let _metrics_scope = self.queue.runtime.enter_metrics(self.metrics);
        self.dispose_tree();
        drop(_metrics_scope);
        self.metrics.dispose();
        self.queue.runtime.detach_ui(primary);
    }
}

#[cfg(test)]
mod tests;
