//! Direct Wayland sessions have no nested compositor or guest input method.
//! Deliver Android text to the focused client's text-input-v3 resource. Only
//! activation is needed from the client, never its surrounding text.

use super::State;
use crate::android::ime;
use smithay::reexports::{
    wayland_protocols::wp::text_input::zv3::server::{
        zwp_text_input_manager_v3::{self, ZwpTextInputManagerV3},
        zwp_text_input_v3::{self, ZwpTextInputV3},
    },
    wayland_server::{
        backend::ClientId, protocol::wl_surface::WlSurface, Client, DataInit, Dispatch,
        DisplayHandle, GlobalDispatch, New, Resource,
    },
};

struct Binding {
    input: ZwpTextInputV3,
    serial: u32,
    pending: Option<bool>,
}

#[derive(Default)]
pub(super) struct TextInputs {
    bindings: Vec<Binding>,
    active: Option<ZwpTextInputV3>,
}

impl TextInputs {
    fn deactivate(&mut self) {
        if self.active.take().is_some() {
            ime::set_direct_text_input_active(false);
        }
    }

    pub(super) fn focus_changed(&mut self, old: Option<&WlSurface>, new: Option<&WlSurface>) {
        self.deactivate();
        for binding in &mut self.bindings {
            binding.pending = None;
            let input = &binding.input;
            if let Some(surface) =
                old.filter(|s| s.is_alive() && input.id().same_client_as(&s.id()))
            {
                input.leave(surface);
            }
            if let Some(surface) = new.filter(|s| input.id().same_client_as(&s.id())) {
                input.enter(surface);
            }
        }
    }

    pub(super) fn commit_text(&self, text: &str) -> bool {
        let Some(input) = self.active.as_ref().filter(|input| input.is_alive()) else {
            return false;
        };
        // Terminals handle editing keys through wl_keyboard. Let the usual
        // key path deliver them, without also inserting a control character.
        if text
            .chars()
            .all(|c| matches!(c, '\u{8}' | '\r' | '\n' | '\t'))
        {
            return false;
        }
        let Some(binding) = self.bindings.iter().find(|b| &b.input == input) else {
            return false;
        };
        for part in crate::core::ime_policy::commit_chunks(text) {
            input.commit_string(Some(part.to_owned()));
            input.done(binding.serial);
        }
        true
    }
}

impl Drop for TextInputs {
    fn drop(&mut self) {
        self.deactivate();
    }
}

pub(super) fn register(display: &DisplayHandle) {
    display.create_global::<State, ZwpTextInputManagerV3, _>(1, ());
}

impl GlobalDispatch<ZwpTextInputManagerV3, ()> for State {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ZwpTextInputManagerV3>,
        (): &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<ZwpTextInputManagerV3, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwpTextInputManagerV3,
        request: zwp_text_input_manager_v3::Request,
        (): &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let zwp_text_input_manager_v3::Request::GetTextInput { id, .. } = request {
            let input = init.init(id, ());
            if let Some(surface) = state
                .keyboard_focus_surface
                .as_ref()
                .filter(|s| input.id().same_client_as(&s.id()))
            {
                input.enter(surface);
            }
            state.direct_inputs.bindings.push(Binding {
                input,
                serial: 0,
                pending: None,
            });
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        input: &ZwpTextInputV3,
        request: zwp_text_input_v3::Request,
        (): &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        use zwp_text_input_v3::Request;
        let inputs = &mut state.direct_inputs;
        let Some(binding) = inputs.bindings.iter_mut().find(|b| &b.input == input) else {
            return;
        };
        // The done serial counts every commit on this object, even across focus changes.
        if matches!(request, Request::Commit) {
            binding.serial = binding.serial.wrapping_add(1);
        }
        if !state
            .keyboard_focus_surface
            .as_ref()
            .is_some_and(|s| s.is_alive() && input.id().same_client_as(&s.id()))
        {
            return;
        }
        match request {
            Request::Enable => binding.pending = Some(true),
            Request::Disable => binding.pending = Some(false),
            Request::Commit => match binding.pending.take() {
                Some(true) => {
                    inputs.active = Some(input.clone());
                    ime::set_direct_text_input_active(true);
                }
                Some(false) if inputs.active.as_ref() == Some(input) => inputs.deactivate(),
                _ => {}
            },
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, input: &ZwpTextInputV3, (): &()) {
        let inputs = &mut state.direct_inputs;
        if inputs.active.as_ref() == Some(input) {
            inputs.deactivate();
        }
        inputs.bindings.retain(|b| &b.input != input);
    }
}
