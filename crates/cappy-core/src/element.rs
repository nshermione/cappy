//! Declarative description of a UI tree. An [`Element`] is mounted into a [`crate::Ui`] once.
//! Text, class and style bindings keep running after that. [`show`](crate::show), [`when`],
//! [`if_else`], [`select`], [`for_each`] and [`list_window`] can still change structure: `show`
//! only hides, and the others dispose the parts they remove.

use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::Arc;

use cappy_layout::Point;
use cappy_style::{ClassName, StyleRefinement, Stylesheet};

use crate::binding::{Dynamic, IntoClasses, IntoStyle, IntoText, IntoWatch, LiveText};
use crate::bitmap::ObjectFit;
use crate::canvas::{Canvas, CanvasDraw, CanvasFrame, CanvasTick};
use crate::clipboard::Clipboard;
use crate::image_source::ImageSource;
use crate::prop::{ByClosure, ByDynamic, ByHandle, ByValue, PropInput};
use crate::reactive::{Reactive, RetirePlaceholder};
use crate::sound::{SoundClip, SoundPlayback};
use crate::{ClickEvent, ImeEvent, KeyEvent, PointerEvent};

pub(crate) type ClickHandler = Box<dyn FnMut(&ClickEvent)>;
pub(crate) type HoverHandler = Box<dyn FnMut(bool)>;
pub(crate) type KeyHandler = Box<dyn FnMut(&KeyEvent, &mut dyn Clipboard)>;
pub(crate) type TextHandler = Box<dyn FnMut(&str)>;
pub(crate) type ImeHandler = Box<dyn FnMut(&ImeEvent)>;
pub(crate) type FocusHandler = Box<dyn FnMut(bool)>;
pub(crate) type PointerHandler = Box<dyn FnMut(&PointerEvent)>;
pub(crate) type InputHandler = Box<dyn FnMut(&str)>;
pub(crate) type TextBinding = Box<dyn Fn() -> String>;
pub(crate) type CaretBinding = Box<dyn Fn() -> Option<usize>>;
pub(crate) type SelectionBinding = Box<dyn Fn() -> Option<(usize, usize)>>;
pub(crate) type ClassBinding = Box<dyn Fn() -> Vec<ClassName>>;
pub(crate) type StyleBinding = Box<dyn Fn() -> StyleRefinement>;
pub(crate) type DisabledBinding = Box<dyn Fn() -> bool>;
pub(crate) type PlaceBinding = Box<dyn Fn() -> Point>;

pub(crate) enum ElementContent {
    Container,
    StaticText(Arc<str>),
    DynamicText(TextBinding),
    Image {
        source: ImageSource,
        fit: ObjectFit,
    },
    /// Immediate leaf. The callback redraws this box every frame until it rests.
    Canvas(CanvasDraw),
    /// A video leaf. The node clocks [`VideoSource`](crate::VideoSource) and paints one picture.
    Video {
        source: crate::VideoSource,
        fit: ObjectFit,
    },
    /// A sound with no box. Mount starts it, dispose stops it, and hiding does not.
    Sound {
        source: SoundSource,
        volume: Reactive<f32>,
        playing: Reactive<bool>,
        repeat: Reactive<bool>,
    },
    /// Transparent hole. Mount skips it until a parent replaces it with a child.
    Slot {
        index: u16,
    },
    /// Several elements spliced into the parent, with no node of their own.
    Fragment(Vec<Element>),
    /// `show`, `if` / `else` or `for`. The runtime splices the result into the parent.
    Flow(crate::ui::flow::FlowSpec),
    Input(InputSpec),
}

/// Value of an [`input`]: a fixed string, or a signal that is read and written.
#[doc(hidden)]
pub enum InputValue {
    Fixed(String),
    Bound {
        read: TextBinding,
        write: Box<dyn Fn(String)>,
    },
}

/// Fields of an [`input`] before it is mounted.
#[doc(hidden)]
pub struct InputSpec {
    pub value: InputValue,
    pub placeholder: String,
    pub on_input: Option<InputHandler>,
    pub on_submit: Option<InputHandler>,
    pub disabled: bool,
    pub disabled_when: Option<DisabledBinding>,
    pub multiline: bool,
    pub mask: bool,
}

impl InputSpec {
    fn empty() -> Self {
        Self {
            value: InputValue::Fixed(String::new()),
            placeholder: String::new(),
            on_input: None,
            on_submit: None,
            disabled: false,
            disabled_when: None,
            multiline: false,
            mask: false,
        }
    }
}

/// Writes a sound gain. A decimal literal is `f64`, and gain is `f32`.
#[doc(hidden)]
pub trait IntoGain<Marker> {
    fn apply_gain(self, slot: &mut Reactive<f32>);
}

impl IntoGain<ByValue> for f32 {
    fn apply_gain(self, slot: &mut Reactive<f32>) {
        slot.set(self);
        slot.hold();
    }
}

impl IntoGain<ByValue> for f64 {
    fn apply_gain(self, slot: &mut Reactive<f32>) {
        slot.set(self as f32);
        slot.hold();
    }
}

impl IntoGain<ByHandle> for Reactive<f32> {
    fn apply_gain(self, slot: &mut Reactive<f32>) {
        *slot = self;
    }
}

/// A static string, a `'static` closure, or a [`Dynamic`] value. The closure may return a string
/// or a [`Signal`] / [`Reactive`] string. A signal is read on each update and written on each edit.
///
/// The marker is inferred.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not an input value",
    label = "expected a string, a `'static` closure, or `Dynamic`",
    note = "a closure is read again when a signal it reads changes, and must be `'static`. A `Signal<String>` or `Reactive<String>` it returns is written on each edit"
)]
pub trait IntoInputValue<Marker> {
    fn into_input_value(self) -> InputValue;
}

impl IntoInputValue<ByValue> for String {
    fn into_input_value(self) -> InputValue {
        InputValue::Fixed(self)
    }
}

impl IntoInputValue<ByValue> for &str {
    fn into_input_value(self) -> InputValue {
        InputValue::Fixed(self.to_owned())
    }
}

impl<F, R> IntoInputValue<ByClosure> for F
where
    F: Fn() -> R + 'static,
    R: LiveText + 'static,
{
    fn into_input_value(self) -> InputValue {
        bind_input_value(self)
    }
}

impl<F, R> IntoInputValue<ByDynamic> for Dynamic<F>
where
    F: Fn() -> R + 'static,
    R: LiveText + 'static,
{
    fn into_input_value(self) -> InputValue {
        let Dynamic(source) = self;
        bind_input_value(source)
    }
}

fn bind_input_value<R>(source: impl Fn() -> R + 'static) -> InputValue
where
    R: LiveText + 'static,
{
    let source = Rc::new(source);
    let read = Rc::clone(&source);
    InputValue::Bound {
        read: Box::new(move || (*read)().read_text()),
        write: Box::new(move |value| (*source)().write_text(value)),
    }
}

/// A fixed top-left, a `'static` closure, or a [`Dynamic`] one, for [`Element::place`].
///
/// The marker is inferred.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a place",
    label = "expected a `Point`, a `'static` closure, or `Dynamic`",
    note = "a closure is read again when a signal it reads changes, and must be `'static`"
)]
pub trait IntoPlace<Marker> {
    fn apply_place(self, element: &mut Element);
}

impl IntoPlace<ByValue> for Point {
    fn apply_place(self, element: &mut Element) {
        element.place = Some(self);
        element.place_binding = None;
    }
}

impl<F> IntoPlace<ByClosure> for F
where
    F: Fn() -> Point + 'static,
{
    fn apply_place(self, element: &mut Element) {
        bind_place(element, self);
    }
}

impl<F> IntoPlace<ByDynamic> for Dynamic<F>
where
    F: Fn() -> Point + 'static,
{
    fn apply_place(self, element: &mut Element) {
        let Dynamic(read) = self;
        bind_place(element, read);
    }
}

fn bind_place(element: &mut Element, read: impl Fn() -> Point + 'static) {
    element.place = None;
    element.place_binding = Some(Box::new(read));
}

/// A fixed disabled flag, a `'static` closure, or a [`Dynamic`] one, for [`Element::disabled`].
///
/// The marker is inferred.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a disabled flag",
    label = "expected a `bool`, a `'static` closure, or `Dynamic`",
    note = "a closure is read again when a signal it reads changes, and must be `'static`"
)]
pub trait IntoDisabled<Marker> {
    fn apply_disabled(self, element: &mut Element);
}

impl IntoDisabled<ByValue> for bool {
    fn apply_disabled(self, element: &mut Element) {
        element.disabled = self;
        element.disabled_when = None;
        if let ElementContent::Input(spec) = &mut element.content {
            spec.disabled = self;
            spec.disabled_when = None;
        }
    }
}

impl<F> IntoDisabled<ByClosure> for F
where
    F: Fn() -> bool + 'static,
{
    fn apply_disabled(self, element: &mut Element) {
        bind_disabled(element, self);
    }
}

impl<F> IntoDisabled<ByDynamic> for Dynamic<F>
where
    F: Fn() -> bool + 'static,
{
    fn apply_disabled(self, element: &mut Element) {
        let Dynamic(read) = self;
        bind_disabled(element, read);
    }
}

fn bind_disabled(element: &mut Element, read: impl Fn() -> bool + 'static) {
    element.disabled_when = Some(Box::new(read));
}

/// A fixed caret index, a `'static` closure, or a [`Dynamic`] one, for [`Element::caret`].
///
/// The marker is inferred.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a caret index",
    label = "expected a `usize`, a `'static` closure, or `Dynamic`",
    note = "a closure is read again when a signal it reads changes, and must be `'static`"
)]
pub trait IntoCaret<Marker> {
    fn add_caret(self, element: &mut Element);
}

impl IntoCaret<ByValue> for usize {
    fn add_caret(self, element: &mut Element) {
        element.caret = Some(self);
        element.caret_binding = None;
    }
}

impl<F> IntoCaret<ByClosure> for F
where
    F: Fn() -> usize + 'static,
{
    fn add_caret(self, element: &mut Element) {
        bind_caret(element, self);
    }
}

impl<F> IntoCaret<ByDynamic> for Dynamic<F>
where
    F: Fn() -> usize + 'static,
{
    fn add_caret(self, element: &mut Element) {
        let Dynamic(read) = self;
        bind_caret(element, read);
    }
}

fn bind_caret(element: &mut Element, read: impl Fn() -> usize + 'static) {
    element.caret_binding = Some(Box::new(move || Some(read())));
}

/// A fixed selection, a `'static` closure, or a [`Dynamic`] one, for [`Element::selection`].
///
/// The marker is inferred.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a selection",
    label = "expected a `(usize, usize)`, a `'static` closure, or `Dynamic`",
    note = "a closure is read again when a signal it reads changes, and must be `'static`"
)]
pub trait IntoSelection<Marker> {
    fn add_selection(self, element: &mut Element);
}

impl IntoSelection<ByValue> for (usize, usize) {
    fn add_selection(self, element: &mut Element) {
        element.selection = Some(self);
        element.selection_binding = None;
    }
}

impl<F> IntoSelection<ByClosure> for F
where
    F: Fn() -> (usize, usize) + 'static,
{
    fn add_selection(self, element: &mut Element) {
        bind_selection(element, self);
    }
}

impl<F> IntoSelection<ByDynamic> for Dynamic<F>
where
    F: Fn() -> (usize, usize) + 'static,
{
    fn add_selection(self, element: &mut Element) {
        let Dynamic(read) = self;
        bind_selection(element, read);
    }
}

fn bind_selection(element: &mut Element, read: impl Fn() -> (usize, usize) + 'static) {
    element.selection_binding = Some(Box::new(move || Some(read())));
}

/// Identity of one `#[slot]` field. The component stores the marker, not the child, so it stays
/// [`Copy`](Copy).
pub struct Slot<C, T> {
    pub(crate) index: u16,
    _marker: PhantomData<fn() -> (C, T)>,
}

impl<C, T> Copy for Slot<C, T> {}

impl<C, T> Clone for Slot<C, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<C, T> fmt::Debug for Slot<C, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Slot").field("index", &self.index).finish()
    }
}

impl<C, T> Slot<C, T> {
    #[must_use]
    pub const fn new(index: u16) -> Self {
        Self {
            index,
            _marker: PhantomData,
        }
    }
}

/// Set on the root a component sets up. A slot walk does not enter a nested component root.
const COMPONENT_SLOT_OWNER: u32 = 1;

/// Where keyboard focus may move inside an element.
///
/// Without a scope, Tab visits every focusable node. [`Trap`](Self::Trap) keeps Tab inside a
/// modal. [`Vertical`](Self::Vertical) and [`Horizontal`](Self::Horizontal) are the roving
/// tabindex used by Select, Menu, Tabs, and Tree: arrow keys move inside the scope, Tab stops
/// on the active item once, and closing the scope returns focus to the node that had it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusScope {
    /// Tab and Shift+Tab cycle through this element and do not leave it.
    ///
    /// The last visible trap in tree order is the active one, so a trap nested inside another
    /// keeps Tab in the inner trap. A trap hidden with `display: none` or `show(false)` is not
    /// active. When focus is outside the active trap, the next Tab enters it.
    Trap,
    /// Up and Down move among the focusable descendants. Left and Right reach the focused node.
    ///
    /// Only the active descendant is in the tab order: the focused one, else the last one that
    /// had focus, else the first. When this scope becomes visible and some other node is focused,
    /// focus moves to that descendant and that other node is remembered. Hiding or disposing the
    /// scope gives focus back, unless focus has already left. A scope mounted while nothing is
    /// focused does not take it.
    Vertical,
    /// Left and Right move among the focusable descendants. Up and Down reach the focused node.
    ///
    /// A focused input keeps Left and Right for its caret. Tab order and returning focus match
    /// [`Vertical`](Self::Vertical).
    Horizontal,
}

/// A node description: a container (`div`), a text leaf, or a slot hole, with classes, style and
/// handlers.
pub struct Element {
    pub(crate) content: ElementContent,
    pub(crate) key: Option<String>,
    pub(crate) classes: Vec<ClassName>,
    pub(crate) class_binding: Option<ClassBinding>,
    pub(crate) style: StyleRefinement,
    pub(crate) style_binding: Option<StyleBinding>,
    /// Sheet for this element only. Children do not inherit it.
    pub(crate) stylesheet: Option<Arc<Stylesheet>>,
    pub(crate) on_click: Option<ClickHandler>,
    pub(crate) on_hover: Option<HoverHandler>,
    pub(crate) focusable: bool,
    /// Keyboard scope. `None` leaves this element in the flat tab order.
    pub(crate) focus_scope: Option<FocusScope>,
    pub(crate) on_key: Option<KeyHandler>,
    pub(crate) on_text: Option<TextHandler>,
    pub(crate) on_ime: Option<ImeHandler>,
    pub(crate) on_focus: Option<FocusHandler>,
    pub(crate) on_pointer: Option<PointerHandler>,
    /// Primary press that landed outside this element. Runs after that press's click.
    pub(crate) on_dismiss: Option<ClickHandler>,
    /// Fixed disabled flag. A closure or [`Dynamic`] value passed to [`disabled`](Self::disabled)
    /// overwrites this after mount.
    pub(crate) disabled: bool,
    pub(crate) disabled_when: Option<DisabledBinding>,
    pub(crate) caret: Option<usize>,
    pub(crate) caret_binding: Option<CaretBinding>,
    pub(crate) selection: Option<(usize, usize)>,
    pub(crate) selection_binding: Option<SelectionBinding>,
    pub(crate) children: Vec<Element>,
    /// Non-zero on a component root. Nested slot walks stop at a different owner.
    pub(crate) slot_owner: u32,
    /// The built tree contains slot holes, so unnamed children fill the first slot.
    pub(crate) accepts_slots: bool,
    /// Hooks from the component that set up this element. Mount moves them onto the runtime.
    pub(crate) lifecycle: Option<crate::lifecycle::Lifecycle>,
    /// Painted and hit above the tree, outside ancestor overflow, and out of parent flow.
    pub(crate) overlay: bool,
    /// Fixed top-left for [`Element::overlay`]. A binding overwrites this after mount.
    pub(crate) place: Option<Point>,
    pub(crate) place_binding: Option<PlaceBinding>,
}

/// A container element.
pub fn div() -> Element {
    Element::new(ElementContent::Container)
}

/// A text leaf. A string never changes. A closure, or a [`Dynamic`] closure (`:value` in
/// `element!`), is recomputed when a signal it reads changes. The closure may return a string, or
/// a [`Signal`] or [`Reactive`] string, which is read without calling
/// [`Signal::get`](crate::Signal::get).
pub fn text<M>(content: impl IntoText<M>) -> Element {
    content.into_text()
}

/// A single-line text field. Click to place the caret and type. `value = "hello"` stays as
/// written. `:value = name` follows a [`Signal`](crate::Signal) or [`Reactive`](crate::Reactive)
/// string and writes edits back.
#[must_use]
pub fn input() -> Element {
    let mut element = Element::new(ElementContent::Input(InputSpec::empty()));
    element.focusable = true;
    element
}

/// An image leaf. `source` is pixels ([`ImageClip`], [`ImagePixels`](crate::ImagePixels)) or a
/// locator string. [`asset_path!`](crate::asset_path) turns a path relative to the calling crate
/// into that locator. A path is read from disk. `http://` and `https://` are fetched. In the
/// browser any other string is a URL on the page, such as `assets/photo.png`. A GIF with more
/// than one frame plays. A supported SVG is kept as paths and drawn at this element's size; an
/// SVG that uses filters, masks, text, or other unsupported features is rasterized once.
/// Give the element a width and height; the box does not yet size itself from the
/// bitmap. [`Element::fit`] chooses how the bitmap fills that box.
#[must_use]
pub fn image(source: impl Into<ImageSource>) -> Element {
    Element::new(ElementContent::Image {
        source: source.into(),
        fit: ObjectFit::Fill,
    })
}

/// A leaf that redraws from `draw` while that callback returns [`CanvasTick::Continue`].
///
/// Coordinates in the callback are local to the content box. [`CanvasTick::Rest`] keeps the last
/// picture and stops requesting frames. A hidden node, a node with `display: none`, or one scrolled
/// out of view does not run, and the gap is not added to the next [`CanvasFrame::dt`].
#[must_use]
pub fn canvas(draw: impl Fn(&mut Canvas, &CanvasFrame) -> CanvasTick + 'static) -> Element {
    Element::new(ElementContent::Canvas(Box::new(draw)))
}

/// A video leaf. `source` supplies pictures and the audio track list. The node advances its
/// clock only while the source is playing and the leaf is visible.
///
/// Give the element a width and height. The box does not size itself from the picture.
/// [`Element::fit`] chooses how the picture fills that box.
#[must_use]
pub fn video(source: crate::VideoSource) -> Element {
    Element::new(ElementContent::Video {
        source,
        fit: ObjectFit::Fill,
    })
}

/// PCM already at the bus rate, or a live playback ring.
pub(crate) enum SoundSource {
    Clip(SoundClip),
    Playback(SoundPlayback),
}

/// A sound with no box. It plays while the node is mounted and stops when the node is disposed.
/// [`show`](crate::show) hides the node and leaves the sound running.
///
/// `volume` is linear gain from `0` to `1`. `playing` pauses without rewinding. `repeat` loops
/// the clip. Each accepts a value or a [`Reactive`](crate::Reactive) handle.
///
/// # Panics
/// Panics when [`crate::Application::new`] has not run on this thread. The props are signals.
#[must_use]
pub fn sound(clip: SoundClip) -> Element {
    sound_element(SoundSource::Clip(clip))
}

/// A live stream with no box. The node pulls `stream` while it is mounted and stops when the
/// node is disposed. [`show`](crate::show) hides the node and leaves the stream running.
///
/// `stream` is interleaved stereo `f32` at the bus rate. `repeat` has no effect. Pausing stops
/// pulls. Writes during the pause still enter the ring, and a full ring drops the oldest frames.
///
/// # Panics
/// Panics when [`crate::Application::new`] has not run on this thread. The props are signals.
#[must_use]
pub fn sound_playback(stream: SoundPlayback) -> Element {
    sound_element(SoundSource::Playback(stream))
}

fn sound_element(source: SoundSource) -> Element {
    Element::new(ElementContent::Sound {
        source,
        volume: Reactive::placeholder(1.0),
        playing: Reactive::placeholder(true),
        repeat: Reactive::placeholder(false),
    })
}

/// A hole where a `#[slot]` field is placed. `slot(self.body)` reads that field. The parent
/// replaces the hole; an unfilled hole is omitted at mount.
#[must_use]
pub fn slot<C, T>(slot: Slot<C, T>) -> Element {
    Element::new(ElementContent::Slot { index: slot.index })
}

/// Splices `children` into the parent. The fragment itself is not a layout node.
/// Each item implements [`IntoElement`].
#[must_use]
pub fn fragment<I>(children: I) -> Element
where
    I: IntoIterator,
    I::Item: IntoElement,
{
    Element::new(ElementContent::Fragment(
        children
            .into_iter()
            .map(IntoElement::into_element)
            .collect(),
    ))
}

/// Mounts `view` once. When `when` is false the nodes stay, with their signals and bindings, but
/// layout treats them as [`Display::None`](cappy_style::Display::None).
///
/// `when` is the only value this node tracks. Pass a [`Signal`](crate::Signal) or
/// [`Reactive`](crate::Reactive) bool and it is read for you, or a `'static` closure for a larger
/// expression. `view` runs outside that tracking, so signals it reads subscribe on their own
/// bindings. Hiding does not dispose anything. A parent [`when`], [`if_else`], [`select`], or
/// [`for_each`] that drops this `show` disposes it, hidden or not. Keep [`slot`] out of `view`:
/// slots are filled before mount.
#[must_use]
pub fn show<Marker, When, View, Node>(when: When, view: View) -> Element
where
    When: IntoWatch<bool, Marker>,
    View: Fn() -> Node + 'static,
    Node: IntoElement,
{
    Element::new(ElementContent::Flow(crate::ui::flow::show_spec(
        when.into_watch(),
        move || view().into_element(),
    )))
}

/// Mounts `view` while `when` is true and disposes it when `when` is false.
///
/// This is [`if_else`] with an empty else. `when` is a bool [`Signal`](crate::Signal),
/// [`Reactive`](crate::Reactive), or a `'static` closure. `view` runs outside that tracking.
/// Coming back to true mounts `view` again. Keep [`slot`] out of `view`: slots are filled before mount.
#[must_use]
pub fn when<Marker, When, View, Node>(when: When, view: View) -> Element
where
    When: IntoWatch<bool, Marker>,
    View: Fn() -> Node + 'static,
    Node: IntoElement,
{
    if_else(when, view, || fragment(Vec::<Element>::new()))
}

/// Keeps the branch `when` selects and disposes the other one, including every nested [`show`],
/// [`when`], [`select`], and [`for_each`]. Coming back mounts that branch again.
///
/// `when` is the only value this node tracks. Pass a [`Signal`](crate::Signal) or
/// [`Reactive`](crate::Reactive) bool, or a `'static` closure. Both builders run outside that
/// tracking. Keep [`slot`] out of either branch: slots are filled before mount.
#[must_use]
pub fn if_else<Marker, When, Then, ThenNode, Else, ElseNode>(
    when: When,
    then_branch: Then,
    else_branch: Else,
) -> Element
where
    When: IntoWatch<bool, Marker>,
    Then: Fn() -> ThenNode + 'static,
    ThenNode: IntoElement,
    Else: Fn() -> ElseNode + 'static,
    ElseNode: IntoElement,
{
    Element::new(ElementContent::Flow(crate::ui::flow::branch_spec(
        when.into_watch(),
        move || then_branch().into_element(),
        move || else_branch().into_element(),
    )))
}

/// Mounts the branch for the current key and disposes it when the key changes.
///
/// `read` is the only value this node tracks. Pass a [`Signal`](crate::Signal) or
/// [`Reactive`](crate::Reactive) whose value is [`Clone`] and [`PartialEq`], or a `'static`
/// closure that returns one. The key is compared by `==`. An equal key keeps the mounted branch.
/// `view` receives that key and runs outside the tracking, so a signal it reads does not select
/// again. Keep [`slot`] out of `view`: slots are filled before mount.
#[must_use]
pub fn select<T, Marker, Read, View, Node>(read: Read, view: View) -> Element
where
    T: Clone + PartialEq + 'static,
    Read: IntoWatch<T, Marker>,
    View: Fn(T) -> Node + 'static,
    Node: IntoElement,
{
    Element::new(ElementContent::Flow(crate::ui::flow::select_spec(
        read.into_watch(),
        move |key| view(key).into_element(),
    )))
}

/// Repeats `view` for each item `read` visits. Rows with the same key are kept: their node and
/// the signal passed to `view` stay, and the signal updates only when the item is not equal.
/// A missing key is disposed, including anything nested in that row.
///
/// `read` must visit items while it still holds them, usually from [`Signal::with`](crate::Signal::with).
/// `key_of` borrows the key from the item. A duplicate key panics. Keep [`slot`] out of `view`:
/// slots are filled before mount.
///
/// # Panics
/// Panics when two items in one pass share a key.
#[must_use]
pub fn for_each<T, K, View, Node>(
    read: impl Fn(&mut dyn FnMut(&T)) + 'static,
    key_of: impl for<'a> Fn(&'a T) -> &'a K + 'static,
    view: View,
) -> Element
where
    T: Clone + PartialEq + 'static,
    K: ToOwned + Eq + std::hash::Hash + ?Sized + 'static,
    K::Owned: Clone + Eq + std::hash::Hash + std::borrow::Borrow<K> + 'static,
    View: Fn(crate::Signal<T>) -> Node + 'static,
    Node: IntoElement,
{
    Element::new(ElementContent::Flow(crate::ui::flow::repeat_spec(
        read,
        key_of,
        move |item| view(item).into_element(),
    )))
}

/// Mounts the rows that intersect the scrollport named `scroller`, plus `buffer` rows on each side.
///
/// Table rows, Select options, and Tree rows share this window. [`for_each`] still mounts every
/// item. A long list of uniform rows uses this instead.
///
/// `count` is the number of rows. It runs again when a signal it reads changes. `extent` is the
/// height of every row, in logical pixels. The list lays out `count * extent` tall, so the scroll
/// range matches a list that mounted every row. `view` runs when an index enters the window, and
/// not again while that index stays. Read signals inside `view` to refresh a row that stays.
///
/// `scroller` is a key. This element is that node's only child. The node is a column with no gap,
/// padding, or border. Scroll offset `0` is the top of row `0`. The window reads
/// [`Context::scroll_offset`](crate::Context::scroll_offset) and
/// [`Context::node_rect`](crate::Context::node_rect). Before that node has a rect, no row is
/// mounted and a spacer holds the full height. Border and padding are not subtracted from the
/// rect. A non-positive `extent` mounts no rows and adds no height.
///
/// Each row sits in a slot of height `extent` that does not shrink. A row binding can run in the
/// same turn the index leaves the window, so `view` should tolerate a missing item.
#[must_use]
pub fn list_window<View, Node>(
    scroller: impl Into<String>,
    count: impl Fn() -> usize + 'static,
    extent: f32,
    buffer: usize,
    view: View,
) -> Element
where
    View: Fn(usize) -> Node + 'static,
    Node: IntoElement,
{
    Element::new(ElementContent::Flow(crate::ui::flow::window_spec(
        scroller.into(),
        count,
        extent,
        buffer,
        move |index| view(index).into_element(),
    )))
}

impl Element {
    pub(crate) fn new(content: ElementContent) -> Self {
        Self {
            content,
            key: None,
            classes: Vec::new(),
            class_binding: None,
            style: StyleRefinement::default(),
            style_binding: None,
            stylesheet: None,
            on_click: None,
            on_hover: None,
            focusable: false,
            focus_scope: None,
            on_key: None,
            on_text: None,
            on_ime: None,
            on_focus: None,
            on_pointer: None,
            on_dismiss: None,
            disabled: false,
            disabled_when: None,
            caret: None,
            caret_binding: None,
            selection: None,
            selection_binding: None,
            children: Vec::new(),
            slot_owner: 0,
            accepts_slots: false,
            lifecycle: None,
            overlay: false,
            place: None,
            place_binding: None,
        }
    }

    pub fn is_text(&self) -> bool {
        matches!(
            self.content,
            ElementContent::StaticText(_) | ElementContent::DynamicText(_)
        )
    }

    /// How the bitmap fills the box. Only image elements use this.
    ///
    /// # Panics
    /// Panics when the element is not an image.
    #[must_use]
    pub fn fit(mut self, fit: ObjectFit) -> Self {
        let slot = match &mut self.content {
            ElementContent::Image { fit: slot, .. } | ElementContent::Video { fit: slot, .. } => {
                slot
            }
            _ => panic!("fit() is only for image and video elements"),
        };
        *slot = fit;
        self
    }

    /// Linear gain for a [`sound`] element, from `0` to `1`. A plain number or a reactive handle.
    ///
    /// # Panics
    /// Panics when the element is not a sound.
    #[must_use]
    pub fn volume<Value, Marker>(mut self, value: Value) -> Self
    where
        Value: IntoGain<Marker>,
    {
        self.write_sound_prop(|volume, _, _| value.apply_gain(volume));
        self
    }

    /// `false` pauses a [`sound`] element and leaves the cursor in place.
    ///
    /// # Panics
    /// Panics when the element is not a sound.
    #[must_use]
    pub fn playing<Value, Marker>(mut self, value: Value) -> Self
    where
        Value: PropInput<bool, Marker>,
    {
        self.write_sound_prop(|_, playing, _| value.apply(playing));
        self
    }

    /// Loops a [`sound`] element when the clip reaches the end.
    ///
    /// # Panics
    /// Panics when the element is not a sound.
    #[must_use]
    pub fn repeat<Value, Marker>(mut self, value: Value) -> Self
    where
        Value: PropInput<bool, Marker>,
    {
        self.write_sound_prop(|_, _, repeat| value.apply(repeat));
        self
    }

    fn write_sound_prop(
        &mut self,
        write: impl FnOnce(&mut Reactive<f32>, &mut Reactive<bool>, &mut Reactive<bool>),
    ) {
        let ElementContent::Sound {
            volume,
            playing,
            repeat,
            ..
        } = &mut self.content
        else {
            panic!("volume(), playing(), and repeat() are only for sound elements");
        };
        let previous_volume = *volume;
        let previous_playing = *playing;
        let previous_repeat = *repeat;
        write(volume, playing, repeat);
        if previous_volume != *volume {
            RetirePlaceholder::dispose_if_placeholder(previous_volume);
        }
        if previous_playing != *playing {
            RetirePlaceholder::dispose_if_placeholder(previous_playing);
        }
        if previous_repeat != *repeat {
            RetirePlaceholder::dispose_if_placeholder(previous_repeat);
        }
    }

    /// Adds classes from a space-separated list, e.g. `"btn btn-primary"`, or a single typed
    /// class from `#[derive(ClassName)]`. A closure or [`Dynamic`] value is recomputed whenever a
    /// signal it reads changes; dynamic classes apply after static ones.
    #[must_use]
    pub fn class<M>(mut self, classes: impl IntoClasses<M>) -> Self {
        classes.add_to(&mut self);
        self
    }

    /// Inline style, layered over the classes. A closure or [`Dynamic`] value is recomputed
    /// whenever a signal it reads changes and layers over the fixed inline style.
    #[must_use]
    pub fn style<M>(mut self, style: impl IntoStyle<M>) -> Self {
        style.add_to(&mut self);
        self
    }

    /// Stylesheet for this element only. Class names it defines win over the theme on this
    /// element; child elements keep resolving against the theme.
    #[must_use]
    pub fn stylesheet(mut self, stylesheet: Arc<Stylesheet>) -> Self {
        self.stylesheet = Some(stylesheet);
        self
    }

    #[must_use]
    pub fn on_click(mut self, handler: impl FnMut(&ClickEvent) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    /// Called with `true` when the pointer enters this element and `false` when it leaves.
    #[must_use]
    pub fn on_hover(mut self, handler: impl FnMut(bool) + 'static) -> Self {
        self.on_hover = Some(Box::new(handler));
        self
    }

    /// Lets this element take keyboard focus. An [`input`] is focusable without this call.
    #[must_use]
    pub fn focusable(mut self) -> Self {
        self.focusable = true;
        self
    }

    /// Keeps Tab inside this element, or moves arrow keys among its descendants.
    ///
    /// See [`FocusScope`]. A modal uses [`FocusScope::Trap`]. Select, Menu, Tabs, and Tree use
    /// [`FocusScope::Vertical`] or [`FocusScope::Horizontal`].
    #[must_use]
    pub fn focus_scope(mut self, scope: FocusScope) -> Self {
        self.focus_scope = Some(scope);
        self
    }

    /// Paints and hits this element above the tree, outside ancestor overflow.
    ///
    /// The element leaves its parent's flex or grid, so the parent does not grow to fit it.
    /// Automatic width and height shrink to the content. A percentage resolves against the
    /// viewport. [`place`](Self::place) sets the top-left in viewport pixels; the default is the
    /// origin. A wheel over the element does not scroll the page underneath. A later overlay
    /// paints and hits above an earlier one, and a nested overlay paints above the one it sits in.
    #[must_use]
    pub fn overlay(mut self) -> Self {
        self.overlay = true;
        self
    }

    /// Top-left of an [`overlay`](Self::overlay), in viewport logical pixels.
    ///
    /// A [`Point`](cappy_layout::Point) stays where it is. A closure or [`Dynamic`] point is read
    /// again when a signal it reads changes, and when a geometry key it reads changes. On an
    /// element that is not an overlay, the point is kept and not used.
    #[must_use]
    pub fn place<M>(mut self, at: impl IntoPlace<M>) -> Self {
        at.apply_place(&mut self);
        self
    }

    /// Key press or release while this element is focused. The clipboard is the one installed
    /// on the [`Ui`](crate::Ui).
    #[must_use]
    pub fn on_key(mut self, handler: impl FnMut(&KeyEvent, &mut dyn Clipboard) + 'static) -> Self {
        self.focusable = true;
        self.on_key = Some(Box::new(handler));
        self
    }

    /// Committed text while this element is focused. Shortcuts arrive through [`on_key`](Self::on_key).
    #[must_use]
    pub fn on_text(mut self, handler: impl FnMut(&str) + 'static) -> Self {
        self.focusable = true;
        self.on_text = Some(Box::new(handler));
        self
    }

    /// IME composition while this element is focused.
    #[must_use]
    pub fn on_ime(mut self, handler: impl FnMut(&ImeEvent) + 'static) -> Self {
        self.focusable = true;
        self.on_ime = Some(Box::new(handler));
        self
    }

    /// Called with `true` when this element gains focus and `false` when it loses it.
    #[must_use]
    pub fn on_focus(mut self, handler: impl FnMut(bool) + 'static) -> Self {
        self.on_focus = Some(Box::new(handler));
        self
    }

    /// Pointer down, move and up while this element is the pointer target. `text_index` is set
    /// when the pointer is over a text leaf.
    ///
    /// The primary button also focuses this element. The secondary and middle buttons are
    /// delivered here and do not focus, blur, or click. A context menu reads
    /// [`PointerButton::Secondary`](crate::PointerButton::Secondary) on
    /// [`PointerPhase::Down`](crate::PointerPhase::Down).
    #[must_use]
    pub fn on_pointer(mut self, handler: impl FnMut(&PointerEvent) + 'static) -> Self {
        self.focusable = true;
        self.on_pointer = Some(Box::new(handler));
        self
    }

    /// Called after a primary press that landed outside this element, once that press's click
    /// has run.
    ///
    /// Closing a menu here does not drop the item that was pressed. A press that starts inside
    /// this element, including on a nested overlay, does not dismiss it. A menu opened by the
    /// same click is not dismissed, because it was not mounted when the press began.
    #[must_use]
    pub fn on_dismiss(mut self, handler: impl FnMut(&ClickEvent) + 'static) -> Self {
        self.on_dismiss = Some(Box::new(handler));
        self
    }

    /// Caret byte index drawn on a text leaf. A closure or [`Dynamic`] index is read again when its
    /// signals change.
    #[must_use]
    pub fn caret<M>(mut self, index: impl IntoCaret<M>) -> Self {
        index.add_caret(&mut self);
        self
    }

    /// Selection byte range drawn on a text leaf. A closure or [`Dynamic`] range is read again when
    /// its signals change.
    #[must_use]
    pub fn selection<M>(mut self, range: impl IntoSelection<M>) -> Self {
        range.add_selection(&mut self);
        self
    }

    /// Replaces the input's value. A string is static. A closure or [`Dynamic`] value (`:value` in
    /// `element!`) is read again when it changes. A [`Signal`] or [`Reactive`] string returned from
    /// that closure is written on each edit.
    ///
    /// # Panics
    /// Panics when the element is not an input.
    #[must_use]
    pub fn value<M>(mut self, value: impl IntoInputValue<M>) -> Self {
        self.input_spec().value = value.into_input_value();
        self
    }

    /// Text shown while the input is empty and not composing.
    ///
    /// # Panics
    /// Panics when the element is not an input.
    #[must_use]
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        self.input_spec().placeholder = text.into();
        self
    }

    /// Called with the new value after an edit.
    ///
    /// # Panics
    /// Panics when the element is not an input.
    #[must_use]
    pub fn on_input(mut self, handler: impl FnMut(&str) + 'static) -> Self {
        self.input_spec().on_input = Some(Box::new(handler));
        self
    }

    /// Keeps newlines when `on` is set. Enter inserts a line instead of submitting, and Up and
    /// Down move the caret.
    ///
    /// # Panics
    /// Panics when the element is not an input.
    #[must_use]
    pub fn multiline(mut self, on: bool) -> Self {
        self.input_spec().multiline = on;
        self
    }

    /// Draws each committed grapheme as `•` when `on` is set. The value, copy and paste stay the
    /// real text. A preedit stays visible until it commits.
    ///
    /// # Panics
    /// Panics when the element is not an input.
    #[must_use]
    pub fn mask(mut self, on: bool) -> Self {
        self.input_spec().mask = on;
        self
    }

    /// Called with the value when Enter is pressed on a single-line input. Enter does not insert
    /// a newline there. A multiline input inserts a newline and does not submit.
    ///
    /// # Panics
    /// Panics when the element is not an input.
    #[must_use]
    pub fn on_submit(mut self, handler: impl FnMut(&str) + 'static) -> Self {
        self.input_spec().on_submit = Some(Box::new(handler));
        self
    }

    /// A disabled node does not hover, press, focus, or show the pointer cursor. An input also
    /// does not edit. A closure or [`Dynamic`](crate::Dynamic) flag is read again when a signal it
    /// reads changes.
    #[must_use]
    pub fn disabled<M>(mut self, disabled: impl IntoDisabled<M>) -> Self {
        disabled.apply_disabled(&mut self);
        self
    }

    fn input_spec(&mut self) -> &mut InputSpec {
        let ElementContent::Input(spec) = &mut self.content else {
            panic!("this method is only for input elements");
        };
        spec
    }

    /// Identifier for lookups such as [`crate::Ui::find_by_key`].
    #[must_use]
    pub fn key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// Appends a child.
    ///
    /// # Panics
    /// Text elements are leaves; adding a child to one panics.
    #[must_use]
    pub fn child(mut self, child: impl IntoElement) -> Self {
        assert!(!self.is_text(), "text elements cannot have children");
        assert!(
            !matches!(
                self.content,
                ElementContent::Image { .. }
                    | ElementContent::Input(_)
                    | ElementContent::Canvas(_)
                    | ElementContent::Video { .. }
                    | ElementContent::Sound { .. }
            ),
            "image, input, canvas, video, and sound elements cannot have children"
        );
        self.children.push(child.into_element());
        self
    }

    #[must_use]
    pub fn children<I>(self, children: I) -> Self
    where
        I: IntoIterator,
        I::Item: IntoElement,
    {
        children
            .into_iter()
            .fold(self, |element, child| element.child(child))
    }

    /// Remembers that this component's setup left slot holes. Later unnamed children then fill the
    /// first slot instead of appending to the root.
    #[doc(hidden)]
    #[must_use]
    pub fn prepare_slots(mut self) -> Self {
        if self.slot_owner != 0 && self.has_owned_slot() {
            self.accepts_slots = true;
        }
        self
    }

    /// Replaces the hole for `slot` with `child`. A later fill of the same slot is dropped.
    /// The walk does not enter a nested component.
    #[must_use]
    pub fn fill_slot<C, T>(self, slot: Slot<C, T>, child: impl IntoElement) -> Self {
        self.fill_index(slot.index, child.into_element())
    }

    /// Appends `child`, or fills the first slot when [`prepare_slots`](Self::prepare_slots) found
    /// holes. Further unnamed children are dropped once a component accepts slots.
    #[doc(hidden)]
    #[must_use]
    pub fn place_child(self, child: impl IntoElement) -> Self {
        let child = child.into_element();
        if self.accepts_slots {
            self.fill_index(0, child)
        } else {
            self.child(child)
        }
    }

    /// [`place_child`](Self::place_child) for every element `children` yields.
    #[doc(hidden)]
    #[must_use]
    pub fn place_children<I>(self, children: I) -> Self
    where
        I: IntoIterator,
        I::Item: IntoElement,
    {
        children
            .into_iter()
            .fold(self, |element, child| element.place_child(child))
    }

    fn fill_index(mut self, index: u16, child: Element) -> Self {
        let accepts_slots = self.accepts_slots;
        let slot_owner = self.slot_owner;
        let mut incoming = Some(child);
        let replaced_self = self.replace_slot(index, &mut incoming, true);
        if replaced_self {
            self.accepts_slots = accepts_slots;
            if self.slot_owner == 0 {
                self.slot_owner = slot_owner;
            }
        }
        self
    }

    /// Returns whether this element itself was the matching hole and was replaced.
    fn replace_slot(&mut self, index: u16, incoming: &mut Option<Element>, is_root: bool) -> bool {
        if incoming.is_none() || (!is_root && self.slot_owner != 0) {
            return false;
        }
        if let ElementContent::Slot { index: slot_index } = self.content
            && slot_index == index
            && let Some(child) = incoming.take()
        {
            *self = child;
            return true;
        }
        for child in &mut self.children {
            if incoming.is_none() {
                break;
            }
            child.replace_slot(index, incoming, false);
        }
        false
    }

    fn has_owned_slot(&self) -> bool {
        self.finds_owned_slot(true)
    }

    fn finds_owned_slot(&self, is_root: bool) -> bool {
        if !is_root && self.slot_owner != 0 {
            return false;
        }
        if matches!(self.content, ElementContent::Slot { .. }) {
            return true;
        }
        self.children
            .iter()
            .any(|child| child.finds_owned_slot(false))
    }
}

impl fmt::Debug for Element {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match &self.content {
            ElementContent::Container => "div".to_owned(),
            ElementContent::StaticText(text) => format!("text({text:?})"),
            ElementContent::DynamicText(_) => "text(<dynamic>)".to_owned(),
            ElementContent::Image { .. } => "image".to_owned(),
            ElementContent::Canvas(_) => "canvas".to_owned(),
            ElementContent::Video { .. } => "video".to_owned(),
            ElementContent::Sound { .. } => "sound".to_owned(),
            ElementContent::Slot { index } => format!("slot({index})"),
            ElementContent::Fragment(children) => format!("fragment({})", children.len()),
            ElementContent::Flow(_) => "flow".to_owned(),
            ElementContent::Input(_) => "input".to_owned(),
        };
        f.debug_struct("Element")
            .field("kind", &kind)
            .field("key", &self.key)
            .field("classes", &self.classes)
            .field("children", &self.children)
            .finish_non_exhaustive()
    }
}

/// A reusable piece of UI. [`setup`](Component::setup) builds its [`Element`] once, when a parent
/// places the component. Later frames update signals and leave that tree in place.
///
/// [`stylesheet`](Component::stylesheet) is stamped onto every node `setup` returns that does not
/// already carry a sheet. It is not registered on the theme. A class the sheet does not define
/// still resolves against the theme. `None` is not stamped.
pub trait Component: Clone {
    /// Builds this component's tree once.
    fn setup(&self) -> Element;

    fn stylesheet() -> Option<Arc<Stylesheet>> {
        None
    }
}

/// What a parent accepts: an [`Element`], a [`Component`], or an `element!` builder.
///
/// [`Element`] is the node stored in the tree, and the value [`Component::setup`] returns.
/// `child`, [`fragment`], [`show`], [`if_else`], [`for_each`] and [`list_window`] take this trait
/// and call [`into_element`](IntoElement::into_element) once. `impl<C: Component> From<C> for
/// Element` would overlap `impl<T> From<T> for T`, so the conversion lives here. The blanket for
/// every [`Component`] runs `setup`, installs hooks, stamps the stylesheet, and marks that root so
/// a slot walk stops there. Implementing [`Component`] is enough.
///
/// [`Element`] returns itself. The `element!` builders for [`div`], [`text`], [`image`] and
/// [`input`] call those functions and leave `slot_owner` at 0, so a parent can still see slot
/// holes nested inside.
pub trait IntoElement {
    fn into_element(self) -> Element;
}

impl IntoElement for Element {
    fn into_element(self) -> Element {
        self
    }
}

impl<C: Component + 'static> IntoElement for C {
    fn into_element(self) -> Element {
        crate::Context::current().with(&self, || {
            let guard = crate::reactive::runtime().begin_hooks();
            let mut element = self.setup();
            if let Some(mut hooks) = guard.finish() {
                hooks.inner = element.lifecycle.take().map(Box::new);
                element.lifecycle = Some(hooks);
            }
            element.slot_owner = COMPONENT_SLOT_OWNER;
            if let Some(sheet) = C::stylesheet() {
                stamp_stylesheet(&mut element, &sheet);
            }
            element
        })
    }
}

/// `element!` `div` builder. [`IntoElement`] calls [`div`] and leaves `slot_owner` at 0, so a
/// parent component can still see slot holes nested inside.
#[doc(hidden)]
pub struct DivBuilder {
    on_click: Option<ClickHandler>,
    on_hover: Option<HoverHandler>,
    on_dismiss: Option<ClickHandler>,
    stylesheet: Option<Arc<Stylesheet>>,
    disabled: Option<Box<dyn FnOnce(&mut Element)>>,
    overlay: bool,
    place: Option<Box<dyn FnOnce(&mut Element)>>,
    focus_scope: Option<FocusScope>,
}

impl DivBuilder {
    #[must_use]
    pub fn open() -> Self {
        Self {
            on_click: None,
            on_hover: None,
            on_dismiss: None,
            stylesheet: None,
            disabled: None,
            overlay: false,
            place: None,
            focus_scope: None,
        }
    }

    /// Same scope as [`Element::focus_scope`].
    #[must_use]
    pub fn focus_scope(mut self, scope: FocusScope) -> Self {
        self.focus_scope = Some(scope);
        self
    }

    #[must_use]
    pub fn on_click(mut self, handler: impl FnMut(&ClickEvent) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    #[must_use]
    pub fn on_dismiss(mut self, handler: impl FnMut(&ClickEvent) + 'static) -> Self {
        self.on_dismiss = Some(Box::new(handler));
        self
    }

    #[must_use]
    pub fn on_hover(mut self, handler: impl FnMut(bool) + 'static) -> Self {
        self.on_hover = Some(Box::new(handler));
        self
    }

    #[must_use]
    pub fn stylesheet(mut self, stylesheet: Arc<Stylesheet>) -> Self {
        self.stylesheet = Some(stylesheet);
        self
    }

    #[must_use]
    pub fn disabled<M>(mut self, disabled: impl IntoDisabled<M> + 'static) -> Self {
        self.disabled = Some(Box::new(move |element| disabled.apply_disabled(element)));
        self
    }

    #[must_use]
    pub fn overlay(mut self) -> Self {
        self.overlay = true;
        self
    }

    #[must_use]
    pub fn place<M>(mut self, at: impl IntoPlace<M> + 'static) -> Self {
        self.place = Some(Box::new(move |element| at.apply_place(element)));
        self
    }
}

impl IntoElement for DivBuilder {
    fn into_element(self) -> Element {
        let mut element = div();
        element.on_click = self.on_click;
        element.on_hover = self.on_hover;
        element.on_dismiss = self.on_dismiss;
        element.stylesheet = self.stylesheet;
        element.overlay = self.overlay;
        element.focus_scope = self.focus_scope;
        if let Some(apply) = self.disabled {
            apply(&mut element);
        }
        if let Some(apply) = self.place {
            apply(&mut element);
        }
        element
    }
}

/// `element!` `text` builder. [`open`](TextBuilder::open) has no content yet, so only a builder
/// that received [`content`](TextBuilder::content) implements [`IntoElement`].
#[doc(hidden)]
pub struct TextBuilder<T, M = ()> {
    content: T,
    _marker: PhantomData<fn() -> M>,
}

impl TextBuilder<()> {
    #[must_use]
    pub fn open() -> Self {
        Self {
            content: (),
            _marker: PhantomData,
        }
    }
}

impl<T, M0> TextBuilder<T, M0> {
    #[must_use]
    pub fn content<U, M>(self, content: U) -> TextBuilder<U, M>
    where
        U: IntoText<M>,
    {
        TextBuilder {
            content,
            _marker: PhantomData,
        }
    }

    /// Same setter as [`content`](Self::content). `value = "..."` is static. `:value = ...` is
    /// dynamic: a string expression, or a [`Signal`] / [`Reactive`] string.
    #[must_use]
    pub fn value<U, M>(self, value: U) -> TextBuilder<U, M>
    where
        U: IntoText<M>,
    {
        self.content(value)
    }
}

impl<T, M> IntoElement for TextBuilder<T, M>
where
    T: IntoText<M>,
{
    fn into_element(self) -> Element {
        text(self.content)
    }
}

/// `element!` `image` builder. [`open`](ImageBuilder::open) has no pixels yet, so only
/// [`ImageBuilder::content`] implements [`IntoElement`].
#[doc(hidden)]
pub struct ImageBuilder<T> {
    content: T,
    fit: ObjectFit,
}

impl ImageBuilder<()> {
    #[must_use]
    pub fn open() -> Self {
        Self {
            content: (),
            fit: ObjectFit::Fill,
        }
    }
}

impl<T> ImageBuilder<T> {
    #[must_use]
    pub fn content<U>(self, content: U) -> ImageBuilder<U> {
        ImageBuilder {
            content,
            fit: self.fit,
        }
    }

    #[must_use]
    pub fn fit(mut self, fit: ObjectFit) -> Self {
        self.fit = fit;
        self
    }
}

impl<T: Into<ImageSource>> IntoElement for ImageBuilder<T> {
    fn into_element(self) -> Element {
        image(self.content).fit(self.fit)
    }
}

/// `element!` `input` builder. [`InputBuilder::open`] starts empty; [`InputBuilder::value`]
/// replaces that.
#[doc(hidden)]
pub struct InputBuilder<T, M = ()> {
    value: T,
    placeholder: String,
    on_input: Option<InputHandler>,
    on_submit: Option<InputHandler>,
    disabled: Option<Box<dyn FnOnce(&mut Element)>>,
    multiline: bool,
    mask: bool,
    _marker: PhantomData<fn() -> M>,
}

impl InputBuilder<()> {
    #[must_use]
    pub fn open() -> Self {
        Self {
            value: (),
            placeholder: String::new(),
            on_input: None,
            on_submit: None,
            disabled: None,
            multiline: false,
            mask: false,
            _marker: PhantomData,
        }
    }
}

impl<T, M0> InputBuilder<T, M0> {
    #[must_use]
    pub fn value<U, M>(self, value: U) -> InputBuilder<U, M>
    where
        U: IntoInputValue<M>,
    {
        InputBuilder {
            value,
            placeholder: self.placeholder,
            on_input: self.on_input,
            on_submit: self.on_submit,
            disabled: self.disabled,
            multiline: self.multiline,
            mask: self.mask,
            _marker: PhantomData,
        }
    }

    #[must_use]
    pub fn multiline(mut self, on: bool) -> Self {
        self.multiline = on;
        self
    }

    #[must_use]
    pub fn mask(mut self, on: bool) -> Self {
        self.mask = on;
        self
    }

    #[must_use]
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        self.placeholder = text.into();
        self
    }

    #[must_use]
    pub fn on_input(mut self, handler: impl FnMut(&str) + 'static) -> Self {
        self.on_input = Some(Box::new(handler));
        self
    }

    #[must_use]
    pub fn on_submit(mut self, handler: impl FnMut(&str) + 'static) -> Self {
        self.on_submit = Some(Box::new(handler));
        self
    }

    #[must_use]
    pub fn disabled<M>(mut self, disabled: impl IntoDisabled<M> + 'static) -> Self {
        self.disabled = Some(Box::new(move |element| disabled.apply_disabled(element)));
        self
    }
}

impl IntoElement for InputBuilder<()> {
    fn into_element(self) -> Element {
        finish_input(self, String::new())
    }
}

impl<T> IntoElement for InputBuilder<T, ByValue>
where
    T: IntoInputValue<ByValue>,
{
    fn into_element(self) -> Element {
        valued_input(self)
    }
}

impl<T> IntoElement for InputBuilder<T, ByClosure>
where
    T: IntoInputValue<ByClosure>,
{
    fn into_element(self) -> Element {
        valued_input(self)
    }
}

impl<T> IntoElement for InputBuilder<T, ByDynamic>
where
    T: IntoInputValue<ByDynamic>,
{
    fn into_element(self) -> Element {
        valued_input(self)
    }
}

fn valued_input<T, M>(builder: InputBuilder<T, M>) -> Element
where
    T: IntoInputValue<M>,
{
    let value = builder.value.into_input_value();
    let mut element = input();
    element.input_spec().value = value;
    apply_input_fields(
        &mut element,
        builder.placeholder,
        builder.on_input,
        builder.on_submit,
        builder.disabled,
        builder.multiline,
        builder.mask,
    );
    element
}

fn finish_input(builder: InputBuilder<()>, value: String) -> Element {
    let mut element = input().value(value);
    apply_input_fields(
        &mut element,
        builder.placeholder,
        builder.on_input,
        builder.on_submit,
        builder.disabled,
        builder.multiline,
        builder.mask,
    );
    element
}

fn apply_input_fields(
    element: &mut Element,
    placeholder: String,
    on_input: Option<InputHandler>,
    on_submit: Option<InputHandler>,
    disabled: Option<Box<dyn FnOnce(&mut Element)>>,
    multiline: bool,
    mask: bool,
) {
    {
        let spec = element.input_spec();
        spec.placeholder = placeholder;
        spec.on_input = on_input;
        spec.on_submit = on_submit;
        spec.multiline = multiline;
        spec.mask = mask;
    }
    if let Some(apply) = disabled {
        apply(element);
    }
}

fn stamp_stylesheet(element: &mut Element, sheet: &Arc<Stylesheet>) {
    if element.stylesheet.is_none() {
        element.stylesheet = Some(Arc::clone(sheet));
    }
    for child in &mut element.children {
        stamp_stylesheet(child, sheet);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct Badge {
        text: &'static str,
    }

    impl Component for Badge {
        fn setup(&self) -> Element {
            text(self.text).class("badge")
        }
    }

    #[test]
    fn class_lists_accumulate() {
        let element = div().class("btn").class("btn-primary large");
        let names: Vec<&str> = element.classes.iter().map(ClassName::as_str).collect();
        assert_eq!(names, ["btn", "btn-primary", "large"]);
    }

    #[test]
    fn components_convert_into_elements() {
        crate::Application::new();
        let element = div().child(Badge { text: "new" });
        assert!(element.children[0].is_text());
        assert_eq!(element.children[0].classes[0].as_str(), "badge");
    }

    #[test]
    #[should_panic(expected = "text elements cannot have children")]
    fn text_cannot_have_children() {
        let _ = text("leaf").child(div());
    }

    fn owned(element: Element) -> Element {
        let mut element = element;
        element.slot_owner = COMPONENT_SLOT_OWNER;
        element
    }

    fn hole(index: u16) -> Element {
        slot(Slot::<(), Element>::new(index))
    }

    #[test]
    fn container_into_element_is_not_a_slot_boundary() {
        let element = DivBuilder::open().into_element();
        assert_eq!(element.slot_owner, 0);
    }

    #[test]
    fn a_slot_nested_in_divs_is_still_filled() {
        let element = owned(div().child(div().child(hole(0))))
            .prepare_slots()
            .place_child(text("body").key("body"));
        assert_eq!(element.children[0].children[0].key.as_deref(), Some("body"));
    }

    #[test]
    fn unnamed_children_append_when_the_tree_has_no_slots() {
        let element = owned(div())
            .prepare_slots()
            .place_child(text("a"))
            .place_child(text("b"));
        assert_eq!(element.children.len(), 2);
    }

    #[test]
    fn the_first_unnamed_child_fills_the_first_slot() {
        let element = owned(div().child(hole(0)).child(text("keep").key("keep")))
            .prepare_slots()
            .place_child(text("body").key("body"))
            .place_child(text("ignored").key("ignored"));
        assert_eq!(element.children.len(), 2);
        assert_eq!(element.children[0].key.as_deref(), Some("body"));
        assert_eq!(element.children[1].key.as_deref(), Some("keep"));
    }

    #[test]
    fn a_named_fill_does_not_enter_a_nested_component() {
        let nested = owned(div().child(hole(0)));
        let outer = owned(div().child(hole(0)).child(nested))
            .prepare_slots()
            .fill_slot(Slot::<(), Element>::new(0), text("outer").key("outer"));
        assert_eq!(outer.children[0].key.as_deref(), Some("outer"));
        assert!(matches!(
            outer.children[1].children[0].content,
            ElementContent::Slot { index: 0 }
        ));
    }

    #[test]
    fn replacing_a_slot_root_drops_later_unnamed_children() {
        let element = owned(hole(0))
            .prepare_slots()
            .place_child(text("only").key("only"))
            .place_child(text("extra").key("extra"));
        assert_eq!(element.key.as_deref(), Some("only"));
        assert!(element.children.is_empty());
    }
}
