//! The style, layout and paint passes run by [`Ui::update`].

use std::sync::Arc;

use cappy_layout::{
    LayoutConstraint, Point, Rect, Size, TextLeaf, TextMeasureRequest, TextMeasurer,
};
use cappy_style::{
    Background, BoxShadow, Color, Corners, Display, Edges, Extent, LayoutStyle, Position,
    TextStyle, VisualStyle,
};

use super::scroll::{self, axis_clip, horizontal_thumb, nest_clip, scrollport, vertical_thumb};
use super::{NodeId, Ui};
use crate::image_decode::ImagePaint;
use crate::paint::{
    ImagePrimitive, Primitive, QuadPrimitive, ShadowPrimitive, Spin, TextPrimitive,
    VectorPrimitive, VideoPrimitive, paint_bounds, rect_center, scale_about, shadow_shape,
    spun_aabb,
};

const LAYOUT_OUT_OF_SYNC: &str = "layout tree is out of sync with the node tree";

/// Walks toward pictures still in the live queue. When those pictures are all ahead of
/// the playhead, the in-between frames were dropped, so the clock lands on the queue
/// instead of stepping through times it can no longer show.
fn cap_clock(
    source: &crate::VideoSource,
    elapsed: std::time::Duration,
    advanced: std::time::Duration,
) -> std::time::Duration {
    if let Some((oldest, newest)) = source.queued_bounds() {
        let stepped = advanced.min(newest);
        if stepped < oldest { oldest } else { stepped }
    } else {
        match source.latest_pts() {
            Some(ready) => advanced.min(ready),
            None => elapsed,
        }
    }
}

impl Ui {
    pub(super) fn mark_style_dirty(&mut self, node: NodeId) {
        self.nodes[node.index()].style_dirty = true;
        self.style_dirty = true;
    }

    /// Marks every live node dirty. A size-class change restyles the mounted tree in place.
    pub(super) fn restyle_all(&mut self) {
        for index in 0..self.nodes.len() {
            if !self.nodes[index].alive {
                continue;
            }
            let id = NodeId::new(index as u32, self.nodes[index].generation);
            self.mark_style_dirty(id);
        }
    }

    pub(super) fn mark_paint_dirty(&mut self, node: NodeId) {
        self.nodes[node.index()].paint_dirty = true;
        self.paint_dirty = true;
    }

    pub(super) fn set_text_content(&mut self, node: NodeId, text: String) {
        let target = &mut self.nodes[node.index()];
        if target.text() == Some(text.as_str()) {
            return;
        }
        target.content = super::NodeContent::Text(Arc::from(text));
        self.sync_text_leaf(node);
        self.mark_paint_dirty(node);
    }

    /// Pushes a text node's content and font metrics to the layout tree.
    pub(super) fn sync_text_leaf(&mut self, node: NodeId) {
        let target = &self.nodes[node.index()];
        let Some(text) = target.text() else {
            return;
        };
        let leaf = text_leaf(text, &target.style.text);
        self.layout
            .set_text(node, Some(leaf))
            .expect(LAYOUT_OUT_OF_SYNC);
        self.layout_dirty = true;
    }

    /// Gives an input one line of height from its placeholder, not from the value, so a long
    /// value scrolls inside the box instead of growing it.
    pub(super) fn sync_input_leaf(&mut self, node: NodeId) {
        let Some(sample) = self.input_sample(node) else {
            return;
        };
        if let super::NodeContent::Input(field) = &mut self.nodes[node.index()].content {
            field.layout_sample = sample.clone();
        }
        let style = &self.nodes[node.index()].style.text;
        let mut leaf = text_leaf(&sample, style);
        // An input scrolls; ellipsis is for text nodes.
        leaf.ellipsis = false;
        self.layout
            .set_text(node, Some(leaf))
            .expect(LAYOUT_OUT_OF_SYNC);
        self.layout_dirty = true;
    }

    pub(super) fn sync_multiline_sample(&mut self, node: NodeId) {
        let multiline = matches!(
            &self.nodes[node.index()].content,
            super::NodeContent::Input(field) if field.multiline
        );
        if !multiline {
            return;
        }
        let Some(sample) = self.input_sample(node) else {
            return;
        };
        let unchanged = matches!(
            &self.nodes[node.index()].content,
            super::NodeContent::Input(field) if field.layout_sample == sample
        );
        if !unchanged {
            self.sync_input_leaf(node);
        }
    }

    fn input_sample(&self, node: NodeId) -> Option<String> {
        let super::NodeContent::Input(field) = &self.nodes[node.index()].content else {
            return None;
        };
        if field.multiline {
            let shown = field.edit.paint(field.mask).text;
            if !shown.is_empty() {
                return Some(shown);
            }
        }
        if field.placeholder.is_empty() {
            Some(" ".to_owned())
        } else {
            Some(field.placeholder.clone())
        }
    }

    /// The root fills the viewport unless its style gives it an explicit size.
    pub(super) fn layout_style_of(&self, node: NodeId) -> LayoutStyle {
        let mut style = self.nodes[node.index()].style.layout.clone();
        if self.nodes[node.index()].suppressed
            || matches!(
                self.nodes[node.index()].content,
                super::NodeContent::Sound { .. }
            )
        {
            style.display = Display::None;
        }
        if node == self.root {
            for extent in [&mut style.width, &mut style.height] {
                if *extent == Extent::Auto {
                    *extent = Extent::Percent(100.0);
                }
            }
        }
        style
    }

    /// Re-resolves dirty styles top-down and records what each change invalidates.
    pub(super) fn resolve_styles(&mut self) {
        if !std::mem::take(&mut self.style_dirty) {
            return;
        }
        let mut stack: Vec<(NodeId, Option<TextStyle>, bool)> = vec![(self.root, None, false)];
        while let Some((id, parent_text, parent_text_changed)) = stack.pop() {
            let mut text_changed = false;
            if self.nodes[id.index()].style_dirty || parent_text_changed {
                text_changed = self.restyle(id, parent_text.as_ref());
            }
            let node = &self.nodes[id.index()];
            for child in node.children.iter().rev() {
                stack.push((*child, Some(node.style.text.clone()), text_changed));
            }
        }
    }

    /// Resolves one node's style. Returns whether its inherited text style changed.
    fn restyle(&mut self, id: NodeId, parent_text: Option<&TextStyle>) -> bool {
        let was_none = self.nodes[id.index()].style.layout.display == Display::None;
        let size = self.metrics.with_untracked(|metrics| metrics.size_class);
        let node = &self.nodes[id.index()];
        let is_sound = matches!(node.content, super::NodeContent::Sound { .. });
        let mut resolved = self.theme.get().resolve(
            parent_text,
            &node.all_classes(),
            &node.effective_inline_style(),
            node.interaction,
            size,
            node.stylesheet.as_deref(),
        );
        if is_sound {
            resolved.layout.display = Display::None;
        }
        let change = resolved.diff(&node.style);
        let pointer_changed = resolved.pointer_events != node.style.pointer_events;
        let is_text = node.is_text();
        let is_input = matches!(node.content, super::NodeContent::Input(_));
        let node = &mut self.nodes[id.index()];
        node.style = resolved;
        node.style_dirty = false;
        if pointer_changed {
            self.pointer_stale = true;
        }
        if change.layout {
            let layout_style = self.layout_style_of(id);
            self.layout
                .set_style(id, &layout_style)
                .expect(LAYOUT_OUT_OF_SYNC);
            self.layout_dirty = true;
            if is_text {
                self.sync_text_leaf(id);
            }
            if is_input {
                self.sync_input_leaf(id);
            }
        }
        if change.paint {
            self.mark_paint_dirty(id);
        }
        let now_none = self.nodes[id.index()].style.layout.display == Display::None;
        if was_none != now_none {
            self.scope_display_changed(id, now_none);
        }
        change.inherited
    }

    /// Recomputes layout when needed and damages every node whose rectangle moved.
    ///
    /// A scroll change sets [`Ui::positions_dirty`] and skips taffy: child positions are the
    /// stored layout rects shifted by the current offset.
    pub(super) fn run_layout(&mut self) {
        if std::mem::take(&mut self.layout_dirty) {
            let viewport = self.logical_viewport();
            self.layout
                .compute(self.root, viewport, self.measurer.as_mut())
                .expect(LAYOUT_OUT_OF_SYNC);
            for id in self.overlay_layers() {
                let (width, height) = self.overlay_constraint(id, viewport);
                self.layout
                    .compute_axes(id, width, height, self.measurer.as_mut())
                    .expect(LAYOUT_OUT_OF_SYNC);
            }
            self.clamp_scroll_targets();
            self.positions_dirty = true;
        }
        if !std::mem::take(&mut self.positions_dirty) {
            return;
        }
        self.place_nodes();
        if self.pointer.is_some() {
            self.refresh_hover();
        }
    }

    /// Moves each scrolling offset toward its target. A change only repositions; taffy stays.
    pub(super) fn step_scroll(&mut self, dt: f32) {
        let mut moved = false;
        for index in 0..self.nodes.len() {
            let node = &self.nodes[index];
            if !node.alive {
                continue;
            }
            let next = scroll::ease_point(node.scroll, node.scroll_target, dt);
            if next == node.scroll {
                continue;
            }
            let id = NodeId::new(index as u32, node.generation);
            self.nodes[index].scroll = next;
            self.damage_scrollport(id);
            moved = true;
        }
        if moved {
            self.positions_dirty = true;
            self.display_list_stale = true;
        }
    }

    fn clamp_scroll_targets(&mut self) {
        for index in 0..self.nodes.len() {
            if !self.nodes[index].alive {
                continue;
            }
            let id = NodeId::new(index as u32, self.nodes[index].generation);
            let max = self.scroll_max(id);
            let scrolls_x = self.nodes[index].style.layout.overflow_x.scrolls();
            let scrolls_y = self.nodes[index].style.layout.overflow_y.scrolls();
            let node = &mut self.nodes[index];
            let mut target = node.scroll_target;
            let mut scroll = node.scroll;
            if scrolls_x {
                target.x = target.x.clamp(0.0, max.x);
            } else {
                target.x = 0.0;
                scroll.x = 0.0;
            }
            if scrolls_y {
                target.y = target.y.clamp(0.0, max.y);
            } else {
                target.y = 0.0;
                scroll.y = 0.0;
            }
            if scroll != node.scroll || target != node.scroll_target {
                node.scroll = scroll;
                node.scroll_target = target;
            }
        }
    }

    /// Puts `offset` on one axis and skips easing, so a scrollbar drag tracks the pointer.
    pub(super) fn jump_scroll(&mut self, id: NodeId, vertical: bool, offset: f32) {
        if !self.is_current(id) {
            return;
        }
        let max = self.scroll_max(id);
        let node = &mut self.nodes[id.index()];
        let mut next = node.scroll;
        if vertical {
            next.y = offset.clamp(0.0, max.y.max(0.0));
        } else {
            next.x = offset.clamp(0.0, max.x.max(0.0));
        }
        if next == node.scroll && next == node.scroll_target {
            return;
        }
        node.scroll = next;
        node.scroll_target = next;
        self.damage_scrollport(id);
        self.positions_dirty = true;
        self.display_list_stale = true;
    }

    pub(super) fn scroll_max(&self, id: NodeId) -> Point {
        let overflow = self
            .layout
            .scrollable_overflow(id)
            .expect(LAYOUT_OUT_OF_SYNC);
        let mut max = overflow.max_offset();
        let layout = &self.nodes[id.index()].style.layout;
        if !layout.overflow_x.scrolls() {
            max.x = 0.0;
        }
        if !layout.overflow_y.scrolls() {
            max.y = 0.0;
        }
        max
    }

    /// Copies this node's rect and scroll into the geometry board when it has a key.
    fn publish_geometry(&self, id: NodeId, rect: Rect) {
        let Some(key) = self.nodes[id.index()].key.as_deref() else {
            return;
        };
        let scroll = self.nodes[id.index()].scroll;
        self.board.publish(key, id, rect, scroll);
    }

    /// Stores the viewport top-left of an overlay. A change is placed on the next layout pass.
    pub(super) fn apply_place(&mut self, id: NodeId, point: Point) {
        if !self.is_current(id) || self.nodes[id.index()].anchor == point {
            return;
        }
        self.nodes[id.index()].anchor = point;
        if self.nodes[id.index()].overlay {
            self.positions_dirty = true;
            self.display_list_stale = true;
        }
    }

    /// Automatic axes shrink to the content. A length or percentage gets the viewport, so the
    /// percentage has a size to resolve against.
    fn overlay_constraint(
        &self,
        id: NodeId,
        viewport: Size,
    ) -> (LayoutConstraint, LayoutConstraint) {
        let layout = &self.nodes[id.index()].style.layout;
        (
            constraint_for(layout.width, viewport.width),
            constraint_for(layout.height, viewport.height),
        )
    }

    /// Overlay nodes in paint order. The list is rebuilt after the tree changes.
    pub(super) fn overlay_layers(&self) -> Vec<NodeId> {
        if self.overlay_order_dirty.get() {
            let order = self.collect_overlay_layers();
            *self.overlay_order.borrow_mut() = order;
            self.overlay_order_dirty.set(false);
        }
        self.overlay_order.borrow().clone()
    }

    fn collect_overlay_layers(&self) -> Vec<NodeId> {
        let mut order = Vec::new();
        self.collect_layers_under(self.root, &mut order);
        order
    }

    /// In-flow descendants first, then each overlay child and the overlays nested inside it.
    fn collect_layers_under(&self, id: NodeId, order: &mut Vec<NodeId>) {
        let children = self.nodes[id.index()].children.clone();
        for child in &children {
            if !self.nodes[child.index()].overlay {
                self.collect_layers_under(*child, order);
            }
        }
        for child in children {
            if self.nodes[child.index()].overlay {
                order.push(child);
                self.collect_layers_under(child, order);
            }
        }
    }

    fn place_nodes(&mut self) {
        let mut stack = vec![Placed {
            id: self.root,
            origin: self.layer_origin(self.root),
            clip: None,
        }];
        while let Some(Placed { id, origin, clip }) = stack.pop() {
            let layout_rect = self
                .layout
                .local_rect(id)
                .expect(LAYOUT_OUT_OF_SYNC)
                .translate(origin);
            let translation = self.nodes[id.index()].translation;
            let flow = layout_rect.translate(translation);
            let rect = self.stick(id, flow);
            let (previous, shadow, moved) = {
                let node = &mut self.nodes[id.index()];
                let moved = node.rect != rect;
                let previous = node.painted;
                let shadow = node.style.visual.shadow;
                node.clip = clip;
                if moved {
                    node.rect = rect;
                }
                (previous, shadow, moved)
            };
            if moved {
                self.damage_clipped(previous, clip);
                self.damage_clipped(paint_bounds(rect, shadow), clip);
                self.display_list_stale = true;
            }
            self.publish_geometry(id, rect);
            let node = &self.nodes[id.index()];
            let child_origin = Point::new(rect.x - node.scroll.x, rect.y - node.scroll.y);
            let child_clip = if node.style.layout.clips() {
                nest_clip(
                    clip,
                    axis_clip(
                        scrollport(rect, node.style.visual.border_width),
                        node.style.layout.overflow_x.clips(),
                        node.style.layout.overflow_y.clips(),
                    ),
                )
            } else {
                clip
            };
            let children = node.children.clone();
            for child in children.into_iter().rev() {
                if self.nodes[child.index()].overlay {
                    stack.push(Placed {
                        id: child,
                        origin: self.nodes[child.index()].anchor,
                        clip: None,
                    });
                } else {
                    stack.push(Placed {
                        id: child,
                        origin: child_origin,
                        clip: child_clip,
                    });
                }
            }
        }
    }

    /// Shifts a sticky item against the nearest scrolling ancestor, then keeps it in its parent.
    fn stick(&self, id: NodeId, layout_rect: Rect) -> Rect {
        let node = &self.nodes[id.index()];
        if node.style.layout.position != Position::Sticky || node.style.layout.inset.is_auto() {
            return layout_rect;
        }
        let Some(parent_id) = node.parent else {
            return layout_rect;
        };
        if !self.is_current(parent_id) {
            return layout_rect;
        }
        let parent = &self.nodes[parent_id.index()];
        let pad = parent.style.layout.padding;
        let inner = scrollport(parent.rect, parent.style.visual.border_width);
        let parent_box = Rect::new(
            inner.x + pad.left,
            inner.y + pad.top,
            (inner.width - pad.horizontal()).max(0.0),
            (inner.height - pad.vertical()).max(0.0),
        );
        let inset = node.style.layout.inset;
        scroll::sticky_rect(
            layout_rect,
            parent_box,
            self.scrollport_on(id, false),
            self.scrollport_on(id, true),
            inset,
        )
    }

    /// The scrollport of the nearest ancestor that scrolls on this axis.
    fn scrollport_on(&self, id: NodeId, vertical: bool) -> Option<Rect> {
        let mut current = self.nodes[id.index()].parent;
        while let Some(parent) = current {
            let node = &self.nodes[parent.index()];
            let scrolls = if vertical {
                node.style.layout.overflow_y.scrolls()
            } else {
                node.style.layout.overflow_x.scrolls()
            };
            if scrolls {
                return Some(scrollport(node.rect, node.style.visual.border_width));
            }
            current = node.parent;
        }
        None
    }

    /// An overlay's top-left is its anchor. Every other node starts at the origin passed in.
    fn layer_origin(&self, id: NodeId) -> Point {
        let node = &self.nodes[id.index()];
        if node.overlay {
            node.anchor
        } else {
            Point::default()
        }
    }

    fn damage_scrollport(&mut self, id: NodeId) {
        let node = &self.nodes[id.index()];
        self.damage
            .add(scrollport(node.rect, node.style.visual.border_width));
    }

    pub(super) fn damage_clipped(&mut self, rect: Rect, clip: Option<Rect>) {
        let Some(rect) = clip_rect(rect, clip) else {
            return;
        };
        self.damage.add(rect);
    }

    /// Damages every node whose appearance changed.
    pub(super) fn collect_paint_damage(&mut self) {
        if !std::mem::take(&mut self.paint_dirty) {
            return;
        }
        for index in 0..self.nodes.len() {
            if !std::mem::take(&mut self.nodes[index].paint_dirty) {
                continue;
            }
            let clip = self.nodes[index].clip;
            let painted = self.nodes[index].painted;
            let bounds = paint_bounds(
                self.nodes[index].rect,
                self.nodes[index].style.visual.shadow,
            );
            self.damage_clipped(painted, clip);
            self.damage_clipped(bounds, clip);
            self.display_list_stale = true;
        }
    }

    pub(super) fn damage_visual_tree(&mut self, id: NodeId) {
        let mut stack = vec![id];
        while let Some(current) = stack.pop() {
            if !self.is_current(current) {
                continue;
            }
            let ink = self.visual_ink(current);
            let (painted, clip, children) = {
                let node = &mut self.nodes[current.index()];
                node.paint_dirty = true;
                (node.painted, node.clip, node.children.clone())
            };
            self.damage_clipped(painted, clip);
            self.damage_clipped(ink, clip);
            stack.extend(children);
        }
        self.paint_dirty = true;
        self.display_list_stale = true;
    }

    fn visual_ink(&self, id: NodeId) -> Rect {
        let node = &self.nodes[id.index()];
        let space = self.paint_space_of(id);
        let shadow = scale_shadow(node.style.visual.shadow, space.scale);
        let (rect, spin) = map_paint_rect(node.rect, space);
        spun_aabb(paint_bounds(rect, shadow), spin)
    }

    fn paint_space_of(&self, id: NodeId) -> PaintSpace {
        let mut chain = vec![id];
        let mut current = self.nodes[id.index()].parent;
        while let Some(parent) = current {
            chain.push(parent);
            current = self.nodes[parent.index()].parent;
        }
        let mut space = PaintSpace::IDENTITY;
        for node_id in chain.iter().rev() {
            let node = &self.nodes[node_id.index()];
            space = space.inherit(node.rect, node.scale, node.rotation);
        }
        space
    }

    /// Clipped text for one node, measured before the paint walk borrows the tree.
    fn ellipsized_text(&mut self, id: NodeId, space: PaintSpace) -> Option<String> {
        let (source, style, width) = {
            let node = &self.nodes[id.index()];
            if !node.alive || node.suppressed || node.style.layout.display == Display::None {
                return None;
            }
            let super::NodeContent::Text(text) = &node.content else {
                return None;
            };
            if !node.style.text.ellipsis {
                return None;
            }
            let space = space.inherit(node.rect, node.scale, node.rotation);
            let width = text_content_rect(node, space).width;
            (text.clone(), node.style.text.clone(), width)
        };
        Some(ellipsize_text(
            self.measurer.as_mut(),
            &source,
            &style,
            width,
        ))
    }

    pub(super) fn rebuild_display_list(&mut self) {
        if !std::mem::take(&mut self.display_list_stale) {
            return;
        }
        let mut primitives = Vec::new();
        let mut painted = vec![Rect::ZERO; self.nodes.len()];
        let mut stack = vec![Painted::Enter {
            id: self.root,
            clip: None,
            opacity: 1.0,
            space: PaintSpace::IDENTITY,
        }];
        while let Some(step) = stack.pop() {
            match step {
                Painted::Thumb { id, clip, opacity } => {
                    self.push_thumbs(&mut primitives, id, clip, opacity);
                    continue;
                }
                Painted::Layers {
                    ids,
                    opacity,
                    space,
                } => {
                    stack.extend(ids.into_iter().rev().map(|id| Painted::Enter {
                        id,
                        clip: None,
                        opacity,
                        space,
                    }));
                    continue;
                }
                Painted::Enter {
                    id,
                    clip,
                    opacity,
                    space,
                } => {
                    let ellipsized = self.ellipsized_text(id, space);
                    let node = &self.nodes[id.index()];
                    if !node.alive || node.suppressed || node.style.layout.display == Display::None
                    {
                        continue;
                    }
                    let opacity =
                        opacity * node.opacity * node.style.visual.opacity.clamp(0.0, 1.0);
                    let space = space.inherit(node.rect, node.scale, node.rotation);
                    let mut visual = node.style.visual.clone();
                    if let Some(color) = node.background {
                        visual.background = Background::Solid(color);
                    }
                    visual.border_width *= space.scale;
                    visual.corner_radius *= space.scale;
                    visual.shadow = scale_shadow(visual.shadow, space.scale);
                    let (rect, spin) = map_paint_rect(node.rect, space);
                    painted[id.index()] = spun_aabb(paint_bounds(rect, visual.shadow), spin);
                    push_box(&mut primitives, rect, &visual, clip, opacity, spin);
                    match &node.content {
                        super::NodeContent::Text(text) => {
                            let content = text_content_rect(node, space);
                            let text_style = node.style.text.clone();
                            let source = text.clone();
                            let caret = node.caret;
                            let selection = node.selection;
                            let shown = ellipsized.unwrap_or(source.to_string());
                            let caret = caret.map(|index| clamp_marker(&shown, index));
                            let selection = selection.and_then(|(start, end)| {
                                let start = clamp_marker(&shown, start);
                                let end = clamp_marker(&shown, end);
                                (start < end).then_some((start, end))
                            });
                            primitives.push(Primitive::Text(TextPrimitive {
                                rect: content,
                                text: Arc::from(shown),
                                color: fade_color(text_style.color, opacity),
                                font_size: text_style.font_size * space.scale,
                                line_height: text_style.line_height_px() * space.scale,
                                weight: text_style.weight.0,
                                clip,
                                caret,
                                selection,
                                wrap: !text_style.ellipsis,
                                scroll_x: 0.0,
                                scroll_y: 0.0,
                                align: text_style.align,
                            }));
                        }
                        super::NodeContent::Input(field) => {
                            let content = text_content_rect(node, space);
                            let text_style = &node.style.text;
                            let focused = self.focused == Some(id);
                            let display = field.edit.paint(field.mask);
                            let placeholder = field.edit.text().is_empty()
                                && display.selection.is_none()
                                && display.text == field.edit.text();
                            let (shown, color, caret, selection) = if placeholder {
                                (
                                    field.placeholder.clone(),
                                    Color {
                                        a: text_style.color.a * 0.45,
                                        ..text_style.color
                                    },
                                    if focused && self.caret_on {
                                        Some(0)
                                    } else {
                                        None
                                    },
                                    None,
                                )
                            } else {
                                (
                                    display.text.clone(),
                                    text_style.color,
                                    if focused && self.caret_on {
                                        Some(display.caret)
                                    } else {
                                        None
                                    },
                                    display.selection,
                                )
                            };
                            primitives.push(Primitive::Text(TextPrimitive {
                                rect: content,
                                text: Arc::from(shown),
                                color: fade_color(color, opacity),
                                font_size: text_style.font_size * space.scale,
                                line_height: text_style.line_height_px() * space.scale,
                                weight: text_style.weight.0,
                                clip,
                                caret,
                                selection,
                                wrap: field.multiline,
                                scroll_x: field.scroll_x * space.scale,
                                scroll_y: field.scroll_y * space.scale,
                                align: text_style.align,
                            }));
                        }
                        super::NodeContent::Image { paint, fit, .. } => match paint {
                            ImagePaint::Bitmap(pixels) => {
                                primitives.push(Primitive::Image(ImagePrimitive {
                                    rect,
                                    pixels: pixels.clone(),
                                    fit: *fit,
                                    corner_radius: visual.corner_radius.max_radius(),
                                    clip,
                                    opacity,
                                }));
                            }
                            ImagePaint::Vector(picture) => {
                                primitives.push(Primitive::Vector(VectorPrimitive {
                                    rect,
                                    picture: picture.clone(),
                                    fit: *fit,
                                    corner_radius: visual.corner_radius.max_radius(),
                                    clip,
                                    opacity,
                                }));
                            }
                        },
                        super::NodeContent::Video {
                            source,
                            fit,
                            picture,
                            ..
                        } => {
                            primitives.push(Primitive::Video(VideoPrimitive {
                                rect,
                                id: source.id(),
                                generation: picture.generation,
                                width: picture.planes.width,
                                height: picture.planes.height,
                                y: picture.planes.y.clone(),
                                u: picture.planes.u.clone(),
                                v: picture.planes.v.clone(),
                                fit: *fit,
                                corner_radius: visual.corner_radius.max_radius(),
                                clip,
                                opacity,
                            }));
                        }
                        super::NodeContent::Container | super::NodeContent::Sound { .. } => {}
                        super::NodeContent::Canvas(state) => {
                            let commands = state.commands.clone();
                            let content = text_content_rect(node, space);
                            if let Some(draw_clip) = nest_clip(clip, content) {
                                let padding = node.style.layout.padding;
                                for command in commands {
                                    let local = Rect::new(
                                        node.rect.x + padding.left + command.rect.x,
                                        node.rect.y + padding.top + command.rect.y,
                                        command.rect.width.max(0.0),
                                        command.rect.height.max(0.0),
                                    );
                                    if local.is_empty() {
                                        continue;
                                    }
                                    let (rect, spin) = map_paint_rect(local, space);
                                    let radius = (command.radius * space.scale).max(0.0);
                                    primitives.push(Primitive::Quad(QuadPrimitive {
                                        rect,
                                        background: Background::Solid(fade_color(
                                            command.color,
                                            opacity,
                                        )),
                                        border_color: Color::TRANSPARENT,
                                        border_width: Edges::ZERO,
                                        corner_radius: Corners::all(radius),
                                        clip: Some(draw_clip),
                                        spin,
                                    }));
                                }
                            }
                        }
                    }
                    let child_clip = if node.style.layout.clips() {
                        nest_clip(
                            clip,
                            axis_clip(
                                scrollport(node.rect, node.style.visual.border_width),
                                node.style.layout.overflow_x.clips(),
                                node.style.layout.overflow_y.clips(),
                            ),
                        )
                    } else {
                        clip
                    };
                    let children = node.children.clone();
                    let mut in_flow = Vec::new();
                    let mut overlays = Vec::new();
                    for child in children {
                        if self.nodes[child.index()].overlay {
                            overlays.push(child);
                        } else {
                            in_flow.push(child);
                        }
                    }
                    if !overlays.is_empty() {
                        stack.push(Painted::Layers {
                            ids: overlays,
                            opacity,
                            space,
                        });
                    }
                    stack.push(Painted::Thumb {
                        id,
                        clip: child_clip,
                        opacity,
                    });
                    stack.extend(in_flow.into_iter().rev().map(|child| Painted::Enter {
                        id: child,
                        clip: child_clip,
                        opacity,
                        space,
                    }));
                }
            }
        }
        for (node, ink) in self.nodes.iter_mut().zip(painted) {
            node.painted = ink;
        }
        self.display_list = Arc::new(primitives);
    }

    fn push_thumbs(
        &self,
        primitives: &mut Vec<Primitive>,
        id: NodeId,
        clip: Option<Rect>,
        opacity: f32,
    ) {
        let node = &self.nodes[id.index()];
        let layout = &node.style.layout;
        if !layout.overflow_x.scrolls() && !layout.overflow_y.scrolls() {
            return;
        }
        let port = scrollport(node.rect, node.style.visual.border_width);
        let max = self.scroll_max(id);
        if layout.overflow_y.scrolls()
            && let Some(rect) = vertical_thumb(port, node.scroll.y, max.y)
        {
            push_thumb(primitives, rect, clip, opacity);
        }
        if layout.overflow_x.scrolls()
            && let Some(rect) = horizontal_thumb(port, node.scroll.x, max.x)
        {
            push_thumb(primitives, rect, clip, opacity);
        }
    }
}

struct Placed {
    id: NodeId,
    origin: Point,
    clip: Option<Rect>,
}

#[derive(Clone, Copy)]
struct PaintSpace {
    pivot: Point,
    scale: f32,
    rotation: f32,
}

impl PaintSpace {
    const IDENTITY: Self = Self {
        pivot: Point::new(0.0, 0.0),
        scale: 1.0,
        rotation: 0.0,
    };

    fn moves(self) -> bool {
        (self.scale - 1.0).abs() > 1.0e-4 || self.rotation.abs() > 1.0e-4
    }

    /// The first transformed node owns the pivot. Descendants multiply into that same pivot.
    fn inherit(self, rect: Rect, scale: f32, rotation: f32) -> Self {
        let child_moves = (scale - 1.0).abs() > 1.0e-4 || rotation.abs() > 1.0e-4;
        if !child_moves {
            return self;
        }
        if !self.moves() {
            return Self {
                pivot: rect_center(rect),
                scale,
                rotation,
            };
        }
        Self {
            pivot: self.pivot,
            scale: self.scale * scale,
            rotation: self.rotation + rotation,
        }
    }
}

fn text_content_rect(node: &super::node::Node, space: PaintSpace) -> Rect {
    let padding = node.style.layout.padding;
    scale_about(
        Rect::new(
            node.rect.x + padding.left,
            node.rect.y + padding.top,
            (node.rect.width - padding.horizontal()).max(0.0),
            (node.rect.height - padding.vertical()).max(0.0),
        ),
        space.pivot,
        space.scale,
    )
}

fn map_paint_rect(rect: Rect, space: PaintSpace) -> (Rect, Spin) {
    let scaled = scale_about(rect, space.pivot, space.scale);
    let spin = if space.rotation.abs() <= 1.0e-4 {
        Spin::NONE
    } else {
        Spin {
            pivot: space.pivot,
            radians: space.rotation,
        }
    };
    (scaled, spin)
}

fn scale_shadow(shadow: BoxShadow, scale: f32) -> BoxShadow {
    BoxShadow {
        offset_x: shadow.offset_x * scale,
        offset_y: shadow.offset_y * scale,
        blur: shadow.blur * scale,
        spread: shadow.spread * scale,
        color: shadow.color,
    }
}

enum Painted {
    Enter {
        id: NodeId,
        clip: Option<Rect>,
        opacity: f32,
        space: PaintSpace,
    },
    /// Drawn after the node's descendants so the thumb stays above the content.
    Thumb {
        id: NodeId,
        clip: Option<Rect>,
        opacity: f32,
    },
    /// Overlay children, painted after this node's in-flow subtree with the clip cleared.
    Layers {
        ids: Vec<NodeId>,
        opacity: f32,
        space: PaintSpace,
    },
}

fn constraint_for(extent: Extent, available: f32) -> LayoutConstraint {
    match extent {
        Extent::Auto => LayoutConstraint::MaxContent,
        Extent::Px(_) | Extent::Percent(_) => LayoutConstraint::Definite(available),
    }
}

fn clip_rect(rect: Rect, clip: Option<Rect>) -> Option<Rect> {
    match clip {
        Some(clip) => rect.intersection(&clip),
        None => Some(rect),
    }
}

fn push_box(
    primitives: &mut Vec<Primitive>,
    rect: Rect,
    visual: &VisualStyle,
    clip: Option<Rect>,
    opacity: f32,
    spin: Spin,
) {
    if let Some(shape) = shadow_shape(rect, visual.shadow) {
        primitives.push(Primitive::Shadow(ShadowPrimitive {
            rect: shape,
            corner_radius: visual.corner_radius,
            blur: visual.shadow.blur.max(0.0),
            color: fade_color(visual.shadow.color, opacity),
            clip,
            spin,
        }));
    }
    let background = fade_background(visual.background, opacity);
    let border_color = fade_color(visual.border_color, opacity);
    let has_border = visual.border_width.any_positive() && !border_color.is_transparent();
    if !background.is_transparent() || has_border {
        primitives.push(Primitive::Quad(QuadPrimitive {
            rect,
            background,
            border_color,
            border_width: visual.border_width,
            corner_radius: visual.corner_radius,
            clip,
            spin,
        }));
    }
}

fn push_thumb(primitives: &mut Vec<Primitive>, rect: Rect, clip: Option<Rect>, opacity: f32) {
    primitives.push(Primitive::Quad(QuadPrimitive {
        rect,
        background: Background::Solid(fade_color(scroll::THUMB_COLOR, opacity)),
        border_color: Color::TRANSPARENT,
        border_width: Edges::ZERO,
        corner_radius: Corners::all(2.0),
        clip,
        spin: Spin::NONE,
    }));
}

fn fade_color(color: Color, opacity: f32) -> Color {
    Color {
        a: color.a * opacity,
        ..color
    }
}

fn fade_background(background: Background, opacity: f32) -> Background {
    match background {
        Background::Solid(color) => Background::Solid(fade_color(color, opacity)),
        Background::Linear {
            from,
            to,
            start,
            end,
        } => Background::Linear {
            from: fade_color(from, opacity),
            to: fade_color(to, opacity),
            start,
            end,
        },
    }
}

impl Ui {
    /// Installs an image whose path or URL finished loading since the last frame.
    pub(super) fn poll_image_loads(&mut self) {
        let mut finished = Vec::new();
        for index in 0..self.nodes.len() {
            let super::NodeContent::Image {
                load: Some(load), ..
            } = &self.nodes[index].content
            else {
                continue;
            };
            if let Some(result) = load.take() {
                finished.push((index, result));
            }
        }
        for (index, result) in finished {
            match result {
                Ok(loaded) => {
                    let (paint, clip) = loaded.resolve();
                    if let super::NodeContent::Image {
                        clip: slot,
                        paint: shown,
                        elapsed,
                        clock,
                        shown: frame,
                        load,
                        ..
                    } = &mut self.nodes[index].content
                    {
                        *slot = clip;
                        *shown = paint;
                        *elapsed = std::time::Duration::ZERO;
                        *clock = None;
                        *frame = 0;
                        *load = None;
                    }
                    self.nodes[index].paint_dirty = true;
                    self.paint_dirty = true;
                }
                Err(error) => {
                    log::warn!("{error}");
                    if let super::NodeContent::Image { load, .. } = &mut self.nodes[index].content {
                        *load = None;
                    }
                }
            }
        }
    }

    /// Advances visible GIF clips and damages a node when its frame changes.
    pub(super) fn step_images(&mut self, now: crate::time::Instant) {
        let mut changed = Vec::new();
        for index in 0..self.nodes.len() {
            if !self.nodes[index].alive {
                continue;
            }
            let visible = self.image_is_visible(index);
            let super::NodeContent::Image {
                clip,
                paint,
                elapsed,
                clock,
                shown,
                ..
            } = &mut self.nodes[index].content
            else {
                continue;
            };
            if !clip.is_animated() {
                continue;
            }
            if !visible {
                *clock = None;
                continue;
            }
            if let Some(previous) = *clock {
                *elapsed += now.saturating_duration_since(previous);
            }
            *clock = Some(now);
            let next = clip.index_at(*elapsed);
            if next != *shown {
                *shown = next;
                if let ImagePaint::Bitmap(pixels) = paint {
                    *pixels = clip.frame_pixels(next);
                }
                changed.push(index);
            }
        }
        for index in changed {
            self.nodes[index].paint_dirty = true;
            self.paint_dirty = true;
        }
    }

    /// When the next visible GIF frame is due.
    pub(super) fn image_frame_deadline(
        &self,
        now: crate::time::Instant,
    ) -> Option<crate::time::Instant> {
        let mut soonest: Option<crate::time::Instant> = self
            .nodes
            .iter()
            .any(|node| {
                node.alive
                    && matches!(
                        node.content,
                        super::NodeContent::Image { load: Some(_), .. }
                    )
            })
            .then_some(now + std::time::Duration::from_millis(16));
        for (index, node) in self.nodes.iter().enumerate() {
            let super::NodeContent::Image { clip, elapsed, .. } = &node.content else {
                continue;
            };
            if !clip.is_animated() || !self.image_is_visible(index) {
                continue;
            }
            let Some(remaining) = clip.remaining(*elapsed) else {
                continue;
            };
            let due = now + remaining;
            soonest = Some(soonest.map_or(due, |current| current.min(due)));
        }
        soonest
    }

    /// Advances visible, playing videos and damages a node when its picture changes.
    pub(super) fn step_videos(&mut self, now: crate::time::Instant) {
        let mut changed = Vec::new();
        for index in 0..self.nodes.len() {
            if !matches!(self.nodes[index].content, super::NodeContent::Video { .. }) {
                continue;
            }
            if !self.video_is_visible(index) {
                if let super::NodeContent::Video { clock, .. } = &mut self.nodes[index].content {
                    *clock = None;
                }
                continue;
            }
            let playing = match &self.nodes[index].content {
                super::NodeContent::Video { source, .. } => source.playing(),
                _ => false,
            };
            if !playing {
                // A paused seek still paints that frame. Scrubbing stops the clock and the
                // picture follows the pointer until the button comes up.
                let super::NodeContent::Video {
                    source,
                    elapsed,
                    clock,
                    shown,
                    picture,
                    anchor,
                    ..
                } = &mut self.nodes[index].content
                else {
                    continue;
                };
                *clock = None;
                if let Some((epoch, at)) = source.clock_anchor()
                    && *anchor != epoch
                {
                    *anchor = epoch;
                    *elapsed = at;
                    let next = source.picture_at(at);
                    if !(next.generation == 0 && *shown != 0) && next.generation != *shown {
                        *shown = next.generation;
                        *picture = next;
                        changed.push(index);
                    }
                }
                continue;
            }
            let super::NodeContent::Video {
                source,
                elapsed,
                clock,
                shown,
                picture,
                anchor,
                audio_at,
                ..
            } = &mut self.nodes[index].content
            else {
                continue;
            };
            if let Some((epoch, at)) = source.clock_anchor()
                && *anchor != epoch
            {
                *anchor = epoch;
                *elapsed = at;
                *clock = Some(now);
                *audio_at = None;
            }
            let waiting_for_first_picture = *shown == 0;
            let rate = source.playback_rate();
            if let Some(at) = source.audio_time() {
                let joining = audio_at.is_none();
                let resumed = audio_at.is_some_and(|previous| at > previous);
                let close = elapsed.saturating_sub(at) <= crate::time::Duration::from_millis(200);
                if joining || at > *elapsed || (resumed && close) {
                    // Samples are the clock. The first one after a seek pulls the picture onto them.
                    // A short underrun may step the picture ahead; the next samples pull it back.
                    *elapsed = at;
                    *clock = Some(now);
                } else if source.audio_starved()
                    && !waiting_for_first_picture
                    && let Some(previous) = *clock
                {
                    // The device played every sample and no more arrived. Holding the picture
                    // here leaves the queue full, so the decoder never reads the next audio.
                    let advanced = *elapsed
                        + crate::video::media_elapsed(
                            now.saturating_duration_since(previous),
                            rate,
                        );
                    let next = cap_clock(source, *elapsed, advanced);
                    if next > *elapsed {
                        *elapsed = next;
                    }
                    *clock = Some(now);
                }
                *audio_at = Some(at);
            } else if !waiting_for_first_picture && let Some(previous) = *clock {
                // No samples yet. Move through pictures already decoded, and stop there,
                // so the label cannot run while the frame stays put.
                let advanced = *elapsed
                    + crate::video::media_elapsed(now.saturating_duration_since(previous), rate);
                let next = cap_clock(source, *elapsed, advanced);
                if next > *elapsed {
                    *elapsed = next;
                }
                *clock = Some(now);
                *audio_at = None;
            } else {
                *clock = Some(now);
                *audio_at = None;
            }
            // The live queue is the only picture. Do not walk times that were already dropped,
            // and do not leave the label ahead of the frame the queue can show.
            if let Some((oldest, newest)) = source.queued_bounds() {
                if *elapsed < oldest {
                    *elapsed = oldest;
                } else if *elapsed > newest {
                    *elapsed = newest;
                }
            }
            let next = source.picture_at(*elapsed);
            // Generation 0 is the empty picture. A seek has flushed the decoder;
            // keep the frame already on screen until the new one is decoded.
            if !(next.generation == 0 && *shown != 0) && next.generation != *shown {
                *shown = next.generation;
                *picture = next;
                changed.push(index);
            }
        }
        for index in changed {
            let generation = self.nodes[index].generation;
            self.mark_paint_dirty(NodeId::new(index as u32, generation));
        }
    }

    /// When the next visible video picture is due.
    pub(super) fn video_frame_deadline(
        &self,
        now: crate::time::Instant,
    ) -> Option<crate::time::Instant> {
        let mut soonest: Option<crate::time::Instant> = None;
        for (index, node) in self.nodes.iter().enumerate() {
            let super::NodeContent::Video {
                source, elapsed, ..
            } = &node.content
            else {
                continue;
            };
            if !source.playing() || !self.video_is_visible(index) {
                continue;
            }
            let Some(next) = source.next_pts(*elapsed) else {
                continue;
            };
            let gap = next.saturating_sub(*elapsed);
            let wait = if source.audio_time().is_some() {
                gap
            } else {
                crate::video::wall_wait(gap, source.playback_rate())
            };
            let due = now + wait;
            soonest = Some(soonest.map_or(due, |current| current.min(due)));
        }
        soonest
    }

    fn video_is_visible(&self, index: usize) -> bool {
        let node = &self.nodes[index];
        node.alive && !node.suppressed && node.style.layout.display != Display::None
    }

    fn image_is_visible(&self, index: usize) -> bool {
        let node = &self.nodes[index];
        node.alive && !node.suppressed && node.style.layout.display != Display::None
    }

    /// Runs every visible canvas that is still drawing. Hidden canvases drop their clock so the
    /// gap is not applied when they return. Each tick damages that node.
    pub(super) fn step_canvases(&mut self, now: crate::time::Instant) {
        let mut ticked = Vec::new();
        for index in 0..self.nodes.len() {
            if !matches!(self.nodes[index].content, super::NodeContent::Canvas(_)) {
                continue;
            }
            if !self.canvas_is_visible(index) {
                if let super::NodeContent::Canvas(state) = &mut self.nodes[index].content {
                    state.clock = None;
                }
                continue;
            }
            let size = content_size(&self.nodes[index]);
            let draw = match &mut self.nodes[index].content {
                super::NodeContent::Canvas(state) if state.playing => {
                    let dt = scroll::paced_delta(state.clock, now);
                    state.draw.take().map(|draw| (draw, dt))
                }
                _ => None,
            };
            let Some((draw, dt)) = draw else {
                continue;
            };
            let mut recorder = crate::canvas::Canvas::new();
            let tick = draw(&mut recorder, &crate::canvas::CanvasFrame { now, dt, size });
            let super::NodeContent::Canvas(state) = &mut self.nodes[index].content else {
                unreachable!("canvas draw runs on a canvas node");
            };
            state.draw = Some(draw);
            state.commands = recorder.into_commands();
            state.clock = Some(now);
            state.playing = tick != crate::canvas::CanvasTick::Rest;
            ticked.push(index);
        }
        for index in ticked {
            let generation = self.nodes[index].generation;
            self.mark_paint_dirty(NodeId::new(index as u32, generation));
        }
    }

    /// True when a canvas is visible and its callback asked for another frame.
    pub(super) fn canvas_wants_frame(&self) -> bool {
        self.nodes.iter().enumerate().any(|(index, node)| {
            matches!(
                &node.content,
                super::NodeContent::Canvas(state) if state.playing
            ) && self.canvas_is_visible(index)
        })
    }

    fn canvas_is_visible(&self, index: usize) -> bool {
        let node = &self.nodes[index];
        if !node.alive || node.suppressed || node.style.layout.display == Display::None {
            return false;
        }
        if node.rect.is_empty() {
            return false;
        }
        if let Some(clip) = node.clip
            && node.rect.intersection(&clip).is_none()
        {
            return false;
        }
        let viewport = Rect::from_size(self.logical_viewport());
        node.rect.intersection(&viewport).is_some()
    }
}

fn content_size(node: &super::node::Node) -> Size {
    let padding = node.style.layout.padding;
    Size::new(
        (node.rect.width - padding.horizontal()).max(0.0),
        (node.rect.height - padding.vertical()).max(0.0),
    )
}

fn text_leaf(text: &str, style: &TextStyle) -> TextLeaf {
    TextLeaf {
        text: text.to_owned(),
        font_size: style.font_size,
        line_height: style.line_height_px(),
        weight: style.weight.0,
        ellipsis: style.ellipsis,
    }
}

const ELLIPSIS: char = '\u{2026}';

pub(super) fn ellipsize_text(
    measurer: &mut dyn TextMeasurer,
    text: &str,
    style: &TextStyle,
    width: f32,
) -> String {
    text.split('\n')
        .map(|line| ellipsize_line(measurer, line, style, width))
        .collect::<Vec<_>>()
        .join("\n")
}

fn ellipsize_line(
    measurer: &mut dyn TextMeasurer,
    line: &str,
    style: &TextStyle,
    width: f32,
) -> String {
    let fits = |measurer: &mut dyn TextMeasurer, sample: &str| {
        measurer
            .measure(
                &TextMeasureRequest {
                    text: sample,
                    font_size: style.font_size,
                    line_height: style.line_height_px(),
                    weight: style.weight.0,
                },
                None,
            )
            .width
            <= width + 0.5
    };
    if fits(measurer, line) {
        return line.to_owned();
    }
    let ends: Vec<usize> = unicode_segmentation::UnicodeSegmentation::grapheme_indices(line, true)
        .map(|(index, grapheme)| index + grapheme.len())
        .collect();
    let mut low = 0usize;
    let mut high = ends.len();
    let mut best = ELLIPSIS.to_string();
    while low < high {
        let mid = (low + high + 1) / 2;
        if mid == 0 {
            break;
        }
        let mut candidate = line[..ends[mid - 1]].to_owned();
        candidate.push(ELLIPSIS);
        if fits(measurer, &candidate) {
            best = candidate;
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    if low == 0 { ELLIPSIS.to_string() } else { best }
}

fn clamp_marker(text: &str, index: usize) -> usize {
    let index = index.min(text.len());
    if text.is_char_boundary(index) {
        return index;
    }
    text.char_indices()
        .map(|(offset, _)| offset)
        .take_while(|offset| *offset <= index)
        .last()
        .unwrap_or(0)
}
