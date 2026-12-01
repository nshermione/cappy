//! Core of the cappy GUI framework: reactive signals, a retained node tree, input handling and
//! damage tracking. Window-manager and GPU agnostic: hosts feed [`InputEvent`]s, call
//! [`Ui::update`], and hand [`Ui::prepare_frame`] output to a renderer.

mod binding;
mod bitmap;
mod canvas;
mod clipboard;
mod context;
mod damage;
mod debug;
mod element;
mod event;
mod geometry;
mod image_decode;
mod image_load;
mod image_source;
mod lifecycle;
mod listener;
mod metrics;
mod paint;
mod prop;
mod reactive;
mod sound;
mod surface;
mod theme_handle;
pub mod time;
mod ui;
pub mod vector;
mod video;

pub use context::{
    Application, Context, FieldInit, Singleton, SingletonOf, on, reactive, use_local_store,
    use_store,
};
pub use lifecycle::{on_before_mount, on_before_unmount, on_mounted, on_unmounted, on_updated};

pub use binding::{Dynamic, IntoClasses, IntoStyle, IntoText, IntoWatch, LiveText};
pub use bitmap::{ImageClip, ImageDecodeError, ImagePixels, ImagePixelsError, ObjectFit};
pub use canvas::{Canvas, CanvasFrame, CanvasTick};
pub use clipboard::{Clipboard, MemoryClipboard, NoopClipboard};
pub use damage::{Damage, DamageTracker, coalesce_regions};
pub use debug::DebugStats;
pub use element::{
    Component, Element, FocusScope, IntoCaret, IntoElement, IntoInputValue, IntoSelection, Slot,
    canvas, div, for_each, fragment, if_else, image, input, list_window, select, show, slot, sound,
    sound_playback, text, video, when,
};
#[doc(hidden)]
pub use element::{DivBuilder, ImageBuilder, InputBuilder, IntoGain, TextBuilder};
pub use event::{
    ButtonState, ClickEvent, ImeEvent, InputEvent, Key, KeyEvent, Modifiers, PointerButton,
    PointerEvent, PointerPhase,
};
pub use image_source::ImageSource;
pub use listener::Listener;
pub use metrics::{Metrics, Orientation, WindowMetrics, use_metrics};
pub use paint::{
    ImagePlacement, ImagePrimitive, Primitive, QuadPrimitive, RenderFrame, ShadowPrimitive, Spin,
    TextPrimitive, VectorPrimitive, VideoPrimitive, image_placement, paint_bounds,
    rounded_box_distance, rounded_box_distance_corners, scale_about, spun_aabb, unspin_point,
};
pub use prop::{ByClosure, ByDynamic, ByHandle, ByValue, PropInput};
pub use reactive::{IntoReactive, Reactive, RetirePlaceholder, Signal};
pub use sound::{
    MIX_CHANNELS, MIX_RATE, SoundBus, SoundClip, SoundOutput, SoundPlayback, SoundVoice,
    VoiceHandle, play_sound,
};
pub use surface::{SurfaceCommand, SurfaceId, SurfaceOptions};
pub use theme_handle::{ThemeCatalog, ThemeHandle, Themes};
pub use ui::{Anim, AnimHandle, Ease, Motion, MotionCtx, Repeat};
pub use ui::{FrameInput, NodeId, ResourceCensus, Ui, UpdateOutcome};
pub use video::{
    AudioTrack, TextCue, TextTrack, VideoMedia, VideoPicture, VideoQuality, VideoSource, YuvPlanes,
};

pub use cappy_layout::{
    ApproximateTextMeasurer, CaretGeometry, Point, Rect, Size, TextMeasureRequest, TextMeasurer,
};
pub use cappy_style::*;
