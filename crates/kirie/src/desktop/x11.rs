//! Reading the clipboard through Xwayland.
//!
//! GNOME sends the clipboard to a Wayland client only as it gets the keyboard, and a data device
//! the client makes while it has none takes the place of the one it made before. iced's
//! clipboard makes one for every window, so the editor's own is left out until its window loses
//! the keyboard and gets it back. X11 has no such rule and GNOME mirrors the clipboard there, so
//! what the window missed is read here.

use std::time::{Duration, Instant};

use anyhow::{bail, ensure};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, Property, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

/// A clipboard owner quiet for this long has stopped sending.
const STALL: Duration = Duration::from_secs(5);

/// What is on the clipboard as the first of `kinds` it is offered as, with that kind; `None`
/// when it holds none of them. At most `max` bytes are read.
pub fn paste(kinds: &[&str], max: u64) -> anyhow::Result<Option<(String, Vec<u8>)>> {
    read("CLIPBOARD", kinds, max)
}

/// Like [`paste`], of the selection named `selection`.
fn read(selection: &str, kinds: &[&str], max: u64) -> anyhow::Result<Option<(String, Vec<u8>)>> {
    let reader = Reader::connect(selection)?;
    let targets = reader.atom("TARGETS")?;
    let Some(offered) = reader.convert(targets, max)? else {
        return Ok(None);
    };
    let offered = atoms(&offered);
    for kind in kinds {
        let atom = reader.atom(kind)?;
        if offered.contains(&atom) {
            let read = reader.convert(atom, max)?;
            return Ok(read.map(|bytes| ((*kind).to_owned(), bytes)));
        }
    }
    Ok(None)
}

/// The atoms in the value of a `TARGETS` property.
fn atoms(value: &[u8]) -> Vec<Atom> {
    let (atoms, _) = value.as_chunks::<4>();
    atoms
        .iter()
        .map(|atom| Atom::from_ne_bytes(*atom))
        .collect()
}

/// An unmapped window that asks for a selection.
struct Reader {
    connection: RustConnection,
    window: Window,
    selection: Atom,
    /// Where the clipboard's owner stores what is asked for.
    property: Atom,
    incr: Atom,
}

impl Reader {
    fn connect(selection: &str) -> anyhow::Result<Self> {
        let (connection, screen) = x11rb::connect(None)?;
        let root = connection.setup().roots[screen].root;
        let window = connection.generate_id()?;
        connection.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        let atom = |name: &str| -> anyhow::Result<Atom> {
            Ok(connection
                .intern_atom(false, name.as_bytes())?
                .reply()?
                .atom)
        };
        let (selection, property, incr) = (atom(selection)?, atom("KIRIE_PASTE")?, atom("INCR")?);
        Ok(Self {
            connection,
            window,
            selection,
            property,
            incr,
        })
    }

    fn atom(&self, name: &str) -> anyhow::Result<Atom> {
        Ok(self
            .connection
            .intern_atom(false, name.as_bytes())?
            .reply()?
            .atom)
    }

    /// The selection as `target`; `None` when its owner has it not.
    fn convert(&self, target: Atom, max: u64) -> anyhow::Result<Option<Vec<u8>>> {
        self.connection.convert_selection(
            self.window,
            self.selection,
            target,
            self.property,
            x11rb::CURRENT_TIME,
        )?;
        let stored = self.wait(|event| match event {
            Event::SelectionNotify(notify) if notify.requestor == self.window => {
                Some(notify.property != x11rb::NONE)
            }
            _ => None,
        })?;
        if !stored {
            return Ok(None);
        }
        let (kind, mut bytes) = self.take()?;
        if kind == self.incr {
            // Sent in pieces, each once the one before is taken; an empty one ends it.
            bytes.clear();
            loop {
                self.wait(|event| match event {
                    Event::PropertyNotify(notify)
                        if notify.window == self.window
                            && notify.atom == self.property
                            && notify.state == Property::NEW_VALUE =>
                    {
                        Some(())
                    }
                    _ => None,
                })?;
                let (_, piece) = self.take()?;
                if piece.is_empty() {
                    break;
                }
                bytes.extend_from_slice(&piece);
                ensure!(bytes.len() as u64 <= max, "the clipboard holds too much");
            }
        }
        ensure!(bytes.len() as u64 <= max, "the clipboard holds too much");
        Ok(Some(bytes))
    }

    /// Reads the property and deletes it, with its type.
    fn take(&self) -> anyhow::Result<(Atom, Vec<u8>)> {
        let reply = self
            .connection
            .get_property(true, self.window, self.property, AtomEnum::ANY, 0, u32::MAX)?
            .reply()?;
        Ok((reply.type_, reply.value))
    }

    /// The first event `wanted` picks.
    fn wait<T>(&self, wanted: impl Fn(&Event) -> Option<T>) -> anyhow::Result<T> {
        self.connection.flush()?;
        let deadline = Instant::now() + STALL;
        loop {
            while let Some(event) = self.connection.poll_for_event()? {
                if let Some(found) = wanted(&event) {
                    return Ok(found);
                }
            }
            if Instant::now() > deadline {
                bail!("the clipboard's owner stopped sending");
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_read_as_atoms() {
        let value: Vec<u8> = [7_u32, 300, 70_000]
            .iter()
            .flat_map(|atom| atom.to_ne_bytes())
            .collect();
        assert_eq!(atoms(&value), [7, 300, 70_000]);
        assert!(atoms(&[]).is_empty());
        assert_eq!(atoms(&value[..6]), [7]);
    }

    /// Reads whatever picture the session's clipboard holds; run by hand.
    #[test]
    #[ignore = "needs a session with a picture on the clipboard"]
    fn the_session_clipboard_is_read() {
        let (kind, bytes) = paste(&["image/png"], u64::MAX).unwrap().unwrap();
        let picture = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).unwrap();
        eprintln!(
            "{kind}: {} bytes, {}x{}",
            bytes.len(),
            picture.width(),
            picture.height()
        );
    }
}
