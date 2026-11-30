//! Local paths and `http`/`https` locators. Playlists store either one in a path buffer.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub(crate) fn is_remote(locator: &str) -> bool {
    let lower = locator.as_bytes();
    starts_with_ignore_ascii_case(lower, b"https://")
        || starts_with_ignore_ascii_case(lower, b"http://")
}

pub(crate) fn read_text(locator: &Path) -> Result<String, String> {
    let bytes = read_bytes(locator)?;
    String::from_utf8(bytes).map_err(|_| format!("{} is not utf-8", locator.display()))
}

pub(crate) fn read_bytes(locator: &Path) -> Result<Vec<u8>, String> {
    read_timed(locator).map(|(bytes, _)| bytes)
}

/// Bytes plus the time the download itself took. A prefetch that already finished still
/// reports that download, so a cache hit is not mistaken for a fast network.
pub(crate) fn read_timed(locator: &Path) -> Result<(Vec<u8>, Duration), String> {
    let text = locator.to_string_lossy();
    if is_remote(&text) {
        let flight = begin_fetch(text.as_ref());
        return flight.wait_timed();
    }
    let started = Instant::now();
    let bytes = std::fs::read(locator).map_err(|error| error.to_string())?;
    Ok((bytes, started.elapsed()))
}

/// Starts the download if it is not already running. Playback can keep decoding
/// the current segment while this one arrives.
pub(crate) fn prefetch(locator: &Path) {
    let text = locator.to_string_lossy();
    if is_remote(&text) {
        let _ = begin_fetch(text.as_ref());
    }
}

enum FetchState {
    Pending,
    /// Kept for every waiter. The duration is how long the download took, not how long this waiter blocked.
    Ready(Result<Arc<[u8]>, String>, Duration),
}

struct Flight {
    state: Mutex<FetchState>,
    done: Condvar,
}

struct Cache {
    flights: HashMap<String, Arc<Flight>>,
    order: VecDeque<String>,
}

fn cache() -> &'static Mutex<Cache> {
    static FLIGHTS: OnceLock<Mutex<Cache>> = OnceLock::new();
    FLIGHTS.get_or_init(|| {
        Mutex::new(Cache {
            flights: HashMap::new(),
            order: VecDeque::new(),
        })
    })
}

fn begin_fetch(locator: &str) -> Arc<Flight> {
    let mut cache = cache().lock().expect("segment");
    if let Some(pending) = cache.flights.get(locator)
        && pending.reusable()
    {
        return Arc::clone(pending);
    }
    let flight = Arc::new(Flight {
        state: Mutex::new(FetchState::Pending),
        done: Condvar::new(),
    });
    let writer = Arc::clone(&flight);
    let owned = locator.to_owned();
    std::thread::spawn(move || {
        let started = Instant::now();
        let result = fetch_remote(&owned);
        writer.finish(result, started.elapsed());
    });
    if cache
        .flights
        .insert(locator.to_owned(), Arc::clone(&flight))
        .is_none()
    {
        cache.order.push_back(locator.to_owned());
    }
    trim_ready(&mut cache);
    flight
}

/// Drops every remembered segment download.
///
/// A request already in flight still finishes for whoever is waiting on it. The bytes are not
/// put back into the cache when that request ends.
pub fn clear_segment_cache() {
    discard_segments(&mut cache().lock().expect("segment"));
}

fn discard_segments(cache: &mut Cache) {
    cache.flights.clear();
    cache.order.clear();
}

/// Finished segments are remembered so play and preview share one download.
/// A download still in flight is never dropped to make room.
fn trim_ready(cache: &mut Cache) {
    const READY_CAP: usize = 64;
    let mut rotated = 0;
    while cache.flights.len() > READY_CAP && rotated < cache.order.len() {
        let Some(old) = cache.order.pop_front() else {
            break;
        };
        let settled = cache
            .flights
            .get(&old)
            .is_some_and(|flight| flight.settled());
        if settled {
            cache.flights.remove(&old);
        } else {
            cache.order.push_back(old);
            rotated += 1;
        }
    }
}

impl Flight {
    /// A failed download is not reused, so the next open can try again.
    fn reusable(&self) -> bool {
        !matches!(
            *self.state.lock().expect("segment"),
            FetchState::Ready(Err(_), _)
        )
    }

    fn settled(&self) -> bool {
        matches!(
            *self.state.lock().expect("segment"),
            FetchState::Ready(Ok(_), _)
        )
    }

    fn finish(&self, result: Result<Vec<u8>, String>, took: Duration) {
        let mut state = self.state.lock().expect("segment");
        *state = FetchState::Ready(result.map(Arc::<[u8]>::from), took);
        self.done.notify_all();
    }

    fn wait_timed(&self) -> Result<(Vec<u8>, Duration), String> {
        let mut state = self.state.lock().expect("segment");
        loop {
            match &*state {
                FetchState::Pending => {
                    state = self.done.wait(state).expect("segment");
                }
                FetchState::Ready(Ok(bytes), took) => {
                    return Ok((bytes.as_ref().to_vec(), *took));
                }
                FetchState::Ready(Err(error), _) => return Err(error.clone()),
            }
        }
    }
}

fn fetch_remote(locator: &str) -> Result<Vec<u8>, String> {
    let response = agent()
        .get(locator)
        .call()
        .map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(64 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

/// Resolves `reference` against a playlist path or an absolute URL.
pub(crate) fn resolve(base: &Path, reference: &str) -> PathBuf {
    if is_remote(reference) {
        return PathBuf::from(reference);
    }
    let base_text = base.to_string_lossy();
    if is_remote(&base_text) {
        return PathBuf::from(join_url(&base_text, reference));
    }
    let reference_path = Path::new(reference);
    if reference_path.is_absolute() {
        return reference_path.to_path_buf();
    }
    base.parent()
        .unwrap_or_else(|| Path::new("."))
        .join(reference_path)
}

fn join_url(base: &str, reference: &str) -> String {
    let (origin, dir) = split_dir(base);
    if let Some(absolute) = reference.strip_prefix('/') {
        return if absolute.is_empty() {
            format!("{origin}/")
        } else {
            format!("{origin}/{absolute}")
        };
    }
    let mut stack: Vec<&str> = dir.split('/').filter(|part| !part.is_empty()).collect();
    for part in reference.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    if stack.is_empty() {
        format!("{origin}/")
    } else {
        format!("{origin}/{}", stack.join("/"))
    }
}

fn split_dir(url: &str) -> (String, String) {
    let scheme = url.find("://").map(|index| index + 3).unwrap_or(0);
    let Some(relative) = url[scheme..].find('/') else {
        return (url.to_owned(), String::new());
    };
    let path_start = scheme + relative;
    let origin = url[..path_start].to_owned();
    let path = &url[path_start + 1..];
    let dir = match path.rfind('/') {
        Some(index) => path[..index].to_owned(),
        None => String::new(),
    };
    (origin, dir)
}

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(45))
            .build()
    })
}

fn starts_with_ignore_ascii_case(bytes: &[u8], prefix: &[u8]) -> bool {
    bytes.len() >= prefix.len() && bytes[..prefix.len()].eq_ignore_ascii_case(prefix)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_relative_segment_stays_beside_its_playlist() {
        let path = resolve(
            Path::new("https://test-streams.mux.dev/x36xhzz/url_0/media.m3u8"),
            "url_462/segment.ts",
        );
        assert_eq!(
            path,
            Path::new("https://test-streams.mux.dev/x36xhzz/url_0/url_462/segment.ts")
        );
    }

    #[test]
    fn an_absolute_url_is_kept() {
        let path = resolve(
            Path::new("https://example.com/a/master.m3u8"),
            "https://cdn.example/seg.ts",
        );
        assert_eq!(path, Path::new("https://cdn.example/seg.ts"));
    }

    #[test]
    fn two_readers_both_receive_one_download() {
        let flight = Arc::new(Flight {
            state: Mutex::new(FetchState::Pending),
            done: Condvar::new(),
        });
        let left = Arc::clone(&flight);
        let right = Arc::clone(&flight);
        let first = std::thread::spawn(move || left.wait_timed());
        let second = std::thread::spawn(move || right.wait_timed());
        std::thread::sleep(Duration::from_millis(30));
        flight.finish(Ok(b"segment".to_vec()), Duration::from_secs(6));
        let (left_bytes, left_took) = first.join().expect("reader").expect("bytes");
        let (right_bytes, right_took) = second.join().expect("reader").expect("bytes");
        assert_eq!(left_bytes, b"segment");
        assert_eq!(right_bytes, b"segment");
        assert_eq!(left_took, Duration::from_secs(6));
        assert_eq!(right_took, Duration::from_secs(6));
    }

    #[test]
    fn clear_segment_cache_forgets_a_finished_download() {
        let flight = Arc::new(Flight {
            state: Mutex::new(FetchState::Ready(
                Ok(Arc::<[u8]>::from(&b"segment"[..])),
                Duration::from_secs(1),
            )),
            done: Condvar::new(),
        });
        let mut kept = Cache {
            flights: HashMap::new(),
            order: VecDeque::new(),
        };
        kept.flights
            .insert("https://example.test/seg.ts".to_owned(), flight);
        kept.order
            .push_back("https://example.test/seg.ts".to_owned());
        discard_segments(&mut kept);
        assert!(kept.flights.is_empty());
        assert!(kept.order.is_empty());
    }

    #[test]
    fn a_local_segment_joins_the_playlist_directory() {
        let path = resolve(Path::new("fixtures/hls/vod.m3u8"), "seg0.ts");
        assert_eq!(path, Path::new("fixtures/hls/seg0.ts"));
    }
}
