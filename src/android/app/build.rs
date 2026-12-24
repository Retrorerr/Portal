use winit::platform::android::activity::AndroidApp;

use crate::{
    android::{
        backend::{status::StatusBackend, wayland::WaylandBackend},
        diagnostics,
        guest::setup::{setup_with_completion, SetupCompletionCallback},
        utils::webview_handoff,
    },
    core::{config, launch_guard, provisioning::RuntimeArtifact, workspaces},
};
use std::{path::Path, sync::Arc};

pub struct PolarBearApp {
    pub frontend: PolarBearFrontend,
    pub backend: PolarBearBackend,
    /// Retry Plasma waits for the failed guest session to stop before the
    /// Wayland backend is rebuilt.
    pub pending_runtime_retry: bool,
    /// Fresh surfaces asked for since the desktop last attached to one.
    pub reattach_attempts: u32,
    /// A committed install may fail while binding/resuming Wayland. The Compose
    /// veil is dismissed before the recovery screen shows, so this state never
    /// looks like unfinished installation.
    pub pending_runtime_error_page: bool,
}

pub struct PolarBearFrontend {
    pub android_app: AndroidApp,
}

// One backend value lives for the whole process, so variant size is moot.
#[allow(clippy::large_enum_variant)]
pub enum PolarBearBackend {
    /// No desktop is running: setup, a setup failure, an unsupported device or
    /// a runtime failure. Compose screens report these to the user.
    Status(StatusBackend),

    /// Use a wayland compositor to render Linux GUI applications back to the Android Native Activity
    Wayland(WaylandBackend),
}

impl From<StatusBackend> for PolarBearBackend {
    fn from(backend: StatusBackend) -> Self {
        Self::Status(backend)
    }
}

/// Records this launch of an installed workspace. True when the ones before it
/// ended with Portal crashing, so another try is the user's to make.
fn keeps_dying() -> bool {
    RuntimeArtifact::is_installed(&config::rootfs())
        && launch_guard::begin(
            Path::new(config::APP_FILES_ROOT),
            &workspaces::Registry::load(Path::new(config::APP_FILES_ROOT))
                .active()
                .id,
        )
}

impl PolarBearApp {
    pub fn build(android_app: AndroidApp) -> Self {
        let completion_app = android_app.clone();
        let completion: SetupCompletionCallback = Arc::new(move || {
            webview_handoff::complete_setup(completion_app.clone());
        });
        let backend = if keeps_dying() {
            diagnostics::host_event("launch-guard", "earlier launches died; asking first");
            StatusBackend::runtime_error(
                android_app.clone(),
                "Portal closed each time it opened this workspace: reason=startup-crash",
            )
            .into()
        } else {
            setup_with_completion(android_app.clone(), Some(completion))
        };
        Self {
            backend,
            frontend: PolarBearFrontend { android_app },
            pending_runtime_retry: false,
            reattach_attempts: 0,
            pending_runtime_error_page: false,
        }
    }
}
