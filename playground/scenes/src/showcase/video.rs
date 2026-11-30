//! The video tab. Each source is the same player; clicking one opens that locator.

use std::path::PathBuf;

use cappy::Class as ThemeClass;
use cappy::prelude::*;

use super::style::Class;

#[derive(Clone, PartialEq, Eq)]
struct Clip {
    title: &'static str,
    locator: String,
}

#[component]
pub struct VideoTab {}

impl Component for VideoTab {
    fn setup(&self) -> Element {
        let clips = clips();
        let catalog = reactive(clips.clone());
        let playing = reactive(vec![clips[0].clone()]);
        let shown = playing;
        element! {
            div(class = [ThemeClass::Card, Class::Grow]) {
                text("Video", class = ThemeClass::Subtitle)
                text(
                    "Click a source to play it. Hover the picture for controls.",
                    class = ThemeClass::Muted,
                )
                div(class = Class::SourceBar, key = "video-sources") {
                    for (clip in :catalog, key = clip.locator) {
                        { source_link(playing, reactive(clip)) }
                    }
                }
                div(key = "video-player") {
                    for (clip in :shown, key = clip.locator) {
                        { cappy_video::player(clip.with(|row| row.locator.clone())) }
                    }
                }
            }
        }
    }
}

fn source_link(playing: Reactive<Vec<Clip>>, clip: Reactive<Clip>) -> Element {
    let next = clip.get();
    let pick = playing;
    let mark = playing;
    let selected = next.locator.clone();
    let title = next.title;
    let key_name = format!("video-link-{}", next.locator);
    element! {
        div(
            class = [ThemeClass::Btn, Class::SourceButton],
            :class = if mark.with(|list| list.first().is_some_and(|row| row.locator == selected)) {
                "btn-primary"
            } else {
                ""
            },
            key = key_name,
            on_click = move |_| {
                let same = pick.with(|list| {
                    list.first().is_some_and(|row| row.locator == next.locator)
                });
                if same {
                    return;
                }
                cappy_video::clear_segment_cache();
                pick.set(vec![next.clone()]);
            },
        ) {
            text(title, class = Class::SourceLabel)
        }
    }
}

fn clips() -> Vec<Clip> {
    vec![
        Clip {
            title: "2K 60fps file",
            locator: local_path().display().to_string(),
        },
        Clip {
            title: "Gradient · 6s",
            locator:
                "https://harshmandan.github.io/hls-demo-streams/streams/gradients-001/index.m3u8"
                    .to_owned(),
        },
        Clip {
            title: "Plasma · 6s",
            locator: "https://harshmandan.github.io/hls-demo-streams/streams/plasma-001/index.m3u8"
                .to_owned(),
        },
        Clip {
            title: "Test card · 6s",
            locator:
                "https://harshmandan.github.io/hls-demo-streams/streams/testcard-001/index.m3u8"
                    .to_owned(),
        },
        Clip {
            title: "360p · 10s",
            locator: "https://loremfile.dev/hls/360p-10s/index.m3u8".to_owned(),
        },
        Clip {
            title: "720p · 10s",
            locator: "https://loremfile.dev/hls/720p-10s/index.m3u8".to_owned(),
        },
        Clip {
            title: "Big Buck Bunny",
            locator: "https://test-streams.mux.dev/x36xhzz/x36xhzz.m3u8".to_owned(),
        },
    ]
}

fn local_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/showcase_2k60.mp4")
}
