//! The keymap of Portal's own Wayland seat.
//!
//! It ships inside Portal instead of being compiled from the keyboard data of
//! the open workspace. Those files belong to the distribution: an update
//! replaces them, an interrupted update can leave them missing, and Arch links
//! them with a path that only resolves inside the guest. Portal has to start
//! whatever state they are in. Desktops pick their own layout.

/// evdev rules, pc105 model, US layout, as `xkbcli compile-keymap` prints it.
pub const US: &str = include_str!("../../assets/portal-keymap.xkb");
