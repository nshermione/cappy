//! Width bands a window falls into. Layout reads these; it does not read the OS.

/// How wide the surface is, in logical pixels.
///
/// Compact is below [`COMPACT_MAX`], medium is below [`MEDIUM_MAX`], and expanded is the rest.
/// A phone lying on its side can be medium. A narrow desktop window can be compact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum SizeClass {
    /// Logical width below 600.
    #[default]
    Compact,
    /// Logical width from 600 up to, but not including, 840.
    Medium,
    /// Logical width of 840 or more.
    Expanded,
}

/// Logical width where [`SizeClass::Compact`] ends and [`SizeClass::Medium`] starts.
pub const COMPACT_MAX: f32 = 600.0;

/// Logical width where [`SizeClass::Medium`] ends and [`SizeClass::Expanded`] starts.
pub const MEDIUM_MAX: f32 = 840.0;

impl SizeClass {
    /// The band for a logical width. `600` is medium. `840` is expanded.
    pub fn from_width(width: f32) -> Self {
        if width < COMPACT_MAX {
            Self::Compact
        } else if width < MEDIUM_MAX {
            Self::Medium
        } else {
            Self::Expanded
        }
    }
}

impl std::fmt::Display for SizeClass {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Compact => "compact",
            Self::Medium => "medium",
            Self::Expanded => "expanded",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_bands_break_at_600_and_840() {
        assert_eq!(SizeClass::from_width(0.0), SizeClass::Compact);
        assert_eq!(SizeClass::from_width(599.0), SizeClass::Compact);
        assert_eq!(SizeClass::from_width(COMPACT_MAX), SizeClass::Medium);
        assert_eq!(SizeClass::from_width(839.0), SizeClass::Medium);
        assert_eq!(SizeClass::from_width(MEDIUM_MAX), SizeClass::Expanded);
        assert_eq!(SizeClass::from_width(960.0), SizeClass::Expanded);
    }
}
