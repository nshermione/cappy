//! The sound tab. The element has no box. Hide keeps it playing. Remove stops it.
//! `play_sound` adds a one-shot on the same bus and does not need a node.
//! Leaving the tab disposes this component, so both voices stop.

use cappy::Class as ThemeClass;
use cappy::prelude::*;
use cappy_sound::clip;

use super::style::Class;

#[component]
pub struct SoundTab {}

impl Component for SoundTab {
    fn setup(&self) -> Element {
        let shot = reactive(None::<VoiceHandle>);
        let stop_shot = shot;
        on_before_unmount(move || {
            if let Some(handle) = stop_shot.get_untracked() {
                handle.stop();
            }
        });
        let tone = tone_controls();
        let blip = oneshot_row(shot);
        element! {
            div(class = [ThemeClass::Card, Class::Grow]) {
                text("Sound", class = ThemeClass::Subtitle)
                text(
                    "One bus for the whole window. The element loops a tone. Hide keeps that tone. Remove stops it. Play stacks a short blip on top. Dropping that blip does not stop it.",
                    class = ThemeClass::Muted,
                ),
                { tone },
                { blip }
            }
        }
    }
}

fn tone_controls() -> Element {
    let mounted = reactive(true);
    let hidden = reactive(false);
    let playing = reactive(true);
    let again = reactive(true);
    let volume = Reactive::new(0.5_f32);
    let clip = tone(480.0, 0.5, 0.45, false);
    let node = mounted_tone(clip, mounted, hidden, playing, again, volume);
    element! {
        div {
            div(class = ThemeClass::Row) {
                div(
                    class = ThemeClass::Btn,
                    key = "sound-mount",
                    on_click = move |_| mounted.update(|value| *value = !*value),
                ) {
                    text(:if mounted.get() { "Remove" } else { "Mount" }.to_owned())
                }
                div(
                    class = ThemeClass::Btn,
                    key = "sound-hide",
                    on_click = move |_| hidden.update(|value| *value = !*value),
                ) {
                    text(:if hidden.get() { "Show" } else { "Hide" }.to_owned())
                }
                div(
                    class = ThemeClass::Btn,
                    key = "sound-pause",
                    on_click = move |_| playing.update(|value| *value = !*value),
                ) {
                    text(:if playing.get() { "Pause" } else { "Resume" }.to_owned())
                }
                div(
                    class = ThemeClass::Btn,
                    key = "sound-loop",
                    on_click = move |_| again.update(|value| *value = !*value),
                ) {
                    text(:if again.get() { "Loop off" } else { "Loop on" }.to_owned())
                }
                div(
                    class = ThemeClass::Btn,
                    key = "sound-quieter",
                    on_click = move |_| step_volume(volume, -0.25),
                ) {
                    text("Quieter")
                }
                div(
                    class = ThemeClass::Btn,
                    key = "sound-louder",
                    on_click = move |_| step_volume(volume, 0.25),
                ) {
                    text("Louder")
                }
            }
            text(
                :status_line(
                    mounted.get(),
                    hidden.get(),
                    playing.get(),
                    again.get(),
                    volume.get(),
                ),
                key = "sound-status",
                class = ThemeClass::Muted,
            ),
            { node }
        }
    }
}

fn mounted_tone(
    clip: SoundClip,
    mounted: Reactive<bool>,
    hidden: Reactive<bool>,
    playing: Reactive<bool>,
    again: Reactive<bool>,
    volume: Reactive<f32>,
) -> Element {
    if_else(
        move || mounted.get(),
        move || {
            let clip = clip.clone();
            show(
                move || !hidden.get(),
                move || {
                    sound(clip.clone())
                        .volume(volume)
                        .playing(playing)
                        .repeat(again)
                },
            )
        },
        || fragment(Vec::<Element>::new()),
    )
}

fn oneshot_row(shot: Reactive<Option<VoiceHandle>>) -> Element {
    let clip = tone(960.0, 0.2, 0.35, true);
    let play = shot;
    element! {
        div(class = ThemeClass::Row) {
            div(
                class = [ThemeClass::Btn, ThemeClass::BtnPrimary],
                key = "sound-play",
                on_click = move |_| {
                    let handle = play_sound(clip.clone());
                    play.set(Some(handle));
                },
            ) {
                text("Play")
            }
            div(
                class = ThemeClass::Btn,
                key = "sound-stop",
                on_click = move |_| {
                    if let Some(handle) = shot.get_untracked() {
                        handle.stop();
                        shot.set(None);
                    }
                },
            ) {
                text("Stop")
            }
        }
    }
}

fn step_volume(volume: Reactive<f32>, delta: f32) {
    let next = (volume.get() + delta).clamp(0.25, 1.0);
    volume.set(next);
}

fn status_line(mounted: bool, hidden: bool, playing: bool, again: bool, volume: f32) -> String {
    let place = if !mounted {
        "Removed, stopped"
    } else if hidden {
        "Hidden, still playing"
    } else {
        "Mounted"
    };
    let motion = if playing { "playing" } else { "paused" };
    let looped = if again { "looping" } else { "once" };
    format!(
        "{place} · {motion} · {looped} · volume {:.0}%",
        volume * 100.0
    )
}

/// Interleaved mono at 48 kHz. `frequency` divides 48 kHz, so a loop lands on a sample.
fn tone(frequency: f32, seconds: f32, gain: f32, fade: bool) -> SoundClip {
    let rate = 48_000.0;
    let frames = (seconds * rate).round() as usize;
    let edge = if fade {
        ((0.012 * rate) as usize).min(frames / 2)
    } else {
        0
    };
    let mut samples = Vec::with_capacity(frames);
    for frame in 0..frames {
        let t = frame as f32 / rate;
        let mut sample = (t * frequency * std::f32::consts::TAU).sin() * gain;
        if edge > 0 {
            let env = if frame < edge {
                frame as f32 / edge as f32
            } else if frame + edge >= frames {
                (frames - frame) as f32 / edge as f32
            } else {
                1.0
            };
            sample *= env;
        }
        samples.push(sample);
    }
    let target = SoundBus::current().map(|bus| bus.rate()).unwrap_or(48_000);
    clip(&samples, 1, 48_000, target)
}
