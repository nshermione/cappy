//! Keyframe pictures for the seek bar. A second demuxer and decoder fill `previews`.
//! Play does not wait for this thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::decode::FfmpegDecoder;
use crate::packet::{PacketSource, Pull};
use crate::session::Session;

static HOLD: AtomicBool = AtomicBool::new(false);

/// When set, the preview thread waits before it reads. Tests use this to prove play is not blocked.
#[cfg(test)]
pub(crate) fn hold(value: bool) {
    HOLD.store(value, Ordering::SeqCst);
}

fn wait_to_start() {
    while HOLD.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

pub(crate) fn scan(mut source: Box<dyn PacketSource>, session: Arc<Session>) {
    std::thread::spawn(move || {
        wait_to_start();
        if !session.wants_previews() {
            return;
        }
        let _ = crate::file::ensure_ffmpeg();
        let mut decoder = None;
        loop {
            if session.stopped() {
                return;
            }
            if !session.preview_may_fetch() {
                std::thread::sleep(std::time::Duration::from_millis(50));
                continue;
            }
            match source.pull() {
                Pull::Packet(packet) if packet.key && !packet.audio => {
                    let Some(decoder) = ready(&mut decoder, source.as_ref()) else {
                        return;
                    };
                    for frame in decoder.push(&packet, 160) {
                        session.store_preview(frame);
                    }
                    decoder.reset();
                }
                Pull::Packet(_) => {}
                Pull::Reset => {
                    if let Some(decoder) = decoder.as_mut() {
                        decoder.reset();
                    }
                }
                Pull::Idle => std::thread::sleep(std::time::Duration::from_millis(20)),
                Pull::Ended => return,
            }
        }
    });
}

fn ready<'a>(
    slot: &'a mut Option<FfmpegDecoder>,
    source: &dyn PacketSource,
) -> Option<&'a mut FfmpegDecoder> {
    if slot.is_none() {
        *slot = source
            .config()
            .and_then(|config| FfmpegDecoder::open(&config).ok());
    }
    slot.as_mut()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use std::path::PathBuf;

    use crate::file::OpenOptions;

    #[test]
    fn the_first_picture_is_published_before_previews_finish() {
        super::hold(true);
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/gop.mp4");
        let source = crate::open_with(
            path,
            OpenOptions {
                previews: true,
                ..OpenOptions::default()
            },
        )
        .expect("gop");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if source.picture_at(Duration::from_secs(1)).generation != 0 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the first picture never arrived published {} buffered {:?}",
                source.published(),
                source.buffered()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            source.preview_at(Duration::from_millis(200)).is_none(),
            "the preview scan ran before play had a frame"
        );
        super::hold(false);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(planes) = source.preview_at(Duration::from_millis(200)) {
                assert!(planes.width <= 160 && planes.height <= 160);
                return;
            }
            assert!(Instant::now() < deadline, "previews never arrived");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
