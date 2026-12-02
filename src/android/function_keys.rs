//! The physical F1–F12 layer setting (`crate::core::function_keys`) for each
//! Android input route.

use crate::core::function_keys::{self, FunctionKeys as Layer};
use jni::{objects::JObject, sys::jint, JNIEnv};
use std::sync::atomic::{AtomicU32, Ordering};
use winit::event::ElementState;

/// The selected layer key's evdev code, 0 while the setting is off.
static LAYER_KEY: AtomicU32 = AtomicU32::new(0);

/// One input route's layer state.
#[derive(Debug, Default)]
pub struct FunctionKeys(Layer);

impl FunctionKeys {
    pub fn translate(&mut self, code: u32, state: ElementState) -> Option<u32> {
        self.0.translate(
            LAYER_KEY.load(Ordering::Relaxed),
            code,
            state == ElementState::Pressed,
        )
    }

    pub fn release(&mut self) -> Vec<u32> {
        self.0.release()
    }
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_PortalActivity_nativeSetFunctionKeyModifier(
    _env: JNIEnv,
    _class: JObject,
    code: jint,
) {
    LAYER_KEY.store(
        function_keys::layer_key(code.max(0) as u32),
        Ordering::Relaxed,
    );
}
