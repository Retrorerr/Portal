//! Host-testable policy for bounding Android software-keyboard commits and for recognizing the
//! desktop taps that bring a dismissed keyboard back.
//!
//! The JNI callback runs on an Android-attached thread while the compositor drains commits from
//! the winit event loop.  Keeping the queue policy independent of Android makes its memory and
//! UTF-8 guarantees testable in the normal host suite as well.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Maximum number of pending commits retained while the event loop is suspended.
pub const MAX_PENDING_COMMITS: usize = 128;
/// Maximum total UTF-8 bytes retained by the pending commit queue.
pub const MAX_PENDING_BYTES: usize = 256 * 1024;
/// Maximum size of one commit, measured in UTF-8 bytes.
pub const MAX_COMMIT_BYTES: usize = 64 * 1024;

/// 4000 Base64 bytes plus a focus token, command and newline fit `PIPE_BUF`.
pub fn commit_chunks(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let mut end = text.len().min(3000);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        // IBus turns each CR or LF into Return. A CRLF pair is one key.
        if text[..end].ends_with('\r') && text[end..].starts_with('\n') {
            end -= 1;
        }
        let (chunk, rest) = text.split_at(end);
        text = rest;
        Some(chunk)
    })
}

#[test]
fn long_commits_preserve_unicode_and_atomic_frame_size() {
    let text = "é中🦀".repeat(30_000);
    let chunks = commit_chunks(&text).collect::<Vec<_>>();
    assert!(chunks.iter().all(|c| c.len().div_ceil(3) * 4 + 32 <= 4096));
    assert_eq!(chunks.concat(), text);
    let with_newline = format!("{}\r\nnext", "x".repeat(2999));
    assert_eq!(commit_chunks(&with_newline).nth(1), Some("\r\nnext"));
}

/// Bounded FIFO of committed text from the Android software keyboard.
#[derive(Debug, Default)]
pub struct CommitQueue {
    entries: VecDeque<String>,
    total_bytes: usize,
}

impl CommitQueue {
    /// Add a commit after truncating it at a UTF-8 boundary.  Old entries are evicted first when
    /// either the entry or total-byte limit would be exceeded.  Empty commits are ignored.
    pub fn push(&mut self, mut text: String) -> bool {
        if text.len() > MAX_COMMIT_BYTES {
            let mut end = MAX_COMMIT_BYTES;
            while end > 0 && !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        if text.is_empty() {
            return false;
        }

        let text_bytes = text.len();
        while self.entries.len() >= MAX_PENDING_COMMITS
            || self.total_bytes.saturating_add(text_bytes) > MAX_PENDING_BYTES
        {
            let Some(oldest) = self.entries.pop_front() else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(oldest.len());
        }
        self.total_bytes = self.total_bytes.saturating_add(text_bytes);
        self.entries.push_back(text);
        true
    }

    /// Remove all pending commits in FIFO order.
    pub fn drain(&mut self) -> Vec<String> {
        self.total_bytes = 0;
        self.entries.drain(..).collect()
    }

    /// Drop all pending commits.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[cfg(test)]
    fn front(&self) -> Option<&str> {
        self.entries.front().map(String::as_str)
    }
}

/// Longest press still treated as a tap on a text field.
pub const TAP_MAX_DURATION: Duration = Duration::from_millis(500);
/// Farthest a tapping finger may wander, in physical pixels.
pub const TAP_SLOP_PX: f64 = 48.0;
/// Pointers without an end event for this long are taken as lost.
const STALE_POINTER: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy)]
struct TapCandidate {
    id: u64,
    x: f64,
    y: f64,
    started: Instant,
}

/// Recognizes single-pointer taps (not drags, scrolls, long presses or multi-finger gestures),
/// after which a keyboard the user dismissed over a focused guest field comes back.
#[derive(Debug)]
pub struct TapDetector {
    down: Vec<(u64, Instant)>,
    candidate: Option<TapCandidate>,
}

impl Default for TapDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl TapDetector {
    pub const fn new() -> Self {
        Self {
            down: Vec::new(),
            candidate: None,
        }
    }

    pub fn down(&mut self, id: u64, x: f64, y: f64, now: Instant) {
        // A lost end event must not block taps for the rest of the session.
        self.down
            .retain(|&(down_id, at)| down_id != id && now.duration_since(at) < STALE_POINTER);
        self.down.push((id, now));
        self.candidate = (self.down.len() == 1).then_some(TapCandidate {
            id,
            x,
            y,
            started: now,
        });
    }

    pub fn moved(&mut self, id: u64, x: f64, y: f64) {
        if let Some(candidate) = self.candidate {
            if candidate.id == id && (x - candidate.x).hypot(y - candidate.y) > TAP_SLOP_PX {
                self.candidate = None;
            }
        }
    }

    /// The pointer lifted; true when this completed a tap.
    pub fn up(&mut self, id: u64, now: Instant) -> bool {
        self.down.retain(|&(down_id, _)| down_id != id);
        match self.candidate {
            Some(candidate) if candidate.id == id => {
                self.candidate = None;
                now.duration_since(candidate.started) <= TAP_MAX_DURATION
            }
            _ => false,
        }
    }

    pub fn cancel(&mut self, id: u64) {
        self.down.retain(|&(down_id, _)| down_id != id);
        if self.candidate.is_some_and(|candidate| candidate.id == id) {
            self.candidate = None;
        }
    }

    pub fn clear(&mut self) {
        self.down.clear();
        self.candidate = None;
    }
}

/// evdev keys the guest `IBus` engine may ask the host to type.
pub const IME_KEY_BACKSPACE: u32 = 14;
pub const IME_KEY_ENTER: u32 = 28;
/// Most taps one engine key request may ask for.
pub const MAX_IME_KEY_TAPS: usize = 64;

/// Parse the `IBus` engine's `KEY:<evdev code>:<count>` events-FIFO line. Commit text, deletes
/// and Return reach X11 clients by different routes: Chromium/CEF (Steam) ignore `IBus`'s
/// forwarded keys and `DeleteSurroundingText`, so the engine commits text itself and asks the
/// host to type `BackSpace` and Return as real keys. Only those two keys are accepted, so a
/// guest process writing to the FIFO cannot type anything else.
pub fn parse_ime_key_request(line: &str) -> Option<(u32, usize)> {
    let rest = line.trim().strip_prefix("KEY:")?;
    let (code, count) = rest.split_once(':')?;
    let code: u32 = code.parse().ok()?;
    let count: usize = count.parse().ok()?;
    if !matches!(code, IME_KEY_BACKSPACE | IME_KEY_ENTER) || count == 0 {
        return None;
    }
    Some((code, count.min(MAX_IME_KEY_TAPS)))
}

/// The guest input-method bridge an event comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `portal-ime-bridge.py`: Wayland clients.
    Wayland,
    /// `portal-ibus-engine.py`: X11 and GTK clients.
    Ibus,
}

/// What a text field takes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FieldKind {
    #[default]
    Text,
    Terminal,
    /// Program text and file names, which are meant letter by letter.
    Code,
    Url,
    Email,
    Number,
    Phone,
    Password,
    Name,
}

/// What a text field asks of the keyboard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent flags of one line"
)]
pub struct FieldFlags {
    pub no_correct: bool,
    pub no_caps: bool,
    pub multiline: bool,
    pub uppercase: bool,
    pub titlecase: bool,
}

/// One line of the guest's events FIFO. `token` names the focus it belongs to; an event with an
/// old token is about a field that is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImeEvent {
    Activate {
        source: Source,
        token: u64,
        private: bool,
    },
    Deactivate {
        source: Source,
        token: u64,
    },
    Private {
        source: Source,
        token: u64,
        private: bool,
    },
    /// Type `taps` presses of an evdev key, see [`parse_ime_key_request`].
    KeyRequest {
        source: Source,
        token: u64,
        code: u32,
        taps: usize,
    },
    Field {
        source: Source,
        token: u64,
        kind: FieldKind,
        flags: FieldFlags,
    },
    /// The text at the caret, without the selection if there is one.
    Around {
        source: Source,
        token: u64,
        selected: bool,
        before: String,
        after: String,
    },
    /// The word being composed was dropped or committed by the client.
    Reset {
        source: Source,
        token: u64,
    },
    /// Everything sent before `SYNC:<number>` has arrived.
    Synced {
        source: Source,
        token: u64,
        number: u64,
    },
}

/// Longest line the bridges write: a longer one would not be atomic.
const MAX_EVENT_BYTES: usize = 4096;

/// Parse a line of the events FIFO, which any guest process can write to. Unknown field kinds
/// count as text and unknown flags as absent, so that a newer guest script keeps working.
pub fn parse_ime_event(line: &str) -> Option<ImeEvent> {
    if line.len() > MAX_EVENT_BYTES {
        return None;
    }
    let mut parts = line.trim().splitn(4, ':');
    let command = parts.next()?;
    let source = match parts.next()? {
        "wayland" => Source::Wayland,
        "ibus" => Source::Ibus,
        _ => return None,
    };
    let token = parse_decimal(parts.next()?)?;
    let rest = parts.next();
    Some(match command {
        "ACTIVATE" => ImeEvent::Activate {
            source,
            token,
            private: parse_flag(rest?)?,
        },
        "DEACTIVATE" => ImeEvent::Deactivate { source, token },
        "PRIVATE" => ImeEvent::Private {
            source,
            token,
            private: parse_flag(rest?)?,
        },
        "REQUEST" => {
            let (code, taps) = parse_ime_key_request(rest?)?;
            ImeEvent::KeyRequest {
                source,
                token,
                code,
                taps,
            }
        }
        "FIELD" => {
            let (kind, flags) = rest?.split_once(':')?;
            ImeEvent::Field {
                source,
                token,
                kind: parse_field_kind(kind),
                flags: parse_field_flags(flags),
            }
        }
        "AROUND" => {
            let (selected, text) = rest?.split_once(':')?;
            // A colon too many is not base64.
            let (before, after) = text.split_once(':')?;
            ImeEvent::Around {
                source,
                token,
                selected: parse_flag(selected)?,
                before: decode_text(before)?,
                after: decode_text(after)?,
            }
        }
        "RESET" if rest.is_none() => ImeEvent::Reset { source, token },
        "SYNCED" => ImeEvent::Synced {
            source,
            token,
            number: parse_decimal(rest?)?,
        },
        _ => return None,
    })
}

fn parse_decimal(value: &str) -> Option<u64> {
    // `parse` alone would take a leading plus.
    if value.starts_with('+') {
        return None;
    }
    value.parse().ok()
}

fn parse_flag(value: &str) -> Option<bool> {
    match value {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

fn parse_field_kind(kind: &str) -> FieldKind {
    match kind {
        "terminal" => FieldKind::Terminal,
        "url" => FieldKind::Url,
        "email" => FieldKind::Email,
        "number" => FieldKind::Number,
        "phone" => FieldKind::Phone,
        "password" => FieldKind::Password,
        "name" => FieldKind::Name,
        _ => FieldKind::Text,
    }
}

fn parse_field_flags(flags: &str) -> FieldFlags {
    let has = |wanted| flags.split(',').any(|flag| flag == wanted);
    FieldFlags {
        no_correct: has("nocorrect"),
        no_caps: has("nocaps"),
        multiline: has("multiline"),
        uppercase: has("uppercase"),
        titlecase: has("titlecase"),
    }
}

fn decode_text(encoded: &str) -> Option<String> {
    if encoded.is_empty() {
        return Some(String::new());
    }
    let padding = encoded
        .bytes()
        .rev()
        .take_while(|&byte| byte == b'=')
        .count();
    let len = (encoded.len() / 4 * 3).checked_sub(padding)?;
    let bytes = crate::core::clipboard_broker::decode_base64(encoded.as_bytes(), len).ok()?;
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_events_are_parsed() {
        let (wayland, ibus, token) = (Source::Wayland, Source::Ibus, 11);
        for (line, event) in [
            (
                "ACTIVATE:wayland:11:0\n",
                ImeEvent::Activate {
                    source: wayland,
                    token,
                    private: false,
                },
            ),
            (
                "PRIVATE:ibus:11:1",
                ImeEvent::Private {
                    source: ibus,
                    token,
                    private: true,
                },
            ),
            (
                "DEACTIVATE:ibus:0:0",
                ImeEvent::Deactivate {
                    source: ibus,
                    token: 0,
                },
            ),
            (
                "REQUEST:ibus:11:KEY:14:3",
                ImeEvent::KeyRequest {
                    source: ibus,
                    token,
                    code: 14,
                    taps: 3,
                },
            ),
            (
                "RESET:wayland:11",
                ImeEvent::Reset {
                    source: wayland,
                    token,
                },
            ),
            (
                "SYNCED:ibus:11:42",
                ImeEvent::Synced {
                    source: ibus,
                    token,
                    number: 42,
                },
            ),
        ] {
            assert_eq!(parse_ime_event(line), Some(event), "{line}");
        }
    }

    #[test]
    fn field_events_tolerate_what_they_do_not_know() {
        let (source, token) = (Source::Wayland, 11);
        assert_eq!(
            parse_ime_event("FIELD:wayland:11:terminal:"),
            Some(ImeEvent::Field {
                source,
                token,
                kind: FieldKind::Terminal,
                flags: FieldFlags::default()
            })
        );
        let flags = FieldFlags {
            no_correct: true,
            multiline: true,
            ..FieldFlags::default()
        };
        assert_eq!(
            parse_ime_event("FIELD:wayland:11:postcode:nocorrect,shiny,multiline"),
            Some(ImeEvent::Field {
                source,
                token,
                kind: FieldKind::Text,
                flags
            })
        );
    }

    #[test]
    fn surrounding_text_is_decoded() {
        for (line, selected, before, after) in [
            ("AROUND:ibus:11:0:bsOp:IHg=", false, "né", " x"),
            ("AROUND:ibus:11:1::YQ==", true, "", "a"),
        ] {
            let event = ImeEvent::Around {
                source: Source::Ibus,
                token: 11,
                selected,
                before: before.into(),
                after: after.into(),
            };
            assert_eq!(parse_ime_event(line), Some(event));
        }
    }

    #[test]
    fn malformed_events_are_ignored() {
        let long = format!("AROUND:ibus:11:0:{}:", "YWFh".repeat(1100));
        for bad in [
            "",
            "ACTIVATE",
            "ACTIVATE:x11:11:0",
            "ACTIVATE:ibus:+11:0",
            "ACTIVATE:ibus::0",
            "ACTIVATE:ibus:11",
            "ACTIVATE:ibus:11:yes",
            "ACTIVATE:ibus:99999999999999999999999:0",
            "REQUEST:ibus:11:KEY:30:1",
            "FIELD:ibus:11:text",
            "AROUND:ibus:11:0:bsOp",
            "AROUND:ibus:11:2:bsOp:",
            "AROUND:ibus:11:0:bsO:",
            "AROUND:ibus:11:0:====:",
            "AROUND:ibus:11:0:/w==:",
            "AROUND:ibus:11:0:bsOp::",
            "RESET:ibus:11:0",
            "SYNCED:ibus:11:-1",
            "TYPE:ibus:11:a",
            &long,
        ] {
            assert_eq!(parse_ime_event(bad), None, "{bad}");
        }
    }

    #[test]
    fn engine_key_requests_allow_only_backspace_and_enter() {
        assert_eq!(parse_ime_key_request("KEY:14:3\n"), Some((14, 3)));
        assert_eq!(parse_ime_key_request("KEY:28:1"), Some((28, 1)));
        assert_eq!(
            parse_ime_key_request("KEY:14:1000"),
            Some((14, MAX_IME_KEY_TAPS))
        );
        assert_eq!(parse_ime_key_request("KEY:14:0"), None);
        assert_eq!(parse_ime_key_request("KEY:30:1"), None);
        assert_eq!(parse_ime_key_request("KEY:14"), None);
        assert_eq!(parse_ime_key_request("KEY:-1:2"), None);
        assert_eq!(parse_ime_key_request("ACTIVATE:ibus"), None);
    }

    #[test]
    fn short_still_press_is_a_tap() {
        let t0 = Instant::now();
        let mut taps = TapDetector::new();
        taps.down(0, 100.0, 100.0, t0);
        taps.moved(0, 110.0, 95.0);
        assert!(taps.up(0, t0 + Duration::from_millis(120)));
    }

    #[test]
    fn drag_long_press_and_two_fingers_are_not_taps() {
        let t0 = Instant::now();
        let mut taps = TapDetector::new();
        taps.down(0, 100.0, 100.0, t0);
        taps.moved(0, 100.0, 100.0 + TAP_SLOP_PX + 1.0);
        assert!(!taps.up(0, t0 + Duration::from_millis(100)));

        taps.down(0, 100.0, 100.0, t0);
        assert!(!taps.up(0, t0 + TAP_MAX_DURATION + Duration::from_millis(1)));

        taps.down(0, 100.0, 100.0, t0);
        taps.down(1, 300.0, 100.0, t0);
        assert!(!taps.up(1, t0 + Duration::from_millis(80)));
        assert!(!taps.up(0, t0 + Duration::from_millis(90)));
    }

    #[test]
    fn lost_end_event_does_not_block_later_taps() {
        let t0 = Instant::now();
        let mut taps = TapDetector::new();
        taps.down(5, 0.0, 0.0, t0);
        let later = t0 + STALE_POINTER;
        taps.down(0, 10.0, 10.0, later);
        assert!(taps.up(0, later + Duration::from_millis(50)));

        // A cancelled gesture is not a tap either.
        taps.down(0, 10.0, 10.0, later);
        taps.cancel(0);
        assert!(!taps.up(0, later + Duration::from_millis(60)));
    }

    #[test]
    fn queue_evicts_old_entries_at_entry_limit() {
        let mut queue = CommitQueue::default();
        for index in 0..=MAX_PENDING_COMMITS {
            assert!(queue.push(index.to_string()));
        }

        assert_eq!(queue.len(), MAX_PENDING_COMMITS);
        assert_eq!(queue.front(), Some("1"));
        assert!(queue.total_bytes() <= MAX_PENDING_BYTES);
    }

    #[test]
    fn queue_evicts_old_entries_at_total_byte_limit() {
        let mut queue = CommitQueue::default();
        let commit = "x".repeat(MAX_COMMIT_BYTES);
        for _ in 0..=MAX_PENDING_BYTES / MAX_COMMIT_BYTES {
            assert!(queue.push(commit.clone()));
        }

        assert!(queue.total_bytes() <= MAX_PENDING_BYTES);
        assert!(queue.len() <= MAX_PENDING_COMMITS);
    }

    #[test]
    fn oversized_commit_is_truncated_at_utf8_boundary() {
        let mut queue = CommitQueue::default();
        assert!(queue.push("é".repeat(MAX_COMMIT_BYTES)));

        let drained = queue.drain();
        assert_eq!(drained.len(), 1);
        assert!(drained[0].len() <= MAX_COMMIT_BYTES);
        assert!(drained[0].is_char_boundary(drained[0].len()));
        assert_eq!(queue.total_bytes(), 0);
    }

    #[test]
    fn empty_commit_is_not_retained() {
        let mut queue = CommitQueue::default();
        assert!(!queue.push(String::new()));
        assert_eq!(queue.len(), 0);
    }

    #[test]
    fn oversized_commit_with_3byte_and_4byte_utf8_truncates_safely() {
        let mut queue = CommitQueue::default();
        // 3-byte character '中' (0xE4 0xB8 0xAD)
        let count_3byte = (MAX_COMMIT_BYTES / 3) + 10;
        let text_3byte = "中".repeat(count_3byte);
        assert!(queue.push(text_3byte));
        let drained = queue.drain();
        assert_eq!(drained.len(), 1);
        assert!(drained[0].len() <= MAX_COMMIT_BYTES);
        assert!(drained[0].is_char_boundary(drained[0].len()));

        // 4-byte emoji '🦀' (0xF0 0x9F 0xA6 0x80)
        let count_4byte = (MAX_COMMIT_BYTES / 4) + 10;
        let text_4byte = "🦀".repeat(count_4byte);
        assert!(queue.push(text_4byte));
        let drained = queue.drain();
        assert_eq!(drained.len(), 1);
        assert!(drained[0].len() <= MAX_COMMIT_BYTES);
        assert!(drained[0].is_char_boundary(drained[0].len()));
    }

    #[test]
    fn clear_resets_queue_state_and_bytes() {
        let mut queue = CommitQueue::default();
        queue.push("abc".into());
        queue.push("def".into());
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.total_bytes(), 6);

        queue.clear();
        assert_eq!(queue.len(), 0);
        assert_eq!(queue.total_bytes(), 0);
        assert!(queue.drain().is_empty());
    }
}
