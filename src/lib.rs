pub mod core {
    pub mod android_input;
    pub mod android_integration;
    pub mod arch_shell;
    pub mod audio_link;
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub mod background_memory;
    pub mod battery;
    #[cfg(unix)]
    pub mod box64;
    pub mod clipboard_broker;
    pub mod clipboard_policy;
    pub mod clipboard_sync;
    pub mod config;
    pub mod coordinate_transform;
    pub mod desktop_account;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub mod directory_watch;
    pub mod distro;
    pub mod drm_nodes;
    pub mod function_keys;
    pub mod guest_browser;
    pub mod guest_compat;
    pub mod guest_dns;
    #[cfg(unix)]
    pub mod guest_file;
    pub mod guest_procfs;
    pub mod guest_tmp;
    #[cfg(unix)]
    pub mod guest_fonts;
    pub mod guest_locale;
    pub mod guest_media;
    pub mod guest_sudo;
    #[cfg(unix)]
    pub mod guest_timezone;
    pub mod gamepad;
    pub mod ime_policy;
    pub mod install_plan;
    pub mod keymap;
    pub mod launch_guard;
    #[cfg(unix)]
    pub mod machine_name;
    pub mod mesa_layer;
    pub mod omarchy;
    pub mod optional_apps;
    pub mod pacman_updates;
    pub mod plasma_panels;
    pub mod pointer_buttons;
    pub mod presentation;
    pub mod provisioning;
    pub mod renderer_policy;
    pub mod report_privacy;
    pub mod runtime;
    pub mod setup_failure;
    pub mod setup_gate;
    pub mod setup_pace;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub mod signal;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub mod snapshots;
    pub mod startup;
    pub mod steam_processes;
    pub mod stylus;
    pub mod surface_geometry;
    pub mod system_updates;
    pub mod tablet_mode;
    pub mod touchpad;
    pub mod typing;
    pub mod update_sources;
    pub mod user_file;
    pub mod workspaces;
    pub mod wayland_protocol;
}

#[cfg(target_os = "android")]
mod android {
    pub mod accessibility;
    pub mod anland;
    pub mod app_update;
    pub mod battery;
    pub mod clipboard;
    pub mod clipboard_broker;
    pub mod diagnostics;
    pub mod documents;
    pub mod drives;
    pub mod file_transfer;
    pub mod function_keys;
    pub mod gamepad;
    pub mod guest_procfs;
    pub mod ime;
    pub mod network;
    pub mod steam_processes;
    pub mod tablet_mode_manager;
    pub mod typing;
    pub mod update_net;
    pub mod workspace_switch;

    pub mod main;
    pub mod app {
        pub mod build;
        pub mod run;
        pub mod touchpad_scroll;
    }
    pub mod backend {
        pub mod aaudio_player;
        pub mod pipewire_standalone_aaudio;
        pub mod status;
        pub mod video_decode;
        pub mod wayland;
    }
    pub mod guest {
        pub mod anland_repair;
        pub mod arch_aur;
        pub mod arch_mirrors;
        pub mod arch_modules;
        pub mod arch_shell_switch;
        pub mod assets;
        pub mod box64;
        pub mod debian;
        pub mod desktop_account;
        pub mod first_look;
        #[cfg(target_arch = "aarch64")]
        pub mod hyprland;
        pub mod launch;
        pub mod mesa_layer;
        pub mod network_files;
        pub mod optional_apps;
        pub mod overlays;
        pub mod payload;
        pub mod session_files;
        pub mod snapshots;
        pub mod setup;
        pub mod setup_control;
        pub mod steam;
        pub mod system_updates;
        pub mod user_config;
    }
    pub mod runtime {
        pub mod guest;
        pub mod tawcroot;
    }
    pub mod utils {
        pub mod application_context;
        pub mod capture_permissions;
        pub mod child_fds;
        pub mod compose_overlay;
        pub mod desktop_frames;
        pub mod display_mode_request;
        pub mod frame_pacing;
        pub mod frame_rate;
        pub mod ndk;
        #[cfg(target_arch = "aarch64")]
        pub mod hibernate;
        pub mod pointer_capture;
        pub mod recovery_screen;
        pub mod thread;
        pub mod webview_handoff;
    }
}
