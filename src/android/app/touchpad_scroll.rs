//! Two-finger scrolling on its way to the desktop, from every touchpad path
//! and for both renderers: axis lock and momentum come from
//! [`crate::core::touchpad::Scrolling`]. A pinch passes once
//! [`crate::core::touchpad::PinchGate`] is sure of it.

use crate::android::backend::wayland::WaylandBackend;
use crate::android::utils::pointer_capture;
use crate::core::touchpad::{pixels_per_point, PinchGate, ScrollStep, Scrolling};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use winit::dpi::PhysicalPosition;
use winit::event::{
    DeviceId, ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent,
};

/// The scroll under way and the touchpad it came from.
#[derive(Default)]
pub struct TouchpadScroll {
    scrolling: Scrolling,
    device: Option<DeviceId>,
    /// A press that only stopped the page; its release is kept back too.
    kept_back: Option<(DeviceId, MouseButton)>,
    /// When the fingers last scrolled.
    scrolled_ns: Option<i64>,
    pinch: PinchGate,
}

/// A key went down since the last display frame. Keys reach the desktop from
/// more than one thread.
static KEY_PRESSED: AtomicBool = AtomicBool::new(false);
/// Ctrl, Alt and Super keys held down.
static MODIFIERS: AtomicU8 = AtomicU8::new(0);

/// A key went down or up. One pressed ends momentum, and with Ctrl, Alt or
/// Super held there is none: the rest of a scroll must not turn into zoom.
pub fn key(scancode: u32, pressed: bool) {
    let held = match scancode {
        29 => 1,
        97 => 1 << 1,
        56 => 1 << 2,
        100 => 1 << 3,
        125 => 1 << 4,
        126 => 1 << 5,
        _ => 0,
    };
    if pressed {
        KEY_PRESSED.store(true, Ordering::Relaxed);
        MODIFIERS.fetch_or(held, Ordering::Relaxed);
    } else {
        MODIFIERS.fetch_and(!held, Ordering::Relaxed);
    }
}

/// Input went elsewhere, as to Portal's own controls: no scroll or key is held.
pub fn release(backend: &mut WaylandBackend) {
    backend.touchpad_scroll.scrolling.cancel();
    backend.touchpad_scroll.kept_back = None;
    MODIFIERS.store(0, Ordering::Relaxed);
}

/// Passes an input event on, as the scroll makes it. `None` when nothing is
/// left of it.
pub fn filter(
    backend: &mut WaylandBackend,
    mut event: WindowEvent,
    time_ns: i64,
) -> Option<WindowEvent> {
    let TouchpadScroll {
        scrolling,
        device,
        kept_back,
        scrolled_ns,
        pinch,
    } = &mut backend.touchpad_scroll;
    match &mut event {
        WindowEvent::MouseWheel {
            delta: MouseScrollDelta::PixelDelta(delta),
            phase,
            device_id,
        } => {
            *device = Some(*device_id);
            let moved = delta.x != 0.0 || delta.y != 0.0;
            if moved {
                *scrolled_ns = Some(time_ns);
                let size = backend.compositor.state.size;
                let per_point = pixels_per_point(size.w.max(1) as u32, size.h.max(1) as u32);
                KEY_PRESSED.store(false, Ordering::Relaxed);
                (delta.x, delta.y) = scrolling.feed(delta.x, delta.y, time_ns, per_point);
            }
            let mut ended = match phase {
                TouchPhase::Started | TouchPhase::Moved => false,
                // A game with the pointer locked takes scrolling as it is.
                TouchPhase::Ended
                    if MODIFIERS.load(Ordering::Relaxed) != 0 || pointer_capture::requested() =>
                {
                    scrolling.cancel()
                }
                TouchPhase::Ended => scrolling.lift(time_ns),
                // A finger landed, or something else took the gesture.
                TouchPhase::Cancelled if scrolling.needs_steps() => {
                    scrolling.land(time_ns);
                    false
                }
                TouchPhase::Cancelled => scrolling.cancel(),
            };
            ended |= !request_step(backend);
            *phase = if ended {
                TouchPhase::Ended
            } else {
                TouchPhase::Moved
            };
            if !ended && delta.x == 0.0 && delta.y == 0.0 {
                return None;
            }
        }
        WindowEvent::MouseInput {
            state: ElementState::Pressed,
            device_id,
            button,
        } => {
            kept_back.take_if(|press| *press == (*device_id, *button));
            if *device != Some(*device_id) {
                scrolling.stop_glide();
            } else if scrolling.click(time_ns) {
                *kept_back = Some((*device_id, *button));
                return None;
            }
        }
        WindowEvent::MouseInput {
            state: ElementState::Released,
            device_id,
            button,
        } if *kept_back == Some((*device_id, *button)) => {
            *kept_back = None;
            return None;
        }
        WindowEvent::AndroidTouchpadPinch { phase, scale, .. } => match phase {
            TouchPhase::Started | TouchPhase::Moved => {
                if *phase == TouchPhase::Started {
                    pinch.start(time_ns, *scrolled_ns);
                }
                let (zoom, begins) = pinch.feed(*scale, time_ns)?;
                *scale = zoom;
                *phase = if begins {
                    scrolling.stop_glide();
                    TouchPhase::Started
                } else {
                    TouchPhase::Moved
                };
            }
            TouchPhase::Ended | TouchPhase::Cancelled => *scale = pinch.end(*scale)?,
        },
        WindowEvent::MouseWheel { .. } | WindowEvent::Touch(_) => scrolling.stop_glide(),
        WindowEvent::CursorMoved { position, .. }
        | WindowEvent::AndroidPointerMoved { position, .. } => {
            scrolling.pointer_at(position.x, position.y);
        }
        _ => {}
    }
    Some(event)
}

/// The scroll this display frame adds by itself, if any.
pub fn step(backend: &mut WaylandBackend, frame_time_ns: i64) -> Option<WindowEvent> {
    if KEY_PRESSED.swap(false, Ordering::Relaxed) {
        backend.touchpad_scroll.scrolling.stop_glide();
    }
    let (x, y, phase) = match backend.touchpad_scroll.scrolling.step(frame_time_ns) {
        ScrollStep::None => {
            request_step(backend);
            return None;
        }
        ScrollStep::Move(x, y) => (x, y, TouchPhase::Moved),
        ScrollStep::End => (0.0, 0.0, TouchPhase::Ended),
    };
    request_step(backend);
    Some(WindowEvent::MouseWheel {
        device_id: DeviceId::dummy(),
        delta: MouseScrollDelta::PixelDelta(PhysicalPosition::new(x, y)),
        phase,
    })
}

/// Momentum moves once per display frame, so it is as smooth as the screen.
/// False when there are no display callbacks (Android 9 and older) and the
/// scroll had to end: apps then add their own momentum.
fn request_step(backend: &mut WaylandBackend) -> bool {
    !backend.touchpad_scroll.scrolling.needs_steps()
        || backend
            .frame_pacer
            .as_ref()
            .is_some_and(crate::android::utils::frame_pacing::AndroidFramePacer::request_redraw)
        || !backend.touchpad_scroll.scrolling.cancel()
}
