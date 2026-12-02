//! The physical F1–F12 layer setting (`crate::core::function_keys`) for each
//! Android input route, and the on-screen strip that shows it
//! (`FunctionKeyStrip.kt`).

use crate::core::function_keys::{
    self, chord_modifiers, function_number, layer_held, FunctionKeys as Layer,
};
use jni::{
    objects::{GlobalRef, JClass, JObject, JValue},
    sys::jint,
    JNIEnv, JavaVM,
};
use std::sync::{
    atomic::{AtomicU32, Ordering},
    Mutex, OnceLock,
};
use winit::event::ElementState;

/// The selected layer key's evdev code, 0 while the setting is off.
static LAYER_KEY: AtomicU32 = AtomicU32::new(0);

/// One input route's layer state.
#[derive(Debug, Default)]
pub struct FunctionKeys(Layer);

impl FunctionKeys {
    /// `meta_state` is the Android event's: it says whether the layer key is
    /// held, whichever route its own press took.
    pub fn translate(&mut self, code: u32, state: ElementState, meta_state: u32) -> Option<u32> {
        let layer = LAYER_KEY.load(Ordering::Relaxed);
        let pressed = state == ElementState::Pressed;
        let out = self.0.translate(layer, code, pressed, meta_state);
        strip::note(layer, meta_state, out, pressed);
        out
    }

    pub fn release(&mut self) -> Vec<u32> {
        strip::hide();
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
    strip::hide();
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_FunctionKeyStrip_nativeHidden(
    _env: JNIEnv,
    _class: JClass,
) {
    strip::forget();
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_FunctionKeyStrip_nativeAttach(
    mut env: JNIEnv,
    class: JClass,
) {
    strip::attach(&mut env, &class);
}

mod strip {
    use super::*;

    static BRIDGE: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();
    /// What the strip last showed: `HELD` plus the chord's other modifiers.
    /// Only changes and F key presses cross to Kotlin, not every key.
    static SHOWN: Mutex<u32> = Mutex::new(0);
    const HELD: u32 = 1 << 31;

    pub fn attach(env: &mut JNIEnv, class: &JClass) {
        if BRIDGE.get().is_some() {
            return;
        }
        if let (Ok(vm), Ok(class)) = (env.get_java_vm(), env.new_global_ref(class)) {
            let _ = BRIDGE.set((vm, class));
        }
    }

    /// One translated key transition: shows the strip while the layer key
    /// is held and lights the F key the guest just got.
    pub fn note(layer: u32, meta_state: u32, out: Option<u32>, pressed: bool) {
        let held = layer != 0 && layer_held(layer, meta_state);
        let state = if held {
            HELD | chord_modifiers(layer, meta_state)
        } else {
            0
        };
        let key = out.filter(|_| held).and_then(function_number);
        let Ok(mut shown) = SHOWN.lock() else {
            return;
        };
        if *shown == state && key.is_none() {
            return;
        }
        *shown = state;
        drop(shown);
        update(layer, state, key.unwrap_or(0), pressed);
    }

    /// The strip was hidden from Kotlin: show it again on the next hold.
    pub fn forget() {
        if let Ok(mut shown) = SHOWN.lock() {
            *shown = 0;
        }
    }

    pub fn hide() {
        let Ok(mut shown) = SHOWN.lock() else {
            return;
        };
        if std::mem::take(&mut *shown) != 0 {
            drop(shown);
            update(0, 0, 0, false);
        }
    }

    fn update(layer: u32, state: u32, key: u32, down: bool) {
        let Some((vm, class)) = BRIDGE.get() else {
            return;
        };
        let Ok(mut env) = vm.attach_current_thread_permanently() else {
            return;
        };
        let class: &JClass = class.as_obj().into();
        if env
            .call_static_method(
                class,
                "update",
                "(IZIZI)V",
                &[
                    JValue::Int(layer as i32),
                    JValue::Bool(u8::from(state & HELD != 0)),
                    JValue::Int(key as i32),
                    JValue::Bool(u8::from(down)),
                    JValue::Int((state & !HELD) as i32),
                ],
            )
            .is_err()
        {
            let _ = env.exception_clear();
        }
    }
}
