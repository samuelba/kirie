//! Kirie's own way onto the Wayland connection of an iced window, to ask the compositor for what
//! iced cannot: drops, the clipboard and bringing a window to the front.

use iced::window::raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Proxy};

/// The Wayland display of `window`, as an address so it can cross to another thread.
pub fn display(window: &dyn iced::window::Window) -> Option<usize> {
    match window.display_handle().ok()?.as_raw() {
        RawDisplayHandle::Wayland(handle) => Some(handle.display.as_ptr().expose_provenance()),
        _ => None,
    }
}

/// A connection on `display`, an address from [`display`], with event queues of its own.
#[expect(
    unsafe_code,
    reason = "the display is reached only through a window of this app, and winit holds it"
)]
pub fn join(display: usize) -> Connection {
    let display = std::ptr::with_exposed_provenance_mut(display);
    // SAFETY: `display` is the wl_display of a window of this app, which winit keeps until the
    // app exits; wayland-client keeps a queue of its own on it.
    Connection::from_backend(unsafe { Backend::from_foreign_display(display) })
}

/// The `wl_surface` of `window` on `connection`, which must be joined to the window's display.
#[expect(
    unsafe_code,
    reason = "the surface is reached only through its window, which holds it"
)]
pub fn surface(
    window: &dyn iced::window::Window,
    connection: &Connection,
) -> Result<WlSurface, String> {
    let RawWindowHandle::Wayland(handle) = window
        .window_handle()
        .map_err(|error| error.to_string())?
        .as_raw()
    else {
        return Err("not on Wayland".to_owned());
    };
    // SAFETY: `handle.surface` is the `wl_surface` of `window`, open while this runs, and a proxy on
    // the display `connection` was joined to.
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) }
        .map_err(|error| error.to_string())?;
    WlSurface::from_id(connection, id).map_err(|error| error.to_string())
}
