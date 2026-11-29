//! Logical size of the [`crate::Ui`] that is updating. [`use_metrics`] reads it.

use cappy_style::SizeClass;

use crate::reactive::{Signal, runtime};

/// Which way the surface is longer.
///
/// A square counts as landscape: width is at least height.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Orientation {
    #[default]
    Portrait,
    /// Width is greater than or equal to height.
    Landscape,
}

impl Orientation {
    pub fn from_size(width: f32, height: f32) -> Self {
        if width >= height {
            Self::Landscape
        } else {
            Self::Portrait
        }
    }
}

impl std::fmt::Display for Orientation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Portrait => "portrait",
            Self::Landscape => "landscape",
        })
    }
}

/// Logical size of one surface, plus the band and orientation derived from it.
///
/// The host writes this when the viewport changes. Zero means the first frame has not arrived.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowMetrics {
    pub width: f32,
    pub height: f32,
    pub orientation: Orientation,
    pub size_class: SizeClass,
}

impl WindowMetrics {
    pub fn from_logical(width: f32, height: f32) -> Self {
        Self {
            width,
            height,
            orientation: Orientation::from_size(width, height),
            size_class: SizeClass::from_width(width),
        }
    }
}

impl Default for WindowMetrics {
    fn default() -> Self {
        Self::from_logical(0.0, 0.0)
    }
}

/// Handle returned by [`use_metrics`]. Copying it does not copy the size.
///
/// Each method reads the [`crate::Ui`] whose update, event, or mount is running, and subscribes
/// the current binding. A read in `if (:metrics.size_class() == SizeClass::Compact)` tracks that
/// signal. [`crate::Component::setup`] still runs once.
#[derive(Clone, Copy, Debug, Default)]
pub struct Metrics;

impl Metrics {
    /// The current size. Subscribes the binding that is tracking.
    pub fn get(&self) -> WindowMetrics {
        current_signal().get()
    }

    pub fn width(&self) -> f32 {
        self.get().width
    }

    pub fn height(&self) -> f32 {
        self.get().height
    }

    pub fn orientation(&self) -> Orientation {
        self.get().orientation
    }

    pub fn size_class(&self) -> SizeClass {
        self.get().size_class
    }
}

/// The metrics of the [`crate::Ui`] that is setting up, updating, or handling an event.
///
/// # Panics
/// Panics when no [`crate::Ui`] is current on this thread.
pub fn use_metrics() -> Metrics {
    let _ = current_signal();
    Metrics
}

pub(crate) fn current_signal() -> Signal<WindowMetrics> {
    runtime()
        .current_metrics()
        .expect("use_metrics called outside a Ui")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orientation_treats_a_square_as_landscape() {
        assert_eq!(Orientation::from_size(390.0, 844.0), Orientation::Portrait);
        assert_eq!(Orientation::from_size(844.0, 390.0), Orientation::Landscape);
        assert_eq!(Orientation::from_size(100.0, 100.0), Orientation::Landscape);
    }

    #[test]
    fn metrics_use_the_same_width_bands() {
        let phone = WindowMetrics::from_logical(390.0, 844.0);
        assert_eq!(phone.size_class, SizeClass::Compact);
        assert_eq!(phone.orientation, Orientation::Portrait);
        let medium = WindowMetrics::from_logical(600.0, 640.0);
        assert_eq!(medium.size_class, SizeClass::Medium);
        let desktop = WindowMetrics::from_logical(840.0, 640.0);
        assert_eq!(desktop.size_class, SizeClass::Expanded);
        assert_eq!(desktop.orientation, Orientation::Landscape);
    }
}
