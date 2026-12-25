//! The physical F1–F12 layer setting (`crate::core::function_keys`) for each
//! Android input route, and the on-screen strip that shows it
//! (`FunctionKeyStrip.kt`).

use crate::core::function_keys::{self, function_number, layer_held, FunctionKeys as Layer};
use jni::{
    objects::{GlobalRef, JClass, JObject, JValue},
    sys::jint,
    JNIEnv, JavaVM,
};
use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    OnceLock,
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
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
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
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    strip::forget();
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_FunctionKeyStrip_nativeAttach(
    env: JNIEnv<'_>,
    class: JClass<'_>,
) {
    strip::attach(&env, &class);
}

mod strip {
    use super::{
        function_number, layer_held, AtomicBool, GlobalRef, JClass, JNIEnv, JValue, JavaVM,
        OnceLock, Ordering,
    };

    static BRIDGE: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();
    /// Whether the strip shows. Only that changing and F key transitions
    /// cross to Kotlin, not every key.
    static SHOWN: AtomicBool = AtomicBool::new(false);

    pub fn attach(env: &JNIEnv<'_>, class: &JClass<'_>) {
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
        let key = out.filter(|_| held).and_then(function_number);
        if SHOWN.swap(held, Ordering::Relaxed) != held || key.is_some() {
            update(held, key.unwrap_or(0), pressed);
        }
    }

    /// The strip was hidden from Kotlin: show it again on the next hold.
    pub fn forget() {
        SHOWN.store(false, Ordering::Relaxed);
    }

    pub fn hide() {
        if SHOWN.swap(false, Ordering::Relaxed) {
            update(false, 0, false);
        }
    }

    fn update(held: bool, key: u32, down: bool) {
        let Some((vm, class)) = BRIDGE.get() else {
            return;
        };
        let Ok(mut env) = vm.attach_current_thread_permanently() else {
            return;
        };
        let class: &JClass<'_> = class.as_obj().into();
        if env
            .call_static_method(
                class,
                "update",
                "(ZIZ)V",
                &[
                    JValue::Bool(u8::from(held)),
                    JValue::Int(key as i32),
                    JValue::Bool(u8::from(down)),
                ],
            )
            .is_err()
        {
            let _ = env.exception_clear();
        }
    }
}
