//! The default player. Hover the picture for play, seek, sound, quality, speed, and fill.
//! Opening a locator happens off the UI thread. Sound is on unless [`Player::audio`] turns it off.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cappy_core::{
    Align, AudioTrack, Class, Color, Component, Context, CursorIcon, Display, Ease, Element,
    FlexDirection, IntoElement, Justify, Listener, Motion, ObjectFit, Overflow, Point,
    PointerButton, PointerEvents, PointerPhase, PropInput, Reactive, Rect, RetirePlaceholder,
    SoundBus, StyleRefinement, VideoMedia, VideoPicture, VideoQuality, VideoSource, YuvPlanes, div,
    fragment, if_else, image, on_mounted, percent, reactive, show, text, video,
};
use cappy_dsl::element;

use crate::file::OpenOptions;
use crate::scrub::scrub_pts;

const STAGE_WIDTH: f32 = 480.0;
/// 16:9 of [`STAGE_WIDTH`]. A portrait clip letterboxes inside this instead of growing past the window.
const STAGE_MAX_HEIGHT: f32 = STAGE_WIDTH * 9.0 / 16.0;
const BAR_HEIGHT: f32 = 48.0;
/// Windowed controls are drawn against this short side.
const CONTROL_BASIS: f32 = STAGE_MAX_HEIGHT;
/// Added to the scale for each e-fold of the picture past [`CONTROL_BASIS`].
const CONTROL_SCALE_STEP: f32 = 0.36;
/// Fullscreen stops here. A 4K picture stays near a YouTube or Netflix bar.
const CONTROL_SCALE_MAX: f32 = 1.75;
const SPINNER: f32 = 48.0;
const SPINNER_DOT: f32 = 6.0;
const SPINNER_DOTS: usize = 28;
const SPINNER_SWEEP: f32 = 300.0;
const PLAY: &str = "▶";
const PAUSE: &str = "❚❚";
const SETTINGS: &str = "⚙";
const FULL: &str = "⛶";
const FIT: &str = "❐";
const RED: Color = Color::rgba(255, 0, 0, 255);
const BUFFERED: Color = Color::rgba(255, 255, 255, 150);
const MENU_ROW: f32 = 28.0;
const MENU_WIDTH: f32 = 200.0;
const MENU_PAD: f32 = 8.0;
/// Gap between a full-height menu and the top of the picture.
const MENU_INSET: f32 = 8.0;
const SPEEDS: [f32; 8] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];

/// Which list the settings panel is showing. Quality and speed stay off the root
/// so the panel fits above the bar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuPage {
    Root,
    Quality,
    Speed,
}

/// A player for a path, an `.m3u8`, or an `.mpd`.
///
/// Controls and sound are on. [`controls`](Player::controls) hides the bar.
/// [`audio`](Player::audio) skips the sound bus and the audio decoder.
/// [`on_ready`](Player::on_ready) hands over the [`VideoSource`] for a custom bar.
/// [`open`](crate::open) is the picture only: no device, no keyframe scan.
/// [`open_with`](crate::open_with) turns those on without this shell.
///
/// Call this while building a tree, then [`IntoElement::into_element`].
#[must_use]
pub fn player(locator: impl Into<String>) -> Player {
    Player::open().locator(locator.into())
}

/// Built-in picture and, unless [`controls`](Self::controls) is off, the hover bar.
#[derive(Clone)]
pub struct Player {
    locator: Reactive<String>,
    controls: Reactive<bool>,
    audio: Reactive<bool>,
    ready: Listener<VideoSource>,
}

impl Player {
    fn open() -> Self {
        Self {
            locator: Reactive::placeholder(String::new()),
            controls: Reactive::placeholder(true),
            audio: Reactive::placeholder(true),
            ready: Listener::empty(),
        }
    }

    fn locator<Value, Marker>(mut self, value: Value) -> Self
    where
        Value: PropInput<String, Marker>,
    {
        let previous = self.locator;
        PropInput::apply(value, &mut self.locator);
        if previous != self.locator {
            RetirePlaceholder::dispose_if_placeholder(previous);
        }
        self
    }

    /// `false` leaves the picture and drops the built-in bar. Sound still follows [`audio`](Self::audio).
    #[must_use]
    pub fn controls<Value, Marker>(mut self, value: Value) -> Self
    where
        Value: PropInput<bool, Marker>,
    {
        let previous = self.controls;
        PropInput::apply(value, &mut self.controls);
        if previous != self.controls {
            RetirePlaceholder::dispose_if_placeholder(previous);
        }
        self
    }

    /// `false` does not register a voice and does not decode audio packets.
    #[must_use]
    pub fn audio<Value, Marker>(mut self, value: Value) -> Self
    where
        Value: PropInput<bool, Marker>,
    {
        let previous = self.audio;
        PropInput::apply(value, &mut self.audio);
        if previous != self.audio {
            RetirePlaceholder::dispose_if_placeholder(previous);
        }
        self
    }

    /// Runs on the UI thread once the locator has opened.
    #[must_use]
    pub fn on_ready(self, handler: impl FnMut(&VideoSource) + 'static) -> Self {
        self.ready.set(handler);
        self
    }
}

impl Component for Player {
    fn setup(&self) -> Element {
        let opened: Reactive<Option<Result<VideoSource, String>>> = reactive(None);
        let fill = reactive(false);
        let locator = self.locator.get();
        let hear = self.audio.get();
        let sound = SoundBus::current();
        let watch = opened.clone();
        let ready = self.ready.clone();
        on_mounted(move || {
            arm_spinner();
            let slot = Arc::new(Mutex::new(None));
            let writer = Arc::clone(&slot);
            let path = locator.clone();
            let sound = sound.clone();
            std::thread::spawn(move || {
                let result = crate::open_with(
                    path,
                    OpenOptions {
                        audio: hear,
                        previews: true,
                        sound,
                    },
                );
                if let Ok(mut guard) = writer.lock() {
                    *guard = Some(result);
                }
            });
            poll_open(slot, watch, ready.clone());
        });
        let shown = opened.clone();
        let stage_fill = fill;
        let controls = self.controls;
        element! {
            div(key = "video-open", class = Class::Column) {
                { if_else(
                    move || shown.with(|value| value.is_some()),
                    move || match shown.get() {
                        Some(Ok(source)) => Stage {
                            source,
                            fill: stage_fill,
                            controls,
                        }
                        .into_element(),
                        Some(Err(error)) => text(error).key("video-error"),
                        None => waiting_stage(),
                    },
                    || waiting_stage(),
                ) }
            }
        }
        .style(shell_style())
    }
}

fn poll_open(
    slot: Arc<Mutex<Option<Result<VideoSource, String>>>>,
    opened: Reactive<Option<Result<VideoSource, String>>>,
    ready: Listener<VideoSource>,
) {
    Context::current().timeout("video-open", Duration::from_millis(50), move || {
        let loaded = slot.lock().ok().and_then(|mut guard| guard.take());
        match loaded {
            Some(result) => {
                if let Ok(source) = &result {
                    ready.emit(source.clone());
                }
                opened.set(Some(result));
            }
            None => poll_open(slot, opened, ready),
        }
    });
}

#[derive(Clone)]
struct Stage {
    source: VideoSource,
    fill: Reactive<bool>,
    controls: Reactive<bool>,
}

impl Component for Stage {
    fn setup(&self) -> Element {
        let source = self.source.clone();
        let pixels = Reactive::new((0_u32, 0_u32));
        let chrome = Chrome {
            source: source.clone(),
            fraction: Reactive::new(0.0_f32),
            label: reactive(String::from("0:00 / 0:00")),
            action: reactive(String::from(PAUSE)),
            playing: reactive(true),
            scrubbing: reactive(false),
            resume: reactive(true),
            settings: reactive(false),
            page: Reactive::new(MenuPage::Root),
            fill: self.fill,
            full_label: reactive(String::from(FULL)),
            over_chrome: reactive(false),
            cue: reactive(String::new()),
            volume: Reactive::new(1.0_f32),
            muted: reactive(false),
            vol_drag: reactive(false),
            pixels,
            qualities: source.qualities(),
            selected: reactive(source.selected_quality()),
            rate: Reactive::new(source.playback_rate()),
            buffered: Reactive::new((0.0, 0.0)),
            thumb: ScrubThumb::new(),
            thumb_on: reactive(false),
        };
        let over_stage = reactive(false);
        if self.controls.get() || !source.text_tracks().is_empty() {
            let clock = chrome.clone();
            on_mounted(move || {
                arm_spinner();
                arm_clock(clock.clone());
            });
        } else {
            on_mounted(arm_spinner);
        }
        let cue_shown = chrome.cue;
        let cue_text = chrome.cue;
        let windowed = chrome.clone();
        let covered = chrome.clone();
        let windowed_hover = over_stage;
        let covered_hover = over_stage;
        let windowed_controls = self.controls;
        let covered_controls = self.controls;
        let windowed_source = source.clone();
        let covered_source = source;
        let stage_fill = self.fill;
        div()
            .class(Class::Column)
            .style(shell_style())
            .child(if_else(
                move || stage_fill.get(),
                move || {
                    stage_view(
                        covered_source.clone(),
                        covered.clone(),
                        covered_controls,
                        covered_hover,
                        true,
                    )
                },
                move || {
                    stage_view(
                        windowed_source.clone(),
                        windowed.clone(),
                        windowed_controls,
                        windowed_hover,
                        false,
                    )
                },
            ))
            .child(show(
                move || !cue_shown.get().is_empty(),
                move || {
                    text(move || cue_text.get())
                        .class(Class::Muted)
                        .key("video-cue")
                },
            ))
    }
}

#[derive(Clone)]
struct Chrome {
    source: VideoSource,
    fraction: Reactive<f32>,
    label: Reactive<String>,
    action: Reactive<String>,
    playing: Reactive<bool>,
    scrubbing: Reactive<bool>,
    resume: Reactive<bool>,
    settings: Reactive<bool>,
    page: Reactive<MenuPage>,
    fill: Reactive<bool>,
    full_label: Reactive<String>,
    over_chrome: Reactive<bool>,
    cue: Reactive<String>,
    volume: Reactive<f32>,
    muted: Reactive<bool>,
    vol_drag: Reactive<bool>,
    pixels: Reactive<(u32, u32)>,
    qualities: Vec<VideoQuality>,
    selected: Reactive<Option<u32>>,
    rate: Reactive<f32>,
    /// Start and end of the buffered range, as percents of the duration.
    buffered: Reactive<(f32, f32)>,
    thumb: Arc<ScrubThumb>,
    thumb_on: Reactive<bool>,
}

/// One seek thumbnail. The element stays mounted; dragging only replaces the picture.
struct ScrubThumb {
    id: u64,
    picture: Mutex<VideoPicture>,
    epoch: AtomicU64,
}

impl ScrubThumb {
    fn new() -> Arc<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1 << 40);
        Arc::new(Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            picture: Mutex::new(VideoPicture {
                generation: 0,
                pts: Duration::ZERO,
                planes: YuvPlanes::solid(2, 2, 0, 128, 128),
            }),
            epoch: AtomicU64::new(0),
        })
    }

    fn show(&self, planes: YuvPlanes) {
        let mut picture = self.picture.lock().expect("scrub preview");
        if picture.generation != 0 && Arc::ptr_eq(&picture.planes.y, &planes.y) {
            return;
        }
        picture.generation = picture.generation.saturating_add(1);
        picture.pts = Duration::ZERO;
        picture.planes = planes;
        drop(picture);
        self.epoch.fetch_add(1, Ordering::Release);
    }
}

impl VideoMedia for ScrubThumb {
    fn id(&self) -> u64 {
        self.id
    }

    fn play(&self) {}

    fn pause(&self) {}

    fn playing(&self) -> bool {
        false
    }

    fn duration(&self) -> Duration {
        Duration::from_millis(1)
    }

    fn audio_tracks(&self) -> Vec<AudioTrack> {
        Vec::new()
    }

    fn selected_audio(&self) -> Option<u32> {
        None
    }

    fn select_audio(&self, _id: u32) {}

    fn picture_at(&self, _at: Duration) -> VideoPicture {
        self.picture.lock().expect("scrub preview").clone()
    }

    fn next_pts(&self, _at: Duration) -> Option<Duration> {
        None
    }

    fn clock_anchor(&self) -> Option<(u64, Duration)> {
        Some((self.epoch.load(Ordering::Acquire), Duration::ZERO))
    }
}

impl Chrome {
    fn chrome_visible(&self, over_stage: bool) -> bool {
        over_stage
            || self.over_chrome.get()
            || self.settings.get()
            || self.scrubbing.get()
            || self.vol_drag.get()
            || !self.playing.get()
    }
}

/// Mounts with each stage branch. Fullscreen swaps that branch and drops the timer on the
/// old node, so the new branch has to arm the clock again.
#[derive(Clone)]
struct ClockHost {
    chrome: Chrome,
}

impl Component for ClockHost {
    fn setup(&self) -> Element {
        let clock = self.chrome.clone();
        on_mounted(move || arm_clock(clock.clone()));
        fragment(Vec::<Element>::new())
    }
}

fn stage_view(
    source: VideoSource,
    chrome: Chrome,
    controls: Reactive<bool>,
    over_stage: Reactive<bool>,
    fill: bool,
) -> Element {
    let picture = source;
    let bar_chrome = chrome.clone();
    let menu_chrome = chrome.clone();
    let hover_stage = over_stage;
    let mut stage = div()
        .key("video-stage")
        .class(Class::Column)
        .on_hover(move |inside| hover_stage.set(inside));
    if fill {
        stage = stage
            .overlay()
            .place(Point::new(0.0, 0.0))
            .style(fullscreen_frame());
    } else {
        let pixels = chrome.pixels;
        stage = stage.style(move || window_frame(pixels.get()));
    }
    let radius = if fill { 0.0 } else { 8.0 };
    stage
        .child(
            ClockHost {
                chrome: chrome.clone(),
            }
            .into_element(),
        )
        .child(
            video(picture).fit(ObjectFit::Contain).style(
                StyleRefinement::default()
                    .width(percent(100.0))
                    .min_height(0.0)
                    .flex_grow(1.0)
                    .background(Color::BLACK)
                    .radius(radius),
            ),
        )
        .child(show(
            {
                let waiting = chrome.pixels;
                move || waiting.get() == (0, 0)
            },
            || spinner().overlay().place(loading_point),
        ))
        .child(if_else(
            move || controls.get(),
            move || {
                let bar = bar_chrome.clone();
                let menu = menu_chrome.clone();
                let bar_when = bar.clone();
                let stage_hover = over_stage;
                fragment([
                    show(
                        move || bar_when.chrome_visible(stage_hover.get()),
                        move || control_bar(bar.clone()),
                    ),
                    show(
                        {
                            let open = menu.settings;
                            move || open.get()
                        },
                        move || settings_menu(menu.clone()),
                    ),
                ])
            },
            || fragment(Vec::<Element>::new()),
        ))
        .child(scrub_preview(chrome))
}

fn control_bar(chrome: Chrome) -> Element {
    let hover = chrome.over_chrome;
    let play = chrome.clone();
    let seek = chrome.clone();
    let toggle = chrome.clone();
    let toggle_fill = chrome.fill;
    let full_text = chrome.full_label;
    let action = chrome.action;
    let full_label = chrome.full_label;
    let label = chrome.label;
    let placed = chrome.pixels;
    let sized = chrome.pixels;
    let row_pixels = chrome.pixels;
    let clock_pixels = chrome.pixels;
    let play_pixels = chrome.pixels;
    let settings_pixels = chrome.pixels;
    let full_pixels = chrome.pixels;
    div()
        .key("video-controls")
        .overlay()
        .on_hover(move |inside| hover.set(inside))
        .place(move || bar_origin(placed.get()))
        .style(bar_style())
        .style(move || bar_box(sized.get()))
        .child(progress(seek))
        .child(
            div()
                .style(move || {
                    let scale = control_scale(row_pixels.get());
                    StyleRefinement::default()
                        .direction(FlexDirection::Row)
                        .align(Align::Center)
                        .gap(2.0 * scale)
                        .height(36.0 * scale)
                        .padding_x(6.0 * scale)
                })
                .child(
                    icon_button("video-play", play_pixels, move |_| toggle_play(&play))
                        .child(text(move || action.get())),
                )
                .child(volume_control(&chrome))
                .child(text(move || label.get()).key("video-clock").style(move || {
                    let scale = control_scale(clock_pixels.get());
                    StyleRefinement::default()
                        .font_size(12.0 * scale)
                        .padding_x(8.0 * scale)
                }))
                .child(div().style(StyleRefinement::default().flex_grow(1.0)))
                .child(
                    icon_button("video-settings-toggle", settings_pixels, move |_| {
                        if toggle.settings.get() {
                            close_menu(&toggle);
                        } else {
                            toggle.page.set(MenuPage::Root);
                            toggle.settings.set(true);
                        }
                    })
                    .child(text(SETTINGS)),
                )
                .child(
                    icon_button("video-full", full_pixels, move |_| {
                        let next = !Context::current().is_fullscreen();
                        Context::current().request_fullscreen(next);
                        toggle_fill.set(next);
                        full_text.set(if next { FIT } else { FULL }.to_owned());
                    })
                    .child(text(move || full_label.get())),
                ),
        )
}

fn volume_control(chrome: &Chrome) -> Element {
    if !chrome.source.wants_audio() {
        return fragment(Vec::<Element>::new());
    }
    let toggle = chrome.clone();
    let slider = chrome.clone();
    let muted = chrome.muted;
    let volume = chrome.volume;
    let fill = chrome.volume;
    let fill_muted = chrome.muted;
    let knob = chrome.volume;
    let knob_muted = chrome.muted;
    let pixels = chrome.pixels;
    let track_pixels = chrome.pixels;
    let knob_pixels = chrome.pixels;
    let row_pixels = chrome.pixels;
    div()
        .style(move || {
            StyleRefinement::default()
                .direction(FlexDirection::Row)
                .align(Align::Center)
                .gap(2.0 * control_scale(row_pixels.get()))
        })
        .child(
            icon_button("video-mute", pixels, move |_| toggle_mute(&toggle)).child(speaker_mark(
                muted,
                volume,
                track_pixels,
            )),
        )
        .child(
            div()
                .key("video-volume")
                .style({
                    let pixels = knob_pixels;
                    move || {
                        let scale = control_scale(pixels.get());
                        StyleRefinement::default()
                            .direction(FlexDirection::Column)
                            .justify(Justify::Center)
                            .width(72.0 * scale)
                            .height(32.0 * scale)
                            .cursor(CursorIcon::Pointer)
                    }
                })
                .on_pointer(move |event| {
                    volume_pointer(&slider, event.phase, event.button, event.position.x);
                })
                .child(
                    div()
                        .style({
                            let pixels = knob_pixels;
                            move || {
                                let thickness = 3.0 * control_scale(pixels.get());
                                StyleRefinement::default()
                                    .width(percent(100.0))
                                    .height(thickness)
                                    .radius(thickness / 2.0)
                                    .overflow(Overflow::Hidden)
                                    .background(Color::rgba(255, 255, 255, 80))
                            }
                        })
                        .child(div().style({
                            let pixels = knob_pixels;
                            move || {
                                let shown = if fill_muted.get() { 0.0 } else { fill.get() };
                                StyleRefinement::default()
                                    .width(percent(shown * 100.0))
                                    .height(3.0 * control_scale(pixels.get()))
                                    .background(Color::WHITE)
                            }
                        })),
                )
                .child(
                    div()
                        .key("video-volume-knob")
                        .overlay()
                        .place({
                            let pixels = knob_pixels;
                            move || {
                                let shown = if knob_muted.get() { 0.0 } else { knob.get() };
                                let diameter = 10.0 * control_scale(pixels.get());
                                knob_point("video-volume", shown, diameter)
                            }
                        })
                        .style({
                            let pixels = knob_pixels;
                            move || {
                                let diameter = 10.0 * control_scale(pixels.get());
                                StyleRefinement::default()
                                    .width(diameter)
                                    .height(diameter)
                                    .radius(diameter / 2.0)
                                    .background(Color::WHITE)
                                    .pointer_events(PointerEvents::None)
                            }
                        }),
                ),
        )
}

fn toggle_mute(chrome: &Chrome) {
    if chrome.muted.get() || chrome.source.muted() {
        let restore = chrome.volume.get().clamp(0.05, 1.0);
        chrome.volume.set(restore);
        chrome.source.set_volume(restore);
        chrome.source.set_muted(false);
        chrome.muted.set(false);
    } else {
        chrome.source.set_muted(true);
        chrome.muted.set(true);
    }
}

fn volume_pointer(chrome: &Chrome, phase: PointerPhase, button: PointerButton, x: f32) {
    if phase == PointerPhase::Down && button != PointerButton::Primary {
        return;
    }
    let Some(rect) = Context::current().node_rect("video-volume") else {
        return;
    };
    if rect.width <= 0.0 {
        return;
    }
    let level = ((x - rect.x) / rect.width).clamp(0.0, 1.0);
    match phase {
        PointerPhase::Down => {
            chrome.vol_drag.set(true);
            apply_volume(chrome, level);
        }
        PointerPhase::Move => {
            if !chrome.vol_drag.get() {
                return;
            }
            apply_volume(chrome, level);
        }
        PointerPhase::Up => {
            if !chrome.vol_drag.get() {
                return;
            }
            apply_volume(chrome, level);
            chrome.vol_drag.set(false);
        }
    }
}

fn apply_volume(chrome: &Chrome, level: f32) {
    let level = level.clamp(0.0, 1.0);
    let mute = level <= 0.001;
    chrome.source.set_volume(level);
    if mute != chrome.source.muted() {
        chrome.source.set_muted(mute);
    }
    if !mute {
        chrome.volume.set(level);
    }
    chrome.muted.set(mute);
}

fn speaker_mark(
    muted: Reactive<bool>,
    volume: Reactive<f32>,
    pixels: Reactive<(u32, u32)>,
) -> Element {
    let silent = muted;
    let quiet_muted = muted;
    let quiet_volume = volume;
    let loud_muted = muted;
    let loud_volume = volume;
    let frame = pixels;
    div()
        .style(
            StyleRefinement::default()
                .align(Align::Center)
                .justify(Justify::Center),
        )
        .style(move || {
            let size = 22.0 * control_scale(frame.get());
            StyleRefinement::default().width(size).height(size)
        })
        .child(show(move || silent.get() || volume.get() <= 0.001, {
            let pixels = pixels;
            move || speaker_icon("speaker-mute.svg", pixels)
        }))
        .child(show(
            move || {
                !quiet_muted.get() && {
                    let level = quiet_volume.get();
                    level > 0.001 && level < 0.5
                }
            },
            {
                let pixels = pixels;
                move || speaker_icon("speaker-low.svg", pixels)
            },
        ))
        .child(show(
            move || !loud_muted.get() && loud_volume.get() >= 0.5,
            {
                let pixels = pixels;
                move || speaker_icon("speaker-high.svg", pixels)
            },
        ))
}

fn speaker_icon(file: &str, pixels: Reactive<(u32, u32)>) -> Element {
    image(format!("{}/assets/{file}", env!("CARGO_MANIFEST_DIR"))).style(move || {
        let size = 22.0 * control_scale(pixels.get());
        StyleRefinement::default().width(size).height(size)
    })
}

fn toggle_play(chrome: &Chrome) {
    if chrome.scrubbing.get() {
        let next = !chrome.resume.get();
        chrome.resume.set(next);
        chrome
            .action
            .set(if next { PAUSE } else { PLAY }.to_owned());
        return;
    }
    if chrome.source.playing() {
        chrome.source.pause();
        chrome.playing.set(false);
        chrome.action.set(PLAY.to_owned());
    } else {
        chrome.source.play();
        chrome.playing.set(true);
        chrome.action.set(PAUSE.to_owned());
    }
}

fn scrub_preview(chrome: Chrome) -> Element {
    let media: Arc<dyn VideoMedia> = chrome.thumb.clone();
    let source = VideoSource::from_media(media);
    let fraction = chrome.fraction;
    let scrubbing = chrome.scrubbing;
    let thumb_on = chrome.thumb_on;
    video(source)
        .key("video-scrub-preview")
        .fit(ObjectFit::Contain)
        .overlay()
        .place(move || preview_point(fraction.get()))
        .style(
            StyleRefinement::default()
                .width(160.0)
                .height(90.0)
                .radius(4.0)
                .background(Color::BLACK)
                .pointer_events(PointerEvents::None),
        )
        .style(move || {
            let display = if scrubbing.get() && thumb_on.get() {
                Display::Flex
            } else {
                Display::None
            };
            StyleRefinement::default().display(display)
        })
}

fn progress(chrome: Chrome) -> Element {
    let width = chrome.fraction;
    let buffered = chrome.buffered.clone();
    let scrub = chrome.clone();
    let knob = chrome.fraction;
    let pixels = chrome.pixels;
    div()
        .key("video-progress")
        .style(progress_style())
        .style({
            let pixels = pixels;
            move || StyleRefinement::default().height(12.0 * control_scale(pixels.get()))
        })
        .on_pointer(move |event| scrub_pointer(&scrub, event.phase, event.button, event.position.x))
        .child(div().style({
            let pixels = pixels;
            move || {
                let thickness = 3.0 * control_scale(pixels.get());
                StyleRefinement::default()
                    .width(percent(100.0))
                    .height(thickness)
                    .radius(thickness / 2.0)
                    .overflow(Overflow::Hidden)
                    .background(Color::rgba(255, 255, 255, 70))
            }
        }))
        .child(
            div()
                .overlay()
                .place({
                    let buffered = buffered.clone();
                    let pixels = pixels;
                    move || range_point(buffered.get().0, 3.0 * control_scale(pixels.get()))
                })
                .style({
                    let pixels = pixels;
                    move || {
                        bar_width_style(buffered.get(), BUFFERED, 3.0 * control_scale(pixels.get()))
                    }
                })
                .style(StyleRefinement::default().pointer_events(PointerEvents::None)),
        )
        .child(
            div()
                .overlay()
                .place({
                    let pixels = pixels;
                    move || range_point(0.0, 3.0 * control_scale(pixels.get()))
                })
                .style({
                    let pixels = pixels;
                    move || {
                        let played = width.get().clamp(0.0, 100.0);
                        bar_width_style((0.0, played), RED, 3.0 * control_scale(pixels.get()))
                    }
                })
                .style(StyleRefinement::default().pointer_events(PointerEvents::None)),
        )
        .child(
            div()
                .key("video-playhead")
                .overlay()
                .place({
                    let pixels = pixels;
                    move || {
                        let diameter = 12.0 * control_scale(pixels.get());
                        knob_point("video-progress", knob.get() / 100.0, diameter)
                    }
                })
                .style(move || {
                    let diameter = 12.0 * control_scale(pixels.get());
                    StyleRefinement::default()
                        .width(diameter)
                        .height(diameter)
                        .radius(diameter / 2.0)
                        .background(RED)
                        .pointer_events(PointerEvents::None)
                }),
        )
}

fn scrub_pointer(chrome: &Chrome, phase: PointerPhase, button: PointerButton, x: f32) {
    if phase == PointerPhase::Down && button != PointerButton::Primary {
        return;
    }
    let Some(rect) = Context::current().node_rect("video-progress") else {
        return;
    };
    let pts = scrub_pts(x, rect.x, rect.width, chrome.source.duration());
    match phase {
        PointerPhase::Down => {
            chrome.resume.set(chrome.source.playing());
            chrome.scrubbing.set(true);
            chrome.source.pause();
            chrome.playing.set(false);
            follow_scrub(chrome, pts, false);
        }
        PointerPhase::Move => {
            if !chrome.scrubbing.get() {
                return;
            }
            follow_scrub(chrome, pts, false);
        }
        PointerPhase::Up => {
            if !chrome.scrubbing.get() {
                return;
            }
            follow_scrub(chrome, pts, true);
            chrome.scrubbing.set(false);
            if chrome.resume.get() {
                chrome.source.play();
                chrome.playing.set(true);
                chrome.action.set(PAUSE.to_owned());
            } else {
                chrome.playing.set(false);
                chrome.action.set(PLAY.to_owned());
            }
        }
    }
}

fn follow_scrub(chrome: &Chrome, pts: Duration, release: bool) {
    show_at(chrome, pts);
    if !release && let Some(planes) = chrome.source.preview_at(pts) {
        chrome.thumb.show(planes);
        chrome.thumb_on.set(true);
        chrome.source.present_at(pts);
        return;
    }
    chrome.thumb_on.set(false);
    chrome.source.seek(pts);
}

fn show_at(chrome: &Chrome, at: Duration) {
    chrome
        .fraction
        .set(played_percent(at, chrome.source.duration()));
    chrome.label.set(clock_text(at, chrome.source.duration()));
}

fn close_menu(chrome: &Chrome) {
    chrome.page.set(MenuPage::Root);
    chrome.settings.set(false);
}

/// Root shows Quality and Speed. Each opens in this same panel, whose height
/// stops at the picture so a long list scrolls instead of leaving the player.
fn settings_menu(chrome: Chrome) -> Element {
    let hover = chrome.over_chrome;
    let page = chrome.page;
    let pixels = chrome.pixels;
    let qualities = chrome.qualities.len();
    let dismiss = chrome.clone();
    div()
        .key("video-settings")
        .overlay()
        .on_hover(move |inside| hover.set(inside))
        .on_dismiss(move |_| close_menu(&dismiss))
        .place({
            let page = page;
            let pixels = pixels;
            move || {
                let height = menu_height(page.get(), qualities, pixels.get());
                menu_origin(height, pixels.get())
            }
        })
        .style(menu_style())
        .style({
            let page = page;
            let pixels = pixels;
            move || menu_box(page.get(), qualities, pixels.get())
        })
        .child(menu_pages(chrome))
}

fn menu_pages(chrome: Chrome) -> Element {
    let page = chrome.page;
    let root = chrome.clone();
    let branch = chrome;
    if_else(
        move || page.get() == MenuPage::Root,
        move || menu_root(root.clone()),
        move || {
            let shown = page;
            let branch = branch.clone();
            if_else(
                move || shown.get() == MenuPage::Quality,
                {
                    let branch = branch.clone();
                    move || quality_page(branch.clone())
                },
                {
                    let branch = branch;
                    move || speed_page(branch.clone())
                },
            )
        },
    )
}

fn menu_root(chrome: Chrome) -> Element {
    let mut rows = Vec::new();
    if !chrome.qualities.is_empty() {
        let open = chrome.clone();
        let caption = chrome.clone();
        rows.push(menu_link(
            "video-menu-quality",
            "Quality",
            move || quality_caption(&caption),
            move |_| open.page.set(MenuPage::Quality),
        ));
    }
    let open = chrome.clone();
    let caption = chrome;
    rows.push(menu_link(
        "video-menu-speed",
        "Speed",
        move || speed_label(caption.rate.get()),
        move |_| open.page.set(MenuPage::Speed),
    ));
    fragment(rows)
}

fn quality_page(chrome: Chrome) -> Element {
    let back = chrome.clone();
    let mut rows = vec![
        menu_back("Quality", move |_| back.page.set(MenuPage::Root)),
        quality_row(chrome.clone(), None, "Auto".to_owned()),
    ];
    for quality in chrome.qualities.clone() {
        let edge = quality.edge;
        rows.push(quality_row(chrome.clone(), Some(edge), quality.label));
    }
    fragment(rows)
}

fn speed_page(chrome: Chrome) -> Element {
    let back = chrome.clone();
    let mut rows = vec![menu_back("Speed", move |_| back.page.set(MenuPage::Root))];
    for speed in SPEEDS {
        rows.push(speed_row(chrome.clone(), speed));
    }
    fragment(rows)
}

fn quality_caption(chrome: &Chrome) -> String {
    let Some(edge) = chrome.selected.get() else {
        return "Auto".to_owned();
    };
    chrome
        .qualities
        .iter()
        .find(|item| item.edge == edge)
        .map(|item| item.label.clone())
        .unwrap_or_else(|| "Auto".to_owned())
}

fn quality_row(chrome: Chrome, edge: Option<u32>, label: String) -> Element {
    let chosen = chrome.selected;
    let pick = chrome.clone();
    let key = match edge {
        None => "video-quality-auto".to_owned(),
        Some(edge) => format!("video-quality-{edge}"),
    };
    menu_row(
        key,
        label,
        move || chosen.get() == edge,
        move |_| {
            pick.source.select_quality(edge);
            pick.selected.set(edge);
            close_menu(&pick);
            pick.source.seek(pick.source.presented());
        },
    )
}

fn speed_row(chrome: Chrome, speed: f32) -> Element {
    let chosen = chrome.rate;
    let pick = chrome.clone();
    let label = speed_label(speed);
    menu_row(
        format!("video-speed-{label}"),
        label,
        move || (chosen.get() - speed).abs() < 0.01,
        move |_| {
            pick.source.set_playback_rate(speed);
            pick.rate.set(speed);
            close_menu(&pick);
        },
    )
}

fn menu_link(
    key: &str,
    label: &str,
    value: impl Fn() -> String + 'static,
    on_click: impl FnMut(&cappy_core::ClickEvent) + 'static,
) -> Element {
    div()
        .key(key.to_owned())
        .style(menu_row_style().justify(Justify::SpaceBetween))
        .on_click(on_click)
        .child(text(label.to_owned()))
        .child(
            div()
                .style(
                    StyleRefinement::default()
                        .direction(FlexDirection::Row)
                        .align(Align::Center)
                        .gap(8.0)
                        .flex_shrink(0.0),
                )
                .child(
                    text(value).style(
                        StyleRefinement::default()
                            .font_size(12.0)
                            .text_color(Color::rgba(255, 255, 255, 170)),
                    ),
                )
                .child(text("›".to_owned())),
        )
}

fn menu_back(label: &str, on_click: impl FnMut(&cappy_core::ClickEvent) + 'static) -> Element {
    div()
        .key("video-menu-back")
        .style(menu_row_style().gap(8.0))
        .on_click(on_click)
        .child(text("‹".to_owned()))
        .child(text(label.to_owned()))
}

fn menu_row(
    key: String,
    label: String,
    chosen: impl Fn() -> bool + 'static,
    on_click: impl FnMut(&cappy_core::ClickEvent) + 'static,
) -> Element {
    div()
        .key(key)
        .style(menu_row_style())
        .style(move || {
            let background = if chosen() {
                Color::rgba(255, 255, 255, 48)
            } else {
                Color::TRANSPARENT
            };
            StyleRefinement::default().background(background)
        })
        .on_click(on_click)
        .child(text(label))
}

fn menu_row_style() -> StyleRefinement {
    StyleRefinement::default()
        .direction(FlexDirection::Row)
        .height(MENU_ROW)
        .padding_x(10.0)
        .align(Align::Center)
        .flex_shrink(0.0)
        .cursor(CursorIcon::Pointer)
        .radius(4.0)
}

fn icon_button(
    key: &str,
    pixels: Reactive<(u32, u32)>,
    on_click: impl FnMut(&cappy_core::ClickEvent) + 'static,
) -> Element {
    div()
        .key(key.to_owned())
        .style(
            StyleRefinement::default()
                .align(Align::Center)
                .justify(Justify::Center)
                .cursor(CursorIcon::Pointer),
        )
        .style(move || {
            let scale = control_scale(pixels.get());
            StyleRefinement::default()
                .height(32.0 * scale)
                .padding_x(6.0 * scale)
                .font_size(15.0 * scale)
        })
        .on_click(on_click)
}

fn range_point(start_percent: f32, thickness: f32) -> Point {
    let Some(rect) = Context::current().node_rect("video-progress") else {
        return Point::new(-40.0, -40.0);
    };
    Point::new(
        rect.x + rect.width * start_percent.clamp(0.0, 100.0) / 100.0,
        rect.y + (rect.height - thickness) * 0.5,
    )
}

fn bar_width_style(range: (f32, f32), color: Color, thickness: f32) -> StyleRefinement {
    let (start, end) = range;
    let width = Context::current()
        .node_rect("video-progress")
        .map(|rect| rect.width * (end - start).max(0.0) / 100.0)
        .unwrap_or(0.0);
    StyleRefinement::default()
        .width(width)
        .height(thickness)
        .background(color)
}

fn preview_point(percent_played: f32) -> Point {
    let Some(rect) = Context::current().node_rect("video-progress") else {
        return Point::new(-200.0, -200.0);
    };
    let played = percent_played.clamp(0.0, 100.0) / 100.0;
    let x = rect.x + rect.width * played - 80.0;
    let right = (rect.x + rect.width - 160.0).max(rect.x);
    Point::new(x.clamp(rect.x, right), (rect.y - 96.0).max(0.0))
}

fn knob_point(key: &str, fraction: f32, diameter: f32) -> Point {
    let Some(rect) = Context::current().node_rect(key) else {
        return Point::new(-40.0, -40.0);
    };
    let travel = (rect.width - diameter).max(0.0);
    Point::new(
        rect.x + travel * fraction.clamp(0.0, 1.0),
        rect.y + (rect.height - diameter) * 0.5,
    )
}

fn arm_clock(chrome: Chrome) {
    let follow = chrome.clone();
    Context::current().timeout("video-stage", Duration::from_millis(200), move || {
        let duration = follow.source.duration();
        let now = follow.source.presented();
        let ranges = follow.source.buffered();
        let (start, end) = ranges
            .first()
            .copied()
            .unwrap_or((Duration::ZERO, Duration::ZERO));
        follow.buffered.set((
            played_percent(start, duration),
            played_percent(end, duration),
        ));
        if !follow.scrubbing.get() {
            follow.label.set(clock_text(now, duration));
            follow.fraction.set(played_percent(now, duration));
            let playing = follow.source.playing();
            follow.playing.set(playing);
            follow
                .action
                .set(if playing { PAUSE } else { PLAY }.to_owned());
            if !follow.vol_drag.get() {
                follow.muted.set(follow.source.muted());
            }
            let fullscreen = Context::current().is_fullscreen();
            if follow.fill.get() != fullscreen {
                follow.fill.set(fullscreen);
                follow
                    .full_label
                    .set(if fullscreen { FIT } else { FULL }.to_owned());
            }
            if let Some(size) = follow.source.pixel_size()
                && follow.pixels.get() != size
            {
                follow.pixels.set(size);
            }
        }
        follow
            .cue
            .set(follow.source.cue_at(now).unwrap_or_default());
        arm_clock(follow);
    });
}

fn played_percent(at: Duration, duration: Duration) -> f32 {
    let span = duration.as_secs_f32();
    if span <= 0.0 {
        0.0
    } else {
        (at.as_secs_f32() / span * 100.0).clamp(0.0, 100.0)
    }
}

fn clock_text(now: Duration, duration: Duration) -> String {
    format!("{} / {}", stamp(now), stamp(duration))
}

fn stamp(time: Duration) -> String {
    let total = time.as_secs();
    let minutes = total / 60;
    let seconds = total % 60;
    if minutes >= 60 {
        format!("{}:{:02}:{:02}", minutes / 60, minutes % 60, seconds)
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn speed_label(rate: f32) -> String {
    if (rate - 1.0).abs() < 0.01 {
        "Normal".to_owned()
    } else {
        let text = format!("{rate:.2}");
        let trimmed = text.trim_end_matches('0').trim_end_matches('.');
        format!("{trimmed}x")
    }
}

fn menu_rows(page: MenuPage, qualities: usize) -> f32 {
    let rows = match page {
        MenuPage::Root => usize::from(qualities > 0) + 1,
        MenuPage::Quality => 2 + qualities,
        MenuPage::Speed => 1 + SPEEDS.len(),
    };
    MENU_PAD * 2.0 + rows as f32 * MENU_ROW
}

/// Room above the bar, inside the player.
fn menu_room(pixels: (u32, u32)) -> f32 {
    let player = stage_rect();
    (player.height - bar_height(pixels) - MENU_INSET).max(0.0)
}

fn menu_height(page: MenuPage, qualities: usize, pixels: (u32, u32)) -> f32 {
    let natural = menu_rows(page, qualities);
    let room = menu_room(pixels);
    if room <= 0.0 {
        return natural;
    }
    natural.min(room)
}

fn stage_rect() -> Rect {
    Context::current()
        .node_rect("video-stage")
        .unwrap_or(Rect::ZERO)
}

/// Windowed players stay at 1. Larger ones grow with the log of the short side,
/// then stop, so fullscreen controls stay a moderate size at every resolution.
fn control_scale(_pixels: (u32, u32)) -> f32 {
    let player = stage_rect();
    control_scale_for(player.width.min(player.height))
}

fn control_scale_for(short: f32) -> f32 {
    if short <= CONTROL_BASIS {
        return 1.0;
    }
    let grown = 1.0 + CONTROL_SCALE_STEP * (short / CONTROL_BASIS).ln();
    grown.min(CONTROL_SCALE_MAX)
}

fn bar_height(pixels: (u32, u32)) -> f32 {
    BAR_HEIGHT * control_scale(pixels)
}

fn bar_origin(pixels: (u32, u32)) -> Point {
    let player = stage_rect();
    Point::new(
        player.x,
        (player.y + player.height - bar_height(pixels)).max(player.y),
    )
}

fn menu_origin(height: f32, pixels: (u32, u32)) -> Point {
    let player = stage_rect();
    let width = player.width.min(MENU_WIDTH);
    Point::new(
        player.x + player.width - width,
        player.y + player.height - bar_height(pixels) - height,
    )
}

fn bar_box(pixels: (u32, u32)) -> StyleRefinement {
    let scale = control_scale(pixels);
    StyleRefinement::default()
        .width(stage_rect().width)
        .height(BAR_HEIGHT * scale)
        .font_size(13.0 * scale)
}

fn menu_box(page: MenuPage, qualities: usize, pixels: (u32, u32)) -> StyleRefinement {
    StyleRefinement::default()
        .width(stage_rect().width.min(MENU_WIDTH))
        .height(menu_height(page, qualities, pixels))
        .overflow_x(Overflow::Hidden)
        .overflow_y(Overflow::Auto)
}

fn progress_style() -> StyleRefinement {
    StyleRefinement::default()
        .direction(FlexDirection::Column)
        .justify(Justify::Center)
        .align(Align::Stretch)
        .width(percent(100.0))
        .overflow(Overflow::Hidden)
        .cursor(CursorIcon::Pointer)
}

fn bar_style() -> StyleRefinement {
    StyleRefinement::default()
        .direction(FlexDirection::Column)
        .overflow(Overflow::Hidden)
        .text_color(Color::WHITE)
}

fn menu_style() -> StyleRefinement {
    StyleRefinement::default()
        .direction(FlexDirection::Column)
        .padding(MENU_PAD)
        .radius(8.0)
        .background(Color::rgba(20, 20, 20, 230))
        .text_color(Color::WHITE)
        .font_size(13.0)
}

fn waiting_stage() -> Element {
    div()
        .key("video-waiting")
        .style(
            window_frame((0, 0))
                .align(Align::Center)
                .justify(Justify::Center),
        )
        .child(spinner())
}

fn spinner() -> Element {
    let mut wheel = div().key("video-spinner").style(
        StyleRefinement::default()
            .width(SPINNER)
            .height(SPINNER)
            .direction(FlexDirection::Column)
            .pointer_events(PointerEvents::None),
    );
    for index in 0..SPINNER_DOTS {
        let mut spoke = StyleRefinement::default()
            .width(SPINNER)
            .height(SPINNER)
            .direction(FlexDirection::Column)
            .align(Align::Center)
            .justify(Justify::Start)
            .pointer_events(PointerEvents::None);
        if index > 0 {
            spoke = spoke.margin_top(-SPINNER);
        }
        let shade = 0.15 + 0.85 * (index as f32 / (SPINNER_DOTS - 1) as f32);
        let alpha = (shade * 255.0).round() as u8;
        wheel = wheel.child(
            div()
                .key(format!("video-spinner-{index}"))
                .style(spoke)
                .child(
                    div().style(
                        StyleRefinement::default()
                            .width(SPINNER_DOT)
                            .height(SPINNER_DOT)
                            .radius(SPINNER_DOT / 2.0)
                            .background(Color::rgba(255, 255, 255, alpha))
                            .pointer_events(PointerEvents::None),
                    ),
                ),
        );
    }
    wheel
}

fn arm_spinner() {
    Context::current().animate(|motion| {
        let Some(id) = motion.find_by_key("video-spinner") else {
            return;
        };
        motion.animate(
            id,
            Motion::rotation(360.0)
                .duration(Duration::from_millis(900))
                .ease(Ease::Linear)
                .looped(),
        );
        let step = SPINNER_SWEEP / (SPINNER_DOTS - 1) as f32;
        for index in 0..SPINNER_DOTS {
            let Some(spoke) = motion.find_by_key(&format!("video-spinner-{index}")) else {
                continue;
            };
            motion.animate(
                spoke,
                Motion::rotation(step * index as f32)
                    .duration(Duration::ZERO)
                    .ease(Ease::Linear),
            );
        }
    });
}

fn loading_point() -> Point {
    let Some(rect) = Context::current().node_rect("video-stage") else {
        return Point::new(-80.0, -80.0);
    };
    Point::new(
        rect.x + (rect.width - SPINNER) * 0.5,
        rect.y + (rect.height - SPINNER) * 0.5,
    )
}

fn shell_style() -> StyleRefinement {
    StyleRefinement::default().width(STAGE_WIDTH).flex_grow(0.0)
}

fn window_frame(pixels: (u32, u32)) -> StyleRefinement {
    StyleRefinement::default()
        .width(percent(100.0))
        .height(fitted_height(pixels))
        .flex_grow(0.0)
        .background(Color::BLACK)
        .overflow(Overflow::Hidden)
        .radius(8.0)
}

fn fullscreen_frame() -> StyleRefinement {
    StyleRefinement::default()
        .width(percent(100.0))
        .height(percent(100.0))
        .background(Color::BLACK)
        .overflow(Overflow::Hidden)
}

fn fitted_height(pixels: (u32, u32)) -> f32 {
    let (width, height) = pixels;
    if width == 0 || height == 0 {
        return STAGE_MAX_HEIGHT;
    }
    let aspect = height as f32 / width as f32;
    (STAGE_WIDTH * aspect).min(STAGE_MAX_HEIGHT)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use std::sync::Mutex;

    use cappy_core::time::Instant;
    use cappy_core::{
        Application, AudioTrack, Background, ButtonState, Color, Display, FrameInput, InputEvent,
        IntoElement, Point, PointerButton, Primitive, Rect, Theme, Ui, VideoMedia, VideoPicture,
        VideoQuality, VideoSource, YuvPlanes, reactive,
    };

    use super::{BAR_HEIGHT, MENU_PAD, MENU_ROW, Stage, control_scale_for};

    struct PreviewClip {
        picture: YuvPlanes,
        preview: YuvPlanes,
    }

    impl VideoMedia for PreviewClip {
        fn id(&self) -> u64 {
            7
        }

        fn play(&self) {}

        fn pause(&self) {}

        fn playing(&self) -> bool {
            false
        }

        fn duration(&self) -> Duration {
            Duration::from_secs(10)
        }

        fn audio_tracks(&self) -> Vec<AudioTrack> {
            Vec::new()
        }

        fn selected_audio(&self) -> Option<u32> {
            None
        }

        fn select_audio(&self, _id: u32) {}

        fn picture_at(&self, _at: Duration) -> VideoPicture {
            VideoPicture {
                generation: 1,
                pts: Duration::ZERO,
                planes: self.picture.clone(),
            }
        }

        fn next_pts(&self, _at: Duration) -> Option<Duration> {
            None
        }

        fn preview_at(&self, _at: Duration) -> Option<YuvPlanes> {
            Some(self.preview.clone())
        }
    }

    #[test]
    fn dragging_the_bar_paints_the_stored_preview() {
        let _app = Application::new();
        let source = VideoSource::from_media(std::sync::Arc::new(PreviewClip {
            picture: YuvPlanes::solid(16, 16, 200, 128, 128),
            preview: YuvPlanes::solid(16, 16, 40, 128, 128),
        }));
        let stage = Stage {
            source,
            fill: reactive(false),
            controls: reactive(true),
        };
        let mut ui = Ui::new(stage.into_element(), Theme::light());
        let viewport = FrameInput::new(800, 600, 1.0);
        ui.update(viewport);
        let stage_id = ui.find_by_key("video-stage").expect("stage");
        let stage_rect = ui.node_rect(stage_id).expect("stage rect");
        ui.handle_event(InputEvent::PointerMoved {
            position: Point::new(stage_rect.x + 8.0, stage_rect.y + 8.0),
        });
        ui.update(viewport);
        let bar = ui.find_by_key("video-progress").expect("progress");
        let bar_rect = ui.node_rect(bar).expect("progress rect");
        assert!(bar_rect.width > 0.0, "progress has no width {bar_rect:?}");
        ui.handle_event(InputEvent::PointerMoved {
            position: Point::new(
                bar_rect.x + bar_rect.width * 0.5,
                bar_rect.y + bar_rect.height * 0.5,
            ),
        });
        ui.handle_event(InputEvent::PointerButton {
            button: PointerButton::Primary,
            state: ButtonState::Pressed,
        });
        ui.update(viewport);
        let thumb = ui.find_by_key("video-scrub-preview").expect("thumb");
        let style = ui.node_style(thumb).expect("thumb style");
        assert_ne!(style.layout.display, Display::None);
        let painted = ui.display_list().iter().any(|primitive| {
            matches!(
                primitive,
                Primitive::Video(video) if video.y.first() == Some(&40) && video.width == 16
            )
        });
        assert!(painted, "the scrub preview was not painted");
        let thumb_rect = ui.node_rect(thumb).expect("thumb rect");
        assert!(
            thumb_rect.y + 1.0 < bar_rect.y,
            "thumb {thumb_rect:?} should sit above the bar {bar_rect:?}"
        );
    }

    struct MenuClip {
        picture: YuvPlanes,
        rate: Mutex<f32>,
        edge: Mutex<Option<u32>>,
    }

    impl VideoMedia for MenuClip {
        fn id(&self) -> u64 {
            9
        }

        fn play(&self) {}

        fn pause(&self) {}

        fn playing(&self) -> bool {
            false
        }

        fn duration(&self) -> Duration {
            Duration::from_secs(10)
        }

        fn audio_tracks(&self) -> Vec<AudioTrack> {
            Vec::new()
        }

        fn selected_audio(&self) -> Option<u32> {
            None
        }

        fn select_audio(&self, _id: u32) {}

        fn picture_at(&self, _at: Duration) -> VideoPicture {
            VideoPicture {
                generation: 1,
                pts: Duration::ZERO,
                planes: self.picture.clone(),
            }
        }

        fn next_pts(&self, _at: Duration) -> Option<Duration> {
            None
        }

        fn playback_rate(&self) -> f32 {
            *self.rate.lock().expect("rate")
        }

        fn set_playback_rate(&self, rate: f32) {
            *self.rate.lock().expect("rate") = rate;
        }

        fn qualities(&self) -> Vec<VideoQuality> {
            (0..12)
                .map(|index| {
                    let edge = 2000 - index * 100;
                    VideoQuality {
                        edge,
                        label: format!("{edge}p"),
                    }
                })
                .collect()
        }

        fn selected_quality(&self) -> Option<u32> {
            *self.edge.lock().expect("quality")
        }

        fn select_quality(&self, edge: Option<u32>) {
            *self.edge.lock().expect("quality") = edge;
        }
    }

    fn click_key(ui: &mut Ui, key: &str, viewport: FrameInput) {
        let id = ui
            .find_by_key(key)
            .unwrap_or_else(|| panic!("missing {key}"));
        let rect = ui
            .node_rect(id)
            .unwrap_or_else(|| panic!("{key} has no rect"));
        let position = Point::new(rect.x + rect.width * 0.5, rect.y + rect.height * 0.5);
        ui.handle_event(InputEvent::PointerMoved { position });
        ui.handle_event(InputEvent::PointerButton {
            button: PointerButton::Primary,
            state: ButtonState::Pressed,
        });
        ui.handle_event(InputEvent::PointerButton {
            button: PointerButton::Primary,
            state: ButtonState::Released,
        });
        ui.update(viewport);
    }

    fn hover_stage(ui: &mut Ui, viewport: FrameInput) {
        let stage = ui
            .node_rect(ui.find_by_key("video-stage").expect("stage"))
            .expect("stage rect");
        ui.handle_event(InputEvent::PointerMoved {
            position: Point::new(stage.x + 8.0, stage.y + 8.0),
        });
        ui.update(viewport);
    }

    fn assert_inside(menu: Rect, stage: Rect, controls: Rect) {
        assert!(
            menu.x + 0.5 >= stage.x && menu.x + menu.width <= stage.x + stage.width + 0.5,
            "menu {menu:?} leaves the stage horizontally {stage:?}"
        );
        assert!(
            menu.y + 0.5 >= stage.y && menu.y + menu.height <= stage.y + stage.height + 0.5,
            "menu {menu:?} leaves the stage {stage:?}"
        );
        assert!(
            menu.y + menu.height <= controls.y + 1.0,
            "menu {menu:?} covers the bar {controls:?}"
        );
        assert!(
            menu.height <= stage.height - BAR_HEIGHT + 0.5,
            "menu height {} is taller than the picture above the bar",
            menu.height
        );
    }

    #[test]
    fn settings_nest_quality_and_speed_inside_the_picture() {
        let _app = Application::new();
        let media = std::sync::Arc::new(MenuClip {
            picture: YuvPlanes::solid(16, 16, 20, 128, 128),
            rate: Mutex::new(1.0),
            edge: Mutex::new(None),
        });
        let source = VideoSource::from_media(media.clone());
        let stage = Stage {
            source,
            fill: reactive(false),
            controls: reactive(true),
        };
        let mut ui = Ui::new(stage.into_element(), Theme::light());
        let viewport = FrameInput::new(800, 600, 1.0);
        ui.update(viewport);
        hover_stage(&mut ui, viewport);
        click_key(&mut ui, "video-settings-toggle", viewport);

        let stage_rect = ui
            .node_rect(ui.find_by_key("video-stage").expect("stage"))
            .expect("stage rect");
        let bar = ui
            .node_rect(ui.find_by_key("video-controls").expect("bar"))
            .expect("bar rect");
        let menu = ui
            .node_rect(ui.find_by_key("video-settings").expect("menu"))
            .expect("menu rect");
        assert_inside(menu, stage_rect, bar);
        assert!(
            (menu.height - (MENU_PAD * 2.0 + 2.0 * MENU_ROW)).abs() < 1.0,
            "root menu should be the two links, got {}",
            menu.height
        );
        assert!(ui.find_by_key("video-menu-quality").is_some());
        assert!(ui.find_by_key("video-menu-speed").is_some());
        assert!(ui.find_by_key("video-quality-2000").is_none());
        assert!(ui.find_by_key("video-speed-Normal").is_none());

        click_key(&mut ui, "video-menu-quality", viewport);
        assert!(ui.find_by_key("video-quality-2000").is_some());
        assert!(ui.find_by_key("video-speed-Normal").is_none());
        assert!(ui.find_by_key("video-menu-back").is_some());
        let menu = ui
            .node_rect(ui.find_by_key("video-settings").expect("menu"))
            .expect("menu rect");
        let bar = ui
            .node_rect(ui.find_by_key("video-controls").expect("bar"))
            .expect("bar rect");
        assert_inside(menu, stage_rect, bar);
        assert!(
            menu.height + 1.0 < MENU_PAD * 2.0 + 14.0 * MENU_ROW,
            "the quality list should scroll inside the picture, height {}",
            menu.height
        );

        click_key(&mut ui, "video-menu-back", viewport);
        assert!(ui.find_by_key("video-menu-speed").is_some());
        assert!(ui.find_by_key("video-quality-2000").is_none());

        click_key(&mut ui, "video-menu-quality", viewport);
        click_key(&mut ui, "video-quality-2000", viewport);
        assert_eq!(media.selected_quality(), Some(2000));
        assert_menu_closed(&ui);

        hover_stage(&mut ui, viewport);
        click_key(&mut ui, "video-settings-toggle", viewport);
        click_key(&mut ui, "video-menu-speed", viewport);
        let menu = ui
            .node_rect(ui.find_by_key("video-settings").expect("menu"))
            .expect("menu rect");
        let bar = ui
            .node_rect(ui.find_by_key("video-controls").expect("bar"))
            .expect("bar rect");
        assert_inside(menu, stage_rect, bar);
        assert!(ui.find_by_key("video-speed-0.5x").is_some());
        assert!(ui.find_by_key("video-quality-2000").is_none());
        click_key(&mut ui, "video-speed-0.5x", viewport);
        assert!((media.playback_rate() - 0.5).abs() < 0.01);
        assert_menu_closed(&ui);
    }

    fn assert_menu_closed(ui: &Ui) {
        let Some(id) = ui.find_by_key("video-settings") else {
            return;
        };
        let rect = ui.node_rect(id).expect("menu rect");
        assert!(
            rect.width <= 0.5 && rect.height <= 0.5,
            "settings menu is still open at {rect:?}"
        );
    }

    fn hover_controls(fill: bool, width: u32, height: u32) -> Ui {
        let _app = Application::new();
        let source = VideoSource::from_media(std::sync::Arc::new(PreviewClip {
            picture: YuvPlanes::solid(16, 16, 20, 128, 128),
            preview: YuvPlanes::solid(16, 16, 40, 128, 128),
        }));
        let stage = Stage {
            source,
            fill: reactive(fill),
            controls: reactive(true),
        };
        let mut ui = Ui::new(stage.into_element(), Theme::light());
        let viewport = FrameInput::new(width, height, 1.0);
        ui.update(viewport);
        let stage_rect = ui
            .node_rect(ui.find_by_key("video-stage").expect("stage"))
            .expect("stage rect");
        ui.handle_event(InputEvent::PointerMoved {
            position: Point::new(stage_rect.x + 8.0, stage_rect.y + 8.0),
        });
        ui.update(viewport);
        ui
    }

    struct PortraitClip;

    impl VideoMedia for PortraitClip {
        fn id(&self) -> u64 {
            11
        }

        fn play(&self) {}

        fn pause(&self) {}

        fn playing(&self) -> bool {
            false
        }

        fn duration(&self) -> Duration {
            Duration::from_secs(6)
        }

        fn audio_tracks(&self) -> Vec<AudioTrack> {
            Vec::new()
        }

        fn selected_audio(&self) -> Option<u32> {
            None
        }

        fn select_audio(&self, _id: u32) {}

        fn picture_at(&self, _at: Duration) -> VideoPicture {
            VideoPicture {
                generation: 1,
                pts: Duration::ZERO,
                planes: YuvPlanes::solid(9, 16, 40, 200, 80),
            }
        }

        fn next_pts(&self, _at: Duration) -> Option<Duration> {
            None
        }

        fn pixel_size(&self) -> Option<(u32, u32)> {
            Some((9, 16))
        }
    }

    #[test]
    fn a_portrait_clip_spreads_the_controls_across_the_player() {
        let _app = Application::new();
        let source = VideoSource::from_media(std::sync::Arc::new(PortraitClip));
        let stage = Stage {
            source,
            fill: reactive(false),
            controls: reactive(true),
        };
        let mut ui = Ui::new(stage.into_element(), Theme::light());
        let viewport = FrameInput::new(800, 600, 1.0);
        let start = Instant::now();
        ui.update_at(viewport, start);
        ui.update_at(viewport, start + Duration::from_millis(250));
        let player = ui
            .node_rect(ui.find_by_key("video-stage").expect("stage"))
            .expect("stage rect");
        let bar = ui
            .node_rect(ui.find_by_key("video-controls").expect("controls"))
            .expect("controls rect");
        assert!(
            (bar.x - player.x).abs() < 1.0 && (bar.width - player.width).abs() < 1.0,
            "controls {bar:?} should span the player {player:?}"
        );
        assert!(
            bar.width > player.height,
            "a portrait picture is narrower than the player, controls were {bar:?}"
        );
    }

    #[test]
    fn controls_have_no_bar_fill_and_icons_grow_with_the_picture() {
        let windowed = hover_controls(false, 800, 600);
        let bar = windowed
            .find_by_key("video-controls")
            .expect("windowed bar");
        assert_eq!(
            windowed
                .node_style(bar)
                .expect("bar style")
                .visual
                .background,
            Background::Solid(Color::TRANSPARENT)
        );
        let play = windowed
            .node_rect(windowed.find_by_key("video-play").expect("play"))
            .expect("play rect");
        assert!(
            (play.height - 32.0).abs() < 1.0,
            "windowed play control should stay 32px, got {}",
            play.height
        );

        let fullscreen = hover_controls(true, 1200, 800);
        let stage = fullscreen
            .node_rect(fullscreen.find_by_key("video-stage").expect("stage"))
            .expect("stage rect");
        let scale = control_scale_for(stage.width.min(stage.height));
        let play = fullscreen
            .node_rect(fullscreen.find_by_key("video-play").expect("play"))
            .expect("play rect");
        assert!(
            (play.height - 32.0 * scale).abs() < 1.0,
            "fullscreen play control is {} at scale {scale}, stage {stage:?}",
            play.height
        );
        assert!(
            play.height > 36.0 && play.height < 56.0,
            "fullscreen controls should stay moderate, got {}",
            play.height
        );
    }
}
