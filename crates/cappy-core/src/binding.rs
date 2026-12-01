//! Values an element setter accepts either fixed, a `'static` closure, or [`Dynamic`].
//! `element!` wraps every `:field = value` and `name(:value)` in [`Dynamic`]. A bare closure takes
//! the same path. [`ByValue`](crate::ByValue), [`ByClosure`](crate::ByClosure) and
//! [`ByDynamic`](crate::ByDynamic) are inferred, so a setter keeps one name for all three.

use std::borrow::Cow;
use std::sync::Arc;

use cappy_style::{ClassName, StyleRefinement};

use crate::element::{ClassBinding, Element, ElementContent, StyleBinding};
use crate::prop::{ByClosure, ByDynamic, ByHandle, ByValue};
use crate::reactive::{Reactive, Signal};

/// A value recomputed by calling the closure again whenever a signal it read changes.
pub struct Dynamic<F>(pub F);

/// What [`Dynamic`] text and input values may return. A string is read as itself. A [`Signal`] or
/// [`Reactive`] string is read with [`Signal::get`], so the closure does not have to call it.
pub trait LiveText {
    fn read_text(&self) -> String;

    /// Writes an edit back. Strings ignore it. A [`Signal`] or [`Reactive`] string stores it.
    fn write_text(&self, value: String) {
        let _ = value;
    }
}

impl LiveText for String {
    fn read_text(&self) -> String {
        self.clone()
    }
}

impl LiveText for &str {
    fn read_text(&self) -> String {
        (*self).to_owned()
    }
}

impl LiveText for Arc<str> {
    fn read_text(&self) -> String {
        self.to_string()
    }
}

impl LiveText for Cow<'static, str> {
    fn read_text(&self) -> String {
        self.to_string()
    }
}

impl LiveText for Signal<String> {
    fn read_text(&self) -> String {
        self.get()
    }

    fn write_text(&self, value: String) {
        self.set(value);
    }
}

impl LiveText for Reactive<String> {
    fn read_text(&self) -> String {
        self.get()
    }

    fn write_text(&self, value: String) {
        self.set(value);
    }
}

/// Content for [`text`](crate::text): a string, a `'static` closure, or a [`Dynamic`] closure.
///
/// The marker is inferred. A closure is read again when a signal it reads changes. It may return
/// a string, or a [`Signal`] / [`Reactive`] string.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not text",
    label = "expected a string, a `'static` closure, or `Dynamic`",
    note = "a closure is read again when a signal it reads changes, and must be `'static`. It may return a string, `Signal<String>`, or `Reactive<String>`"
)]
pub trait IntoText<Marker> {
    fn into_text(self) -> Element;
}

impl<T: Into<Arc<str>>> IntoText<ByValue> for T {
    fn into_text(self) -> Element {
        Element::new(ElementContent::StaticText(self.into()))
    }
}

impl<F, R> IntoText<ByClosure> for F
where
    F: Fn() -> R + 'static,
    R: LiveText,
{
    fn into_text(self) -> Element {
        bind_text(move || self().read_text())
    }
}

impl<F, R> IntoText<ByDynamic> for Dynamic<F>
where
    F: Fn() -> R + 'static,
    R: LiveText,
{
    fn into_text(self) -> Element {
        let Dynamic(content) = self;
        bind_text(move || content().read_text())
    }
}

fn bind_text(read: impl Fn() -> String + 'static) -> Element {
    Element::new(ElementContent::DynamicText(Box::new(read)))
}

/// Classes for [`Element::class`]: a space-separated list or a typed class, a `'static` closure
/// returning one, or a [`Dynamic`] closure.
///
/// The marker is inferred. Dynamic classes apply after static ones.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a class list",
    label = "expected a class string, a `'static` closure, or `Dynamic`",
    note = "a closure is read again when a signal it reads changes, and must be `'static`"
)]
pub trait IntoClasses<Marker> {
    fn add_to(self, element: &mut Element);
}

impl<T: AsRef<str>> IntoClasses<ByValue> for T {
    fn add_to(self, element: &mut Element) {
        element.classes.extend(ClassName::parse_list(self.as_ref()));
    }
}

impl<F, R> IntoClasses<ByClosure> for F
where
    F: Fn() -> R + 'static,
    R: AsRef<str>,
{
    fn add_to(self, element: &mut Element) {
        bind_classes(element, move || ClassName::parse_list(self().as_ref()));
    }
}

impl<F, R> IntoClasses<ByDynamic> for Dynamic<F>
where
    F: Fn() -> R + 'static,
    R: AsRef<str>,
{
    fn add_to(self, element: &mut Element) {
        let Dynamic(classes) = self;
        bind_classes(element, move || ClassName::parse_list(classes().as_ref()));
    }
}

fn bind_classes(element: &mut Element, current: impl Fn() -> Vec<ClassName> + 'static) {
    let binding: ClassBinding = match element.class_binding.take() {
        Some(previous) => Box::new(move || {
            let mut names = previous();
            names.extend(current());
            names
        }),
        None => Box::new(current),
    };
    element.class_binding = Some(binding);
}

/// Inline style for [`Element::style`]: a [`StyleRefinement`], a `'static` closure returning one,
/// or a [`Dynamic`] closure.
///
/// The marker is inferred. Dynamic style layers over the fixed inline style.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not inline style",
    label = "expected a `StyleRefinement`, a `'static` closure, or `Dynamic`",
    note = "a closure is read again when a signal it reads changes, and must be `'static`"
)]
pub trait IntoStyle<Marker> {
    fn add_to(self, element: &mut Element);
}

impl IntoStyle<ByValue> for StyleRefinement {
    fn add_to(self, element: &mut Element) {
        element.style.merge(&self);
    }
}

impl<F> IntoStyle<ByClosure> for F
where
    F: Fn() -> StyleRefinement + 'static,
{
    fn add_to(self, element: &mut Element) {
        bind_style(element, self);
    }
}

impl<F> IntoStyle<ByDynamic> for Dynamic<F>
where
    F: Fn() -> StyleRefinement + 'static,
{
    fn add_to(self, element: &mut Element) {
        let Dynamic(current) = self;
        bind_style(element, current);
    }
}

/// A value [`show`](crate::show), [`if_else`](crate::if_else), [`when`](crate::when), and
/// [`select`](crate::select) can watch.
///
/// The marker is inferred. A [`Signal`] or [`Reactive`] is read with [`Signal::get`](crate::Signal::get).
/// A `'static` closure is called as written. A plain value is not accepted: it would be captured once
/// and never update.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be watched",
    label = "expected a `Signal`, a `Reactive`, or a `'static` closure",
    note = "a plain value is read once and would not update. Pass the signal, or a closure that reads it"
)]
pub trait IntoWatch<T, Marker> {
    /// Stores a read of this value. The flow calls it again when a signal that read subscribed changes.
    fn into_watch(self) -> Box<dyn Fn() -> T>;
}

impl<T: Clone + 'static> IntoWatch<T, ByHandle> for Signal<T> {
    fn into_watch(self) -> Box<dyn Fn() -> T> {
        Box::new(move || self.get())
    }
}

impl<T: Clone + 'static> IntoWatch<T, ByHandle> for Reactive<T> {
    fn into_watch(self) -> Box<dyn Fn() -> T> {
        Box::new(move || self.get())
    }
}

impl<T: 'static, F> IntoWatch<T, ByClosure> for F
where
    F: Fn() -> T + 'static,
{
    fn into_watch(self) -> Box<dyn Fn() -> T> {
        Box::new(self)
    }
}

fn bind_style(element: &mut Element, current: impl Fn() -> StyleRefinement + 'static) {
    let binding: StyleBinding = match element.style_binding.take() {
        Some(previous) => Box::new(move || {
            let mut refinement = previous();
            refinement.merge(&current());
            refinement
        }),
        None => Box::new(current),
    };
    element.style_binding = Some(binding);
}
