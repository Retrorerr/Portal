//! Android systrace sections and counters for the presentation path. They cost
//! one load and branch while tracing is off, and nothing where `libandroid`
//! is missing (host tests).

use std::sync::OnceLock;

struct Api {
    is_enabled: unsafe extern "C" fn() -> bool,
    begin: unsafe extern "C" fn(*const libc::c_char),
    end: unsafe extern "C" fn(),
    counter: Option<unsafe extern "C" fn(*const libc::c_char, i64)>,
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let lib = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            return None;
        }
        let symbol = |name: &std::ffi::CStr| libc::dlsym(lib, name.as_ptr());
        let (is_enabled, begin, end) = (
            symbol(c"ATrace_isEnabled"),
            symbol(c"ATrace_beginSection"),
            symbol(c"ATrace_endSection"),
        );
        if is_enabled.is_null() || begin.is_null() || end.is_null() {
            return None;
        }
        let counter = symbol(c"ATrace_setCounter");
        Some(Api {
            is_enabled: std::mem::transmute::<*mut libc::c_void, unsafe extern "C" fn() -> bool>(
                is_enabled,
            ),
            begin: std::mem::transmute::<
                *mut libc::c_void,
                unsafe extern "C" fn(*const libc::c_char),
            >(begin),
            end: std::mem::transmute::<*mut libc::c_void, unsafe extern "C" fn()>(end),
            counter: (!counter.is_null()).then(|| {
                std::mem::transmute::<
                    *mut libc::c_void,
                    unsafe extern "C" fn(*const libc::c_char, i64),
                >(counter)
            }),
        })
    })
    .as_ref()
}

/// An open section, closed when dropped.
pub struct Section(bool);

impl Drop for Section {
    fn drop(&mut self) {
        if self.0 {
            if let Some(api) = api() {
                unsafe { (api.end)() };
            }
        }
    }
}

pub fn section(name: &std::ffi::CStr) -> Section {
    match api() {
        Some(api) if unsafe { (api.is_enabled)() } => {
            unsafe { (api.begin)(name.as_ptr()) };
            Section(true)
        }
        _ => Section(false),
    }
}

pub fn counter(name: &std::ffi::CStr, value: i64) {
    if let Some(api) = api() {
        if let Some(counter) = api.counter {
            if unsafe { (api.is_enabled)() } {
                unsafe { counter(name.as_ptr(), value) };
            }
        }
    }
}
