use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::*;
use crate::paint::Primitive;
use crate::reactive::{live_signal_count, signal_is_alive, signal_subscriber_count};
use crate::{
    Application, ButtonState, CanvasTick, Component, Context, Dynamic, Element, FocusScope,
    ImeEvent, InputEvent, IntoElement, Key, KeyEvent, Modifiers, PointerButton, PointerPhase,
    Signal, Singleton, SingletonOf, Slot, SoundBus, SoundClip, SoundPlayback, SurfaceCommand,
    SurfaceOptions, canvas, div, for_each, fragment, if_else, input, list_window, on_before_mount,
    on_before_unmount, on_mounted, on_unmounted, on_updated, play_sound, select, show, slot, sound,
    sound_playback, text, use_metrics, use_store, when,
};
use cappy_style::{
    Background, Color, Corners, Edges, FlexDirection, Overflow, SizeClass, StyleRefinement,
};

const VIEWPORT: FrameInput = FrameInput {
    physical_width: 800,
    physical_height: 600,
    scale_factor: 1.0,
};

fn context() -> Context {
    {
        Application::new();
        Context::current()
    }
}

fn counter(count: Signal<i32>) -> Element {
    let label = count.clone();
    div().class("app").child(
        div().class("row").key("row").children([
            text(move || format!("Count: {}", label.get())).key("label"),
            div()
                .class("btn btn-primary")
                .key("button")
                .on_click(move |_| count.update(|value| *value += 1))
                .child(text("+1")),
        ]),
    )
}

fn settled(root: Element) -> Ui {
    crate::reactive::ensure_runtime();
    let mut ui = Ui::new(root, Theme::light());
    ui.update(VIEWPORT);
    ui.prepare_frame();
    ui
}

fn center_of(ui: &Ui, key: &str) -> Point {
    let rect = ui.node_rect(ui.find_by_key(key).unwrap()).unwrap();
    Point::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
}

fn regions(outcome: UpdateOutcome) -> Vec<Rect> {
    match outcome {
        UpdateOutcome::Redraw {
            damage: Damage::Regions(regions),
        } => regions,
        other => panic!("expected partial damage, got {other:?}"),
    }
}

fn click(ui: &mut Ui, key: &str) {
    let position = center_of(ui, key);
    ui.handle_event(InputEvent::PointerMoved { position });
    for state in [ButtonState::Pressed, ButtonState::Released] {
        ui.handle_event(InputEvent::PointerButton {
            button: PointerButton::Primary,
            state,
        });
    }
}

#[test]
fn first_update_repaints_everything() {
    let cx = context();
    let mut ui = Ui::new(counter(cx.signal(0)), Theme::light());
    assert!(ui.needs_update());
    assert_eq!(
        ui.update(VIEWPORT),
        UpdateOutcome::Redraw {
            damage: Damage::Full
        }
    );
    assert_eq!(
        ui.node_text(ui.find_by_key("label").unwrap()),
        Some("Count: 0")
    );
}

#[test]
fn root_fills_the_viewport() {
    let cx = context();
    let ui = settled(counter(cx.signal(0)));
    assert_eq!(
        ui.node_rect(ui.root()),
        Some(Rect::new(0.0, 0.0, 800.0, 600.0))
    );
}

#[test]
fn nothing_changed_means_idle() {
    let cx = context();
    let mut ui = settled(counter(cx.signal(0)));
    assert!(!ui.needs_update());
    assert_eq!(ui.update(VIEWPORT), UpdateOutcome::Idle);
    assert_eq!(ui.prepare_frame().unwrap().damage, Damage::None);
}

#[test]
fn signal_change_damages_only_the_bound_text() {
    let cx = context();
    let count = cx.signal(0);
    let mut ui = settled(counter(count.clone()));
    let label = ui.find_by_key("label").unwrap();
    let before = ui.node_rect(label).unwrap();

    count.set(5);
    assert!(ui.needs_update());
    let damaged = regions(ui.update(VIEWPORT));

    assert_eq!(ui.node_text(label), Some("Count: 5"));
    assert_eq!(damaged, vec![before.union(&ui.node_rect(label).unwrap())]);
}

#[test]
fn growing_text_also_damages_the_siblings_it_pushes() {
    let cx = context();
    let count = cx.signal(0);
    let mut ui = settled(counter(count.clone()));
    let button = ui.find_by_key("button").unwrap();
    let button_before = ui.node_rect(button).unwrap();

    count.set(123_456);
    let damaged = regions(ui.update(VIEWPORT));

    let button_after = ui.node_rect(button).unwrap();
    assert_ne!(button_before, button_after);
    let covered = |rect: &Rect| damaged.iter().any(|region| region.contains_rect(rect));
    assert!(covered(&button_before) && covered(&button_after));
}

#[test]
fn clicking_runs_the_handler_and_updates_the_label() {
    let cx = context();
    let count = cx.signal(0);
    let mut ui = settled(counter(count.clone()));
    click(&mut ui, "button");
    assert_eq!(count.get_untracked(), 1);
    ui.update(VIEWPORT);
    assert_eq!(
        ui.node_text(ui.find_by_key("label").unwrap()),
        Some("Count: 1")
    );
}

#[test]
fn click_damage_stays_inside_the_row() {
    let cx = context();
    let count = cx.signal(0);
    let mut ui = settled(counter(count.clone()));
    click(&mut ui, "button");
    let damaged = regions(ui.update(VIEWPORT));
    let row = ui.node_rect(ui.find_by_key("row").unwrap()).unwrap();
    assert!(
        damaged.iter().all(|region| row.contains_rect(region)),
        "{damaged:?} vs {row:?}"
    );
}

#[test]
fn releasing_outside_the_pressed_node_does_not_click() {
    let cx = context();
    let count = cx.signal(0);
    let mut ui = settled(counter(count.clone()));
    ui.handle_event(InputEvent::PointerMoved {
        position: center_of(&ui, "button"),
    });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Pressed,
    });
    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(1.0, 1.0),
    });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Released,
    });
    assert_eq!(count.get_untracked(), 0);
}

#[test]
fn hover_applies_the_hover_variant_and_pointer_cursor() {
    let cx = context();
    let mut ui = settled(counter(cx.signal(0)));
    let button = ui.find_by_key("button").unwrap();
    let colors = ui.theme().tokens().colors.clone();

    ui.handle_event(InputEvent::PointerMoved {
        position: center_of(&ui, "button"),
    });
    let damaged = regions(ui.update(VIEWPORT));

    assert_eq!(
        ui.node_style(button).unwrap().visual.background,
        colors.primary_hover
    );
    assert_eq!(ui.cursor(), CursorIcon::Pointer);
    assert_eq!(damaged, vec![ui.node_rect(button).unwrap()]);

    ui.prepare_frame();
    ui.handle_event(InputEvent::PointerLeft);
    ui.update(VIEWPORT);
    assert_eq!(
        ui.node_style(button).unwrap().visual.background,
        colors.primary
    );
    assert_eq!(ui.cursor(), CursorIcon::Default);
}

#[test]
fn a_disabled_node_ignores_hover_click_and_the_pointer() {
    let cx = context();
    let clicks = cx.reactive(0_i32);
    let clicks_handle = clicks.clone();
    let focused = cx.reactive(false);
    let focused_handle = focused.clone();
    let open = cx.reactive(false);
    let open_handle = open.clone();
    let mut theme = Theme::light();
    theme.set_class(
        "gate:disabled",
        StyleRefinement::default().background(Color::BLACK),
    );
    theme.set_class(
        "gate:hover",
        StyleRefinement::default().background(Color::WHITE),
    );
    let root = div()
        .class("gate")
        .key("gate")
        .style(StyleRefinement::default().size(40))
        .disabled(Dynamic(move || !open_handle.get()))
        .focusable()
        .on_focus(move |is_focused| focused_handle.set(is_focused))
        .on_click(move |_| clicks_handle.update(|value| *value += 1));
    let mut ui = Ui::new(root, theme);
    ui.update(VIEWPORT);
    let gate = ui.find_by_key("gate").unwrap();
    ui.handle_event(InputEvent::PointerMoved {
        position: center_of(&ui, "gate"),
    });
    ui.update(VIEWPORT);
    assert_eq!(ui.node_style(gate).unwrap().visual.background, Color::BLACK);
    assert_eq!(ui.cursor(), CursorIcon::Default);
    let point = center_of(&ui, "gate");
    click_at(&mut ui, point.x, point.y);
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(clicks.get_untracked(), 0);
    assert!(!focused.get_untracked());

    open.set(true);
    ui.update(VIEWPORT);
    ui.handle_event(InputEvent::PointerMoved {
        position: center_of(&ui, "gate"),
    });
    ui.update(VIEWPORT);
    assert_eq!(ui.node_style(gate).unwrap().visual.background, Color::WHITE);
    assert_eq!(ui.cursor(), CursorIcon::Pointer);
    let point = center_of(&ui, "gate");
    click_at(&mut ui, point.x, point.y);
    assert_eq!(clicks.get_untracked(), 1);
}

#[test]
fn hover_handlers_fire_on_enter_and_leave() {
    let cx = context();
    let hovered = cx.signal(false);
    let hovered_flag = hovered.clone();
    let root = div().class("app").child(
        div()
            .key("target")
            .style(StyleRefinement::default().size(50))
            .on_hover(move |is_over| hovered_flag.set(is_over)),
    );
    let mut ui = settled(root);
    ui.handle_event(InputEvent::PointerMoved {
        position: center_of(&ui, "target"),
    });
    assert!(hovered.get_untracked());
    ui.handle_event(InputEvent::PointerLeft);
    assert!(!hovered.get_untracked());
}

#[test]
fn switching_theme_repaints_without_moving_anything() {
    let cx = context();
    let mut ui = settled(counter(cx.signal(0)));
    let rects: Vec<_> = (0..6)
        .map(|index| ui.node_rect(NodeId::from_index(index)))
        .collect();

    ui.set_theme(Theme::dark());
    assert_eq!(
        ui.update(VIEWPORT),
        UpdateOutcome::Redraw {
            damage: Damage::Full
        }
    );

    let after: Vec<_> = (0..6)
        .map(|index| ui.node_rect(NodeId::from_index(index)))
        .collect();
    assert_eq!(rects, after);
    assert_eq!(
        ui.node_style(ui.root()).unwrap().visual.background,
        Theme::dark().tokens().colors.background
    );
}

#[test]
fn theme_signal_shared_with_the_scene_switches_theme() {
    let cx = context();
    cx.set_themes([Theme::light(), Theme::dark()]);
    let theme = cx.current_theme();
    let cx_click = cx.clone();
    let toggle = div()
        .key("toggle")
        .style(StyleRefinement::default().size(40))
        .on_click(move |_| {
            let next = theme.with(|current| {
                if current.name() == "light" {
                    "dark"
                } else {
                    "light"
                }
            });
            cx_click.apply_theme(next);
        });
    let mut ui = Ui::new(div().class("app").child(toggle), Theme::light());
    ui.update(VIEWPORT);
    click(&mut ui, "toggle");
    ui.update(VIEWPORT);
    assert_eq!(ui.theme().name(), "dark");
}

#[test]
fn resizing_relayouts_and_repaints_everything() {
    let cx = context();
    let mut ui = settled(counter(cx.signal(0)));
    let resized = FrameInput::new(400, 300, 1.0);
    assert_eq!(
        ui.update(resized),
        UpdateOutcome::Redraw {
            damage: Damage::Full
        }
    );
    assert_eq!(
        ui.node_rect(ui.root()),
        Some(Rect::new(0.0, 0.0, 400.0, 300.0))
    );
}

#[test]
fn scale_factor_keeps_logical_layout() {
    let cx = context();
    let mut ui = settled(counter(cx.signal(0)));
    let label_rect = ui.node_rect(ui.find_by_key("label").unwrap());
    ui.update(FrameInput::new(1600, 1200, 2.0));
    assert_eq!(ui.node_rect(ui.find_by_key("label").unwrap()), label_rect);
    let frame = ui.prepare_frame().unwrap();
    assert_eq!((frame.physical_width, frame.scale_factor), (1600, 2.0));
    assert_eq!(frame.damage, Damage::Full);
}

#[test]
fn waker_fires_when_a_signal_needs_the_ui() {
    let cx = context();
    let count = cx.signal(0);
    let mut ui = settled(counter(count.clone()));
    let wakes = Rc::new(Cell::new(0));
    let counter_handle = wakes.clone();
    ui.set_waker(move || counter_handle.set(counter_handle.get() + 1));
    count.set(1);
    assert_eq!(wakes.get(), 1);
}

#[test]
fn dynamic_classes_and_styles_rebind() {
    let cx = context();
    let active = cx.signal(false);
    let active_class = active.clone();
    let active_style = active.clone();
    let root = div().class("app").child(
        div()
            .key("chip")
            .class(move || {
                if active_class.get() {
                    String::from("btn btn-primary")
                } else {
                    String::from("btn")
                }
            })
            .style(move || {
                let width = if active_style.get() { 120 } else { 80 };
                StyleRefinement::default().width(width)
            }),
    );
    let mut ui = settled(root);
    let chip = ui.find_by_key("chip").unwrap();
    active.set(true);
    ui.update(VIEWPORT);
    let style = ui.node_style(chip).unwrap();
    assert_eq!(style.visual.background, ui.theme().tokens().colors.primary);
    assert_eq!(ui.node_rect(chip).unwrap().width, 120.0);
}

#[test]
fn text_inherits_color_from_its_ancestors() {
    let cx = context();
    let ui = settled(counter(cx.signal(0)));
    let button = ui.find_by_key("button").unwrap();
    let label = ui.node_children(button)[0];
    assert_eq!(
        ui.node_style(label).unwrap().text.color,
        ui.theme().tokens().colors.on_primary
    );
}

#[test]
fn a_linear_background_is_a_quad_fill() {
    use cappy_style::{Background, linear};

    let cx = context();
    let ui = settled(
        div().style(
            StyleRefinement::default()
                .size(40)
                .background(linear(Color::BLACK, Color::WHITE).to_right()),
        ),
    );
    let Primitive::Quad(quad) = &ui.display_list()[0] else {
        panic!("the root fill must be a quad");
    };
    let Background::Linear {
        start,
        end,
        from,
        to,
    } = quad.background
    else {
        panic!("expected a linear fill");
    };
    assert_eq!((from, to), (Color::BLACK, Color::WHITE));
    assert_eq!(start.x, 0.0);
    assert_eq!(end.x, 1.0);
}

#[test]
fn shadow_repaint_covers_the_old_box_and_the_new_ink() {
    use cappy_style::shadow;

    let cx = context();
    let offset = cx.signal(0.0_f32);
    let offset_for_style = offset.clone();
    let root = div().child(div().key("card").style(move || {
        StyleRefinement::default()
            .margin(40)
            .size(40)
            .background(Color::WHITE)
            .shadow(shadow(offset_for_style.get(), 0, 0, 0, Color::BLACK))
    }));
    let mut ui = settled(root);
    let card = ui.node_rect(ui.find_by_key("card").unwrap()).unwrap();
    assert!(
        ui.display_list()
            .iter()
            .any(|primitive| matches!(primitive, Primitive::Shadow(_)))
    );
    offset.set(20.0);
    let damaged = regions(ui.update(VIEWPORT));
    let union = damaged
        .iter()
        .copied()
        .reduce(|left, right| left.union(&right))
        .expect("shadow movement damages something");
    assert!(union.x <= card.x + 0.5);
    assert!(union.right() >= card.right() + 20.0 - 0.5);
}

#[test]
fn a_background_change_without_a_shadow_stays_inside_the_box() {
    let cx = context();
    let dark = cx.signal(false);
    let dark_for_style = dark.clone();
    let root = div().child(div().key("card").style(move || {
        let color = if dark_for_style.get() {
            Color::BLACK
        } else {
            Color::WHITE
        };
        StyleRefinement::default()
            .margin(40)
            .size(40)
            .background(color)
    }));
    let mut ui = settled(root);
    let card = ui.node_rect(ui.find_by_key("card").unwrap()).unwrap();
    dark.set(true);
    let damaged = regions(ui.update(VIEWPORT));
    let union = damaged
        .iter()
        .copied()
        .reduce(|left, right| left.union(&right))
        .expect("the recolor damages the card");
    assert!(union.x >= card.x - 0.5);
    assert!(union.right() <= card.right() + 0.5);
    assert!(union.y >= card.y - 0.5);
    assert!(union.bottom() <= card.bottom() + 0.5);
}

#[test]
fn an_image_leaf_paints_its_bitmap() {
    use std::sync::Arc;

    use crate::{ImagePixels, ObjectFit, image};

    let cx = context();
    let pixels = Arc::new(
        ImagePixels::from_rgba(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 255]).expect("2x1 rgba"),
    );
    let ui = settled(
        image(pixels)
            .fit(ObjectFit::Contain)
            .key("photo")
            .style(StyleRefinement::default().size(40)),
    );
    let image = ui
        .display_list()
        .iter()
        .find_map(|primitive| match primitive {
            Primitive::Image(image) => Some(image),
            _ => None,
        })
        .expect("image primitive");
    assert_eq!(image.fit, ObjectFit::Contain);
    assert!(image.placement().dest.height < image.rect.height);
}

#[test]
fn an_image_loads_from_a_filesystem_path() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/sample.png");
    let cx = context();
    let ui = settled(
        crate::image(path)
            .key("photo")
            .style(StyleRefinement::default().size(40)),
    );
    let image = ui
        .display_list()
        .iter()
        .find_map(|primitive| match primitive {
            Primitive::Image(image) => Some(image),
            Primitive::Quad(_)
            | Primitive::Shadow(_)
            | Primitive::Text(_)
            | Primitive::Vector(_)
            | Primitive::Video(_) => None,
        })
        .expect("loaded image");
    assert_eq!((image.pixels.width(), image.pixels.height()), (32, 32));
    assert_eq!(&image.pixels.rgba()[..4], &[255, 0, 0, 128]);
}

#[test]
fn an_svg_file_paints_vectors() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/sample.svg");
    let _cx = context();
    let ui = settled(
        crate::image(path)
            .key("icon")
            .style(StyleRefinement::default().size(80)),
    );
    let vector = ui
        .display_list()
        .iter()
        .find_map(|primitive| match primitive {
            Primitive::Vector(vector) => Some(vector),
            Primitive::Image(_)
            | Primitive::Quad(_)
            | Primitive::Shadow(_)
            | Primitive::Text(_)
            | Primitive::Video(_) => None,
        })
        .expect("svg is a vector primitive");
    assert_eq!(
        (vector.picture.view_width, vector.picture.view_height),
        (64.0, 48.0)
    );
    assert_eq!(vector.picture.draws.len(), 3);
}

#[test]
fn a_video_advances_pauses_and_hides() {
    use crate::{AudioTrack, VideoSource, YuvPlanes};

    let source = VideoSource::scripted(
        vec![
            (Duration::ZERO, YuvPlanes::solid(2, 2, 10, 128, 128)),
            (
                Duration::from_millis(40),
                YuvPlanes::solid(2, 2, 200, 128, 128),
            ),
        ],
        Duration::from_millis(80),
        vec![AudioTrack {
            id: 1,
            language: "en".to_owned(),
            codec: "aac".to_owned(),
            channels: 2,
            sample_rate: 48_000,
        }],
    );
    source.select_audio(1);
    assert_eq!(source.selected_audio(), Some(1));
    source.play();
    let cx = context();
    let _cx = cx;
    let mut ui = Ui::new(
        crate::video(source.clone())
            .key("clip")
            .style(StyleRefinement::default().size(40)),
        Theme::light(),
    );
    let start = Instant::now();
    ui.update_at(VIEWPORT, start);
    ui.prepare_frame();
    assert_eq!(video_luma(&ui), 10);
    let outcome = ui.update_at(VIEWPORT, start + Duration::from_millis(40));
    assert!(outcome.needs_redraw());
    assert_eq!(video_luma(&ui), 200);
    let damaged = regions(outcome);
    let rect = ui.node_rect(ui.find_by_key("clip").unwrap()).unwrap();
    assert!(
        damaged
            .iter()
            .all(|region| rect.contains_rect(region) || region.contains_rect(&rect)),
        "{damaged:?} vs {rect:?}"
    );

    source.pause();
    ui.update_at(VIEWPORT, start + Duration::from_millis(80));
    assert_eq!(video_luma(&ui), 200);
    assert!(
        ui.frame_deadline(start + Duration::from_millis(80))
            .is_none()
    );
    let paused = VideoSource::scripted(
        vec![
            (Duration::ZERO, YuvPlanes::solid(2, 2, 10, 128, 128)),
            (
                Duration::from_millis(40),
                YuvPlanes::solid(2, 2, 200, 128, 128),
            ),
        ],
        Duration::from_millis(80),
        Vec::new(),
    );
    paused.play();
    let mut paused_ui = Ui::new(
        crate::video(paused.clone())
            .key("paused")
            .style(StyleRefinement::default().size(40)),
        Theme::light(),
    );
    paused_ui.update_at(VIEWPORT, start);
    paused.pause();
    paused_ui.update_at(VIEWPORT, start + Duration::from_millis(80));
    assert_eq!(video_luma(&paused_ui), 10);

    let hidden = VideoSource::scripted(
        vec![
            (Duration::ZERO, YuvPlanes::solid(2, 2, 10, 128, 128)),
            (
                Duration::from_millis(40),
                YuvPlanes::solid(2, 2, 200, 128, 128),
            ),
        ],
        Duration::from_millis(80),
        Vec::new(),
    );
    hidden.play();
    let mut style = StyleRefinement::default().size(40);
    style.display = Some(cappy_style::Display::None);
    let mut hidden_ui = Ui::new(
        crate::video(hidden).key("hidden").style(style),
        Theme::light(),
    );
    hidden_ui.update_at(VIEWPORT, start);
    assert!(hidden_ui.frame_deadline(start).is_none());
}

fn video_luma(ui: &Ui) -> u8 {
    let video = ui
        .display_list()
        .iter()
        .find_map(|primitive| match primitive {
            Primitive::Video(video) => Some(video),
            Primitive::Image(_)
            | Primitive::Quad(_)
            | Primitive::Shadow(_)
            | Primitive::Text(_)
            | Primitive::Vector(_) => None,
        })
        .expect("video");
    video.y[0]
}

fn a_gif_advances_when_its_delay_elapses() {
    use crate::ImageClip;

    let clip = ImageClip::decode(include_bytes!("../../fixtures/sample.gif")).expect("gif");
    let cx = context();
    let mut ui = Ui::new(
        crate::image(clip)
            .key("gif")
            .style(StyleRefinement::default().size(40)),
        Theme::light(),
    );
    let start = Instant::now();
    ui.update_at(VIEWPORT, start);
    assert_eq!(gif_pixel(&ui), [255, 0, 0, 255]);
    let outcome = ui.update_at(VIEWPORT, start + Duration::from_millis(100));
    assert!(outcome.needs_redraw());
    assert_eq!(gif_pixel(&ui), [0, 0, 255, 255]);
    assert!(
        ui.frame_deadline(start + Duration::from_millis(100))
            .is_some()
    );
}

fn gif_pixel(ui: &Ui) -> [u8; 4] {
    let image = ui
        .display_list()
        .iter()
        .find_map(|primitive| match primitive {
            Primitive::Image(image) => Some(image),
            Primitive::Quad(_)
            | Primitive::Shadow(_)
            | Primitive::Text(_)
            | Primitive::Vector(_)
            | Primitive::Video(_) => None,
        })
        .expect("gif");
    let rgba = image.pixels.rgba();
    [rgba[0], rgba[1], rgba[2], rgba[3]]
}

#[test]
fn display_list_paints_back_to_front() {
    let cx = context();
    let ui = settled(counter(cx.signal(0)));
    let list = ui.display_list();
    let Primitive::Quad(first) = &list[0] else {
        panic!("root background must come first")
    };
    assert_eq!(first.rect, Rect::new(0.0, 0.0, 800.0, 600.0));
    let texts: Vec<&str> = list
        .iter()
        .filter_map(|primitive| match primitive {
            Primitive::Text(text) => Some(&*text.text),
            Primitive::Quad(_)
            | Primitive::Shadow(_)
            | Primitive::Image(_)
            | Primitive::Vector(_)
            | Primitive::Video(_) => None,
        })
        .collect();
    assert_eq!(texts, ["Count: 0", "+1"]);
}

#[test]
fn hidden_nodes_are_not_painted_or_hit() {
    let cx = context();
    let root = div().class("app").child(
        div()
            .key("hidden")
            .style(
                StyleRefinement::default()
                    .display(cappy_style::Display::None)
                    .background(Color::BLACK),
            )
            .child(text("secret")),
    );
    let ui = settled(root);
    assert!(
        ui.display_list()
            .iter()
            .all(|primitive| !matches!(primitive, Primitive::Text(_)))
    );
    assert_eq!(ui.hit_path(Point::new(1.0, 1.0)), vec![ui.root()]);
}

#[test]
fn prepare_frame_before_update_is_none() {
    let cx = context();
    let mut ui = Ui::new(div(), Theme::light());
    assert!(ui.prepare_frame().is_none());
}

#[test]
fn component_stylesheet_covers_the_rendered_tree() {
    let cx = context();
    use std::sync::Arc;

    use crate::Component;
    use cappy_style::{Color, Stylesheet};

    fn sheet() -> Arc<Stylesheet> {
        Arc::new(
            Stylesheet::default()
                .with_class("card", StyleRefinement::default().background(Color::BLACK))
                .with_class(
                    "panel-skin",
                    StyleRefinement::default().background(Color::BLACK),
                ),
        )
    }

    fn own_sheet() -> Arc<Stylesheet> {
        Arc::new(
            Stylesheet::default()
                .with_class("card", StyleRefinement::default().background(Color::WHITE)),
        )
    }

    #[derive(Clone)]
    struct Panel {}

    impl Component for Panel {
        fn stylesheet() -> Option<Arc<Stylesheet>> {
            Some(sheet())
        }

        fn setup(&self) -> Element {
            div().class("card").key("panel").children([
                div().class("card").key("inner"),
                div().class("card").key("own").stylesheet(own_sheet()),
            ])
        }
    }

    let ui = settled(Panel {}.into_element());
    assert!(!ui.theme().has_class("panel-skin"));
    let panel = ui.node_style(ui.find_by_key("panel").unwrap()).unwrap();
    let inner = ui.node_style(ui.find_by_key("inner").unwrap()).unwrap();
    let own = ui.node_style(ui.find_by_key("own").unwrap()).unwrap();
    assert_eq!(panel.visual.background, Color::BLACK);
    assert_eq!(inner.visual.background, Color::BLACK);
    assert_eq!(own.visual.background, Color::WHITE);
}

#[test]
fn unfilled_slots_are_not_mounted() {
    let cx = context();
    let tree = div().key("root").children([
        text("a").key("a"),
        slot(Slot::<(), Element>::new(0)),
        text("b").key("b"),
    ]);
    let ui = settled(tree);
    let root = ui.find_by_key("root").unwrap();
    assert_eq!(ui.node_children(root).len(), 2);
    assert_eq!(ui.node_text(ui.find_by_key("a").unwrap()), Some("a"));
    assert_eq!(ui.node_text(ui.find_by_key("b").unwrap()), Some("b"));
}

#[derive(Clone, PartialEq, Debug)]
struct Row {
    id: u64,
    title: String,
}

fn paints(ui: &Ui, text: &str) -> bool {
    ui.display_list().iter().any(
        |primitive| matches!(primitive, Primitive::Text(painted) if painted.text.as_ref() == text),
    )
}

#[test]
fn show_hides_without_dropping_state() {
    let cx = context();
    let open = cx.signal(true);
    let label = cx.signal(String::from("one"));
    let state = Rc::new(RefCell::new(None));
    let state_slot = Rc::clone(&state);
    let open_visible = open.clone();
    let label_text = label.clone();
    let cx_view = cx.clone();
    let mut ui = settled(div().key("root").children([
        text("head").key("head"),
        show(
            move || open_visible.get(),
            move || {
                let count = cx_view.signal(1);
                state_slot.borrow_mut().replace(count.clone());
                let label_text = label_text.clone();
                text(move || format!("{}:{}", label_text.get(), count.get())).key("body")
            },
        ),
        text("tail").key("tail"),
    ]));
    let root = ui.find_by_key("root").unwrap();
    let head = ui.find_by_key("head").unwrap();
    let body = ui.find_by_key("body").unwrap();
    let tail = ui.find_by_key("tail").unwrap();
    assert_eq!(ui.node_children(root), &[head, body, tail]);
    assert_eq!(ui.node_text(body), Some("one:1"));
    let signals = live_signal_count(&crate::reactive::runtime());
    let label_subs = signal_subscriber_count(&label);
    let open_subs = signal_subscriber_count(&open);
    let count = state.borrow().clone().unwrap();

    open.set(false);
    ui.update(VIEWPORT);
    assert_eq!(ui.find_by_key("body"), Some(body));
    assert_eq!(ui.node_children(root), &[head, body, tail]);
    let hidden = ui.node_rect(body).unwrap();
    assert_eq!((hidden.width, hidden.height), (0.0, 0.0));
    assert!(!ui.hit_path(Point::new(1.0, 1.0)).contains(&body));
    assert!(!paints(&ui, "one:1"));
    let head_rect = ui.node_rect(head).unwrap();
    let tail_hidden = ui.node_rect(tail).unwrap();
    assert!(tail_hidden.x <= head_rect.x + head_rect.width + 1.0);

    label.set(String::from("two"));
    count.set(5);
    ui.update(VIEWPORT);
    assert_eq!(ui.node_text(body), Some("two:5"));
    assert!(!paints(&ui, "two:5"));
    assert_eq!(signal_subscriber_count(&label), label_subs);
    assert_eq!(signal_subscriber_count(&open), open_subs);
    assert_eq!(live_signal_count(&crate::reactive::runtime()), signals);
    assert!(signal_is_alive(&count));

    open.set(true);
    ui.update(VIEWPORT);
    assert_eq!(ui.find_by_key("body"), Some(body));
    assert_eq!(ui.node_text(body), Some("two:5"));
    assert!(paints(&ui, "two:5"));
    assert!(ui.node_rect(body).unwrap().width > 0.0);
    let body_rect = ui.node_rect(body).unwrap();
    assert!(
        ui.hit_path(Point::new(
            body_rect.x + body_rect.width / 2.0,
            body_rect.y + body_rect.height / 2.0,
        ))
        .contains(&body)
    );
    assert!(ui.node_rect(tail).unwrap().x > tail_hidden.x + 1.0);
    assert_eq!(signal_subscriber_count(&label), label_subs);
    assert_eq!(signal_subscriber_count(&open), open_subs);
    assert_eq!(live_signal_count(&crate::reactive::runtime()), signals);
    assert_eq!(count.get(), 5);
}

#[test]
fn if_else_disposes_the_branch_it_leaves() {
    let cx = context();
    let flag = cx.signal(true);
    let left = cx.signal(1);
    let right = cx.signal(2);
    let created = Rc::new(RefCell::new(None));
    let slot = Rc::clone(&created);
    let flag_branch = flag.clone();
    let left_text = left.clone();
    let right_text = right.clone();
    let cx_view = cx.clone();
    let mut ui = settled(div().key("root").children([
        text("head").key("head"),
        if_else(
            move || flag_branch.get(),
            {
                let slot = Rc::clone(&slot);
                move || {
                    let inner = cx_view.signal(9);
                    slot.borrow_mut().replace(inner);
                    let left_text = left_text.clone();
                    text(move || left_text.get().to_string()).key("branch")
                }
            },
            move || {
                let right_text = right_text.clone();
                text(move || right_text.get().to_string()).key("branch")
            },
        ),
        text("tail").key("tail"),
    ]));
    let root = ui.find_by_key("root").unwrap();
    let head = ui.find_by_key("head").unwrap();
    let tail = ui.find_by_key("tail").unwrap();
    let first = ui.find_by_key("branch").unwrap();
    assert_eq!(ui.node_children(root), &[head, first, tail]);
    assert_eq!(ui.node_text(first), Some("1"));
    let inner = created.borrow().clone().unwrap();
    assert_eq!(signal_subscriber_count(&left), 1);
    assert_eq!(signal_subscriber_count(&right), 0);
    assert_eq!(signal_subscriber_count(&flag), 1);
    let while_then = live_signal_count(&crate::reactive::runtime());

    flag.set(false);
    ui.update(VIEWPORT);
    let other = ui.find_by_key("branch").unwrap();
    assert_ne!(other, first);
    assert_eq!(ui.node_children(root), &[head, other, tail]);
    assert_eq!(ui.node_text(other), Some("2"));
    assert!(!signal_is_alive(&inner));
    assert_eq!(signal_subscriber_count(&left), 0);
    assert_eq!(signal_subscriber_count(&right), 1);
    assert_eq!(signal_subscriber_count(&flag), 1);
    assert!(live_signal_count(&crate::reactive::runtime()) < while_then);

    flag.set(true);
    ui.update(VIEWPORT);
    let again = ui.find_by_key("branch").unwrap();
    assert_ne!(again, first);
    assert_ne!(again, other);
    let restarted = created.borrow().clone().unwrap();
    assert_ne!(restarted, inner);
    assert!(signal_is_alive(&restarted));
    assert_eq!(restarted.get(), 9);
    assert_eq!(signal_subscriber_count(&left), 1);
    assert_eq!(signal_subscriber_count(&right), 0);

    for _ in 0..4 {
        flag.set(false);
        ui.update(VIEWPORT);
        flag.set(true);
        ui.update(VIEWPORT);
    }
    assert_eq!(signal_subscriber_count(&left), 1);
    assert_eq!(signal_subscriber_count(&right), 0);
    assert_eq!(signal_subscriber_count(&flag), 1);
    assert_eq!(ui.node_children(root).len(), 3);
}

#[test]
fn if_without_else_removes_its_content() {
    let cx = context();
    let open = cx.signal(true);
    let open_visible = open.clone();
    let mut ui = settled(div().key("root").children([
        text("head").key("head"),
        if_else(
            move || open_visible.get(),
            || text("yes").key("yes"),
            || fragment(Vec::<Element>::new()),
        ),
        text("tail").key("tail"),
    ]));
    let root = ui.find_by_key("root").unwrap();
    let head = ui.find_by_key("head").unwrap();
    let yes = ui.find_by_key("yes").unwrap();
    let tail = ui.find_by_key("tail").unwrap();
    assert_eq!(ui.node_children(root), &[head, yes, tail]);

    open.set(false);
    ui.update(VIEWPORT);
    assert!(ui.find_by_key("yes").is_none());
    assert_eq!(ui.node_children(root), &[head, tail]);

    open.set(true);
    ui.update(VIEWPORT);
    let fresh = ui.find_by_key("yes").unwrap();
    assert_ne!(fresh, yes);
    assert_eq!(ui.node_children(root), &[head, fresh, tail]);
}

#[test]
fn for_keeps_rows_by_key() {
    let cx = context();
    let items = cx.signal(vec![
        Row {
            id: 1,
            title: "a".into(),
        },
        Row {
            id: 2,
            title: "b".into(),
        },
    ]);
    let rows = Rc::new(RefCell::new(Vec::new()));
    let captured = Rc::clone(&rows);
    let items_source = items.clone();
    let mut ui = settled(div().key("root").children([
        text("head").key("head"),
        for_each(
            move |visit| {
                items_source.with(|list| {
                    for item in list {
                        visit(item);
                    }
                });
            },
            |item| &item.id,
            {
                let captured = Rc::clone(&captured);
                move |item: Signal<Row>| {
                    captured.borrow_mut().push(item.clone());
                    let key = item.with_untracked(|row| row.id.to_string());
                    text(move || item.with(|row| row.title.clone())).key(key)
                }
            },
        ),
        text("tail").key("tail"),
    ]));
    let root = ui.find_by_key("root").unwrap();
    let head = ui.find_by_key("head").unwrap();
    let tail = ui.find_by_key("tail").unwrap();
    let first = ui.find_by_key("1").unwrap();
    let second = ui.find_by_key("2").unwrap();
    assert_eq!(ui.node_children(root), &[head, first, second, tail]);
    let row_signals = rows.borrow().clone();
    assert_eq!(row_signals.len(), 2);
    let signals = live_signal_count(&crate::reactive::runtime());
    assert_eq!(signal_subscriber_count(&items), 1);

    items.set(vec![
        Row {
            id: 2,
            title: "b".into(),
        },
        Row {
            id: 1,
            title: "a".into(),
        },
    ]);
    ui.update(VIEWPORT);
    assert_eq!(ui.find_by_key("1"), Some(first));
    assert_eq!(ui.find_by_key("2"), Some(second));
    assert_eq!(ui.node_children(root), &[head, second, first, tail]);
    assert_eq!(rows.borrow().len(), 2);
    assert_eq!(live_signal_count(&crate::reactive::runtime()), signals);
    assert!(signal_is_alive(&row_signals[0]));
    assert!(signal_is_alive(&row_signals[1]));

    items.set(vec![
        Row {
            id: 2,
            title: "b2".into(),
        },
        Row {
            id: 1,
            title: "a".into(),
        },
    ]);
    ui.update(VIEWPORT);
    assert_eq!(ui.node_text(second), Some("b2"));
    assert_eq!(ui.node_text(first), Some("a"));
    assert_eq!(row_signals[1].with_untracked(|row| row.title.clone()), "b2");
    assert_eq!(ui.find_by_key("1"), Some(first));
    assert_eq!(live_signal_count(&crate::reactive::runtime()), signals);
    assert_eq!(rows.borrow().len(), 2);

    items.set(vec![Row {
        id: 1,
        title: "a".into(),
    }]);
    ui.update(VIEWPORT);
    assert_eq!(ui.find_by_key("1"), Some(first));
    assert!(ui.find_by_key("2").is_none());
    assert!(!signal_is_alive(&row_signals[1]));
    assert_eq!(signal_subscriber_count(&row_signals[1]), 0);
    assert!(signal_is_alive(&row_signals[0]));
    assert_eq!(ui.node_children(root), &[head, first, tail]);
    assert_eq!(signal_subscriber_count(&items), 1);

    let after_delete = live_signal_count(&crate::reactive::runtime());
    items.set(vec![Row {
        id: 1,
        title: "a".into(),
    }]);
    ui.update(VIEWPORT);
    assert_eq!(live_signal_count(&crate::reactive::runtime()), after_delete);
    assert_eq!(ui.find_by_key("1"), Some(first));
    assert_eq!(rows.borrow().len(), 2);
}

#[test]
#[should_panic(expected = "duplicate key in for")]
fn duplicate_for_key_panics() {
    let cx = context();
    let items = cx.signal(vec![1_u64, 1]);
    let _ui = Ui::new(
        for_each(
            move |visit| {
                items.with(|list| {
                    for item in list {
                        visit(item);
                    }
                });
            },
            |item| item,
            |_item| text("x"),
        ),
        Theme::light(),
    );
}

#[test]
fn switching_if_disposes_hidden_show_rows_and_nested_if() {
    let cx = context();
    let outer = cx.signal(true);
    let panel = cx.signal(true);
    let shown = cx.signal(String::from("keep"));
    let nested = cx.signal(String::from("nest"));
    let items = cx.signal(vec![
        Row {
            id: 1,
            title: "a".into(),
        },
        Row {
            id: 2,
            title: "b".into(),
        },
    ]);
    let rows = Rc::new(RefCell::new(Vec::new()));
    let inner_state = Rc::new(RefCell::new(None));
    let outer_branch = outer.clone();
    let panel_open = panel.clone();
    let shown_text = shown.clone();
    let nested_text = nested.clone();
    let items_source = items.clone();
    let cx_view = cx.clone();
    let mut ui = settled(if_else(
        move || outer_branch.get(),
        {
            let rows = Rc::clone(&rows);
            let inner_state = Rc::clone(&inner_state);
            move || {
                let cx_view = cx_view.clone();
                fragment([
                    show(
                        {
                            let panel_open = panel_open.clone();
                            move || panel_open.get()
                        },
                        {
                            let shown_text = shown_text.clone();
                            move || {
                                let shown_text = shown_text.clone();
                                text(move || shown_text.get()).key("hidden-show")
                            }
                        },
                    ),
                    for_each(
                        {
                            let items_source = items_source.clone();
                            move |visit| {
                                items_source.with(|list| {
                                    for item in list {
                                        visit(item);
                                    }
                                });
                            }
                        },
                        |item| &item.id,
                        {
                            let rows = Rc::clone(&rows);
                            move |item: Signal<Row>| {
                                rows.borrow_mut().push(item.clone());
                                text(move || item.with(|row| row.title.clone()))
                            }
                        },
                    ),
                    if_else(
                        || true,
                        {
                            let inner_state = Rc::clone(&inner_state);
                            let nested_text = nested_text.clone();
                            move || {
                                let state = cx_view.signal(3);
                                inner_state.borrow_mut().replace(state);
                                let nested_text = nested_text.clone();
                                text(move || nested_text.get()).key("nested")
                            }
                        },
                        || text("no"),
                    ),
                ])
            }
        },
        || text("other").key("other"),
    ));

    let hidden = ui.find_by_key("hidden-show").unwrap();
    assert_eq!(ui.node_text(hidden), Some("keep"));
    assert_eq!(
        ui.node_text(ui.find_by_key("nested").unwrap()),
        Some("nest")
    );
    assert_eq!(signal_subscriber_count(&shown), 1);
    assert_eq!(signal_subscriber_count(&nested), 1);
    assert_eq!(signal_subscriber_count(&items), 1);
    let row_signals = rows.borrow().clone();
    assert_eq!(row_signals.len(), 2);
    let state = inner_state.borrow().clone().unwrap();
    assert!(row_signals.iter().all(|row| signal_is_alive(&*row)));
    assert!(signal_is_alive(&state));

    panel.set(false);
    ui.update(VIEWPORT);
    assert_eq!(ui.find_by_key("hidden-show"), Some(hidden));
    assert_eq!(ui.node_rect(hidden).unwrap().width, 0.0);
    assert_eq!(signal_subscriber_count(&shown), 1);
    assert_eq!(signal_subscriber_count(&nested), 1);
    assert_eq!(signal_subscriber_count(&items), 1);
    assert!(row_signals.iter().all(|row| signal_is_alive(&*row)));
    assert!(signal_is_alive(&state));
    assert!(ui.find_by_key("nested").is_some());

    outer.set(false);
    ui.update(VIEWPORT);
    assert_eq!(
        ui.node_text(ui.find_by_key("other").unwrap()),
        Some("other")
    );
    assert!(ui.find_by_key("hidden-show").is_none());
    assert!(ui.find_by_key("nested").is_none());
    assert_eq!(signal_subscriber_count(&shown), 0);
    assert_eq!(signal_subscriber_count(&nested), 0);
    assert_eq!(signal_subscriber_count(&items), 0);
    assert_eq!(signal_subscriber_count(&panel), 0);
    assert!(row_signals.iter().all(|row| !signal_is_alive(&*row)));
    assert!(
        row_signals
            .iter()
            .all(|row| signal_subscriber_count(&*row) == 0)
    );
    assert!(!signal_is_alive(&state));
    assert_eq!(signal_subscriber_count(&state), 0);
}

#[test]
fn switching_branches_and_rows_reuses_slots() {
    let cx = context();
    let flag = cx.signal(true);
    let items = cx.signal(vec![1_u64, 2]);
    let flag_branch = flag.clone();
    let items_source = items.clone();
    let mut ui = settled(div().children([
        if_else(
            move || flag_branch.get(),
            || text(|| "yes".to_owned()).key("branch"),
            || text(|| "no".to_owned()).key("branch"),
        ),
        for_each(
            move |visit| {
                items_source.with(|list| {
                    for item in list {
                        visit(item);
                    }
                });
            },
            |item| item,
            |item| text(move || item.get().to_string()),
        ),
    ]));
    let nodes = ui.node_slots();
    let bindings = ui.binding_slots();
    let signals = live_signal_count(&crate::reactive::runtime());
    for turn in 0..40 {
        flag.update(|value| *value = !*value);
        if turn % 2 == 0 {
            items.set(vec![1]);
        } else {
            items.set(vec![1, 2]);
        }
        ui.update(VIEWPORT);
    }
    assert_eq!(ui.node_text(ui.find_by_key("branch").unwrap()), Some("yes"));
    assert_eq!(ui.node_slots(), nodes);
    assert_eq!(ui.binding_slots(), bindings);
    assert_eq!(live_signal_count(&crate::reactive::runtime()), signals);
}

#[test]
fn add_and_drop_returns_resources_to_the_baseline() {
    let cx = context();
    let items = cx.signal(Vec::<u64>::new());
    let items_source = items.clone();
    let cx_row = cx.clone();
    let mut ui = settled(div().child(for_each(
        move |visit| {
            items_source.with(|list| {
                for item in list {
                    visit(item);
                }
            });
        },
        |item| item,
        move |item| {
            let flag = cx_row.signal(false);
            let shown = flag.clone();
            let id = item.get_untracked();
            div().key(format!("row-{id}")).children([
                text(move || item.get().to_string()).key(format!("label-{id}")),
                text(move || {
                    if shown.get() {
                        "on".to_owned()
                    } else {
                        "off".to_owned()
                    }
                }),
                div()
                    .on_click(move |_| flag.update(|value| *value = !*value))
                    .child(text("Drop")),
            ])
        },
    )));
    let baseline = ui.resources();
    let mut peak_at_thirty = None;
    for round in 0..3 {
        for count in [30_usize, 0, 20, 0, 25, 0, 10, 0] {
            items.set(
                (0..count)
                    .map(|index| round * 1000 + index as u64)
                    .collect(),
            );
            ui.update(VIEWPORT);
            if count == 30 {
                let held = ui.resources();
                if let Some(first) = peak_at_thirty {
                    assert_eq!(held, first);
                } else {
                    peak_at_thirty = Some(held);
                }
            }
        }
    }
    assert_eq!(ui.resources(), baseline);
    assert!(ui.find_by_key("row-0").is_none());
}

#[test]
fn a_long_list_mounts_only_the_visible_window_plus_a_buffer() {
    let cx = context();
    let calls = Rc::new(Cell::new(0));
    let mut ui = settled(scroll_window(80.0, 20.0, 1, || 50, counted_row(&calls)));
    assert_eq!(calls.get(), 5);
    assert_mounted(&ui, &[0, 1, 2, 3, 4]);
    assert_absent(&ui, &[5, 49]);
    let scroller = ui.node_rect(ui.find_by_key("scroller").unwrap()).unwrap();
    let first = ui.node_rect(ui.find_by_key("row-0").unwrap()).unwrap();
    let buffer = ui.node_rect(ui.find_by_key("row-4").unwrap()).unwrap();
    close_to(first.y, scroller.y);
    close_to(first.height, 20.0);
    close_to(buffer.y, scroller.bottom());
    assert_eq!(ui.update(VIEWPORT), UpdateOutcome::Idle);

    cx.set_scroll_offset("scroller", Point::new(0.0, 10_000.0));
    ui.update(VIEWPORT);
    assert_mounted(&ui, &[45, 46, 49]);
    assert_absent(&ui, &[0, 44]);
    let scroller = ui.node_rect(ui.find_by_key("scroller").unwrap()).unwrap();
    let at_top = ui.node_rect(ui.find_by_key("row-46").unwrap()).unwrap();
    let last = ui.node_rect(ui.find_by_key("row-49").unwrap()).unwrap();
    close_to(at_top.y, scroller.y);
    close_to(last.bottom(), scroller.bottom());
}

#[test]
fn scrolling_reuses_rows_that_stay_in_the_window() {
    let cx = context();
    let calls = Rc::new(Cell::new(0));
    let mut ui = settled(scroll_window(80.0, 20.0, 1, || 50, counted_row(&calls)));
    let kept = ui.find_by_key("row-1").unwrap();
    let edge = ui.find_by_key("row-4").unwrap();
    assert_eq!(calls.get(), 5);

    cx.set_scroll_offset("scroller", Point::new(0.0, 15.0));
    ui.update(VIEWPORT);
    assert_eq!(ui.find_by_key("row-1"), Some(kept));
    assert_eq!(ui.find_by_key("row-4"), Some(edge));
    assert!(ui.find_by_key("row-5").is_some());
    assert!(ui.find_by_key("row-6").is_none());
    assert_eq!(calls.get(), 6);

    let entered = ui.find_by_key("row-5").unwrap();
    cx.set_scroll_offset("scroller", Point::new(0.0, 19.0));
    ui.update(VIEWPORT);
    assert_eq!(ui.find_by_key("row-1"), Some(kept));
    assert_eq!(ui.find_by_key("row-5"), Some(entered));
    assert_eq!(calls.get(), 6);
    ui.prepare_frame();
    assert!(!ui.needs_update());
    assert_eq!(ui.update(VIEWPORT), UpdateOutcome::Idle);

    cx.set_scroll_offset("scroller", Point::new(0.0, 200.0));
    ui.update(VIEWPORT);
    assert!(ui.find_by_key("row-1").is_none());
    assert!(ui.find_by_key("row-5").is_none());
    assert_mounted(&ui, &[9, 14]);
    assert_absent(&ui, &[8, 15]);
    assert_eq!(calls.get(), 12);
}

#[test]
fn shrinking_the_list_drops_rows_past_the_end_and_updates_text() {
    let cx = context();
    let items = cx.signal(
        (0..10)
            .map(|index| format!("row {index}"))
            .collect::<Vec<_>>(),
    );
    let calls = Rc::new(Cell::new(0));
    let counted = items.clone();
    let source = items.clone();
    let built = Rc::clone(&calls);
    let mut ui = settled(scroll_window(
        80.0,
        20.0,
        1,
        move || counted.with(|list| list.len()),
        move |index| {
            built.set(built.get() + 1);
            let source = source.clone();
            text(move || source.with(|list| list.get(index).cloned().unwrap_or_default()))
                .key(format!("row-{index}"))
        },
    ));
    let first = ui.find_by_key("row-0").unwrap();
    assert_eq!(ui.node_text(first), Some("row 0"));
    assert_eq!(calls.get(), 5);

    items.update(|list| list[0] = "changed".into());
    ui.update(VIEWPORT);
    assert_eq!(ui.find_by_key("row-0"), Some(first));
    assert_eq!(ui.node_text(first), Some("changed"));
    assert_eq!(calls.get(), 5);

    items.set(vec!["changed".into(), "tail".into()]);
    ui.update(VIEWPORT);
    assert_eq!(ui.find_by_key("row-0"), Some(first));
    assert_eq!(ui.node_text(first), Some("changed"));
    assert_eq!(ui.node_text(ui.find_by_key("row-1").unwrap()), Some("tail"));
    assert_absent(&ui, &[2, 3, 4]);
    assert_eq!(calls.get(), 5);
}

#[test]
fn dropping_the_window_disposes_its_rows() {
    let cx = context();
    let open = cx.signal(true);
    let flag = open.clone();
    let mut ui = settled(if_else(
        move || flag.get(),
        || scroll_window(80.0, 20.0, 1, || 8, row_slot),
        || text("closed").key("closed"),
    ));
    assert!(ui.find_by_key("row-0").is_some());
    open.set(false);
    ui.update(VIEWPORT);
    assert!(ui.find_by_key("row-0").is_none());
    assert_eq!(
        ui.node_text(ui.find_by_key("closed").unwrap()),
        Some("closed")
    );
    let baseline = ui.resources();
    open.set(true);
    ui.update(VIEWPORT);
    assert!(ui.find_by_key("row-0").is_some());
    assert_absent(&ui, &[5, 6, 7]);
    open.set(false);
    ui.update(VIEWPORT);
    assert_eq!(ui.resources(), baseline);
}

#[test]
fn a_taller_scrollport_mounts_more_rows() {
    let cx = context();
    let height = cx.signal(40.0);
    let read = height.clone();
    let calls = Rc::new(Cell::new(0));
    let built = Rc::clone(&calls);
    let mut ui = settled(
        div().child(
            div()
                .key("scroller")
                .style(move || {
                    StyleRefinement::default()
                        .direction(FlexDirection::Column)
                        .width(120)
                        .height(read.get())
                        .overflow_y(Overflow::Auto)
                })
                .child(list_window(
                    "scroller",
                    || 20,
                    20.0,
                    1,
                    move |index| {
                        built.set(built.get() + 1);
                        row_slot(index)
                    },
                )),
        ),
    );
    assert_mounted(&ui, &[0, 1, 2]);
    assert_absent(&ui, &[3]);
    let kept = ui.find_by_key("row-0").unwrap();
    assert_eq!(calls.get(), 3);

    height.set(80.0);
    ui.update(VIEWPORT);
    assert_eq!(ui.find_by_key("row-0"), Some(kept));
    assert_mounted(&ui, &[0, 1, 2, 3, 4]);
    assert_absent(&ui, &[5]);
    assert_eq!(calls.get(), 5);
}

#[test]
fn a_missing_scrollport_mounts_no_rows() {
    let cx = context();
    let read = cx.clone();
    let mut ui = settled(scrolled_offset_probe(
        list_window("absent", || 10, 20.0, 1, row_slot),
        read,
    ));
    assert!(ui.find_by_key("row-0").is_none());
    assert_eq!(ui.node_text(ui.find_by_key("offset").unwrap()), Some("0"));

    cx.set_scroll_offset("scroller", Point::new(0.0, 1_000.0));
    ui.update(VIEWPORT);
    assert!(ui.find_by_key("row-0").is_none());
    assert_eq!(ui.node_text(ui.find_by_key("offset").unwrap()), Some("120"));
}

#[test]
fn a_non_positive_extent_mounts_no_rows() {
    let cx = context();
    let read = cx.clone();
    let mut ui = settled(scrolled_offset_probe(
        list_window("scroller", || 10, 0.0, 1, row_slot),
        read,
    ));
    assert!(ui.find_by_key("row-0").is_none());
    cx.set_scroll_offset("scroller", Point::new(0.0, 1_000.0));
    ui.update(VIEWPORT);
    assert!(ui.find_by_key("row-0").is_none());
    assert_eq!(ui.node_text(ui.find_by_key("offset").unwrap()), Some("0"));
}

fn scroll_window(
    height: f32,
    extent: f32,
    buffer: usize,
    count: impl Fn() -> usize + 'static,
    view: impl Fn(usize) -> Element + 'static,
) -> Element {
    div().child(
        div()
            .key("scroller")
            .style(
                StyleRefinement::default()
                    .direction(FlexDirection::Column)
                    .width(120)
                    .height(height)
                    .overflow_y(Overflow::Auto),
            )
            .child(list_window("scroller", count, extent, buffer, view)),
    )
}

fn scrolled_offset_probe(window: Element, read: Context) -> Element {
    div().children([
        div()
            .key("scroller")
            .style(
                StyleRefinement::default()
                    .direction(FlexDirection::Column)
                    .width(120)
                    .height(80)
                    .overflow_y(Overflow::Auto),
            )
            .child(window),
        text(move || {
            read.scroll_offset("scroller")
                .map(|offset| format!("{}", offset.y as i32))
                .unwrap_or_else(|| "none".into())
        })
        .key("offset"),
    ])
}

fn counted_row(calls: &Rc<Cell<usize>>) -> impl Fn(usize) -> Element + 'static {
    let calls = Rc::clone(calls);
    move |index| {
        calls.set(calls.get() + 1);
        row_slot(index)
    }
}

fn row_slot(index: usize) -> Element {
    div()
        .key(format!("row-{index}"))
        .style(StyleRefinement::default().height(20.0).flex_shrink(0.0))
        .child(text(index.to_string()))
}

fn assert_mounted(ui: &Ui, indexes: &[usize]) {
    for index in indexes {
        assert!(
            ui.find_by_key(&format!("row-{index}")).is_some(),
            "row {index} should be mounted"
        );
    }
}

fn assert_absent(ui: &Ui, indexes: &[usize]) {
    for index in indexes {
        assert!(
            ui.find_by_key(&format!("row-{index}")).is_none(),
            "row {index} should be unmounted"
        );
    }
}

fn close_to(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() < 0.5,
        "{actual} is not near {expected}"
    );
}

fn scroll_column(overflow: Overflow) -> Element {
    div().child(
        div()
            .key("scroller")
            .style(
                StyleRefinement::default()
                    .direction(FlexDirection::Column)
                    .width(120)
                    .height(80)
                    .overflow_y(overflow),
            )
            .child(
                div().key("tall").style(
                    StyleRefinement::default()
                        .width(100)
                        .height(200)
                        .flex_shrink(0.0)
                        .background(Color::BLACK),
                ),
            ),
    )
}

#[test]
fn visual_motion_above_the_scroll_clip_does_not_enlarge_damage() {
    let cx = context();
    let start = Instant::now();
    let mut ui = Ui::new(clipped_motion_column(), Theme::light());
    ui.update_at(VIEWPORT, start);
    let scroller_id = ui.find_by_key("scroller").unwrap();
    let box_id = ui.find_by_key("box").unwrap();
    ui.jump_scroll(scroller_id, true, 20.0);
    ui.update_at(VIEWPORT, start);
    ui.prepare_frame();

    let scroller = ui.node_rect(scroller_id).unwrap();
    let hidden = ui.node_rect(box_id).unwrap();
    assert!(hidden.y < scroller.y);
    assert!(hidden.bottom() > scroller.y);

    ui.animate(
        box_id,
        Motion::background(Color::rgb(220, 40, 40)).duration(Duration::from_millis(200)),
    );
    let stepped = ui.update_at(VIEWPORT, start + Duration::from_millis(40));
    let UpdateOutcome::Redraw { damage } = stepped else {
        panic!("expected a redraw, got {stepped:?}");
    };
    let regions = damage.rects(VIEWPORT.logical_size());
    assert!(!regions.is_empty());
    for region in &regions {
        assert_eq!(
            region.intersection(&scroller),
            Some(*region),
            "hidden pixels above the clip are in {region:?}, scroller {scroller:?}"
        );
    }
}

fn clipped_motion_column() -> Element {
    div().child(
        div()
            .key("scroller")
            .style(
                StyleRefinement::default()
                    .direction(FlexDirection::Column)
                    .width(120)
                    .height(80)
                    .overflow_y(Overflow::Auto),
            )
            .children([
                div().key("box").style(
                    StyleRefinement::default()
                        .width(100)
                        .height(40)
                        .flex_shrink(0.0)
                        .background(Color::BLACK),
                ),
                div().style(
                    StyleRefinement::default()
                        .width(100)
                        .height(200)
                        .flex_shrink(0.0),
                ),
            ]),
    )
}

fn settle_scroll(ui: &mut Ui, start: Instant) {
    let mut now = start;
    for _ in 0..40 {
        now += Duration::from_millis(16);
        ui.update_at(VIEWPORT, now);
        if !ui.needs_update() {
            return;
        }
    }
    panic!("scroll ease did not reach its target");
}

#[test]
fn overflow_auto_clips_layout_eases_to_the_wheel_target_and_stops() {
    let cx = context();
    let start = Instant::now();
    let mut ui = Ui::new(scroll_column(Overflow::Auto), Theme::light());
    ui.update_at(VIEWPORT, start);
    ui.prepare_frame();
    let scroller = ui.node_rect(ui.find_by_key("scroller").unwrap()).unwrap();
    let tall_id = ui.find_by_key("tall").unwrap();
    let before = ui.node_rect(tall_id).unwrap();
    assert_eq!(scroller.height, 80.0);
    assert_eq!(before.height, 200.0);

    let clip = ui
        .display_list()
        .iter()
        .find_map(|primitive| match primitive {
            Primitive::Quad(quad) if quad.rect == before => quad.clip,
            _ => None,
        });
    let clip = clip.expect("the tall box paints a quad");
    assert_eq!(clip.y, scroller.y);
    assert_eq!(clip.height, scroller.height);
    assert!(
        ui.display_list().iter().any(|primitive| {
            matches!(
                primitive,
                Primitive::Quad(quad)
                    if quad.rect.width == 4.0 && scroller.contains_rect(&quad.rect)
            )
        }),
        "an overflowing auto box paints a thumb inside the scrollport"
    );

    let below = Point::new(scroller.x + 8.0, scroller.bottom() + 10.0);
    assert!(!ui.hit_path(below).contains(&tall_id));
    let inside = Point::new(scroller.x + 8.0, scroller.y + 8.0);
    assert!(ui.hit_path(inside).contains(&tall_id));

    ui.handle_event(InputEvent::PointerMoved { position: inside });
    ui.handle_event(InputEvent::Wheel {
        delta: Point::new(0.0, -40.0),
    });
    ui.update_at(VIEWPORT, start);
    assert_eq!(ui.node_rect(tall_id).unwrap().y, before.y);
    assert!(ui.needs_update());

    let stepped = ui.update_at(VIEWPORT, start + Duration::from_millis(32));
    let moved = before.y - ui.node_rect(tall_id).unwrap().y;
    assert!(moved > 1.0 && moved < 40.0, "eased {moved} px");
    match stepped {
        UpdateOutcome::Redraw {
            damage: Damage::Regions(regions),
        } => {
            assert!(!regions.is_empty());
            for region in regions {
                assert_eq!(region.intersection(&scroller), Some(region));
            }
        }
        other => panic!("expected clipped damage, got {other:?}"),
    }

    settle_scroll(&mut ui, start + Duration::from_millis(32));
    assert!(!ui.needs_update());
    assert!((ui.node_rect(tall_id).unwrap().y - (before.y - 40.0)).abs() < 0.5);
}

#[test]
fn overflow_hidden_clips_without_scrolling() {
    let cx = context();
    let start = Instant::now();
    let mut ui = Ui::new(scroll_column(Overflow::Hidden), Theme::light());
    ui.update_at(VIEWPORT, start);
    let scroller = ui.node_rect(ui.find_by_key("scroller").unwrap()).unwrap();
    let tall_id = ui.find_by_key("tall").unwrap();
    let before = ui.node_rect(tall_id).unwrap().y;
    let inside = Point::new(scroller.x + 8.0, scroller.y + 8.0);
    ui.handle_event(InputEvent::PointerMoved { position: inside });
    ui.handle_event(InputEvent::Wheel {
        delta: Point::new(0.0, -40.0),
    });
    ui.update_at(VIEWPORT, start + Duration::from_millis(32));
    assert_eq!(ui.node_rect(tall_id).unwrap().y, before);
    assert!(!ui.needs_update());
    let below = Point::new(scroller.x + 8.0, scroller.bottom() + 10.0);
    assert!(!ui.hit_path(below).contains(&tall_id));
}

#[test]
fn nested_scroll_gives_leftover_wheel_to_the_parent() {
    let cx = context();
    let root = div().child(
        div()
            .key("outer")
            .style(
                StyleRefinement::default()
                    .direction(FlexDirection::Column)
                    .width(140)
                    .height(120)
                    .overflow_y(Overflow::Auto),
            )
            .children([
                div()
                    .key("inner")
                    .style(
                        StyleRefinement::default()
                            .direction(FlexDirection::Column)
                            .width(120)
                            .height(80)
                            .flex_shrink(0.0)
                            .overflow_y(Overflow::Auto),
                    )
                    .child(
                        div().key("inner-body").style(
                            StyleRefinement::default()
                                .height(200)
                                .flex_shrink(0.0)
                                .background(Color::BLACK),
                        ),
                    ),
                div().key("outer-body").style(
                    StyleRefinement::default()
                        .height(200)
                        .flex_shrink(0.0)
                        .background(Color::BLACK),
                ),
            ]),
    );
    let start = Instant::now();
    let mut ui = Ui::new(root, Theme::light());
    ui.update_at(VIEWPORT, start);
    let inner = ui.node_rect(ui.find_by_key("inner").unwrap()).unwrap();
    let inner_body = ui
        .node_rect(ui.find_by_key("inner-body").unwrap())
        .unwrap()
        .y;
    let outer_body = ui
        .node_rect(ui.find_by_key("outer-body").unwrap())
        .unwrap()
        .y;
    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(inner.x + 4.0, inner.y + 4.0),
    });
    ui.handle_event(InputEvent::Wheel {
        delta: Point::new(0.0, -1000.0),
    });
    settle_scroll(&mut ui, start);
    assert!(!ui.needs_update());
    let inner_after = ui.node_rect(ui.find_by_key("inner").unwrap()).unwrap().y;
    let inner_body_after = ui
        .node_rect(ui.find_by_key("inner-body").unwrap())
        .unwrap()
        .y;
    let outer_body_after = ui
        .node_rect(ui.find_by_key("outer-body").unwrap())
        .unwrap()
        .y;
    assert!((inner.y - inner_after - 160.0).abs() < 0.5);
    assert!((inner_body - inner_body_after - 280.0).abs() < 0.5);
    assert!((outer_body - outer_body_after - 160.0).abs() < 0.5);
}

#[test]
fn dragging_the_thumb_scrolls_immediately_and_does_not_click() {
    let cx = context();
    let clicks = cx.signal(0i32);
    let clicked = clicks.clone();
    let root = div().child(
        div()
            .key("scroller")
            .style(
                StyleRefinement::default()
                    .direction(FlexDirection::Column)
                    .width(120)
                    .height(80)
                    .overflow_y(Overflow::Auto),
            )
            .child(
                div()
                    .key("tall")
                    .style(
                        StyleRefinement::default()
                            .width(120)
                            .height(200)
                            .flex_shrink(0.0)
                            .background(Color::BLACK),
                    )
                    .on_click(move |_| clicked.update(|value| *value += 1)),
            ),
    );
    let start = Instant::now();
    let mut ui = Ui::new(root, Theme::light());
    ui.update_at(VIEWPORT, start);
    ui.prepare_frame();
    let scroller = ui.node_rect(ui.find_by_key("scroller").unwrap()).unwrap();
    let tall = ui.find_by_key("tall").unwrap();
    let before = ui.node_rect(tall).unwrap().y;
    let thumb = ui
        .display_list()
        .iter()
        .find_map(|primitive| match primitive {
            Primitive::Quad(quad)
                if quad.rect.width == 4.0 && scroller.contains_rect(&quad.rect) =>
            {
                Some(quad.rect)
            }
            _ => None,
        })
        .expect("thumb");
    let on_thumb = Point::new(thumb.x + thumb.width * 0.5, thumb.y + thumb.height * 0.5);

    ui.handle_event(InputEvent::PointerMoved { position: on_thumb });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Pressed,
    });
    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(on_thumb.x, on_thumb.y + 20.0),
    });
    ui.update_at(VIEWPORT, start);
    let dragged = before - ui.node_rect(tall).unwrap().y;
    assert!(dragged > 1.0, "dragged {dragged}");
    assert!(
        !ui.needs_update(),
        "a drag writes the offset, it does not ease"
    );

    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Released,
    });
    assert_eq!(clicks.get_untracked(), 0);

    let on_track = Point::new(scroller.right() - 4.0, scroller.bottom() - 4.0);
    ui.handle_event(InputEvent::PointerMoved { position: on_track });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Pressed,
    });
    ui.update_at(VIEWPORT, start);
    assert!(ui.node_rect(tall).unwrap().y < before - dragged);
    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(on_track.x, scroller.bottom() + 80.0),
    });
    ui.update_at(VIEWPORT, start);
    assert!((ui.node_rect(tall).unwrap().y - (before - 120.0)).abs() < 0.5);
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Released,
    });
    assert_eq!(clicks.get_untracked(), 0);

    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(scroller.x + 8.0, scroller.y + 8.0),
    });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Pressed,
    });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Released,
    });
    assert_eq!(clicks.get_untracked(), 1);
}

fn sized_box(key: &str, color: Color) -> Element {
    div().key(key).style(
        StyleRefinement::default()
            .width(40)
            .height(20)
            .background(color),
    )
}

fn solid_fill(ui: &Ui, key: &str) -> Color {
    let rect = ui.node_rect(ui.find_by_key(key).unwrap()).unwrap();
    ui.display_list()
        .iter()
        .find_map(|primitive| match primitive {
            Primitive::Quad(quad) if quad.rect == rect => match quad.background {
                Background::Solid(color) => Some(color),
                Background::Linear { .. } => None,
            },
            _ => None,
        })
        .unwrap_or_else(|| panic!("{key} has no solid fill"))
}

#[test]
fn translation_moves_the_node_without_moving_its_sibling() {
    let cx = context();
    let mut ui =
        settled(div().children([sized_box("a", Color::BLACK), sized_box("b", Color::BLACK)]));
    let a = ui.find_by_key("a").unwrap();
    let b = ui.find_by_key("b").unwrap();
    let a_start = ui.node_rect(a).unwrap();
    let b_start = ui.node_rect(b).unwrap();
    let start = Instant::now();
    ui.animate(
        a,
        Motion::translation(0.0, 40.0)
            .duration(Duration::from_millis(1000))
            .ease(Ease::Linear),
    );
    ui.update_at(VIEWPORT, start);
    assert_eq!(ui.node_rect(a).unwrap(), a_start);
    ui.update_at(VIEWPORT, start + Duration::from_millis(500));
    let moved = ui.node_rect(a).unwrap();
    assert!((moved.y - (a_start.y + 20.0)).abs() < 0.01);
    assert_eq!(ui.node_rect(b).unwrap(), b_start);
    let hit = Point::new(moved.x + 1.0, moved.y + 1.0);
    assert!(ui.hit_path(hit).contains(&a));
    let old = Point::new(a_start.x + 1.0, a_start.y + 1.0);
    assert!(!ui.hit_path(old).contains(&a));
}

#[test]
fn a_child_moves_with_its_parent_translation() {
    let cx = context();
    let mut ui = settled(div().key("parent").child(sized_box("child", Color::BLACK)));
    let parent = ui.find_by_key("parent").unwrap();
    let child = ui.find_by_key("child").unwrap();
    let child_start = ui.node_rect(child).unwrap();
    let start = Instant::now();
    ui.animate(
        parent,
        Motion::translation(0.0, 12.0)
            .duration(Duration::from_millis(1000))
            .ease(Ease::Linear),
    );
    ui.update_at(VIEWPORT, start);
    ui.update_at(VIEWPORT, start + Duration::from_millis(500));
    let child_now = ui.node_rect(child).unwrap();
    assert!((child_now.y - (child_start.y + 6.0)).abs() < 0.01);
}

#[test]
fn opacity_scales_the_fill_and_a_new_animate_replaces_the_tween() {
    let cx = context();
    let mut ui = settled(sized_box("box", Color::rgb(0, 0, 255)));
    let id = ui.find_by_key("box").unwrap();
    let start = Instant::now();
    ui.animate(
        id,
        Motion::opacity(0.0)
            .duration(Duration::from_millis(1000))
            .ease(Ease::Linear),
    );
    ui.update_at(VIEWPORT, start);
    ui.update_at(VIEWPORT, start + Duration::from_millis(500));
    let faded = solid_fill(&ui, "box");
    assert!((faded.a - 0.5).abs() < 0.01);
    assert_eq!((faded.r, faded.g, faded.b), (0.0, 0.0, 1.0));

    ui.animate(
        id,
        Motion::opacity(1.0)
            .duration(Duration::from_millis(500))
            .ease(Ease::Linear),
    );
    ui.update_at(VIEWPORT, start + Duration::from_millis(500));
    ui.update_at(VIEWPORT, start + Duration::from_millis(750));
    let replaced = solid_fill(&ui, "box");
    assert!((replaced.a - 0.75).abs() < 0.01);
}

#[test]
fn style_does_not_reset_a_running_opacity_tween() {
    let cx = context();
    let red = cx.signal(false);
    let paint = red.clone();
    let mut ui = settled(div().key("box").style(move || {
        let color = if paint.get() {
            Color::rgb(255, 0, 0)
        } else {
            Color::rgb(0, 0, 255)
        };
        StyleRefinement::default()
            .width(40)
            .height(20)
            .background(color)
    }));
    let id = ui.find_by_key("box").unwrap();
    let start = Instant::now();
    ui.animate(
        id,
        Motion::opacity(0.0)
            .duration(Duration::from_millis(1000))
            .ease(Ease::Linear),
    );
    ui.update_at(VIEWPORT, start);
    ui.update_at(VIEWPORT, start + Duration::from_millis(500));
    red.set(true);
    ui.update_at(VIEWPORT, start + Duration::from_millis(501));
    let color = solid_fill(&ui, "box");
    assert!((color.a - 0.499).abs() < 0.02);
    assert!(color.r > 0.9);
    assert_eq!(color.b, 0.0);
}

#[test]
fn a_finished_tween_stays_put_when_style_changes_later() {
    let cx = context();
    let wide = cx.signal(false);
    let width = wide.clone();
    let mut ui = settled(div().key("box").style(move || {
        StyleRefinement::default()
            .width(if width.get() { 80 } else { 40 })
            .height(20)
            .background(Color::BLACK)
    }));
    let id = ui.find_by_key("box").unwrap();
    let start_y = ui.node_rect(id).unwrap().y;
    let start = Instant::now();
    ui.animate(
        id,
        Motion::translation(0.0, 30.0)
            .duration(Duration::from_millis(100))
            .ease(Ease::Linear),
    );
    ui.update_at(VIEWPORT, start);
    ui.update_at(VIEWPORT, start + Duration::from_millis(150));
    assert!((ui.node_rect(id).unwrap().y - (start_y + 30.0)).abs() < 0.01);
    assert!(!ui.motion_animating());
    wide.set(true);
    ui.update_at(VIEWPORT, start + Duration::from_millis(160));
    let settled_rect = ui.node_rect(id).unwrap();
    assert!((settled_rect.y - (start_y + 30.0)).abs() < 0.01);
    assert!((settled_rect.width - 80.0).abs() < 0.01);

    ui.animate(
        id,
        Motion::translation(0.0, 0.0)
            .duration(Duration::from_millis(100))
            .ease(Ease::Linear),
    );
    let returned = start + Duration::from_millis(160);
    ui.update_at(VIEWPORT, returned);
    ui.update_at(VIEWPORT, returned + Duration::from_millis(50));
    assert!((ui.node_rect(id).unwrap().y - (start_y + 15.0)).abs() < 0.01);
}

#[test]
fn hiding_a_node_cancels_its_tween() {
    let cx = context();
    let open = cx.signal(true);
    let shown = open.clone();
    let mut ui = settled(show(move || shown.get(), || sized_box("box", Color::BLACK)));
    let id = ui.find_by_key("box").unwrap();
    let start_y = ui.node_rect(id).unwrap().y;
    let start = Instant::now();
    ui.animate(
        id,
        Motion::translation(0.0, 40.0)
            .duration(Duration::from_millis(1000))
            .ease(Ease::Linear),
    );
    ui.update_at(VIEWPORT, start);
    ui.update_at(VIEWPORT, start + Duration::from_millis(500));
    assert!(ui.node_rect(id).unwrap().y > start_y + 10.0);
    open.set(false);
    ui.update_at(VIEWPORT, start + Duration::from_millis(500));
    open.set(true);
    ui.update_at(VIEWPORT, start + Duration::from_millis(500));
    let again = ui.find_by_key("box").unwrap();
    assert!((ui.node_rect(again).unwrap().y - start_y).abs() < 0.01);
    assert!(!ui.motion_animating());
}

#[test]
fn disposing_a_node_drops_its_tween() {
    let cx = context();
    let left = cx.signal(true);
    let branch = left.clone();
    let mut ui = settled(if_else(
        move || branch.get(),
        || sized_box("box", Color::BLACK),
        || sized_box("box", Color::BLACK),
    ));
    let id = ui.find_by_key("box").unwrap();
    let rest_y = ui.node_rect(id).unwrap().y;
    let start = Instant::now();
    ui.animate(
        id,
        Motion::translation(0.0, 40.0)
            .duration(Duration::from_millis(1000))
            .ease(Ease::Linear),
    );
    ui.update_at(VIEWPORT, start);
    ui.update_at(VIEWPORT, start + Duration::from_millis(500));
    left.set(false);
    ui.update_at(VIEWPORT, start + Duration::from_millis(500));
    ui.animate(
        id,
        Motion::translation(0.0, 80.0)
            .duration(Duration::from_millis(1000))
            .ease(Ease::Linear),
    );
    ui.update_at(VIEWPORT, start + Duration::from_millis(900));
    let replacement = ui.find_by_key("box").unwrap();
    assert_ne!(replacement, id);
    assert!(!ui.motion_animating());
    assert!((ui.node_rect(replacement).unwrap().y - rest_y).abs() < 0.01);
}

#[test]
fn context_animate_reads_layout_and_shares_the_driver() {
    let cx = context();
    let mut ui = settled(sized_box("panel", Color::BLACK));
    let start_y = ui.node_rect(ui.find_by_key("panel").unwrap()).unwrap().y;
    cx.animate(|motion| {
        let id = motion.find_by_key("panel").expect("panel");
        let height = motion.node_rect(id).unwrap().height;
        motion.animate(
            id,
            Motion::translation(0.0, height)
                .duration(Duration::from_millis(1000))
                .ease(Ease::Linear),
        );
    });
    let start = Instant::now();
    ui.update_at(VIEWPORT, start);
    ui.update_at(VIEWPORT, start + Duration::from_millis(500));
    let moved = ui.node_rect(ui.find_by_key("panel").unwrap()).unwrap();
    assert!((moved.y - (start_y + 10.0)).abs() < 0.01);
    assert!(
        ui.frame_deadline(start + Duration::from_millis(500))
            .is_some()
    );
}

#[test]
fn context_animate_wakes_the_host_once_per_batch() {
    let cx = context();
    let mut ui = settled(div());
    let wakes = Rc::new(Cell::new(0));
    let counter = wakes.clone();
    ui.set_waker(move || counter.set(counter.get() + 1));
    cx.animate(|_| {});
    assert_eq!(wakes.get(), 1);
    cx.animate(|_| {});
    assert_eq!(wakes.get(), 1);
    ui.update(VIEWPORT);
    cx.animate(|_| {});
    assert_eq!(wakes.get(), 2);
}

#[test]
fn a_loop_wraps_and_a_ping_pong_comes_back() {
    let start = Instant::now();
    {
        let cx = context();
        let mut ui = settled(sized_box("box", Color::BLACK));
        let id = ui.find_by_key("box").unwrap();
        let start_y = ui.node_rect(id).unwrap().y;
        ui.animate(
            id,
            Motion::translation(0.0, 100.0)
                .duration(Duration::from_millis(100))
                .ease(Ease::Linear)
                .looped(),
        );
        ui.update_at(VIEWPORT, start);
        ui.update_at(VIEWPORT, start + Duration::from_millis(150));
        assert!((ui.node_rect(id).unwrap().y - (start_y + 50.0)).abs() < 0.01);
        assert!(ui.motion_animating());
    }

    let cx = context();
    let mut ui = settled(sized_box("pong", Color::BLACK));
    let id = ui.find_by_key("pong").unwrap();
    let start_y = ui.node_rect(id).unwrap().y;
    ui.animate(
        id,
        Motion::translation(0.0, 100.0)
            .duration(Duration::from_millis(100))
            .ease(Ease::Linear)
            .ping_pong(),
    );
    ui.update_at(VIEWPORT, start);
    ui.update_at(VIEWPORT, start + Duration::from_millis(100));
    assert!((ui.node_rect(id).unwrap().y - (start_y + 100.0)).abs() < 0.01);
    ui.update_at(VIEWPORT, start + Duration::from_millis(150));
    assert!((ui.node_rect(id).unwrap().y - (start_y + 50.0)).abs() < 0.01);
    assert!(ui.motion_animating());

    let cx = context();
    let mut ui = settled(sized_box("pong-ease", Color::BLACK));
    let id = ui.find_by_key("pong-ease").unwrap();
    let start_y = ui.node_rect(id).unwrap().y;
    ui.animate(
        id,
        Motion::translation(0.0, 100.0)
            .duration(Duration::from_millis(100))
            .ease(Ease::OutQuad)
            .ping_pong(),
    );
    ui.update_at(VIEWPORT, start);
    // Halfway back is a new OutQuad from the destination, not the outward curve reversed.
    // OutQuad(0.5) = 0.75, so three quarters of the way home.
    ui.update_at(VIEWPORT, start + Duration::from_millis(150));
    assert!((ui.node_rect(id).unwrap().y - (start_y + 25.0)).abs() < 0.01);
}

#[test]
fn delay_holds_the_start_until_it_elapses() {
    let cx = context();
    let mut ui = settled(sized_box("box", Color::BLACK));
    let id = ui.find_by_key("box").unwrap();
    let start_y = ui.node_rect(id).unwrap().y;
    let start = Instant::now();
    ui.animate(
        id,
        Motion::translation(0.0, 100.0)
            .duration(Duration::from_millis(100))
            .delay(Duration::from_millis(100))
            .ease(Ease::Linear),
    );
    ui.update_at(VIEWPORT, start);
    ui.update_at(VIEWPORT, start + Duration::from_millis(100));
    assert!((ui.node_rect(id).unwrap().y - start_y).abs() < 0.01);
    ui.update_at(VIEWPORT, start + Duration::from_millis(150));
    assert!((ui.node_rect(id).unwrap().y - (start_y + 50.0)).abs() < 0.01);
}

#[test]
fn sequence_waits_and_together_starts_at_once() {
    let start = Instant::now();
    {
        let cx = context();
        let mut ui = settled(div().children([sized_box("box", Color::BLACK)]));
        let id = ui.find_by_key("box").unwrap();
        let start_y = ui.node_rect(id).unwrap().y;
        ui.play(Anim::sequence([
            Anim::play(
                id,
                Motion::translation(0.0, 100.0)
                    .duration(Duration::from_millis(100))
                    .ease(Ease::Linear),
            ),
            Anim::play(
                id,
                Motion::translation(0.0, 0.0)
                    .duration(Duration::from_millis(100))
                    .ease(Ease::Linear),
            ),
        ]));
        ui.update_at(VIEWPORT, start);
        ui.update_at(VIEWPORT, start + Duration::from_millis(50));
        assert!((ui.node_rect(id).unwrap().y - (start_y + 50.0)).abs() < 0.01);
        ui.update_at(VIEWPORT, start + Duration::from_millis(100));
        assert!((ui.node_rect(id).unwrap().y - (start_y + 100.0)).abs() < 0.01);
        ui.update_at(VIEWPORT, start + Duration::from_millis(150));
        assert!((ui.node_rect(id).unwrap().y - (start_y + 50.0)).abs() < 0.01);
    }

    let cx = context();
    let mut ui = settled(div().children([
        sized_box("left", Color::BLACK),
        sized_box("right", Color::BLACK),
    ]));
    let left = ui.find_by_key("left").unwrap();
    let right = ui.find_by_key("right").unwrap();
    let left_y = ui.node_rect(left).unwrap().y;
    ui.play(Anim::together([
        Anim::play(
            left,
            Motion::translation(0.0, 100.0)
                .duration(Duration::from_millis(100))
                .ease(Ease::Linear),
        ),
        Anim::play(
            right,
            Motion::opacity(0.0)
                .duration(Duration::from_millis(100))
                .ease(Ease::Linear),
        ),
    ]));
    ui.update_at(VIEWPORT, start);
    ui.update_at(VIEWPORT, start + Duration::from_millis(50));
    assert!((ui.node_rect(left).unwrap().y - (left_y + 50.0)).abs() < 0.01);
    assert!((ui.nodes[right.index()].opacity - 0.5).abs() < 0.01);
}

#[test]
fn stopping_a_play_handle_holds_the_value_and_skips_the_rest() {
    let cx = context();
    let mut ui = settled(sized_box("box", Color::BLACK));
    let id = ui.find_by_key("box").unwrap();
    let start_y = ui.node_rect(id).unwrap().y;
    let start = Instant::now();
    let handle = ui.play(Anim::sequence([
        Anim::play(
            id,
            Motion::translation(0.0, 100.0)
                .duration(Duration::from_millis(100))
                .ease(Ease::Linear),
        ),
        Anim::play(
            id,
            Motion::translation(0.0, 0.0)
                .duration(Duration::from_millis(100))
                .ease(Ease::Linear),
        ),
    ]));
    ui.update_at(VIEWPORT, start);
    ui.update_at(VIEWPORT, start + Duration::from_millis(50));
    assert!((ui.node_rect(id).unwrap().y - (start_y + 50.0)).abs() < 0.01);
    handle.stop();
    handle.stop();
    ui.update_at(VIEWPORT, start + Duration::from_millis(200));
    assert!((ui.node_rect(id).unwrap().y - (start_y + 50.0)).abs() < 0.01);
    assert!(!ui.motion_animating());
}

#[test]
fn scale_grows_the_painted_box_and_the_hit_target() {
    let cx = context();
    let mut ui = settled(sized_box("box", Color::BLACK));
    let id = ui.find_by_key("box").unwrap();
    let layout = ui.node_rect(id).unwrap();
    let start = Instant::now();
    ui.animate(
        id,
        Motion::scale(2.0)
            .duration(Duration::from_millis(100))
            .ease(Ease::Linear),
    );
    ui.update_at(VIEWPORT, start);
    ui.update_at(VIEWPORT, start + Duration::from_millis(50));
    assert!((ui.node_rect(id).unwrap().width - layout.width).abs() < 0.01);
    let painted = painted_quad(&ui, "box");
    assert!((painted.rect.width - layout.width * 1.5).abs() < 0.01);
    let inside = Point::new(layout.x - 4.0, layout.y + 1.0);
    assert!(ui.hit_path(inside).contains(&id));
    let outside = Point::new(layout.x - layout.width, layout.y + 1.0);
    assert!(!ui.hit_path(outside).contains(&id));
}

#[test]
fn background_lerps_and_rotation_spins_the_quad() {
    let cx = context();
    let mut ui = settled(sized_box("box", Color::BLACK));
    let id = ui.find_by_key("box").unwrap();
    let start = Instant::now();
    ui.animate(
        id,
        Motion::background(Color::WHITE)
            .duration(Duration::from_millis(100))
            .ease(Ease::Linear),
    );
    ui.animate(
        id,
        Motion::rotation(180.0)
            .duration(Duration::from_millis(100))
            .ease(Ease::Linear),
    );
    ui.update_at(VIEWPORT, start);
    ui.update_at(VIEWPORT, start + Duration::from_millis(50));
    let color = solid_fill(&ui, "box");
    assert!((color.r - 0.5).abs() < 0.02, "red channel {}", color.r);
    let spin = painted_quad(&ui, "box").spin.radians;
    assert!((spin - std::f32::consts::FRAC_PI_2).abs() < 0.02);
}

#[test]
fn shake_offsets_sideways_for_one_cycle() {
    let cx = context();
    let mut ui = settled(sized_box("box", Color::BLACK));
    let id = ui.find_by_key("box").unwrap();
    let start_x = ui.node_rect(id).unwrap().x;
    let start = Instant::now();
    ui.animate(
        id,
        Motion::shake(10.0)
            .duration(Duration::from_millis(100))
            .looped(),
    );
    ui.update_at(VIEWPORT, start);
    assert!((ui.node_rect(id).unwrap().x - start_x).abs() < 0.01);
    ui.update_at(VIEWPORT, start + Duration::from_millis(25));
    assert!((ui.node_rect(id).unwrap().x - (start_x + 10.0)).abs() < 0.01);
    assert!(ui.motion_animating());
}

fn painted_quad<'a>(ui: &'a Ui, key: &str) -> &'a crate::paint::QuadPrimitive {
    let layout = ui.node_rect(ui.find_by_key(key).unwrap()).unwrap();
    let center_x = layout.x + layout.width * 0.5;
    let center_y = layout.y + layout.height * 0.5;
    ui.display_list()
        .iter()
        .find_map(|primitive| {
            let Primitive::Quad(quad) = primitive else {
                return None;
            };
            let x = quad.rect.x + quad.rect.width * 0.5;
            let y = quad.rect.y + quad.rect.height * 0.5;
            ((x - center_x).abs() < 0.5 && (y - center_y).abs() < 0.5).then_some(quad)
        })
        .expect("painted quad")
}

#[test]
fn two_uis_share_a_signal_and_surface_commands_drain_once() {
    let cx = context();
    let count = cx.reactive(0_i32);
    let primary_wakes = Rc::new(Cell::new(0));
    let secondary_wakes = Rc::new(Cell::new(0));
    let mut first = Ui::new(
        text({
            let count = count.clone();
            move || count.get().to_string()
        }),
        Theme::light(),
    );
    let mut second = Ui::new(
        text({
            let count = count.clone();
            move || count.get().to_string()
        }),
        Theme::light(),
    );
    let primary_flag = Rc::clone(&primary_wakes);
    first.set_waker(move || primary_flag.set(primary_flag.get() + 1));
    let secondary_flag = Rc::clone(&secondary_wakes);
    second.set_waker(move || secondary_flag.set(secondary_flag.get() + 1));
    first.update(VIEWPORT);
    second.update(VIEWPORT);
    count.set(4);
    assert!(first.needs_update());
    assert!(second.needs_update());
    assert_eq!(primary_wakes.get(), 1);
    assert_eq!(secondary_wakes.get(), 1);

    let id = cx.open_surface(SurfaceOptions::new("popup"), |_| div());
    assert_eq!(primary_wakes.get(), 2);
    assert_eq!(secondary_wakes.get(), 1);
    match cx.drain_surfaces().as_slice() {
        [
            SurfaceCommand::Open {
                id: opened,
                options,
                ..
            },
        ] => {
            assert_eq!(*opened, id);
            assert_eq!(options.title, "popup");
            assert_eq!(options.logical_size, (360.0, 240.0));
            assert_eq!(options.offset, (32.0, 32.0));
        }
        other => panic!("expected one open command, got {other:?}"),
    }
    assert!(cx.drain_surfaces().is_empty());
    cx.close_surface(id);
    assert!(matches!(
        cx.drain_surfaces().as_slice(),
        [SurfaceCommand::Close(closed)] if *closed == id
    ));
    assert!(cx.drain_surfaces().is_empty());
}

fn phase(log: &Rc<RefCell<Vec<String>>>, label: &'static str) -> impl FnMut() + 'static {
    let log = Rc::clone(log);
    move || log.borrow_mut().push(label.to_owned())
}

#[derive(Clone)]
struct HookChild {
    log: Rc<RefCell<Vec<String>>>,
}

impl Component for HookChild {
    fn setup(&self) -> Element {
        on_before_mount(phase(&self.log, "child:before_mount"));
        on_mounted(phase(&self.log, "child:mounted"));
        on_mounted(|| use_store(SingletonOf::<HookNote>::new()).value.set(4));
        on_before_unmount(phase(&self.log, "child:before_unmount"));
        on_unmounted(phase(&self.log, "child:unmounted"));
        div().key("child")
    }
}

#[derive(Clone)]
struct HookNote {
    value: Signal<i32>,
}

impl Singleton for HookNote {
    fn create() -> Self {
        Self {
            value: Context::current().signal(0),
        }
    }
}

#[derive(Clone)]
struct HookParent {
    log: Rc<RefCell<Vec<String>>>,
}

impl Component for HookParent {
    fn setup(&self) -> Element {
        on_before_mount(phase(&self.log, "parent:before_mount"));
        on_before_mount(phase(&self.log, "parent:before_mount_2"));
        on_mounted(phase(&self.log, "parent:mounted"));
        on_before_unmount(phase(&self.log, "parent:before_unmount"));
        on_unmounted(phase(&self.log, "parent:unmounted"));
        div().key("parent").child(HookChild {
            log: Rc::clone(&self.log),
        })
    }
}

#[derive(Clone)]
struct HookChain {
    log: Rc<RefCell<Vec<String>>>,
}

impl Component for HookChain {
    fn setup(&self) -> Element {
        on_before_mount(phase(&self.log, "chain:before_mount"));
        on_mounted(phase(&self.log, "chain:mounted"));
        on_before_unmount(phase(&self.log, "chain:before_unmount"));
        on_unmounted(phase(&self.log, "chain:unmounted"));
        HookChild {
            log: Rc::clone(&self.log),
        }
        .into_element()
    }
}

#[derive(Clone)]
struct HookFragment {
    log: Rc<RefCell<Vec<String>>>,
}

impl Component for HookFragment {
    fn setup(&self) -> Element {
        on_mounted(phase(&self.log, "fragment:mounted"));
        on_unmounted(phase(&self.log, "fragment:unmounted"));
        fragment([text("a").key("a"), text("b").key("b")])
    }
}

#[derive(Clone)]
struct HookTicker {
    ticks: Rc<Cell<u32>>,
    value: Signal<i32>,
}

impl Component for HookTicker {
    fn setup(&self) -> Element {
        let ticks = Rc::clone(&self.ticks);
        on_updated(move || ticks.set(ticks.get() + 1));
        let value = self.value.clone();
        on_updated(move || value.set(value.get_untracked() + 1));
        let value = self.value.clone();
        text(move || value.get().to_string()).key("value")
    }
}

#[derive(Clone)]
struct HookQuiet {
    mounts: Rc<Cell<u32>>,
}

impl Component for HookQuiet {
    fn setup(&self) -> Element {
        let mounts = Rc::clone(&self.mounts);
        on_mounted(move || mounts.set(mounts.get() + 1));
        div().key("quiet")
    }
}

#[test]
fn component_hooks_run_parent_before_child_and_unmount_in_reverse() {
    let cx = context();
    let log = Rc::new(RefCell::new(Vec::new()));
    {
        let ui = Ui::new(
            HookParent {
                log: Rc::clone(&log),
            },
            Theme::light(),
        );
        assert_eq!(
            log.borrow().as_slice(),
            [
                "parent:before_mount",
                "parent:before_mount_2",
                "child:before_mount",
                "child:mounted",
                "parent:mounted",
            ]
        );
        assert_eq!(ui.resources().live_components, 2);
        let note = use_store(SingletonOf::<HookNote>::new())
            .value
            .get_untracked();
        assert_eq!(note, 4);
        assert!(ui.find_by_key("child").is_some());
    }
    assert_eq!(
        log.borrow().as_slice(),
        [
            "parent:before_mount",
            "parent:before_mount_2",
            "child:before_mount",
            "child:mounted",
            "parent:mounted",
            "parent:before_unmount",
            "child:before_unmount",
            "child:unmounted",
            "parent:unmounted",
        ]
    );
}

#[test]
fn component_that_returns_a_child_component_keeps_both_lifecycles() {
    let cx = context();
    let log = Rc::new(RefCell::new(Vec::new()));
    {
        let ui = Ui::new(
            HookChain {
                log: Rc::clone(&log),
            },
            Theme::light(),
        );
        assert_eq!(
            log.borrow().as_slice(),
            [
                "chain:before_mount",
                "child:before_mount",
                "child:mounted",
                "chain:mounted",
            ]
        );
        assert_eq!(ui.resources().live_components, 2);
    }
    assert_eq!(
        log.borrow().as_slice(),
        [
            "chain:before_mount",
            "child:before_mount",
            "child:mounted",
            "chain:mounted",
            "chain:before_unmount",
            "child:before_unmount",
            "child:unmounted",
            "chain:unmounted",
        ]
    );
}

#[test]
fn component_fragment_root_still_mounts_its_hooks() {
    let cx = context();
    let log = Rc::new(RefCell::new(Vec::new()));
    {
        let ui = Ui::new(
            HookFragment {
                log: Rc::clone(&log),
            },
            Theme::light(),
        );
        assert_eq!(log.borrow().as_slice(), ["fragment:mounted"]);
        assert_eq!(ui.node_text(ui.find_by_key("a").unwrap()).unwrap(), "a");
        assert_eq!(ui.node_text(ui.find_by_key("b").unwrap()).unwrap(), "b");
        assert_eq!(ui.resources().live_components, 1);
    }
    assert_eq!(
        log.borrow().as_slice(),
        ["fragment:mounted", "fragment:unmounted"]
    );
}

#[test]
fn component_without_hooks_adds_no_boundary() {
    #[derive(Clone)]
    struct Plain {}

    impl Component for Plain {
        fn setup(&self) -> Element {
            div().key("plain")
        }
    }

    let cx = context();
    let ui = Ui::new(Plain {}, Theme::light());
    assert_eq!(ui.resources().live_components, 0);
    assert_eq!(ui.resources().components, 0);
    assert!(ui.find_by_key("plain").is_some());
}

#[test]
fn show_hides_a_component_without_unmounting_and_keeps_its_frame_tick() {
    let cx = context();
    let log = Rc::new(RefCell::new(Vec::new()));
    let ticks = Rc::new(Cell::new(0));
    let shown = cx.signal(true);
    let flag = shown.clone();
    let log_view = Rc::clone(&log);
    let ticks_view = Rc::clone(&ticks);
    let cx_view = cx.clone();
    let mut ui = settled(div().child(show(
        move || flag.get(),
        move || {
            HookShown {
                log: Rc::clone(&log_view),
                ticks: Rc::clone(&ticks_view),
            }
            .into_element()
        },
    )));
    assert_eq!(log.borrow().as_slice(), ["shown:mounted"]);
    assert_eq!(ticks.get(), 1);
    shown.set(false);
    ui.update(VIEWPORT);
    assert_eq!(log.borrow().as_slice(), ["shown:mounted"]);
    assert_eq!(ticks.get(), 2);
    assert!(ui.frame_deadline(Instant::now()).is_some());
    shown.set(true);
    ui.update(VIEWPORT);
    assert_eq!(log.borrow().as_slice(), ["shown:mounted"]);
    assert_eq!(ticks.get(), 3);

    #[derive(Clone)]
    struct HookShown {
        log: Rc<RefCell<Vec<String>>>,
        ticks: Rc<Cell<u32>>,
    }

    impl Component for HookShown {
        fn setup(&self) -> Element {
            on_mounted(phase(&self.log, "shown:mounted"));
            on_unmounted(phase(&self.log, "shown:unmounted"));
            let ticks = Rc::clone(&self.ticks);
            on_updated(move || ticks.set(ticks.get() + 1));
            div().key("shown")
        }
    }
}

#[test]
fn if_branch_unmounts_the_component_it_drops_and_releases_its_slot() {
    let cx = context();
    let log = Rc::new(RefCell::new(Vec::new()));
    let on = cx.signal(false);
    let flag = on.clone();
    let log_then = Rc::clone(&log);
    let log_else = Rc::clone(&log);
    let cx_then = cx.clone();
    let cx_else = cx.clone();
    let mut ui = settled(div().child(if_else(
        move || flag.get(),
        move || {
            HookBranch {
                log: Rc::clone(&log_then),
                name: "then",
            }
            .into_element()
        },
        move || {
            HookBranch {
                log: Rc::clone(&log_else),
                name: "else",
            }
            .into_element()
        },
    )));
    let baseline = ui.resources();
    assert_eq!(log.borrow().as_slice(), ["else:mounted"]);
    assert_eq!(baseline.live_components, 1);
    on.set(true);
    ui.update(VIEWPORT);
    assert_eq!(
        log.borrow().as_slice(),
        ["else:mounted", "else:unmounted", "then:mounted"]
    );
    on.set(false);
    ui.update(VIEWPORT);
    assert_eq!(ui.resources(), baseline);
    assert_eq!(
        log.borrow().as_slice(),
        [
            "else:mounted",
            "else:unmounted",
            "then:mounted",
            "then:unmounted",
            "else:mounted",
        ]
    );

    #[derive(Clone)]
    struct HookBranch {
        log: Rc<RefCell<Vec<String>>>,
        name: &'static str,
    }

    impl Component for HookBranch {
        fn setup(&self) -> Element {
            let name = self.name;
            on_mounted(phase(
                &self.log,
                match name {
                    "then" => "then:mounted",
                    _ => "else:mounted",
                },
            ));
            on_unmounted(phase(
                &self.log,
                match name {
                    "then" => "then:unmounted",
                    _ => "else:unmounted",
                },
            ));
            div().key(name)
        }
    }
}

#[test]
fn show_follows_a_reactive_bool() {
    let cx = context();
    let log = Rc::new(RefCell::new(Vec::new()));
    let flag = cx.reactive(true);
    let log_view = Rc::clone(&log);
    let mut ui = settled(show(flag, move || {
        ShowHook {
            log: Rc::clone(&log_view),
        }
        .into_element()
    }));
    let id = ui.find_by_key("box").unwrap();
    assert!(!ui.nodes[id.index()].suppressed);
    assert_eq!(log.borrow().as_slice(), ["mounted"]);
    flag.set(false);
    ui.update(VIEWPORT);
    assert_eq!(ui.find_by_key("box"), Some(id));
    assert!(ui.nodes[id.index()].suppressed);
    assert_eq!(log.borrow().as_slice(), ["mounted"]);
    flag.set(true);
    ui.update(VIEWPORT);
    assert_eq!(ui.find_by_key("box"), Some(id));
    assert!(!ui.nodes[id.index()].suppressed);
    assert_eq!(log.borrow().as_slice(), ["mounted"]);

    #[derive(Clone)]
    struct ShowHook {
        log: Rc<RefCell<Vec<String>>>,
    }

    impl Component for ShowHook {
        fn setup(&self) -> Element {
            on_mounted(phase(&self.log, "mounted"));
            on_unmounted(phase(&self.log, "unmounted"));
            div().key("box")
        }
    }
}

#[test]
fn if_else_follows_a_reactive_bool() {
    let cx = context();
    let flag = cx.reactive(false);
    let mut ui = settled(if_else(flag, || div().key("then"), || div().key("else")));
    assert!(ui.find_by_key("else").is_some());
    assert!(ui.find_by_key("then").is_none());
    flag.set(true);
    ui.update(VIEWPORT);
    assert!(ui.find_by_key("then").is_some());
    assert!(ui.find_by_key("else").is_none());
}

#[test]
fn when_mounts_while_the_flag_is_set_and_disposes_when_it_clears() {
    let cx = context();
    let log = Rc::new(RefCell::new(Vec::new()));
    let flag = cx.reactive(false);
    let log_view = Rc::clone(&log);
    let mut ui = settled(when(flag, move || {
        WhenHook {
            log: Rc::clone(&log_view),
        }
        .into_element()
    }));
    assert!(log.borrow().is_empty());
    flag.set(true);
    ui.update(VIEWPORT);
    assert_eq!(log.borrow().as_slice(), ["mounted"]);
    flag.set(true);
    ui.update(VIEWPORT);
    assert_eq!(log.borrow().as_slice(), ["mounted"]);
    flag.set(false);
    ui.update(VIEWPORT);
    assert_eq!(log.borrow().as_slice(), ["mounted", "unmounted"]);
    assert!(ui.find_by_key("when").is_none());
    flag.set(true);
    ui.update(VIEWPORT);
    assert_eq!(log.borrow().as_slice(), ["mounted", "unmounted", "mounted"]);

    #[derive(Clone)]
    struct WhenHook {
        log: Rc<RefCell<Vec<String>>>,
    }

    impl Component for WhenHook {
        fn setup(&self) -> Element {
            on_mounted(phase(&self.log, "mounted"));
            on_unmounted(phase(&self.log, "unmounted"));
            div().key("when")
        }
    }
}

#[test]
fn select_rebuilds_when_the_key_changes_and_keeps_an_equal_key() {
    let cx = context();
    let log = Rc::new(RefCell::new(Vec::new()));
    let opened = cx.reactive(None::<Result<u8, String>>);
    let log_view = Rc::clone(&log);
    let mut ui = settled(select(opened, move |value| {
        let name = match &value {
            None => "wait",
            Some(Ok(_)) => "ok",
            Some(Err(_)) => "err",
        };
        SelectHook {
            log: Rc::clone(&log_view),
            name,
        }
        .into_element()
    }));
    assert_eq!(log.borrow().as_slice(), ["wait:mounted"]);
    opened.set(Some(Ok(1)));
    ui.update(VIEWPORT);
    assert_eq!(
        log.borrow().as_slice(),
        ["wait:mounted", "wait:unmounted", "ok:mounted"]
    );
    opened.set(Some(Ok(1)));
    ui.update(VIEWPORT);
    assert_eq!(
        log.borrow().as_slice(),
        ["wait:mounted", "wait:unmounted", "ok:mounted"]
    );
    opened.set(Some(Err("missing".to_owned())));
    ui.update(VIEWPORT);
    assert_eq!(
        log.borrow().as_slice(),
        [
            "wait:mounted",
            "wait:unmounted",
            "ok:mounted",
            "ok:unmounted",
            "err:mounted",
        ]
    );

    #[derive(Clone)]
    struct SelectHook {
        log: Rc<RefCell<Vec<String>>>,
        name: &'static str,
    }

    impl Component for SelectHook {
        fn setup(&self) -> Element {
            let name = self.name;
            on_mounted(phase(
                &self.log,
                match name {
                    "wait" => "wait:mounted",
                    "ok" => "ok:mounted",
                    _ => "err:mounted",
                },
            ));
            on_unmounted(phase(
                &self.log,
                match name {
                    "wait" => "wait:unmounted",
                    "ok" => "ok:unmounted",
                    _ => "err:unmounted",
                },
            ));
            div().key(name)
        }
    }
}

#[test]
fn select_does_not_subscribe_to_a_signal_read_only_in_the_view() {
    let cx = context();
    let log = Rc::new(RefCell::new(Vec::new()));
    let page = cx.reactive(1_u8);
    let extra = cx.signal(0_i32);
    let log_view = Rc::clone(&log);
    let extra_read = extra.clone();
    let mut ui = settled(select(page, move |_page| {
        let _ignored = extra_read.get();
        PageHook {
            log: Rc::clone(&log_view),
        }
        .into_element()
    }));
    assert_eq!(log.borrow().as_slice(), ["mounted"]);
    assert_eq!(signal_subscriber_count(&extra), 0);
    extra.set(4);
    ui.update(VIEWPORT);
    assert_eq!(log.borrow().as_slice(), ["mounted"]);
    page.set(2);
    ui.update(VIEWPORT);
    assert_eq!(log.borrow().as_slice(), ["mounted", "mounted"]);

    #[derive(Clone)]
    struct PageHook {
        log: Rc<RefCell<Vec<String>>>,
    }

    impl Component for PageHook {
        fn setup(&self) -> Element {
            on_mounted(phase(&self.log, "mounted"));
            div().key("page")
        }
    }
}

#[test]
fn on_updated_reruns_every_frame_and_flushes_a_signal_in_that_update() {
    let cx = context();
    let ticks = Rc::new(Cell::new(0));
    let mounts = Rc::new(Cell::new(0));
    let value = cx.signal(0);
    let mut ui = Ui::new(
        div().children([
            HookTicker {
                ticks: Rc::clone(&ticks),
                value: value.clone(),
            }
            .into_element(),
            HookQuiet {
                mounts: Rc::clone(&mounts),
            }
            .into_element(),
        ]),
        Theme::light(),
    );
    assert_eq!(ticks.get(), 0);
    assert_eq!(mounts.get(), 1);
    assert_eq!(ui.node_text(ui.find_by_key("value").unwrap()).unwrap(), "0");
    ui.update(VIEWPORT);
    assert_eq!(ticks.get(), 1);
    assert_eq!(mounts.get(), 1);
    assert_eq!(ui.node_text(ui.find_by_key("value").unwrap()).unwrap(), "1");
    assert!(ui.frame_deadline(Instant::now()).is_some());
    ui.update(VIEWPORT);
    assert_eq!(ticks.get(), 2);
    assert_eq!(ui.node_text(ui.find_by_key("value").unwrap()).unwrap(), "2");

    let on = cx.signal(true);
    let flag = on.clone();
    let ticks_branch = Rc::clone(&ticks);
    let value_branch = value.clone();
    let cx_branch = cx.clone();
    drop(ui);
    let mut ui = settled(div().child(if_else(
        move || flag.get(),
        {
            let ticks_branch = Rc::clone(&ticks_branch);
            let value_branch = value_branch.clone();
            let cx_branch = cx_branch.clone();
            move || {
                HookTicker {
                    ticks: Rc::clone(&ticks_branch),
                    value: value_branch.clone(),
                }
                .into_element()
            }
        },
        || div().key("gone"),
    )));
    let after_mount = ticks.get();
    assert!(ui.frame_deadline(Instant::now()).is_some());
    assert!(ui.find_by_key("value").is_some());
    on.set(false);
    ui.update(VIEWPORT);
    assert_eq!(ticks.get(), after_mount);
    assert!(ui.frame_deadline(Instant::now()).is_none());
    ui.update(VIEWPORT);
    assert_eq!(ticks.get(), after_mount);
    assert!(ui.find_by_key("gone").is_some());
}

#[test]
#[should_panic(expected = "on_mounted called outside a component setup")]
fn on_mounted_outside_setup_panics() {
    let _cx = context();
    on_mounted(|| {});
}

fn field<M>(value: impl crate::IntoInputValue<M>) -> (Element, Rc<RefCell<String>>) {
    let seen = Rc::new(RefCell::new(String::new()));
    let slot = Rc::clone(&seen);
    let element = input()
        .value(value)
        .key("field")
        .style(StyleRefinement::default().width(200).font_size(10))
        .on_input(move |text| *slot.borrow_mut() = text.to_owned());
    (element, seen)
}

fn click_at(ui: &mut Ui, x: f32, y: f32) {
    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(x, y),
    });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Pressed,
    });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Released,
    });
}

fn key(ui: &mut Ui, key: Key, modifiers: Modifiers) {
    ui.handle_event(InputEvent::Key(KeyEvent {
        key,
        state: ButtonState::Pressed,
        repeat: false,
        modifiers,
    }));
}

fn ctrl() -> Modifiers {
    Modifiers {
        ctrl: true,
        ..Modifiers::default()
    }
}

#[test]
fn dynamic_text_reads_a_reactive_string() {
    let cx = context();
    let name = cx.reactive(String::from("ada"));
    let mut ui = Ui::new(text(Dynamic(move || name)).key("label"), Theme::light());
    ui.update(VIEWPORT);
    assert_eq!(ui.node_text(ui.find_by_key("label").unwrap()), Some("ada"));
    name.set(String::from("bea"));
    ui.update(VIEWPORT);
    assert_eq!(ui.node_text(ui.find_by_key("label").unwrap()), Some("bea"));
}

#[test]
fn tab_focuses_the_input_and_typing_appends_at_the_caret() {
    let cx = context();
    let name = cx.reactive(String::from("hi"));
    let mut ui = Ui::new(
        input()
            .value(Dynamic(move || name))
            .key("field")
            .style(StyleRefinement::default().width(200).font_size(10)),
        Theme::light(),
    );
    ui.update(VIEWPORT);
    key(&mut ui, Key::Tab, Modifiers::default());
    ui.handle_event(InputEvent::Text("!".into()));
    ui.update(VIEWPORT);
    assert_eq!(name.get(), "hi!");
}

#[test]
fn click_between_letters_inserts_there() {
    let (element, seen) = field("hello");
    let mut ui = settled(element);
    click_at(&mut ui, 11.0, 4.0);
    ui.handle_event(InputEvent::Text("XX".into()));
    assert_eq!(seen.borrow().as_str(), "heXXllo");
}

#[test]
fn click_before_the_first_letter_inserts_there() {
    let (element, seen) = field("hello");
    let mut ui = settled(element);
    click_at(&mut ui, 0.0, 4.0);
    ui.handle_event(InputEvent::Text("A".into()));
    assert_eq!(seen.borrow().as_str(), "Ahello");
}

#[test]
fn click_after_the_last_letter_inserts_there() {
    let (element, seen) = field("hello");
    let mut ui = settled(element);
    click_at(&mut ui, 80.0, 4.0);
    ui.handle_event(InputEvent::Text("Z".into()));
    assert_eq!(seen.borrow().as_str(), "helloZ");
}

#[test]
fn drag_selects_a_range_and_copy_reads_only_that_range() {
    let (element, _) = field("hello");
    let mut ui = settled(element);
    ui.clipboard_mut().write_text("keep");
    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(6.0, 4.0),
    });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Pressed,
    });
    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(16.0, 4.0),
    });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Released,
    });
    key(&mut ui, Key::Character('c'), ctrl());
    assert_eq!(ui.clipboard_mut().read_text().as_deref(), Some("el"));
}

#[test]
fn copy_without_a_selection_leaves_the_clipboard_alone() {
    let (element, _) = field("hello");
    let mut ui = settled(element);
    ui.clipboard_mut().write_text("keep");
    click_at(&mut ui, 11.0, 4.0);
    key(&mut ui, Key::Character('c'), ctrl());
    assert_eq!(ui.clipboard_mut().read_text().as_deref(), Some("keep"));
}

#[test]
fn paste_inserts_at_the_caret_and_replaces_a_selection() {
    let (element, seen) = field("hello");
    let mut ui = settled(element);
    click_at(&mut ui, 11.0, 4.0);
    ui.clipboard_mut().write_text("XX");
    key(&mut ui, Key::Character('v'), ctrl());
    assert_eq!(seen.borrow().as_str(), "heXXllo");
}

#[test]
fn paste_replaces_the_selected_range() {
    let (element, seen) = field("hello");
    let mut ui = settled(element);
    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(11.0, 4.0),
    });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Pressed,
    });
    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(20.0, 4.0),
    });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Released,
    });
    ui.clipboard_mut().write_text("XX");
    key(&mut ui, Key::Character('v'), ctrl());
    assert_eq!(seen.borrow().as_str(), "heXXo");
}

#[test]
fn select_all_and_shift_arrow_copy_the_highlighted_text() {
    let (element, _) = field("hello");
    let mut ui = settled(element);
    click_at(&mut ui, 0.0, 4.0);
    key(&mut ui, Key::Character('a'), ctrl());
    key(&mut ui, Key::Character('c'), ctrl());
    assert_eq!(ui.clipboard_mut().read_text().as_deref(), Some("hello"));

    key(&mut ui, Key::Home, Modifiers::default());
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    key(&mut ui, Key::Right, shift);
    key(&mut ui, Key::Right, shift);
    key(&mut ui, Key::Character('c'), ctrl());
    assert_eq!(ui.clipboard_mut().read_text().as_deref(), Some("he"));
}

#[test]
fn backspace_deletes_the_selection_or_the_grapheme_before_the_caret() {
    let (element, seen) = field("hếllo");
    let mut ui = settled(element);
    click_at(&mut ui, 80.0, 4.0);
    key(&mut ui, Key::Backspace, Modifiers::default());
    assert_eq!(seen.borrow().as_str(), "hếll");
}

#[test]
fn ime_commit_inserts_at_the_caret() {
    let cx = context();
    let name = cx.reactive(String::from("he"));
    let mut ui = Ui::new(
        input()
            .value(Dynamic(move || name))
            .key("field")
            .style(StyleRefinement::default().width(200).font_size(10)),
        Theme::light(),
    );
    ui.update(VIEWPORT);
    key(&mut ui, Key::Tab, Modifiers::default());
    ui.handle_event(InputEvent::Ime(ImeEvent::Preedit {
        text: "ế".into(),
        cursor: None,
    }));
    ui.update(VIEWPORT);
    assert_eq!(name.get(), "he");
    ui.handle_event(InputEvent::Ime(ImeEvent::Commit("ế".into())));
    ui.handle_event(InputEvent::Text("ế".into()));
    ui.update(VIEWPORT);
    assert_eq!(name.get(), "heế");
}

#[test]
fn a_single_line_input_strips_newlines_and_enter_submits() {
    let cx = context();
    let name = cx.reactive(String::new());
    let submitted = Rc::new(Cell::new(false));
    let flag = Rc::clone(&submitted);
    let mut ui = settled(
        input()
            .value(Dynamic(move || name))
            .on_submit(move |_| flag.set(true))
            .key("field"),
    );
    key(&mut ui, Key::Tab, Modifiers::default());
    ui.handle_event(InputEvent::Text("a\nb".into()));
    key(&mut ui, Key::Enter, Modifiers::default());
    assert_eq!(name.get(), "ab");
    assert!(submitted.get());
}

#[test]
fn a_multiline_input_keeps_newlines_and_enter_does_not_submit() {
    let cx = context();
    let name = cx.reactive(String::new());
    let submitted = Rc::new(Cell::new(false));
    let flag = Rc::clone(&submitted);
    let mut ui = settled(
        div()
            .style(StyleRefinement::default().direction(FlexDirection::Column))
            .child(
                input()
                    .multiline(true)
                    .value(Dynamic(move || name))
                    .on_submit(move |_| flag.set(true))
                    .key("field")
                    .style(
                        StyleRefinement::default()
                            .width(80)
                            .font_size(10)
                            .line_height(1.0),
                    ),
            ),
    );
    key(&mut ui, Key::Tab, Modifiers::default());
    ui.handle_event(InputEvent::Text("a\nb".into()));
    ui.update(VIEWPORT);
    assert_eq!(name.get(), "a\nb");
    let two_lines = ui
        .node_rect(ui.find_by_key("field").unwrap())
        .unwrap()
        .height;
    key(&mut ui, Key::Enter, Modifiers::default());
    ui.update(VIEWPORT);
    assert_eq!(name.get(), "a\nb\n");
    assert!(!submitted.get());
    let three_lines = ui
        .node_rect(ui.find_by_key("field").unwrap())
        .unwrap()
        .height;
    assert!(three_lines > two_lines + 5.0);
}

#[test]
fn up_and_down_in_a_multiline_input_stay_out_of_a_vertical_scope() {
    let cx = context();
    let name = cx.reactive(String::from("ab\ncd"));
    let current = cx.reactive(String::new());
    let mut ui = settled(
        div().focus_scope(FocusScope::Vertical).children([
            focus_mark("mark", &current),
            input()
                .multiline(true)
                .value(Dynamic(move || name))
                .key("field")
                .style(
                    StyleRefinement::default()
                        .width(80)
                        .font_size(10)
                        .line_height(1.0),
                ),
        ]),
    );
    let field = ui.node_rect(ui.find_by_key("field").unwrap()).unwrap();
    click_at(&mut ui, field.x + 2.0, field.y + 2.0);
    key(&mut ui, Key::Down, Modifiers::default());
    ui.handle_event(InputEvent::Text("X".into()));
    assert_eq!(name.get(), "ab\nXcd");
    assert_eq!(current.get_untracked(), "");
}

#[test]
fn a_masked_input_draws_bullets_copies_the_real_text_and_shows_preedit() {
    let cx = context();
    let name = cx.reactive(String::from("ab"));
    let mut ui = settled(
        input()
            .mask(true)
            .value(Dynamic(move || name))
            .key("field")
            .style(StyleRefinement::default().width(80).font_size(10)),
    );
    key(&mut ui, Key::Tab, Modifiers::default());
    ui.update(VIEWPORT);
    let bullets = "\u{2022}\u{2022}";
    assert!(painted_text(&ui).iter().any(|text| text == bullets));
    key(&mut ui, Key::Character('a'), ctrl());
    key(&mut ui, Key::Character('c'), ctrl());
    assert_eq!(ui.clipboard_mut().read_text().as_deref(), Some("ab"));
    key(&mut ui, Key::Right, Modifiers::default());
    ui.handle_event(InputEvent::Ime(ImeEvent::Preedit {
        text: "ế".into(),
        cursor: None,
    }));
    ui.update(VIEWPORT);
    assert!(
        painted_text(&ui)
            .iter()
            .any(|text| text.contains('ế') && text.contains('\u{2022}'))
    );
    ui.handle_event(InputEvent::Ime(ImeEvent::Commit("ế".into())));
    ui.update(VIEWPORT);
    assert_eq!(name.get(), "abế");
    assert!(
        painted_text(&ui)
            .iter()
            .any(|text| text == "\u{2022}\u{2022}\u{2022}")
    );
}

#[test]
fn ellipsis_clips_a_line_instead_of_wrapping_it() {
    let mut ui = settled(
        div()
            .style(StyleRefinement::default().direction(FlexDirection::Column))
            .child(
                text("hello world").key("label").style(
                    StyleRefinement::default()
                        .width(40)
                        .font_size(10)
                        .line_height(1.0)
                        .ellipsis(true),
                ),
            ),
    );
    ui.update(VIEWPORT);
    let rect = ui.node_rect(ui.find_by_key("label").unwrap()).unwrap();
    assert!(rect.height < 16.0, "height {}", rect.height);
    let painted = painted_text(&ui);
    assert!(
        painted
            .iter()
            .any(|text| text.ends_with('\u{2026}') && !text.contains('\n'))
    );
}

#[test]
fn the_caret_rect_follows_the_caret_and_clears_when_the_input_blurs() {
    let mut ui = settled(
        div().children([
            input().value("hi").key("field").style(
                StyleRefinement::default()
                    .width(80)
                    .font_size(10)
                    .line_height(1.0),
            ),
            div()
                .key("next")
                .focusable()
                .style(StyleRefinement::default().size(20)),
        ]),
    );
    key(&mut ui, Key::Tab, Modifiers::default());
    let before = ui.ime_caret_rect().expect("focused input");
    key(&mut ui, Key::Left, Modifiers::default());
    let after = ui.ime_caret_rect().expect("caret moved");
    assert!(after.x < before.x - 1.0);
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(ui.ime_caret_rect(), None);
}

#[test]
fn centering_shifts_the_caret_rect() {
    let mut ui = settled(
        input().value("aa").key("field").style(
            StyleRefinement::default()
                .width(40)
                .font_size(10)
                .line_height(1.0)
                .text_align(crate::TextAlign::Center),
        ),
    );
    key(&mut ui, Key::Tab, Modifiers::default());
    let rect = ui.ime_caret_rect().expect("caret");
    assert!((rect.x - 25.0).abs() < 1.0, "x {}", rect.x);
}

#[test]
fn a_fixed_height_multiline_input_scrolls_the_caret_into_view() {
    let mut ui = settled(
        div()
            .style(StyleRefinement::default().direction(FlexDirection::Column))
            .child(
                input().multiline(true).value("a\nb\nc").key("field").style(
                    StyleRefinement::default()
                        .width(80)
                        .height(12)
                        .font_size(10)
                        .line_height(1.0),
                ),
            ),
    );
    key(&mut ui, Key::Tab, Modifiers::default());
    ui.update(VIEWPORT);
    let scroll_y = ui
        .display_list()
        .iter()
        .find_map(|primitive| match primitive {
            Primitive::Text(text) => Some(text.scroll_y),
            Primitive::Quad(_)
            | Primitive::Shadow(_)
            | Primitive::Image(_)
            | Primitive::Vector(_)
            | Primitive::Video(_) => None,
        });
    assert!(
        scroll_y.is_some_and(|offset| offset > 1.0),
        "scroll {scroll_y:?}"
    );
}

#[test]
fn end_moves_to_the_end_of_the_visual_line() {
    let cx = context();
    let name = cx.reactive(String::from("ab\ncd"));
    let mut ui = settled(
        div()
            .style(StyleRefinement::default().direction(FlexDirection::Column))
            .child(
                input()
                    .multiline(true)
                    .value(Dynamic(move || name))
                    .key("field")
                    .style(
                        StyleRefinement::default()
                            .width(80)
                            .font_size(10)
                            .line_height(1.0),
                    ),
            ),
    );
    let field = ui.node_rect(ui.find_by_key("field").unwrap()).unwrap();
    click_at(&mut ui, field.x + 2.0, field.y + 2.0);
    key(&mut ui, Key::End, Modifiers::default());
    ui.handle_event(InputEvent::Text("X".into()));
    assert_eq!(name.get(), "abX\ncd");
}

#[test]
fn an_unchanged_input_frame_stays_idle() {
    let (element, _) = field("hi");
    let mut ui = settled(element);
    key(&mut ui, Key::Tab, Modifiers::default());
    ui.update(VIEWPORT);
    ui.prepare_frame();
    assert!(!ui.needs_update());
    let caret = ui.ime_caret_rect();
    assert!(caret.is_some());
    assert!(!ui.needs_update());
    let rect = ui.node_rect(ui.find_by_key("field").unwrap()).unwrap();
    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(rect.x + 8.0, rect.y + 4.0),
    });
    assert_eq!(ui.update(VIEWPORT), UpdateOutcome::Idle);
    assert_eq!(ui.ime_caret_rect(), caret);
}

fn painted_text(ui: &Ui) -> Vec<String> {
    ui.display_list()
        .iter()
        .filter_map(|primitive| match primitive {
            Primitive::Text(text) => Some(text.text.to_string()),
            Primitive::Quad(_)
            | Primitive::Shadow(_)
            | Primitive::Image(_)
            | Primitive::Vector(_)
            | Primitive::Video(_) => None,
        })
        .collect()
}

#[test]
fn a_disabled_input_does_not_take_focus_or_text() {
    let (element, seen) = field("hi");
    let element = element.disabled(true);
    let mut ui = settled(element);
    key(&mut ui, Key::Tab, Modifiers::default());
    ui.handle_event(InputEvent::Text("!".into()));
    assert_eq!(seen.borrow().as_str(), "");
}

#[test]
fn external_signal_writes_replace_the_buffer_and_keep_a_caret_inside_it() {
    let cx = context();
    let name = cx.reactive(String::from("hello"));
    let mut ui = Ui::new(
        input()
            .value(Dynamic(move || name))
            .key("field")
            .style(StyleRefinement::default().width(200).font_size(10)),
        Theme::light(),
    );
    ui.update(VIEWPORT);
    click_at(&mut ui, 11.0, 4.0);
    name.set(String::from("yo"));
    ui.update(VIEWPORT);
    ui.handle_event(InputEvent::Text("!".into()));
    ui.update(VIEWPORT);
    assert_eq!(name.get(), "yo!");
}

fn rect_label(cx: &Context, key: &'static str) -> Element {
    let read = cx.clone();
    text(move || {
        read.node_rect(key)
            .map(|rect| format!("{}", rect.width as i32))
            .unwrap_or_else(|| "none".into())
    })
}

#[test]
fn a_binding_reads_the_laid_out_rect_and_updates_when_it_changes() {
    let cx = context();
    let width = cx.signal(100);
    let width_style = width.clone();
    let mut ui = settled(
        div()
            .key("box")
            .style(move || {
                StyleRefinement::default()
                    .width(width_style.get())
                    .height(40)
                    .flex_shrink(0.0)
            })
            .child(rect_label(&cx, "box").key("label")),
    );
    assert_eq!(ui.node_text(ui.find_by_key("label").unwrap()), Some("100"));
    assert_eq!(
        ui.node_rect(ui.find_by_key("box").unwrap()).unwrap().width,
        100.0
    );

    width.set(180);
    ui.update(VIEWPORT);
    assert_eq!(ui.node_text(ui.find_by_key("label").unwrap()), Some("180"));
    assert!(!ui.needs_update());
}

#[test]
fn a_missing_key_reads_none_and_does_not_keep_the_ui_awake() {
    let cx = context();
    let ui = settled(rect_label(&cx, "missing").key("label"));
    assert_eq!(ui.node_text(ui.find_by_key("label").unwrap()), Some("none"));
    assert!(!ui.needs_update());
}

#[test]
fn disposing_a_keyed_node_clears_the_rect_a_binding_reads() {
    let cx = context();
    let show_box = cx.signal(true);
    let visible = show_box.clone();
    let mut ui = settled(div().children([
        if_else(
            move || visible.get(),
            || {
                div().key("box").style(
                    StyleRefinement::default()
                        .width(70)
                        .height(20)
                        .flex_shrink(0.0),
                )
            },
            || div(),
        ),
        rect_label(&cx, "box").key("label"),
    ]));
    assert_eq!(ui.node_text(ui.find_by_key("label").unwrap()), Some("70"));
    show_box.set(false);
    ui.update(VIEWPORT);
    assert_eq!(ui.node_text(ui.find_by_key("label").unwrap()), Some("none"));
    assert!(ui.find_by_key("box").is_none());
}

#[test]
fn set_scroll_offset_jumps_wakes_the_host_and_a_binding_reads_it() {
    let cx = context();
    let read = cx.clone();
    let mut ui = settled(
        div().children([
            scroll_column(Overflow::Auto),
            text(move || {
                read.scroll_offset("scroller")
                    .map(|offset| format!("{}", offset.y as i32))
                    .unwrap_or_else(|| "none".into())
            })
            .key("offset"),
        ]),
    );
    assert_eq!(ui.node_text(ui.find_by_key("offset").unwrap()), Some("0"));
    let before = ui.node_rect(ui.find_by_key("tall").unwrap()).unwrap().y;

    let wakes = Rc::new(Cell::new(0));
    let flag = Rc::clone(&wakes);
    ui.set_waker(move || flag.set(flag.get() + 1));
    cx.set_scroll_offset("scroller", Point::new(0.0, 30.0));
    assert_eq!(wakes.get(), 1);
    assert!(ui.needs_update());

    ui.update(VIEWPORT);
    let after = ui.node_rect(ui.find_by_key("tall").unwrap()).unwrap().y;
    assert!((before - after - 30.0).abs() < 0.5);
    assert_eq!(ui.node_text(ui.find_by_key("offset").unwrap()), Some("30"));
    assert!(!ui.scroll_animating());
}

#[test]
fn a_rect_binding_does_not_rerun_when_only_scroll_changes() {
    let cx = context();
    let hits = Rc::new(Cell::new(0));
    let count = Rc::clone(&hits);
    let read = cx.clone();
    let mut ui = settled(
        div().children([
            scroll_column(Overflow::Auto),
            text(move || {
                count.set(count.get() + 1);
                read.node_rect("scroller")
                    .map(|rect| format!("{}", rect.height as i32))
                    .unwrap_or_else(|| "none".into())
            })
            .key("height"),
        ]),
    );
    let after_layout = hits.get();
    assert!(after_layout >= 1);
    assert_eq!(ui.node_text(ui.find_by_key("height").unwrap()), Some("80"));
    cx.set_scroll_offset("scroller", Point::new(0.0, 25.0));
    ui.update(VIEWPORT);
    assert_eq!(hits.get(), after_layout);
}

#[test]
fn a_click_reads_the_node_rect_and_writes_its_scroll_offset() {
    let cx = context();
    let seen = Rc::new(Cell::new(None));
    let seen_click = Rc::clone(&seen);
    let read = cx.clone();
    let write = cx.clone();
    let mut ui = settled(
        div().children([
            scroll_column(Overflow::Auto),
            div()
                .key("back")
                .style(
                    StyleRefinement::default()
                        .width(40)
                        .height(20)
                        .flex_shrink(0.0),
                )
                .on_click(move |_| {
                    seen_click.set(read.node_rect("back"));
                    write.set_scroll_offset("scroller", Point::new(0.0, 40.0));
                })
                .child(text("top")),
        ]),
    );
    let before = ui.node_rect(ui.find_by_key("tall").unwrap()).unwrap().y;
    click(&mut ui, "back");
    let reported = seen.get().expect("click saw the button rect");
    assert_eq!(
        reported,
        ui.node_rect(ui.find_by_key("back").unwrap()).unwrap()
    );
    assert!(ui.needs_update());
    ui.update(VIEWPORT);
    let after = ui.node_rect(ui.find_by_key("tall").unwrap()).unwrap().y;
    assert!((before - after - 40.0).abs() < 0.5);
}

#[test]
fn two_uis_keep_separate_geometry() {
    let cx = context();
    let mut first = settled(sized_geometry(&cx, 40));
    let mut second = settled(sized_geometry(&cx, 90));
    second.update(VIEWPORT);
    first.update(VIEWPORT);
    assert_eq!(
        first.node_text(first.find_by_key("label").unwrap()),
        Some("40")
    );
    assert_eq!(
        second.node_text(second.find_by_key("label").unwrap()),
        Some("90")
    );

    let primary_wakes = Rc::new(Cell::new(0));
    let primary_flag = Rc::clone(&primary_wakes);
    first.set_waker(move || primary_flag.set(primary_flag.get() + 1));

    let seen = Rc::new(Cell::new(None));
    let seen_click = Rc::clone(&seen);
    let read = cx.clone();
    let secondary_wakes = Rc::new(Cell::new(0));
    let secondary_flag = Rc::clone(&secondary_wakes);
    let mut second = settled(
        div()
            .key("box")
            .style(
                StyleRefinement::default()
                    .width(90)
                    .height(20)
                    .flex_shrink(0.0),
            )
            .child(
                div()
                    .key("hit")
                    .style(StyleRefinement::default().width(20).height(20))
                    .on_click(move |_| {
                        seen_click.set(read.node_rect("box"));
                    })
                    .child(text("go")),
            ),
    );
    second.set_waker(move || secondary_flag.set(secondary_flag.get() + 1));
    click(&mut second, "hit");
    assert_eq!(seen.get().expect("click saw a rect").width, 90.0);
    assert_eq!(secondary_wakes.get(), 0);
    assert_eq!(primary_wakes.get(), 0);

    cx.set_scroll_offset("nowhere", Point::new(1.0, 1.0));
    assert_eq!(primary_wakes.get(), 1);
    assert_eq!(secondary_wakes.get(), 0);
}

#[test]
fn overlay_leaves_flow_escapes_clip_and_paints_above() {
    let cx = context();
    let ui = settled(
        div()
            .style(StyleRefinement::default().direction(FlexDirection::Column))
            .child(
                div()
                    .key("card")
                    .style(
                        StyleRefinement::default()
                            .direction(FlexDirection::Column)
                            .width(80)
                            .overflow(Overflow::Hidden)
                            .flex_shrink(0.0),
                    )
                    .children([
                        div().key("row").style(
                            StyleRefinement::default()
                                .width(80)
                                .height(30)
                                .flex_shrink(0.0)
                                .background(Color::BLACK),
                        ),
                        div()
                            .key("pop")
                            .overlay()
                            .place(Point::new(12.0, 90.0))
                            .style(
                                StyleRefinement::default()
                                    .width(40)
                                    .height(24)
                                    .flex_shrink(0.0)
                                    .background(Color::WHITE),
                            ),
                    ]),
            ),
    );
    let card = ui.node_rect(ui.find_by_key("card").unwrap()).unwrap();
    let pop = ui.node_rect(ui.find_by_key("pop").unwrap()).unwrap();
    assert!(
        (card.height - 30.0).abs() < 0.5,
        "card grew to {}",
        card.height
    );
    assert!((pop.x - 12.0).abs() < 0.5 && (pop.y - 90.0).abs() < 0.5);
    assert!(pop.bottom() > card.bottom());
    assert!(painted_quad(&ui, "pop").clip.is_none());
    assert!(quad_index(&ui, "pop") > quad_index(&ui, "row"));

    let pop_id = ui.find_by_key("pop").unwrap();
    let card_id = ui.find_by_key("card").unwrap();
    let on_pop = ui.hit_path(center_of(&ui, "pop"));
    assert!(on_pop.contains(&pop_id));
    assert!(!on_pop.contains(&card_id));
    let on_row = ui.hit_path(center_of(&ui, "row"));
    assert!(on_row.contains(&ui.find_by_key("row").unwrap()));
    assert!(!on_row.contains(&pop_id));
}

#[test]
fn wheel_over_an_overlay_does_not_scroll_the_page() {
    let cx = context();
    let start = Instant::now();
    let mut ui = Ui::new(
        div()
            .style(StyleRefinement::default().direction(FlexDirection::Column))
            .children([
                div()
                    .key("page")
                    .style(
                        StyleRefinement::default()
                            .direction(FlexDirection::Column)
                            .width(200)
                            .height(80)
                            .overflow_y(Overflow::Auto)
                            .flex_shrink(0.0),
                    )
                    .child(
                        div().key("tall").style(
                            StyleRefinement::default()
                                .width(40)
                                .height(400)
                                .flex_shrink(0.0),
                        ),
                    ),
                div()
                    .key("pop")
                    .overlay()
                    .place(Point::new(0.0, 0.0))
                    .style(
                        StyleRefinement::default()
                            .direction(FlexDirection::Column)
                            .width(60)
                            .height(40)
                            .overflow_y(Overflow::Auto)
                            .flex_shrink(0.0)
                            .background(Color::BLACK),
                    )
                    .child(
                        div().key("inner").style(
                            StyleRefinement::default()
                                .width(40)
                                .height(200)
                                .flex_shrink(0.0),
                        ),
                    ),
            ]),
        Theme::light(),
    );
    ui.update_at(VIEWPORT, start);
    let tall = ui.find_by_key("tall").unwrap();
    let inner = ui.find_by_key("inner").unwrap();
    let page_before = ui.node_rect(tall).unwrap().y;
    let inner_before = ui.node_rect(inner).unwrap().y;
    ui.handle_event(InputEvent::PointerMoved {
        position: center_of(&ui, "pop"),
    });
    ui.handle_event(InputEvent::Wheel {
        delta: Point::new(0.0, -40.0),
    });
    ui.update_at(VIEWPORT, start + Duration::from_millis(32));
    assert_eq!(ui.node_rect(tall).unwrap().y, page_before);
    assert!(ui.node_rect(inner).unwrap().y < inner_before);

    let page = ui.node_rect(ui.find_by_key("page").unwrap()).unwrap();
    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(page.x + 150.0, page.y + 8.0),
    });
    ui.handle_event(InputEvent::Wheel {
        delta: Point::new(0.0, -80.0),
    });
    ui.update_at(VIEWPORT, start + Duration::from_millis(64));
    assert!(ui.node_rect(tall).unwrap().y < page_before);
}

#[test]
fn place_follows_the_trigger_rect() {
    let cx = context();
    let read = cx.clone();
    let mut ui = settled(
        div()
            .style(StyleRefinement::default().direction(FlexDirection::Column))
            .children([
                div()
                    .key("scroller")
                    .style(
                        StyleRefinement::default()
                            .direction(FlexDirection::Column)
                            .width(100)
                            .height(50)
                            .overflow_y(Overflow::Auto)
                            .flex_shrink(0.0),
                    )
                    .children([
                        div().key("trigger").style(
                            StyleRefinement::default()
                                .width(40)
                                .height(20)
                                .flex_shrink(0.0)
                                .background(Color::BLACK),
                        ),
                        div().style(
                            StyleRefinement::default()
                                .width(40)
                                .height(200)
                                .flex_shrink(0.0),
                        ),
                    ]),
                div()
                    .key("pop")
                    .overlay()
                    .place(Dynamic(move || {
                        read.node_rect("trigger")
                            .map(|rect| Point::new(rect.x, rect.bottom()))
                            .unwrap_or_default()
                    }))
                    .style(
                        StyleRefinement::default()
                            .width(30)
                            .height(16)
                            .flex_shrink(0.0)
                            .background(Color::WHITE),
                    ),
            ]),
    );
    let trigger = ui.node_rect(ui.find_by_key("trigger").unwrap()).unwrap();
    let pop = ui.node_rect(ui.find_by_key("pop").unwrap()).unwrap();
    assert!((pop.y - trigger.bottom()).abs() < 0.5, "pop.y {}", pop.y);
    assert!((pop.x - trigger.x).abs() < 0.5);

    cx.set_scroll_offset("scroller", Point::new(0.0, 30.0));
    ui.update(VIEWPORT);
    let trigger = ui.node_rect(ui.find_by_key("trigger").unwrap()).unwrap();
    let pop = ui.node_rect(ui.find_by_key("pop").unwrap()).unwrap();
    assert!(
        (pop.y - trigger.bottom()).abs() < 0.5,
        "pop {} trigger bottom {}",
        pop.y,
        trigger.bottom()
    );
    assert!(pop.y < 20.0);
}

#[test]
fn a_later_overlay_takes_the_hit_and_size_follows_content_or_the_viewport() {
    let cx = context();
    let back_clicks = cx.signal(0);
    let front_clicks = cx.signal(0);
    let back_count = back_clicks.clone();
    let front_count = front_clicks.clone();
    let ui = settled(
        div().children([
            div()
                .key("back")
                .overlay()
                .place(Point::new(10.0, 10.0))
                .style(
                    StyleRefinement::default()
                        .width(40)
                        .height(40)
                        .flex_shrink(0.0),
                )
                .on_click(move |_| back_count.update(|count| *count += 1)),
            div()
                .key("front")
                .overlay()
                .place(Point::new(10.0, 10.0))
                .style(
                    StyleRefinement::default()
                        .width(40)
                        .height(40)
                        .flex_shrink(0.0)
                        .background(Color::BLACK),
                )
                .on_click(move |_| front_count.update(|count| *count += 1)),
            div()
                .key("shrink")
                .overlay()
                .place(Point::new(0.0, 80.0))
                .child(
                    div().style(
                        StyleRefinement::default()
                            .width(30)
                            .height(20)
                            .flex_shrink(0.0),
                    ),
                ),
            div()
                .key("half")
                .overlay()
                .place(Point::new(0.0, 120.0))
                .style(
                    StyleRefinement::default()
                        .width(cappy_style::percent(50.0))
                        .height(10)
                        .flex_shrink(0.0),
                ),
        ]),
    );
    let path = ui.hit_path(center_of(&ui, "front"));
    assert!(path.contains(&ui.find_by_key("front").unwrap()));
    assert!(!path.contains(&ui.find_by_key("back").unwrap()));
    let mut ui = ui;
    click(&mut ui, "front");
    assert_eq!(front_clicks.get_untracked(), 1);
    assert_eq!(back_clicks.get_untracked(), 0);

    let shrunk = ui.node_rect(ui.find_by_key("shrink").unwrap()).unwrap();
    assert!((shrunk.width - 30.0).abs() < 0.5, "width {}", shrunk.width);
    assert!(
        (shrunk.height - 20.0).abs() < 0.5,
        "height {}",
        shrunk.height
    );
    let half = ui.node_rect(ui.find_by_key("half").unwrap()).unwrap();
    assert!(
        (half.width - 400.0).abs() < 0.5,
        "percent width {}",
        half.width
    );
}

#[test]
fn a_nested_overlay_hits_and_scrolls_above_its_host() {
    let cx = context();
    let start = Instant::now();
    let mut ui = Ui::new(
        div().child(
            div()
                .key("host")
                .overlay()
                .place(Point::new(0.0, 0.0))
                .style(
                    StyleRefinement::default()
                        .direction(FlexDirection::Column)
                        .width(120)
                        .height(80)
                        .overflow_y(Overflow::Auto)
                        .flex_shrink(0.0)
                        .background(Color::BLACK),
                )
                .children([
                    div().key("body").style(
                        StyleRefinement::default()
                            .width(40)
                            .height(200)
                            .flex_shrink(0.0),
                    ),
                    div()
                        .key("menu")
                        .overlay()
                        .place(Point::new(10.0, 10.0))
                        .style(
                            StyleRefinement::default()
                                .width(30)
                                .height(20)
                                .flex_shrink(0.0)
                                .background(Color::WHITE),
                        ),
                ]),
        ),
        Theme::light(),
    );
    ui.update_at(VIEWPORT, start);
    let path = ui.hit_path(Point::new(16.0, 16.0));
    assert!(path.contains(&ui.find_by_key("menu").unwrap()));
    assert!(!path.contains(&ui.find_by_key("host").unwrap()));
    assert!(quad_index(&ui, "menu") > quad_index(&ui, "host"));

    let body = ui.find_by_key("body").unwrap();
    let before = ui.node_rect(body).unwrap().y;
    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(16.0, 16.0),
    });
    ui.handle_event(InputEvent::Wheel {
        delta: Point::new(0.0, -40.0),
    });
    ui.update_at(VIEWPORT, start + Duration::from_millis(32));
    assert_eq!(ui.node_rect(body).unwrap().y, before);

    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(80.0, 40.0),
    });
    ui.handle_event(InputEvent::Wheel {
        delta: Point::new(0.0, -80.0),
    });
    ui.update_at(VIEWPORT, start + Duration::from_millis(64));
    assert!(ui.node_rect(body).unwrap().y < before);
}

#[test]
fn a_hidden_overlay_is_not_hit() {
    let cx = context();
    let open = cx.signal(true);
    let shown = open.clone();
    let mut ui = settled(div().child(show(
        move || shown.get(),
        || {
            div()
                .key("pop")
                .overlay()
                .place(Point::new(4.0, 4.0))
                .style(
                    StyleRefinement::default()
                        .width(30)
                        .height(20)
                        .flex_shrink(0.0),
                )
        },
    )));
    let pop = ui.find_by_key("pop").unwrap();
    assert!(ui.hit_path(Point::new(10.0, 10.0)).contains(&pop));
    open.set(false);
    ui.update(VIEWPORT);
    assert!(!ui.hit_path(Point::new(10.0, 10.0)).contains(&pop));
}

#[test]
fn a_menu_that_closes_on_blur_still_runs_the_item_click() {
    let cx = context();
    let open = cx.signal(true);
    let open_menu = open.clone();
    let open_blur = open.clone();
    let log = Rc::new(RefCell::new(Vec::new()));
    let click_log = Rc::clone(&log);
    let blur_log = Rc::clone(&log);
    let mut ui = settled(
        div().children([
            div()
                .key("trigger")
                .focusable()
                .style(StyleRefinement::default().size(40).flex_shrink(0.0))
                .on_focus(move |is_focused| {
                    if !is_focused {
                        blur_log.borrow_mut().push("blur");
                        open_blur.set(false);
                    }
                }),
            if_else(
                move || open_menu.get(),
                move || {
                    let click_log = Rc::clone(&click_log);
                    div()
                        .key("menu")
                        .overlay()
                        .place(Point::new(0.0, 48.0))
                        .child(
                            div()
                                .key("item")
                                .style(StyleRefinement::default().size(40).flex_shrink(0.0))
                                .on_click(move |_| {
                                    click_log.borrow_mut().push("click");
                                }),
                        )
                },
                || div(),
            ),
        ]),
    );
    key(&mut ui, Key::Tab, Modifiers::default());
    let item = center_of(&ui, "item");
    ui.handle_event(InputEvent::PointerMoved { position: item });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Pressed,
    });
    ui.update(VIEWPORT);
    assert!(log.borrow().is_empty(), "{:?}", log.borrow());
    assert!(ui.find_by_key("item").is_some());

    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Released,
    });
    assert_eq!(log.borrow().as_slice(), ["click", "blur"]);
    ui.update(VIEWPORT);
    assert!(ui.find_by_key("item").is_none());
    ui.prepare_frame();
    assert_eq!(ui.update(VIEWPORT), UpdateOutcome::Idle);
}

#[test]
fn a_focusable_item_keeps_its_click_when_the_trigger_blurs() {
    let cx = context();
    let open = cx.signal(true);
    let open_menu = open.clone();
    let open_blur = open.clone();
    let log = Rc::new(RefCell::new(Vec::new()));
    let click_log = Rc::clone(&log);
    let blur_log = Rc::clone(&log);
    let mut ui = settled(
        div().children([
            div()
                .key("trigger")
                .focusable()
                .style(StyleRefinement::default().size(40).flex_shrink(0.0))
                .on_focus(move |is_focused| {
                    if !is_focused {
                        blur_log.borrow_mut().push("blur");
                        open_blur.set(false);
                    }
                }),
            if_else(
                move || open_menu.get(),
                move || {
                    let click_log = Rc::clone(&click_log);
                    div()
                        .key("menu")
                        .overlay()
                        .place(Point::new(0.0, 48.0))
                        .child(
                            div()
                                .key("item")
                                .focusable()
                                .style(StyleRefinement::default().size(40).flex_shrink(0.0))
                                .on_click(move |_| {
                                    click_log.borrow_mut().push("click");
                                }),
                        )
                },
                || div(),
            ),
        ]),
    );
    key(&mut ui, Key::Tab, Modifiers::default());
    let item = center_of(&ui, "item");
    ui.handle_event(InputEvent::PointerMoved { position: item });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Pressed,
    });
    ui.update(VIEWPORT);
    assert!(log.borrow().is_empty(), "{:?}", log.borrow());
    assert!(ui.find_by_key("item").is_some());
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Released,
    });
    assert_eq!(log.borrow().as_slice(), ["click", "blur"]);
}

#[test]
fn an_outside_click_dismisses_after_the_press_finishes() {
    let cx = context();
    let log = Rc::new(RefCell::new(Vec::new()));
    let page_log = Rc::clone(&log);
    let item_log = Rc::clone(&log);
    let dismiss_log = Rc::clone(&log);
    let mut ui = settled(
        div().children([
            div()
                .key("page")
                .style(StyleRefinement::default().size(40).flex_shrink(0.0))
                .on_click(move |_| page_log.borrow_mut().push("page")),
            div()
                .key("menu")
                .overlay()
                .place(Point::new(120.0, 120.0))
                .style(StyleRefinement::default().size(80).flex_shrink(0.0))
                .on_dismiss(move |_| dismiss_log.borrow_mut().push("dismiss"))
                .child(
                    div()
                        .key("item")
                        .style(StyleRefinement::default().size(40).flex_shrink(0.0))
                        .on_click(move |_| item_log.borrow_mut().push("item")),
                ),
        ]),
    );
    let item = center_of(&ui, "item");
    ui.handle_event(InputEvent::PointerMoved { position: item });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Pressed,
    });
    ui.update(VIEWPORT);
    assert!(log.borrow().is_empty(), "{:?}", log.borrow());
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Released,
    });
    assert_eq!(log.borrow().as_slice(), ["item"]);

    let page = center_of(&ui, "page");
    ui.handle_event(InputEvent::PointerMoved { position: page });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Pressed,
    });
    ui.update(VIEWPORT);
    assert_eq!(log.borrow().as_slice(), ["item"]);
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Released,
    });
    assert_eq!(log.borrow().as_slice(), ["item", "page", "dismiss"]);
}

#[test]
fn a_nested_overlay_click_does_not_dismiss_its_host() {
    let cx = context();
    let dismissals = cx.signal(0);
    let dismiss_flag = dismissals.clone();
    let nested_clicks = cx.signal(0);
    let nested_flag = nested_clicks.clone();
    let mut ui = settled(
        div()
            .key("host")
            .overlay()
            .place(Point::new(0.0, 0.0))
            .style(StyleRefinement::default().size(80).flex_shrink(0.0))
            .on_dismiss(move |_| dismiss_flag.update(|count| *count += 1))
            .child(
                div()
                    .key("nested")
                    .overlay()
                    .place(Point::new(200.0, 200.0))
                    .style(StyleRefinement::default().size(30).flex_shrink(0.0))
                    .on_click(move |_| nested_flag.update(|count| *count += 1)),
            ),
    );
    click(&mut ui, "host");
    click(&mut ui, "nested");
    assert_eq!(nested_clicks.get_untracked(), 1);
    assert_eq!(dismissals.get_untracked(), 0);

    click_at(&mut ui, 400.0, 400.0);
    assert_eq!(dismissals.get_untracked(), 1);
}

#[test]
fn the_click_that_opens_a_menu_does_not_dismiss_it() {
    let cx = context();
    let open = cx.signal(false);
    let open_click = open.clone();
    let open_menu = open.clone();
    let open_dismiss = open.clone();
    let dismissals = cx.signal(0);
    let dismiss_flag = dismissals.clone();
    let mut ui = settled(
        div().children([
            div()
                .key("trigger")
                .style(StyleRefinement::default().size(40).flex_shrink(0.0))
                .on_click(move |_| open_click.set(true)),
            if_else(
                move || open_menu.get(),
                move || {
                    let dismiss_flag = dismiss_flag.clone();
                    let open_dismiss = open_dismiss.clone();
                    div()
                        .key("menu")
                        .overlay()
                        .place(Point::new(0.0, 48.0))
                        .style(StyleRefinement::default().size(40).flex_shrink(0.0))
                        .on_dismiss(move |_| {
                            dismiss_flag.update(|count| *count += 1);
                            open_dismiss.set(false);
                        })
                },
                || div(),
            ),
        ]),
    );
    click(&mut ui, "trigger");
    ui.update(VIEWPORT);
    assert!(ui.find_by_key("menu").is_some());
    assert_eq!(dismissals.get_untracked(), 0);

    click_at(&mut ui, 400.0, 400.0);
    ui.update(VIEWPORT);
    assert_eq!(dismissals.get_untracked(), 1);
    assert!(ui.find_by_key("menu").is_none());
}

#[test]
fn the_right_and_middle_buttons_reach_on_pointer_without_clicking_or_blurring() {
    let cx = context();
    let log = Rc::new(RefCell::new(Vec::new()));
    let events = Rc::clone(&log);
    let order = Rc::new(RefCell::new(Vec::new()));
    let click_order = Rc::clone(&order);
    let blur_order = Rc::clone(&order);
    let mut ui = settled(
        div().children([
            div()
                .key("keeper")
                .focusable()
                .style(StyleRefinement::default().size(40).flex_shrink(0.0))
                .on_focus(move |is_focused| {
                    if !is_focused {
                        blur_order.borrow_mut().push("blur");
                    }
                }),
            div()
                .key("target")
                .style(StyleRefinement::default().size(40).flex_shrink(0.0))
                .on_pointer(move |event| {
                    events.borrow_mut().push((event.button, event.phase));
                })
                .on_click(move |_| click_order.borrow_mut().push("click")),
        ]),
    );
    key(&mut ui, Key::Tab, Modifiers::default());
    let target = center_of(&ui, "target");
    for button in [PointerButton::Secondary, PointerButton::Middle] {
        log.borrow_mut().clear();
        ui.handle_event(InputEvent::PointerMoved { position: target });
        ui.handle_event(InputEvent::PointerButton {
            button,
            state: ButtonState::Pressed,
        });
        ui.handle_event(InputEvent::PointerButton {
            button,
            state: ButtonState::Released,
        });
        assert_eq!(
            log.borrow().as_slice(),
            [
                (PointerButton::Primary, PointerPhase::Move),
                (button, PointerPhase::Down),
                (button, PointerPhase::Up),
            ]
        );
    }
    assert!(order.borrow().is_empty(), "{:?}", order.borrow());

    log.borrow_mut().clear();
    ui.handle_event(InputEvent::PointerMoved { position: target });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Pressed,
    });
    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(target.x + 4.0, target.y),
    });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Primary,
        state: ButtonState::Released,
    });
    assert_eq!(
        log.borrow().as_slice(),
        [
            (PointerButton::Primary, PointerPhase::Move),
            (PointerButton::Primary, PointerPhase::Down),
            (PointerButton::Primary, PointerPhase::Move),
            (PointerButton::Primary, PointerPhase::Up),
        ]
    );
    assert_eq!(order.borrow().as_slice(), ["click", "blur"]);
}

#[test]
fn a_disabled_node_does_not_take_the_right_button() {
    let cx = context();
    let events = Rc::new(Cell::new(0));
    let seen = events.clone();
    let mut ui = settled(
        div()
            .key("gate")
            .style(StyleRefinement::default().size(40).flex_shrink(0.0))
            .disabled(true)
            .on_pointer(move |_| seen.set(seen.get() + 1)),
    );
    let gate = center_of(&ui, "gate");
    ui.handle_event(InputEvent::PointerMoved { position: gate });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Secondary,
        state: ButtonState::Pressed,
    });
    ui.handle_event(InputEvent::PointerButton {
        button: PointerButton::Secondary,
        state: ButtonState::Released,
    });
    assert_eq!(events.get(), 0);
}

fn focus_mark(name: &'static str, current: &crate::Reactive<String>) -> Element {
    let slot = current.clone();
    div()
        .key(name)
        .focusable()
        .style(StyleRefinement::default().size(24).flex_shrink(0.0))
        .on_focus(move |is_focused| {
            if is_focused {
                slot.set(name.to_owned());
            }
        })
}

fn shift_tab() -> Modifiers {
    Modifiers {
        shift: true,
        ..Modifiers::default()
    }
}

#[test]
fn tab_cycles_focusable_nodes_in_tree_order() {
    let cx = context();
    let current = cx.reactive(String::new());
    let mut ui = settled(div().children([
        focus_mark("first", &current),
        focus_mark("second", &current),
    ]));
    click(&mut ui, "first");
    assert_eq!(current.get_untracked(), "first");
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(current.get_untracked(), "second");
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(current.get_untracked(), "first");
    key(&mut ui, Key::Tab, shift_tab());
    assert_eq!(current.get_untracked(), "second");
}

#[test]
fn tab_stays_inside_the_open_trap() {
    let cx = context();
    let current = cx.reactive(String::new());
    let trap = crate::DivBuilder::open()
        .focus_scope(FocusScope::Trap)
        .into_element()
        .children([focus_mark("a", &current), focus_mark("b", &current)]);
    let mut ui = settled(div().children([
        focus_mark("before", &current),
        trap,
        focus_mark("after", &current),
    ]));
    click(&mut ui, "after");
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(current.get_untracked(), "a");
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(current.get_untracked(), "b");
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(current.get_untracked(), "a");
    key(&mut ui, Key::Tab, shift_tab());
    assert_eq!(current.get_untracked(), "b");
}

#[test]
fn a_hidden_trap_does_not_keep_tab() {
    let cx = context();
    let current = cx.reactive(String::new());
    let open = cx.reactive(false);
    let open_read = open.clone();
    let trap_current = current.clone();
    let mut ui = settled(div().children([
        focus_mark("before", &current),
        show(
            move || open_read.get(),
            move || {
                div()
                    .focus_scope(FocusScope::Trap)
                    .child(focus_mark("inside", &trap_current))
            },
        ),
        focus_mark("after", &current),
    ]));
    click(&mut ui, "before");
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(current.get_untracked(), "after");
    open.set(true);
    ui.update(VIEWPORT);
    click(&mut ui, "before");
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(current.get_untracked(), "inside");
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(current.get_untracked(), "inside");
}

#[test]
fn a_nested_trap_keeps_tab_in_the_inner_one() {
    let cx = context();
    let current = cx.reactive(String::new());
    let mut ui = settled(div().focus_scope(FocusScope::Trap).children([
        focus_mark("outer", &current),
        div().focus_scope(FocusScope::Trap).children([
            focus_mark("inner", &current),
            focus_mark("inner_b", &current),
        ]),
        focus_mark("outer_b", &current),
    ]));
    click(&mut ui, "outer");
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(current.get_untracked(), "inner");
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(current.get_untracked(), "inner_b");
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(current.get_untracked(), "inner");
}

#[test]
fn up_and_down_move_inside_a_vertical_scope_and_wrap() {
    let cx = context();
    let current = cx.reactive(String::new());
    let mut ui = settled(div().focus_scope(FocusScope::Vertical).children([
        focus_mark("one", &current),
        focus_mark("two", &current),
        focus_mark("three", &current),
    ]));
    click(&mut ui, "one");
    key(&mut ui, Key::Down, Modifiers::default());
    assert_eq!(current.get_untracked(), "two");
    key(&mut ui, Key::Down, Modifiers::default());
    assert_eq!(current.get_untracked(), "three");
    key(&mut ui, Key::Down, Modifiers::default());
    assert_eq!(current.get_untracked(), "one");
    key(&mut ui, Key::Up, Modifiers::default());
    assert_eq!(current.get_untracked(), "three");
}

#[test]
fn left_and_right_on_a_vertical_scope_reach_the_item() {
    let cx = context();
    let current = cx.reactive(String::new());
    let seen = Rc::new(Cell::new(false));
    let flag = Rc::clone(&seen);
    let mut ui = settled(div().focus_scope(FocusScope::Vertical).children([
        focus_mark("one", &current).on_key(move |event, _| {
            if event.state == ButtonState::Pressed && event.key == Key::Left {
                flag.set(true);
            }
        }),
        focus_mark("two", &current),
    ]));
    click(&mut ui, "one");
    key(&mut ui, Key::Left, Modifiers::default());
    assert!(seen.get());
    assert_eq!(current.get_untracked(), "one");
}

#[test]
fn a_disabled_roving_item_is_skipped() {
    let cx = context();
    let current = cx.reactive(String::new());
    let mut ui = settled(div().focus_scope(FocusScope::Vertical).children([
        focus_mark("one", &current),
        focus_mark("skip", &current).disabled(true),
        focus_mark("three", &current),
    ]));
    click(&mut ui, "one");
    key(&mut ui, Key::Down, Modifiers::default());
    assert_eq!(current.get_untracked(), "three");
}

#[test]
fn left_and_right_move_inside_a_horizontal_scope() {
    let cx = context();
    let current = cx.reactive(String::new());
    let seen = Rc::new(Cell::new(false));
    let flag = Rc::clone(&seen);
    let mut ui = settled(div().focus_scope(FocusScope::Horizontal).children([
        focus_mark("one", &current),
        focus_mark("two", &current).on_key(move |event, _| {
            if event.state == ButtonState::Pressed && event.key == Key::Up {
                flag.set(true);
            }
        }),
    ]));
    click(&mut ui, "one");
    key(&mut ui, Key::Right, Modifiers::default());
    assert_eq!(current.get_untracked(), "two");
    key(&mut ui, Key::Right, Modifiers::default());
    assert_eq!(current.get_untracked(), "one");
    key(&mut ui, Key::Left, Modifiers::default());
    assert_eq!(current.get_untracked(), "two");
    key(&mut ui, Key::Up, Modifiers::default());
    assert!(seen.get());
    assert_eq!(current.get_untracked(), "two");
}

#[test]
fn tab_stops_once_in_a_roving_scope_then_leaves() {
    let cx = context();
    let current = cx.reactive(String::new());
    let mut ui = settled(
        div().children([
            focus_mark("before", &current),
            div()
                .focus_scope(FocusScope::Vertical)
                .children([focus_mark("a", &current), focus_mark("b", &current)]),
            focus_mark("after", &current),
        ]),
    );
    click(&mut ui, "before");
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(current.get_untracked(), "a");
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(current.get_untracked(), "after");
    key(&mut ui, Key::Tab, shift_tab());
    assert_eq!(current.get_untracked(), "a");
    key(&mut ui, Key::Down, Modifiers::default());
    assert_eq!(current.get_untracked(), "b");
    key(&mut ui, Key::Tab, Modifiers::default());
    assert_eq!(current.get_untracked(), "after");
    key(&mut ui, Key::Tab, shift_tab());
    assert_eq!(current.get_untracked(), "b");
}

#[test]
fn an_input_in_a_horizontal_scope_keeps_left_and_right() {
    let cx = context();
    let text = cx.reactive(String::from("ab"));
    let text_input = text.clone();
    let current = cx.reactive(String::new());
    let mut ui = settled(
        div().focus_scope(FocusScope::Horizontal).children([
            input()
                .value(Dynamic(move || text_input.clone()))
                .key("field")
                .style(StyleRefinement::default().width(80).font_size(10)),
            focus_mark("next", &current),
        ]),
    );
    key(&mut ui, Key::Tab, Modifiers::default());
    key(&mut ui, Key::Left, Modifiers::default());
    ui.handle_event(InputEvent::Text("X".into()));
    assert_eq!(text.get_untracked(), "aXb");
    assert_eq!(current.get_untracked(), "");
}

#[test]
fn showing_a_roving_scope_takes_focus_and_hiding_it_returns_focus() {
    let cx = context();
    let current = cx.reactive(String::new());
    let open = cx.reactive(false);
    let open_read = open.clone();
    let menu = current.clone();
    let mut ui = settled(div().children([
        focus_mark("trigger", &current),
        show(
            move || open_read.get(),
            move || {
                div()
                    .focus_scope(FocusScope::Vertical)
                    .children([focus_mark("one", &menu), focus_mark("two", &menu)])
            },
        ),
    ]));
    click(&mut ui, "trigger");
    open.set(true);
    ui.update(VIEWPORT);
    assert_eq!(current.get_untracked(), "one");
    key(&mut ui, Key::Down, Modifiers::default());
    assert_eq!(current.get_untracked(), "two");
    open.set(false);
    ui.update(VIEWPORT);
    assert_eq!(current.get_untracked(), "trigger");
    assert!(!ui.needs_update());
}

#[test]
fn disposing_a_roving_scope_returns_focus() {
    let cx = context();
    let current = cx.reactive(String::new());
    let open = cx.reactive(false);
    let open_read = open.clone();
    let menu = current.clone();
    let mut ui = settled(div().children([
        focus_mark("trigger", &current),
        if_else(
            move || open_read.get(),
            move || {
                div()
                    .focus_scope(FocusScope::Vertical)
                    .child(focus_mark("one", &menu))
            },
            || div(),
        ),
    ]));
    click(&mut ui, "trigger");
    open.set(true);
    ui.update(VIEWPORT);
    assert_eq!(current.get_untracked(), "one");
    open.set(false);
    ui.update(VIEWPORT);
    assert_eq!(current.get_untracked(), "trigger");
}

#[test]
fn hiding_a_roving_scope_keeps_focus_that_already_left() {
    let cx = context();
    let current = cx.reactive(String::new());
    let open = cx.reactive(false);
    let open_read = open.clone();
    let menu = current.clone();
    let mut ui = settled(div().children([
        focus_mark("trigger", &current),
        show(
            move || open_read.get(),
            move || {
                div()
                    .focus_scope(FocusScope::Vertical)
                    .child(focus_mark("one", &menu))
            },
        ),
        focus_mark("after", &current),
    ]));
    click(&mut ui, "trigger");
    open.set(true);
    ui.update(VIEWPORT);
    assert_eq!(current.get_untracked(), "one");
    click(&mut ui, "after");
    assert_eq!(current.get_untracked(), "after");
    open.set(false);
    ui.update(VIEWPORT);
    assert_eq!(current.get_untracked(), "after");
}

#[test]
fn display_none_on_a_roving_scope_returns_focus() {
    let cx = context();
    let current = cx.reactive(String::new());
    let shown = cx.reactive(false);
    let shown_read = shown.clone();
    let mut ui = settled(
        div().children([
            focus_mark("trigger", &current),
            div()
                .focus_scope(FocusScope::Vertical)
                .style(move || {
                    if shown_read.get() {
                        StyleRefinement::default()
                    } else {
                        StyleRefinement::default().display(cappy_style::Display::None)
                    }
                })
                .child(focus_mark("one", &current)),
        ]),
    );
    click(&mut ui, "trigger");
    shown.set(true);
    ui.update(VIEWPORT);
    assert_eq!(current.get_untracked(), "one");
    shown.set(false);
    ui.update(VIEWPORT);
    assert_eq!(current.get_untracked(), "trigger");
}

#[test]
fn a_roving_scope_mounted_with_nothing_focused_does_not_take_focus() {
    let cx = context();
    let current = cx.reactive(String::new());
    let ui = settled(
        div()
            .focus_scope(FocusScope::Vertical)
            .child(focus_mark("tab", &current)),
    );
    assert_eq!(current.get_untracked(), "");
    assert!(!ui.needs_update());
    assert!(ui.frame_deadline(Instant::now()).is_none());
}

#[test]
fn a_zero_delay_runs_on_the_update_that_arms_it() {
    let cx = context();
    let mut ui = settled(div().key("box"));
    let fired = Rc::new(Cell::new(false));
    let flag = Rc::clone(&fired);
    cx.timeout("box", Duration::ZERO, move || flag.set(true));
    assert!(!fired.get());
    let start = Instant::now();
    assert_eq!(ui.update_at(VIEWPORT, start), UpdateOutcome::Idle);
    assert!(fired.get());
    assert!(ui.frame_deadline(start).is_none());
    assert!(!ui.needs_update());
}

#[test]
fn a_timeout_waits_and_fires_once() {
    let cx = context();
    let mut ui = settled(div().key("box"));
    let fired = Rc::new(Cell::new(0));
    let flag = Rc::clone(&fired);
    let start = Instant::now();
    cx.timeout("box", Duration::from_millis(100), move || {
        flag.set(flag.get() + 1);
    });
    assert!(ui.needs_update());
    assert_eq!(ui.update_at(VIEWPORT, start), UpdateOutcome::Idle);
    assert_eq!(fired.get(), 0);
    assert!(!ui.needs_update());
    assert_eq!(
        ui.frame_deadline(start),
        Some(start + Duration::from_millis(100))
    );
    assert_eq!(
        ui.update_at(VIEWPORT, start + Duration::from_millis(99)),
        UpdateOutcome::Idle
    );
    assert_eq!(fired.get(), 0);
    assert_eq!(
        ui.update_at(VIEWPORT, start + Duration::from_millis(100)),
        UpdateOutcome::Idle
    );
    assert_eq!(fired.get(), 1);
    assert!(
        ui.frame_deadline(start + Duration::from_millis(100))
            .is_none()
    );
    assert_eq!(
        ui.update_at(VIEWPORT, start + Duration::from_millis(200)),
        UpdateOutcome::Idle
    );
    assert_eq!(fired.get(), 1);
}

#[test]
fn the_frame_deadline_is_the_earliest_timeout() {
    let cx = context();
    let mut ui = settled(div().children([div().key("soon"), div().key("later")]));
    let start = Instant::now();
    cx.timeout("later", Duration::from_millis(100), || {});
    cx.timeout("soon", Duration::from_millis(40), || {});
    ui.update_at(VIEWPORT, start);
    assert_eq!(
        ui.frame_deadline(start),
        Some(start + Duration::from_millis(40))
    );
    ui.update_at(VIEWPORT, start + Duration::from_millis(40));
    assert_eq!(
        ui.frame_deadline(start + Duration::from_millis(40)),
        Some(start + Duration::from_millis(100))
    );
    ui.update_at(VIEWPORT, start + Duration::from_millis(100));
    assert!(
        ui.frame_deadline(start + Duration::from_millis(100))
            .is_none()
    );
}

#[test]
fn a_second_timeout_on_the_same_key_replaces_the_first() {
    let cx = context();
    let mut ui = settled(div().key("box"));
    let which = Rc::new(Cell::new(0));
    let first = Rc::clone(&which);
    let second = Rc::clone(&which);
    let start = Instant::now();
    cx.timeout("box", Duration::from_millis(100), move || first.set(1));
    ui.update_at(VIEWPORT, start);
    cx.timeout("box", Duration::from_millis(100), move || second.set(2));
    ui.update_at(VIEWPORT, start + Duration::from_millis(50));
    assert_eq!(
        ui.frame_deadline(start + Duration::from_millis(50)),
        Some(start + Duration::from_millis(150))
    );
    ui.update_at(VIEWPORT, start + Duration::from_millis(100));
    assert_eq!(which.get(), 0);
    ui.update_at(VIEWPORT, start + Duration::from_millis(150));
    assert_eq!(which.get(), 2);
}

#[test]
fn clear_timeout_drops_the_callback() {
    let cx = context();
    let mut ui = settled(div().key("box"));
    let fired = Rc::new(Cell::new(false));
    let flag = Rc::clone(&fired);
    let start = Instant::now();
    cx.timeout("box", Duration::from_millis(100), move || flag.set(true));
    ui.update_at(VIEWPORT, start);
    cx.clear_timeout("box");
    assert_eq!(ui.update_at(VIEWPORT, start), UpdateOutcome::Idle);
    assert!(ui.frame_deadline(start).is_none());
    ui.update_at(VIEWPORT, start + Duration::from_millis(100));
    assert!(!fired.get());
}

#[test]
fn disposing_the_node_drops_its_timeout() {
    let cx = context();
    let open = cx.signal(true);
    let visible = open.clone();
    let mut ui = settled(if_else(
        move || visible.get(),
        || div().key("box"),
        || div(),
    ));
    let fired = Rc::new(Cell::new(false));
    let flag = Rc::clone(&fired);
    let start = Instant::now();
    cx.timeout("box", Duration::from_millis(100), move || flag.set(true));
    ui.update_at(VIEWPORT, start);
    open.set(false);
    ui.update_at(VIEWPORT, start);
    assert!(ui.find_by_key("box").is_none());
    assert!(ui.frame_deadline(start).is_none());
    ui.update_at(VIEWPORT, start + Duration::from_millis(100));
    assert!(!fired.get());
}

#[test]
fn hiding_with_show_does_not_cancel_a_timeout() {
    let cx = context();
    let open = cx.signal(true);
    let visible = open.clone();
    let mut ui = settled(show(move || visible.get(), || div().key("box")));
    let fired = Rc::new(Cell::new(false));
    let flag = Rc::clone(&fired);
    let start = Instant::now();
    cx.timeout("box", Duration::from_millis(100), move || flag.set(true));
    ui.update_at(VIEWPORT, start);
    open.set(false);
    ui.update_at(VIEWPORT, start);
    assert!(ui.find_by_key("box").is_some());
    assert_eq!(
        ui.frame_deadline(start),
        Some(start + Duration::from_millis(100))
    );
    ui.update_at(VIEWPORT, start + Duration::from_millis(100));
    assert!(fired.get());
}

#[test]
fn display_none_does_not_cancel_a_timeout() {
    let cx = context();
    let hidden = cx.signal(false);
    let flag = hidden.clone();
    let mut ui = settled(div().key("box").style(move || {
        if flag.get() {
            StyleRefinement::default().display(cappy_style::Display::None)
        } else {
            StyleRefinement::default()
        }
    }));
    let fired = Rc::new(Cell::new(false));
    let seen = Rc::clone(&fired);
    let start = Instant::now();
    cx.timeout("box", Duration::from_millis(100), move || seen.set(true));
    ui.update_at(VIEWPORT, start);
    hidden.set(true);
    ui.update_at(VIEWPORT, start);
    assert!(ui.find_by_key("box").is_some());
    assert_eq!(
        ui.frame_deadline(start),
        Some(start + Duration::from_millis(100))
    );
    ui.update_at(VIEWPORT, start + Duration::from_millis(100));
    assert!(fired.get());
}

#[test]
fn a_timeout_callback_paints_the_signal_it_writes() {
    let cx = context();
    let count = cx.signal(0);
    let mut ui = settled(counter(count.clone()));
    let label = ui.find_by_key("label").unwrap();
    let before = ui.node_rect(label).unwrap();
    let write = count.clone();
    let start = Instant::now();
    cx.timeout("label", Duration::from_millis(40), move || write.set(5));
    assert_eq!(ui.update_at(VIEWPORT, start), UpdateOutcome::Idle);
    let damaged = regions(ui.update_at(VIEWPORT, start + Duration::from_millis(40)));
    assert_eq!(ui.node_text(label), Some("Count: 5"));
    assert_eq!(damaged, vec![before.union(&ui.node_rect(label).unwrap())]);
    assert!(!ui.needs_update());
}

#[test]
fn an_unknown_key_does_not_run_and_does_not_stay_awake() {
    let cx = context();
    let mut ui = settled(div().key("box"));
    let fired = Rc::new(Cell::new(false));
    let flag = Rc::clone(&fired);
    cx.timeout("missing", Duration::from_millis(10), move || flag.set(true));
    assert!(ui.needs_update());
    let start = Instant::now();
    assert_eq!(ui.update_at(VIEWPORT, start), UpdateOutcome::Idle);
    assert!(!fired.get());
    assert!(!ui.needs_update());
    assert!(ui.frame_deadline(start).is_none());
}

#[test]
fn a_timeout_before_any_ui_does_nothing() {
    let cx = context();
    let fired = Rc::new(Cell::new(false));
    let flag = Rc::clone(&fired);
    cx.timeout("box", Duration::from_millis(10), move || flag.set(true));
    let mut ui = settled(div().key("box"));
    let start = Instant::now();
    ui.update_at(VIEWPORT, start + Duration::from_secs(1));
    assert!(!fired.get());
    assert!(ui.frame_deadline(start).is_none());
}

#[test]
fn two_windows_do_not_share_a_timeout() {
    let cx = context();
    let mut first = settled(div().key("box"));
    let target = cx.clone();
    let fired = Rc::new(Cell::new(0));
    let flag = Rc::clone(&fired);
    let mut second = settled(div().key("box").on_click(move |_| {
        let flag = Rc::clone(&flag);
        target.timeout("box", Duration::from_millis(50), move || {
            flag.set(flag.get() + 1);
        });
    }));
    click(&mut second, "box");
    let start = Instant::now();
    second.update_at(VIEWPORT, start);
    first.update_at(VIEWPORT, start + Duration::from_millis(50));
    assert_eq!(fired.get(), 0);
    second.update_at(VIEWPORT, start + Duration::from_millis(50));
    assert_eq!(fired.get(), 1);
    assert!(
        first
            .frame_deadline(start + Duration::from_millis(50))
            .is_none()
    );
}

#[test]
fn a_timeout_scheduled_from_a_callback_waits_for_the_next_update() {
    let cx = context();
    let mut ui = settled(div().key("box"));
    let count = Rc::new(Cell::new(0));
    let seen = Rc::clone(&count);
    let again = cx.clone();
    cx.timeout("box", Duration::ZERO, move || {
        seen.set(seen.get() + 1);
        let seen = Rc::clone(&seen);
        again.timeout("box", Duration::ZERO, move || seen.set(seen.get() + 1));
    });
    let start = Instant::now();
    ui.update_at(VIEWPORT, start);
    assert_eq!(count.get(), 1);
    assert!(ui.needs_update());
    ui.update_at(VIEWPORT, start);
    assert_eq!(count.get(), 2);
    assert!(!ui.needs_update());
}

#[test]
fn timeout_wakes_the_host_once_until_the_next_update() {
    let cx = context();
    let mut ui = settled(div().key("box"));
    let wakes = Rc::new(Cell::new(0));
    let flag = Rc::clone(&wakes);
    ui.set_waker(move || flag.set(flag.get() + 1));
    cx.timeout("box", Duration::from_millis(20), || {});
    assert_eq!(wakes.get(), 1);
    cx.timeout("box", Duration::from_millis(20), || {});
    assert_eq!(wakes.get(), 1);
    let start = Instant::now();
    ui.update_at(VIEWPORT, start);
    cx.clear_timeout("box");
    assert_eq!(wakes.get(), 2);
}

#[test]
fn on_mounted_arms_a_timeout_before_layout() {
    #[derive(Clone)]
    struct Note {
        fired: Rc<Cell<bool>>,
    }

    impl Component for Note {
        fn setup(&self) -> Element {
            let fired = Rc::clone(&self.fired);
            on_mounted(move || {
                let fired = Rc::clone(&fired);
                Context::current()
                    .timeout("note", Duration::from_millis(100), move || fired.set(true));
            });
            div().key("note")
        }
    }

    let cx = context();
    let fired = Rc::new(Cell::new(false));
    let mut ui = Ui::new(
        Note {
            fired: Rc::clone(&fired),
        },
        Theme::light(),
    );
    let start = Instant::now();
    ui.update_at(VIEWPORT, start);
    ui.prepare_frame();
    assert!(!fired.get());
    assert_eq!(
        ui.frame_deadline(start),
        Some(start + Duration::from_millis(100))
    );
    assert_eq!(
        ui.update_at(VIEWPORT, start + Duration::from_millis(100)),
        UpdateOutcome::Idle
    );
    assert!(fired.get());
}

fn quad_index(ui: &Ui, key: &str) -> usize {
    let layout = ui.node_rect(ui.find_by_key(key).unwrap()).unwrap();
    let center_x = layout.x + layout.width * 0.5;
    let center_y = layout.y + layout.height * 0.5;
    ui.display_list()
        .iter()
        .position(|primitive| {
            let Primitive::Quad(quad) = primitive else {
                return false;
            };
            let x = quad.rect.x + quad.rect.width * 0.5;
            let y = quad.rect.y + quad.rect.height * 0.5;
            (x - center_x).abs() < 0.5 && (y - center_y).abs() < 0.5
        })
        .expect("painted quad")
}

fn sized_geometry(cx: &Context, width: i32) -> Element {
    div().children([
        div().key("box").style(
            StyleRefinement::default()
                .width(width)
                .height(20)
                .flex_shrink(0.0),
        ),
        rect_label(cx, "box").key("label"),
    ])
}

#[test]
fn an_explicit_cursor_wins_on_that_node_and_a_button_stays_a_pointer() {
    use cappy_style::CursorIcon;

    let cx = context();
    let mut ui = settled(
        div()
            .key("pad")
            .style(StyleRefinement::default().size(80).cursor(CursorIcon::Grab))
            .child(
                div()
                    .key("button")
                    .style(StyleRefinement::default().size(30))
                    .on_click(|_| {}),
            ),
    );
    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(70.0, 70.0),
    });
    assert_eq!(ui.cursor(), CursorIcon::Grab);
    ui.handle_event(InputEvent::PointerMoved {
        position: Point::new(10.0, 10.0),
    });
    assert_eq!(ui.cursor(), CursorIcon::Pointer);

    let mut refused = settled(
        div()
            .key("button")
            .style(
                StyleRefinement::default()
                    .size(30)
                    .cursor(CursorIcon::NotAllowed),
            )
            .on_click(|_| {}),
    );
    refused.handle_event(InputEvent::PointerMoved {
        position: center_of(&refused, "button"),
    });
    assert_eq!(refused.cursor(), CursorIcon::NotAllowed);

    let mut resize = settled(
        div().key("handle").style(
            StyleRefinement::default()
                .size(30)
                .cursor(CursorIcon::Resize),
        ),
    );
    resize.handle_event(InputEvent::PointerMoved {
        position: center_of(&resize, "handle"),
    });
    assert_eq!(resize.cursor(), CursorIcon::Resize);
}

#[test]
fn changing_only_the_cursor_leaves_the_frame_idle() {
    use cappy_style::CursorIcon;

    let cx = context();
    let grab = cx.signal(false);
    let flag = grab.clone();
    let mut ui = settled(div().key("box").style(move || {
        let style = StyleRefinement::default().size(40);
        if flag.get() {
            style.cursor(CursorIcon::Grab)
        } else {
            style
        }
    }));
    grab.set(true);
    assert_eq!(ui.update(VIEWPORT), UpdateOutcome::Idle);
    ui.handle_event(InputEvent::PointerMoved {
        position: center_of(&ui, "box"),
    });
    assert_eq!(ui.cursor(), CursorIcon::Grab);
    assert_eq!(ui.update(VIEWPORT), UpdateOutcome::Idle);
}

#[test]
fn pointer_events_none_lets_the_click_reach_the_parent() {
    use cappy_style::PointerEvents;

    let cx = context();
    let back = cx.signal(0);
    let front = cx.signal(0);
    let back_click = back.clone();
    let front_click = front.clone();
    let mut ui = settled(
        div()
            .key("back")
            .style(StyleRefinement::default().size(80))
            .on_click(move |_| back_click.update(|count| *count += 1))
            .child(
                div()
                    .key("front")
                    .style(
                        StyleRefinement::default()
                            .size(80)
                            .pointer_events(PointerEvents::None),
                    )
                    .on_click(move |_| front_click.update(|count| *count += 1)),
            ),
    );
    let path = ui.hit_path(center_of(&ui, "front"));
    assert!(path.contains(&ui.find_by_key("back").unwrap()));
    assert!(!path.contains(&ui.find_by_key("front").unwrap()));
    click(&mut ui, "front");
    assert_eq!(front.get_untracked(), 0);
    assert_eq!(back.get_untracked(), 1);
}

#[test]
fn a_child_can_opt_back_into_pointer_events() {
    use cappy_style::PointerEvents;

    let cx = context();
    let wrap_clicks = cx.signal(0);
    let button_clicks = cx.signal(0);
    let wrap = wrap_clicks.clone();
    let button = button_clicks.clone();
    let mut ui = settled(
        div()
            .key("wrap")
            .style(
                StyleRefinement::default()
                    .size(80)
                    .pointer_events(PointerEvents::None),
            )
            .on_click(move |_| wrap.update(|count| *count += 1))
            .child(
                div()
                    .key("button")
                    .style(
                        StyleRefinement::default()
                            .size(40)
                            .pointer_events(PointerEvents::Auto),
                    )
                    .on_click(move |_| button.update(|count| *count += 1)),
            ),
    );
    click(&mut ui, "button");
    assert_eq!(button_clicks.get_untracked(), 1);
    assert_eq!(wrap_clicks.get_untracked(), 0);
}

#[test]
fn an_overlay_with_pointer_events_none_does_not_block_the_page() {
    use cappy_style::PointerEvents;

    let cx = context();
    let clicks = cx.signal(0);
    let count = clicks.clone();
    let mut ui = settled(
        div()
            .key("page")
            .style(StyleRefinement::default().size(100))
            .on_click(move |_| count.update(|value| *value += 1))
            .child(
                div().key("shade").overlay().style(
                    StyleRefinement::default()
                        .size(100)
                        .pointer_events(PointerEvents::None),
                ),
            ),
    );
    click(&mut ui, "shade");
    assert_eq!(clicks.get_untracked(), 1);
}

#[test]
fn changing_only_pointer_events_leaves_the_frame_idle() {
    use cappy_style::PointerEvents;

    let cx = context();
    let pass = cx.signal(false);
    let flag = pass.clone();
    let mut ui = settled(div().key("box").style(move || {
        let style = StyleRefinement::default().size(40).background(Color::BLACK);
        if flag.get() {
            style.pointer_events(PointerEvents::None)
        } else {
            style
        }
    }));
    pass.set(true);
    assert_eq!(ui.update(VIEWPORT), UpdateOutcome::Idle);
}

#[test]
fn style_opacity_scales_the_fill_and_a_tween_multiplies_it() {
    let cx = context();
    let mut ui = settled(
        div().key("box").style(
            StyleRefinement::default()
                .size(40)
                .background(Color::BLACK)
                .opacity(0.5),
        ),
    );
    assert!((solid_fill(&ui, "box").a - 0.5).abs() < 0.01);

    let id = ui.find_by_key("box").unwrap();
    let start = Instant::now();
    ui.animate(
        id,
        Motion::opacity(0.0)
            .duration(Duration::from_millis(1000))
            .ease(Ease::Linear),
    );
    ui.update_at(VIEWPORT, start);
    ui.update_at(VIEWPORT, start + Duration::from_millis(500));
    let alpha = solid_fill(&ui, "box").a;
    let stored = ui.nodes[id.index()].opacity;
    assert!(
        (alpha - 0.25).abs() < 0.02,
        "painted {alpha}, stored {stored}"
    );
}

#[test]
fn a_top_border_is_the_only_edge_on_the_quad() {
    use cappy_style::Edges;

    let cx = context();
    let ui = settled(
        div().key("box").style(
            StyleRefinement::default()
                .size(40)
                .background(Color::BLACK)
                .border_color(Color::rgb(255, 0, 0))
                .border_width(2)
                .border_top(6),
        ),
    );
    let Primitive::Quad(quad) = &ui.display_list()[quad_index(&ui, "box")] else {
        panic!("the box is a quad");
    };
    assert_eq!(
        quad.border_width,
        Edges {
            top: 6.0,
            right: 2.0,
            bottom: 2.0,
            left: 2.0
        }
    );
}

#[test]
fn a_sticky_header_stays_at_the_top_until_its_parent_leaves() {
    let cx = context();
    let mut ui = settled(sticky_section());
    let scroller = ui.node_rect(ui.find_by_key("scroller").unwrap()).unwrap();
    let header = ui.find_by_key("header").unwrap();
    assert_eq!(ui.node_rect(header).unwrap().y, scroller.y);
    assert_eq!(ui.update(VIEWPORT), UpdateOutcome::Idle);

    let scroller_id = ui.find_by_key("scroller").unwrap();
    ui.jump_scroll(scroller_id, true, 30.0);
    ui.update(VIEWPORT);
    assert_eq!(ui.node_rect(header).unwrap().y, scroller.y);
    let body = ui.node_rect(ui.find_by_key("body").unwrap()).unwrap();
    assert!((body.y - (scroller.y + 20.0 - 30.0)).abs() < 0.5);

    ui.jump_scroll(scroller_id, true, 50.0);
    ui.update(VIEWPORT);
    assert!((ui.node_rect(header).unwrap().y - (scroller.y - 10.0)).abs() < 0.5);
}

#[test]
fn a_sticky_child_of_the_scroller_stays_at_the_top_for_the_whole_scroll() {
    use cappy_style::Position;

    let cx = context();
    let mut ui = settled(
        div().child(
            div()
                .key("scroller")
                .style(
                    StyleRefinement::default()
                        .direction(FlexDirection::Column)
                        .width(120)
                        .height(80)
                        .overflow_y(Overflow::Auto),
                )
                .children([
                    div().key("header").style(
                        StyleRefinement::default()
                            .position(Position::Sticky)
                            .top(0)
                            .height(20)
                            .flex_shrink(0.0),
                    ),
                    div().key("after").style(
                        StyleRefinement::default()
                            .height(200)
                            .flex_shrink(0.0)
                            .background(Color::BLACK),
                    ),
                ]),
        ),
    );
    let scroller_id = ui.find_by_key("scroller").unwrap();
    let scroller = ui.node_rect(scroller_id).unwrap();
    ui.jump_scroll(scroller_id, true, 80.0);
    ui.update(VIEWPORT);
    assert_eq!(
        ui.node_rect(ui.find_by_key("header").unwrap()).unwrap().y,
        scroller.y
    );
    let after = ui.node_rect(ui.find_by_key("after").unwrap()).unwrap();
    assert!(after.y < scroller.y);
}

fn sticky_section() -> Element {
    use cappy_style::Position;

    div().child(
        div()
            .key("scroller")
            .style(
                StyleRefinement::default()
                    .direction(FlexDirection::Column)
                    .width(120)
                    .height(80)
                    .overflow_y(Overflow::Auto),
            )
            .children([
                div()
                    .key("section")
                    .style(
                        StyleRefinement::default()
                            .direction(FlexDirection::Column)
                            .flex_shrink(0.0),
                    )
                    .children([
                        div().key("header").style(
                            StyleRefinement::default()
                                .position(Position::Sticky)
                                .top(0)
                                .height(20)
                                .flex_shrink(0.0)
                                .background(Color::BLACK),
                        ),
                        div().key("body").style(
                            StyleRefinement::default()
                                .height(40)
                                .flex_shrink(0.0)
                                .background(Color::WHITE),
                        ),
                    ]),
                div().key("after").style(
                    StyleRefinement::default()
                        .height(200)
                        .flex_shrink(0.0)
                        .background(Color::BLACK),
                ),
            ]),
    )
}

#[test]
fn a_canvas_paints_local_fills_and_is_due_immediately() {
    let _cx = context();
    let mut ui = Ui::new(
        canvas(|canvas, _frame| {
            canvas.fill(Rect::new(4.0, 6.0, 10.0, 8.0), Color::rgb(12, 34, 56));
            canvas.fill_rounded(Rect::new(20.0, 20.0, 12.0, 12.0), 3.0, Color::rgb(7, 8, 9));
            CanvasTick::Continue
        })
        .key("pad")
        .style(StyleRefinement::default().size(80)),
        Theme::light(),
    );
    let start = Instant::now();
    assert!(ui.update_at(VIEWPORT, start).needs_redraw());
    assert_eq!(ui.frame_deadline(start), Some(start));
    let pad = ui.node_rect(ui.find_by_key("pad").unwrap()).unwrap();
    let quads: Vec<_> = ui
        .display_list()
        .iter()
        .filter_map(|primitive| match primitive {
            Primitive::Quad(quad) => Some(quad),
            _ => None,
        })
        .collect();
    assert_eq!(quads.len(), 2);
    assert_eq!(
        quads[0].rect,
        Rect::new(pad.x + 4.0, pad.y + 6.0, 10.0, 8.0)
    );
    assert_eq!(
        quads[0].background,
        Background::Solid(Color::rgb(12, 34, 56))
    );
    assert_eq!(quads[0].corner_radius, Corners::ZERO);
    assert_eq!(quads[0].clip, Some(pad));
    assert_eq!(
        quads[1].rect,
        Rect::new(pad.x + 20.0, pad.y + 20.0, 12.0, 12.0)
    );
    assert_eq!(quads[1].corner_radius, Corners::all(3.0));
    assert_eq!(quads[1].clip, Some(pad));
}

#[test]
fn a_canvas_rests_and_a_hidden_canvas_does_not_request_frames() {
    let cx = context();
    let rest = Rc::new(Cell::new(false));
    let resting = Rc::clone(&rest);
    let calls = Rc::new(Cell::new(0));
    let seen = Rc::clone(&calls);
    let mut ui = Ui::new(
        canvas(move |canvas, _frame| {
            seen.set(seen.get() + 1);
            canvas.fill(Rect::new(0.0, 0.0, 4.0, 4.0), Color::BLACK);
            if resting.get() {
                CanvasTick::Rest
            } else {
                CanvasTick::Continue
            }
        })
        .style(StyleRefinement::default().size(40)),
        Theme::light(),
    );
    let start = Instant::now();
    ui.update_at(VIEWPORT, start);
    assert_eq!(calls.get(), 1);
    assert_eq!(ui.frame_deadline(start), Some(start));
    rest.set(true);
    ui.update_at(VIEWPORT, start + Duration::from_millis(16));
    assert_eq!(calls.get(), 2);
    assert!(
        ui.frame_deadline(start + Duration::from_millis(16))
            .is_none()
    );
    ui.update_at(VIEWPORT, start + Duration::from_millis(32));
    assert_eq!(calls.get(), 2);
    drop(ui);

    let open = cx.reactive(true);
    let gate = open.clone();
    let hidden_calls = Rc::new(Cell::new(0));
    let hidden_seen = Rc::clone(&hidden_calls);
    let mut ui = Ui::new(
        show(
            move || gate.get(),
            move || {
                let hidden_seen = Rc::clone(&hidden_seen);
                canvas(move |canvas, _frame| {
                    hidden_seen.set(hidden_seen.get() + 1);
                    canvas.fill(Rect::new(0.0, 0.0, 4.0, 4.0), Color::BLACK);
                    CanvasTick::Continue
                })
                .key("pad")
                .style(StyleRefinement::default().size(40))
            },
        ),
        Theme::light(),
    );
    let start = Instant::now();
    ui.update_at(VIEWPORT, start);
    assert_eq!(hidden_calls.get(), 1);
    assert_eq!(ui.frame_deadline(start), Some(start));
    open.set(false);
    ui.update_at(VIEWPORT, start + Duration::from_millis(16));
    assert_eq!(hidden_calls.get(), 1);
    assert!(
        ui.frame_deadline(start + Duration::from_millis(16))
            .is_none()
    );
}

#[test]
fn a_canvas_frame_repaints_only_its_rect_and_skips_bindings() {
    let cx = context();
    let calls = Rc::new(Cell::new(0));
    let count = cx.reactive(1_i32);
    let label = count.clone();
    let seen = Rc::clone(&calls);
    let mut ui = Ui::new(
        div().children([
            text(move || {
                seen.set(seen.get() + 1);
                format!("{}", label.get())
            }),
            canvas(|canvas, _frame| {
                canvas.fill(Rect::new(0.0, 0.0, 8.0, 8.0), Color::rgb(10, 20, 30));
                CanvasTick::Continue
            })
            .key("pad")
            .style(StyleRefinement::default().size(40)),
        ]),
        Theme::light(),
    );
    let start = Instant::now();
    ui.update_at(VIEWPORT, start);
    ui.prepare_frame();
    let after_setup = calls.get();
    assert!(after_setup > 0);
    let pad = ui.node_rect(ui.find_by_key("pad").unwrap()).unwrap();
    let outcome = ui.update_at(VIEWPORT, start + Duration::from_millis(16));
    assert_eq!(calls.get(), after_setup);
    assert_eq!(
        outcome,
        UpdateOutcome::Redraw {
            damage: Damage::Regions(vec![pad]),
        }
    );
    count.set(2);
    ui.update_at(VIEWPORT, start + Duration::from_millis(32));
    assert!(calls.get() > after_setup);
}

#[test]
fn a_canvas_receives_the_gap_between_updates() {
    let _cx = context();
    let seen = Rc::new(Cell::new(Duration::from_secs(9)));
    let record = Rc::clone(&seen);
    let mut ui = Ui::new(
        canvas(move |canvas, frame| {
            record.set(frame.dt);
            canvas.fill(Rect::new(0.0, 0.0, 4.0, 4.0), Color::BLACK);
            CanvasTick::Continue
        })
        .style(StyleRefinement::default().size(40)),
        Theme::light(),
    );
    let start = Instant::now();
    ui.update_at(VIEWPORT, start);
    assert_eq!(seen.get(), Duration::ZERO);
    ui.update_at(VIEWPORT, start + Duration::from_millis(16));
    assert_eq!(seen.get(), Duration::from_millis(16));
    assert_eq!(
        ui.frame_deadline(start + Duration::from_millis(16)),
        Some(start + Duration::from_millis(16))
    );
    ui.update_at(
        VIEWPORT,
        start + Duration::from_millis(16) + Duration::from_secs(2),
    );
    assert_eq!(seen.get(), Duration::ZERO);
}

fn sized(width: u32, height: u32) -> FrameInput {
    FrameInput::new(width, height, 1.0)
}

#[test]
fn size_class_restyles_the_mounted_node() {
    let _cx = context();
    let mut theme = Theme::light();
    theme.set_class(
        "pane",
        StyleRefinement::default()
            .direction(FlexDirection::Row)
            .padding(16),
    );
    theme.set_class(
        "pane@compact",
        StyleRefinement::default()
            .direction(FlexDirection::Column)
            .padding(4),
    );
    theme.set_class("pane@medium", StyleRefinement::default().padding(8));
    theme.set_class("pane@expanded", StyleRefinement::default().padding(24));
    let mut ui = Ui::new(div().class("pane").key("pane"), theme);
    ui.update(sized(960, 640));
    let pane = ui.find_by_key("pane").unwrap();
    let style = ui.node_style(pane).unwrap();
    assert_eq!(style.layout.direction, FlexDirection::Row);
    assert_eq!(style.layout.padding, Edges::all(24.0));
    assert_eq!(ui.metrics().size_class, SizeClass::Expanded);
    assert_eq!(ui.metrics().orientation, crate::Orientation::Landscape);

    ui.update(sized(480, 800));
    assert_eq!(ui.find_by_key("pane"), Some(pane));
    let style = ui.node_style(pane).unwrap();
    assert_eq!(style.layout.direction, FlexDirection::Column);
    assert_eq!(style.layout.padding, Edges::all(4.0));
    assert_eq!(ui.metrics().size_class, SizeClass::Compact);
    assert_eq!(ui.metrics().orientation, crate::Orientation::Portrait);

    ui.update(sized(700, 500));
    assert_eq!(ui.find_by_key("pane"), Some(pane));
    let style = ui.node_style(pane).unwrap();
    assert_eq!(style.layout.direction, FlexDirection::Row);
    assert_eq!(style.layout.padding, Edges::all(8.0));
    assert_eq!(ui.metrics().size_class, SizeClass::Medium);

    ui.update(sized(720, 500));
    assert_eq!(ui.find_by_key("pane"), Some(pane));
    assert_eq!(ui.node_style(pane).unwrap().layout.padding, Edges::all(8.0));
}

#[test]
fn metrics_if_else_swaps_only_when_the_class_changes() {
    #[derive(Clone)]
    struct Probe;

    impl Component for Probe {
        fn setup(&self) -> Element {
            let metrics = use_metrics();
            if_else(
                move || metrics.size_class() == SizeClass::Compact,
                || text("compact").key("mode"),
                || text("wide").key("mode"),
            )
        }
    }

    let _cx = context();
    let mut ui = Ui::new(Probe, Theme::light());
    ui.update(sized(960, 640));
    let wide = ui.find_by_key("mode").unwrap();
    assert_eq!(ui.node_text(wide), Some("wide"));

    ui.update(sized(700, 640));
    assert_eq!(ui.find_by_key("mode"), Some(wide));
    assert_eq!(ui.node_text(wide), Some("wide"));

    ui.update(sized(480, 800));
    let compact = ui.find_by_key("mode").unwrap();
    assert_ne!(compact, wide);
    assert_eq!(ui.node_text(compact), Some("compact"));
}

fn tone(first: f32, second: f32) -> SoundClip {
    SoundClip::pcm(&[first, first, second, second])
}

fn hear(bus: &SoundBus) -> f32 {
    let mut out = [0.0; 2];
    bus.render(&mut out);
    out[0]
}

#[test]
fn hiding_a_sound_keeps_it_and_removing_it_stops_it() {
    let ctx = context();
    let bus = SoundBus::install();
    let visible = ctx.reactive(true);
    let alive = ctx.reactive(true);
    let mut ui = Ui::new(
        if_else(
            move || alive.get(),
            move || show(move || visible.get(), move || sound(tone(0.2, 0.4))),
            || div(),
        ),
        Theme::light(),
    );
    ui.update(VIEWPORT);
    assert!((hear(&bus) - 0.2).abs() < 1.0e-4);

    visible.set(false);
    ui.update(VIEWPORT);
    assert!((hear(&bus) - 0.4).abs() < 1.0e-4);

    alive.set(false);
    ui.update(VIEWPORT);
    assert_eq!(hear(&bus), 0.0);
}

#[test]
fn a_paused_sound_resumes_where_it_paused() {
    let ctx = context();
    let bus = SoundBus::install();
    let playing = ctx.reactive(true);
    let mut ui = Ui::new(sound(tone(0.2, 0.7)).playing(playing), Theme::light());
    ui.update(VIEWPORT);
    assert!((hear(&bus) - 0.2).abs() < 1.0e-4);

    playing.set(false);
    ui.update(VIEWPORT);
    assert_eq!(hear(&bus), 0.0);

    playing.set(true);
    ui.update(VIEWPORT);
    assert!((hear(&bus) - 0.7).abs() < 1.0e-4);
}

#[test]
fn play_sound_does_not_need_an_element() {
    let _ctx = context();
    let bus = SoundBus::install();
    let handle = play_sound(tone(0.3, 0.6));
    assert!((hear(&bus) - 0.3).abs() < 1.0e-4);
    drop(handle);
    assert!((hear(&bus) - 0.6).abs() < 1.0e-4);
    let handle = play_sound(tone(0.5, 0.5));
    handle.stop();
    assert!(handle.finished());
    assert_eq!(hear(&bus), 0.0);
}

#[test]
fn hiding_a_playback_keeps_it_and_removing_it_stops_it() {
    let ctx = context();
    let bus = SoundBus::install();
    let stream = SoundPlayback::new(bus.rate());
    stream.write(&[0.2, 0.2, 0.4, 0.4]);
    let visible = ctx.reactive(true);
    let alive = ctx.reactive(true);
    let playback = stream.clone();
    let mut ui = Ui::new(
        if_else(
            move || alive.get(),
            move || {
                let playback = playback.clone();
                show(
                    move || visible.get(),
                    move || sound_playback(playback.clone()),
                )
            },
            || div(),
        ),
        Theme::light(),
    );
    ui.update(VIEWPORT);
    assert!((hear(&bus) - 0.2).abs() < 1.0e-4);

    visible.set(false);
    ui.update(VIEWPORT);
    assert!((hear(&bus) - 0.4).abs() < 1.0e-4);

    alive.set(false);
    ui.update(VIEWPORT);
    stream.write(&[0.6, 0.6]);
    assert_eq!(hear(&bus), 0.0);
}

#[test]
fn a_paused_playback_resumes_on_the_newest_frames() {
    let ctx = context();
    let bus = SoundBus::install();
    let playing = ctx.reactive(true);
    let stream = SoundPlayback::new(bus.rate());
    stream.write(&[0.2, 0.2]);
    let mut ui = Ui::new(
        sound_playback(stream.clone()).playing(playing),
        Theme::light(),
    );
    ui.update(VIEWPORT);
    assert!((hear(&bus) - 0.2).abs() < 1.0e-4);

    playing.set(false);
    ui.update(VIEWPORT);
    assert_eq!(hear(&bus), 0.0);

    stream.write(&[0.3, 0.3]);
    let frames = (bus.rate() / 5).max(1) as usize;
    stream.write(&vec![0.9; frames * 2]);
    playing.set(true);
    ui.update(VIEWPORT);
    assert!((hear(&bus) - 0.9).abs() < 1.0e-4);
}
