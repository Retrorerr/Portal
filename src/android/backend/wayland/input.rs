use std::path::PathBuf;

use super::TouchMode;
use crate::core::android_integration::normalized_coordinate;
use winit::{
    dpi::PhysicalPosition,
    event::{ElementState, MouseButton as WinitMouseButton, MouseScrollDelta},
};

use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisRelativeDirection, AxisSource, ButtonState, Device,
    DeviceCapability, Event, InputBackend, KeyState, KeyboardKeyEvent, Keycode, PointerAxisEvent,
    PointerButtonEvent, PointerMotionAbsoluteEvent, TouchCancelEvent, TouchDownEvent, TouchEvent,
    TouchMotionEvent, TouchSlot, TouchUpEvent, UnusedEvent,
};

/// Marker used to define the `InputBackend` types for the winit backend.
#[derive(Debug)]
pub struct WinitInput;

/// Virtual input device used by the backend to associate input events
#[derive(PartialEq, Eq, Hash, Debug)]
pub struct WinitVirtualDevice;

impl Device for WinitVirtualDevice {
    fn id(&self) -> String {
        String::from("winit")
    }

    fn name(&self) -> String {
        String::from("winit virtual input")
    }

    fn has_capability(&self, capability: DeviceCapability) -> bool {
        matches!(
            capability,
            DeviceCapability::Keyboard | DeviceCapability::Pointer | DeviceCapability::Touch
        )
    }

    fn usb_id(&self) -> Option<(u32, u32)> {
        None
    }

    fn syspath(&self) -> Option<PathBuf> {
        None
    }
}

/// The XKB key code of an evdev scancode, which every key given to the seat needs.
pub(crate) fn keycode(scancode: u32) -> Keycode {
    (scancode + 8).into()
}

/// Winit-Backend internal event wrapping `winit`'s types into a [`KeyboardKeyEvent`]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WinitKeyboardInputEvent {
    pub(crate) time: u64,
    pub(crate) key: u32,
    pub(crate) count: u32,
    pub(crate) state: ElementState,
}

impl Event<WinitInput> for WinitKeyboardInputEvent {
    fn time(&self) -> u64 {
        self.time
    }

    fn device(&self) -> WinitVirtualDevice {
        WinitVirtualDevice
    }
}

impl KeyboardKeyEvent<WinitInput> for WinitKeyboardInputEvent {
    fn key_code(&self) -> Keycode {
        keycode(self.key)
    }

    fn state(&self) -> KeyState {
        if self.state == ElementState::Pressed {
            KeyState::Pressed
        } else {
            KeyState::Released
        }
    }

    fn count(&self) -> u32 {
        self.count
    }
}

/// Winit-Backend internal event wrapping `winit`'s types into a [`PointerMotionAbsoluteEvent`]
#[derive(Debug, Clone)]
pub struct WinitMouseMovedEvent {
    pub(crate) time: u64,
    pub(crate) position: RelativePosition,
    pub(crate) global_position: PhysicalPosition<f64>,
    pub(crate) physical_position: PhysicalPosition<f64>,
    pub(crate) android_device_id: Option<i32>,
    pub(crate) android_source: Option<u32>,
    pub(crate) android_tool_type: Option<u32>,
}

impl WinitMouseMovedEvent {
    pub fn physical_x(&self) -> f64 {
        self.physical_position.x
    }

    pub fn physical_y(&self) -> f64 {
        self.physical_position.y
    }

    pub fn android_device_id(&self) -> Option<i32> {
        self.android_device_id
    }

    pub fn android_source(&self) -> Option<u32> {
        self.android_source
    }

    pub fn android_tool_type(&self) -> Option<u32> {
        self.android_tool_type
    }
}

impl Event<WinitInput> for WinitMouseMovedEvent {
    fn time(&self) -> u64 {
        self.time
    }

    fn device(&self) -> WinitVirtualDevice {
        WinitVirtualDevice
    }
}

impl PointerMotionAbsoluteEvent<WinitInput> for WinitMouseMovedEvent {}
impl AbsolutePositionEvent<WinitInput> for WinitMouseMovedEvent {
    fn x(&self) -> f64 {
        self.global_position.x
    }

    fn y(&self) -> f64 {
        self.global_position.y
    }

    fn x_transformed(&self, width: i32) -> f64 {
        normalized_coordinate(self.position.x) * f64::from(width.max(0))
    }

    fn y_transformed(&self, height: i32) -> f64 {
        normalized_coordinate(self.position.y) * f64::from(height.max(0))
    }
}

/// Winit-Backend internal event wrapping `winit`'s types into a [`PointerAxisEvent`]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WinitMouseWheelEvent {
    pub(crate) time: u64,
    pub(crate) delta: MouseScrollDelta,
    axis_source: AxisSource,
    phase: winit::event::TouchPhase,
}

impl WinitMouseWheelEvent {
    /// Preserve the Android pointer backend's explicit encoding: touchpads
    /// emit pixel deltas, while real mouse wheels emit line deltas. Android's
    /// touchpad distances run against the fingers, as Wayland's axis does and
    /// Anland sends them, so they are turned here into the content movement
    /// that [`Self::amount`] negates.
    pub(crate) fn from_pointer(
        time: u64,
        delta: MouseScrollDelta,
        phase: winit::event::TouchPhase,
    ) -> Self {
        let (delta, axis_source) = match delta {
            MouseScrollDelta::LineDelta(_, _) => (delta, AxisSource::Wheel),
            MouseScrollDelta::PixelDelta(distance) => (
                MouseScrollDelta::PixelDelta(PhysicalPosition::new(-distance.x, -distance.y)),
                AxisSource::Finger,
            ),
        };
        Self {
            time,
            delta,
            axis_source,
            phase,
        }
    }

    /// Touchscreen gestures are synthesized into pointer scrolling by Portal,
    /// but must not inherit the physical touchpad's configuration.
    pub(crate) fn from_touchscreen(
        time: u64,
        delta: MouseScrollDelta,
        phase: winit::event::TouchPhase,
    ) -> Self {
        Self {
            time,
            delta,
            axis_source: AxisSource::Continuous,
            phase,
        }
    }

    pub(crate) fn phase(&self) -> winit::event::TouchPhase {
        self.phase
    }
}

impl Event<WinitInput> for WinitMouseWheelEvent {
    fn time(&self) -> u64 {
        self.time
    }

    fn device(&self) -> WinitVirtualDevice {
        WinitVirtualDevice
    }
}

impl PointerAxisEvent<WinitInput> for WinitMouseWheelEvent {
    fn source(&self) -> AxisSource {
        self.axis_source
    }

    fn amount(&self, axis: Axis) -> Option<f64> {
        match (axis, self.delta) {
            (Axis::Horizontal, MouseScrollDelta::PixelDelta(delta)) => Some(-delta.x),
            (Axis::Vertical, MouseScrollDelta::PixelDelta(delta)) => Some(-delta.y),
            (Axis::Horizontal, MouseScrollDelta::LineDelta(x, _)) => Some(f64::from(-x) * 15.0),
            (Axis::Vertical, MouseScrollDelta::LineDelta(_, y)) => Some(f64::from(-y) * 15.0),
        }
    }

    // TODO: Use high-res scroll where backend supports it
    fn amount_v120(&self, axis: Axis) -> Option<f64> {
        match (axis, self.delta) {
            (Axis::Horizontal, MouseScrollDelta::LineDelta(x, _)) => Some(f64::from(-x) * 120.),
            (Axis::Vertical, MouseScrollDelta::LineDelta(_, y)) => Some(f64::from(-y) * 120.),
            (_, MouseScrollDelta::PixelDelta(_)) => None,
        }
    }

    // TODO: Implement with Wayland if `wl_pointer` version >= 9
    fn relative_direction(&self, _axis: Axis) -> AxisRelativeDirection {
        AxisRelativeDirection::Identical
    }
}

/// Winit-Backend internal event wrapping `winit`'s types into a [`PointerButtonEvent`]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WinitMouseInputEvent {
    pub(crate) time: u64,
    pub(crate) button: WinitMouseButton,
    pub(crate) state: ElementState,
    pub(crate) is_x11: bool,
}

impl Event<WinitInput> for WinitMouseInputEvent {
    fn time(&self) -> u64 {
        self.time
    }

    fn device(&self) -> WinitVirtualDevice {
        WinitVirtualDevice
    }
}

impl PointerButtonEvent<WinitInput> for WinitMouseInputEvent {
    fn button_code(&self) -> u32 {
        match self.button {
            WinitMouseButton::Left => 0x110,
            WinitMouseButton::Right => 0x111,
            WinitMouseButton::Middle => 0x112,
            WinitMouseButton::Forward => crate::core::android_input::BUTTON_FORWARD_EVDEV,
            WinitMouseButton::Back => crate::core::android_input::BUTTON_BACK_EVDEV,
            WinitMouseButton::Other(b) => {
                if self.is_x11 {
                    xorg_mouse_to_libinput(u32::from(b))
                } else {
                    u32::from(b)
                }
            }
        }
    }

    fn state(&self) -> ButtonState {
        if self.state == ElementState::Pressed {
            ButtonState::Pressed
        } else {
            ButtonState::Released
        }
    }
}

/// Winit-Backend internal event wrapping `winit`'s types into a [`TouchDownEvent`]
#[derive(Debug, Clone)]
pub struct WinitTouchStartedEvent {
    pub(crate) time: u64,
    pub(crate) position: RelativePosition,
    pub(crate) global_position: PhysicalPosition<f64>,
    pub(crate) id: u64,
    pub(crate) native_protocol: bool,
}

impl Event<WinitInput> for WinitTouchStartedEvent {
    fn time(&self) -> u64 {
        self.time
    }

    fn device(&self) -> WinitVirtualDevice {
        WinitVirtualDevice
    }
}

impl TouchDownEvent<WinitInput> for WinitTouchStartedEvent {}

impl TouchEvent<WinitInput> for WinitTouchStartedEvent {
    fn slot(&self) -> TouchSlot {
        Some(self.id as u32).into()
    }
}

impl AbsolutePositionEvent<WinitInput> for WinitTouchStartedEvent {
    fn x(&self) -> f64 {
        self.global_position.x
    }

    fn y(&self) -> f64 {
        self.global_position.y
    }

    fn x_transformed(&self, width: i32) -> f64 {
        normalized_coordinate(self.position.x) * f64::from(width.max(0))
    }

    fn y_transformed(&self, height: i32) -> f64 {
        normalized_coordinate(self.position.y) * f64::from(height.max(0))
    }
}

/// Winit-Backend internal event wrapping `winit`'s types into a [`TouchMotionEvent`]
#[derive(Debug, Clone)]
pub struct WinitTouchMovedEvent {
    pub(crate) time: u64,
    pub(crate) position: RelativePosition,
    pub(crate) global_position: PhysicalPosition<f64>,
    pub(crate) id: u64,
    pub(crate) native_protocol: bool,
}

impl Event<WinitInput> for WinitTouchMovedEvent {
    fn time(&self) -> u64 {
        self.time
    }

    fn device(&self) -> WinitVirtualDevice {
        WinitVirtualDevice
    }
}

impl TouchMotionEvent<WinitInput> for WinitTouchMovedEvent {}

impl TouchEvent<WinitInput> for WinitTouchMovedEvent {
    fn slot(&self) -> TouchSlot {
        Some(self.id as u32).into()
    }
}

impl AbsolutePositionEvent<WinitInput> for WinitTouchMovedEvent {
    fn x(&self) -> f64 {
        self.global_position.x
    }

    fn y(&self) -> f64 {
        self.global_position.y
    }

    fn x_transformed(&self, width: i32) -> f64 {
        normalized_coordinate(self.position.x) * f64::from(width.max(0))
    }

    fn y_transformed(&self, height: i32) -> f64 {
        normalized_coordinate(self.position.y) * f64::from(height.max(0))
    }
}

/// Winit-Backend internal event wrapping `winit`'s types into a `TouchUpEvent`
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WinitTouchEndedEvent {
    pub(crate) time: u64,
    pub(crate) id: u64,
    /// What the gesture had been resolved to when the last finger lifted.
    pub(crate) mode: TouchMode,
    pub(crate) x: f64,
    pub(crate) y: f64,
    /// Whether the lift physical was inside the guest viewport. Border lifts
    /// carry dummy coordinates that handlers must ignore (release-at-current
    /// or drop) — never edge-snapped into guest clicks.
    pub(crate) in_guest: bool,
    pub(crate) native_protocol: bool,
}

impl Event<WinitInput> for WinitTouchEndedEvent {
    fn time(&self) -> u64 {
        self.time
    }

    fn device(&self) -> WinitVirtualDevice {
        WinitVirtualDevice
    }
}

impl TouchUpEvent<WinitInput> for WinitTouchEndedEvent {}

impl TouchEvent<WinitInput> for WinitTouchEndedEvent {
    fn slot(&self) -> TouchSlot {
        Some(self.id as u32).into()
    }
}

/// Winit-Backend internal event wrapping `winit`'s types into a [`TouchCancelEvent`]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WinitTouchCancelledEvent {
    pub(crate) time: u64,
    pub(crate) id: u64,
    pub(crate) native_protocol: bool,
}

impl Event<WinitInput> for WinitTouchCancelledEvent {
    fn time(&self) -> u64 {
        self.time
    }

    fn device(&self) -> WinitVirtualDevice {
        WinitVirtualDevice
    }
}

impl TouchCancelEvent<WinitInput> for WinitTouchCancelledEvent {}

impl TouchEvent<WinitInput> for WinitTouchCancelledEvent {
    fn slot(&self) -> TouchSlot {
        Some(self.id as u32).into()
    }
}

/// Position relative to the source window, so each coordinate lays inside
/// the range from [0;1].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RelativePosition {
    /// Position of the `x` relative to the window.
    x: f64,
    /// Position of the `y` relative to the window.
    y: f64,
}

impl RelativePosition {
    pub(crate) fn new(x: f64, y: f64) -> Self {
        Self {
            x: normalized_coordinate(x),
            y: normalized_coordinate(y),
        }
    }
}

impl InputBackend for WinitInput {
    type Device = WinitVirtualDevice;
    type KeyboardKeyEvent = WinitKeyboardInputEvent;
    type PointerAxisEvent = WinitMouseWheelEvent;
    type PointerButtonEvent = WinitMouseInputEvent;
    type PointerMotionEvent = UnusedEvent;
    type PointerMotionAbsoluteEvent = WinitMouseMovedEvent;

    type GestureSwipeBeginEvent = UnusedEvent;
    type GestureSwipeUpdateEvent = UnusedEvent;
    type GestureSwipeEndEvent = UnusedEvent;
    type GesturePinchBeginEvent = UnusedEvent;
    type GesturePinchUpdateEvent = UnusedEvent;
    type GesturePinchEndEvent = UnusedEvent;
    type GestureHoldBeginEvent = UnusedEvent;
    type GestureHoldEndEvent = UnusedEvent;

    type TouchDownEvent = WinitTouchStartedEvent;
    type TouchUpEvent = WinitTouchEndedEvent;
    type TouchMotionEvent = WinitTouchMovedEvent;
    type TouchCancelEvent = WinitTouchCancelledEvent;
    type TouchFrameEvent = UnusedEvent;
    type TabletToolAxisEvent = UnusedEvent;
    type TabletToolProximityEvent = UnusedEvent;
    type TabletToolTipEvent = UnusedEvent;
    type TabletToolButtonEvent = UnusedEvent;

    type SwitchToggleEvent = UnusedEvent;

    type SpecialEvent = UnusedEvent;
}

fn xorg_mouse_to_libinput(xorg: u32) -> u32 {
    match xorg {
        0 => 0,
        1 => 0x110,            // BTN_LEFT
        2 => 0x112,            // BTN_MIDDLE
        3 => 0x111,            // BTN_RIGHT
        _ => xorg - 8 + 0x113, // BTN_SIZE
    }
}
