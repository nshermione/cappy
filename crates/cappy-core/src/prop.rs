//! Assigns a component prop from either a plain value or an existing [`Reactive`] handle.
//!
//! [`ByValue`] and [`ByHandle`] are inferred. Callers write `prop_a(value)` and do not name them.
//! [`ByClosure`] and [`ByDynamic`] are the same kind of marker for element setters: a `'static`
//! closure, or the [`Dynamic`](crate::Dynamic) wrapper `element!` emits. Callers do not name them.

use crate::Reactive;

/// Writes `Self` into a prop slot of type `T`.
///
/// `Marker` is [`ByHandle`] when `Self` is [`Reactive<T>`](crate::Reactive), and [`ByValue`] when
/// `Self` converts into `T`. Inference picks one; the two markers keep the implementations from
/// overlapping.
pub trait PropInput<T: 'static, Marker> {
    fn apply(self, slot: &mut Reactive<T>);
}

/// Marker for [`PropInput`]: replace the slot with this handle.
pub struct ByHandle;

/// Marker for [`PropInput`]: [`Reactive::set`](crate::Reactive::set) the converted value.
///
/// Also marks a fixed value on an element setter. Inferred.
pub struct ByValue;

/// Marker for an element setter: a `'static` closure, read again when a signal it reads changes.
///
/// Inferred. Callers pass the closure and do not name this type.
pub struct ByClosure;

/// Marker for an element setter: a [`Dynamic`](crate::Dynamic) wrapper.
///
/// Inferred. `element!` wraps every `:field` value in [`Dynamic`](crate::Dynamic).
pub struct ByDynamic;

impl<T: 'static> PropInput<T, ByHandle> for Reactive<T> {
    fn apply(self, slot: &mut Reactive<T>) {
        *slot = self;
    }
}

impl<T, Value> PropInput<T, ByValue> for Value
where
    T: 'static,
    Value: Into<T>,
{
    fn apply(self, slot: &mut Reactive<T>) {
        slot.set(self.into());
        slot.hold();
    }
}

#[cfg(test)]
mod tests {
    use super::PropInput;
    use crate::{Application, Context};

    fn write<T, Value, Marker>(slot: &mut crate::Reactive<T>, value: Value)
    where
        T: 'static,
        Value: PropInput<T, Marker>,
    {
        value.apply(slot);
    }

    #[test]
    fn values_write_through_and_handles_alias() {
        let context = {
            Application::new();
            Context::current()
        };
        let mut slot = context.reactive(String::from("old"));
        let original = slot.clone();
        write(&mut slot, "next");
        assert_eq!(slot.get(), "next");
        assert_eq!(original.get(), "next");

        let handle = context.reactive(String::from("alias"));
        write(&mut slot, handle.clone());
        assert_eq!(slot, handle);
        handle.set(String::from("updated"));
        assert_eq!(slot.get(), "updated");
        assert_eq!(original.get(), "next");
    }
}
