//! Capturing screens through the compositor's own Wayland protocols:
//! `ext-image-copy-capture-v1` (COSMIC, newer wlroots and niri) or the older
//! `wlr-screencopy-unstable-v1` (wlroots compositors, Hyprland).

mod cosmic;
mod ext;
mod plasma;
mod shm;
mod toplevels;
mod wlr;
mod workspaces;

pub use plasma::{Plasma, windows as plasma_windows};
pub use toplevels::{Toplevels, toplevels};

use std::ops::RangeInclusive;

use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer::WlBuffer, wl_output, wl_registry, wl_shm::WlShm};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1, zxdg_output_v1};

use crate::geometry::{Frame, Output, Rect, Transform};
use crate::pixels::{PixelError, ShmFormat, View, to_rgba};
use crate::{Backend, Capture, CaptureError, Cursor};

pub(crate) const EXT_SOURCES: &str = "ext_output_image_capture_source_manager_v1";
pub(crate) const EXT_COPY: &str = "ext_image_copy_capture_manager_v1";
pub(crate) const WLR_SCREENCOPY: &str = "zwlr_screencopy_manager_v1";
pub(crate) const LAYER_SHELL: &str = "zwlr_layer_shell_v1";
/// The clipboard protocols that let a program without a window take the clipboard.
const DATA_CONTROL: [&str; 2] = [
    "ext_data_control_manager_v1",
    "zwlr_data_control_manager_v1",
];

/// What the compositor of this session offers Kirie.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Globals {
    pub ext_image_copy_capture: bool,
    pub wlr_screencopy: bool,
    pub layer_shell: bool,
    pub data_control: bool,
    pub interfaces: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct OutputState {
    wl: Option<wl_output::WlOutput>,
    name: String,
    description: String,
    transform: Transform,
    scale: i32,
    mode: Option<(i32, i32)>,
    position: (i32, i32),
    logical: Option<Rect>,
}

impl OutputState {
    fn output(&self) -> Output {
        let logical = self.logical.unwrap_or_else(|| {
            let (width, height) = self.mode.unwrap_or_default();
            let scale = self.scale.max(1);
            let (width, height) = match self.transform {
                Transform::Rotate90
                | Transform::Rotate270
                | Transform::Flipped90
                | Transform::Flipped270 => (height, width),
                _ => (width, height),
            };
            Rect::new(
                self.position.0,
                self.position.1,
                width / scale,
                height / scale,
            )
        });
        Output {
            name: self.name.clone(),
            description: self.description.clone(),
            logical,
            transform: self.transform,
        }
    }
}

/// One screen being captured: its buffer, and the result once the compositor answers.
#[derive(Debug, Default)]
pub(crate) struct Pending {
    shm_formats: Vec<u32>,
    size: Option<(u32, u32)>,
    /// The stride wlr-screencopy asks for, per shm format; other buffers pack rows tightly.
    strides: Vec<(u32, u32)>,
    constraints_done: bool,
    buffer: Option<shm::ShmBuffer>,
    y_invert: bool,
    transform: Option<Transform>,
    finished: Option<Result<(), FrameError>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    width: u32,
    height: u32,
    stride: u32,
    format: ShmFormat,
}

/// Why the compositor's copy of one screen or window cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("the compositor stopped the capture")]
    Stopped,
    #[error("the screen went away")]
    Gone,
    #[error("the buffer no longer fits")]
    BufferConstraints,
    #[error("the compositor refused")]
    Refused,
    #[error("no answer")]
    Unanswered,
    #[error("no buffer size")]
    NoSize,
    #[error("no 32-bit shm format offered")]
    NoFormat,
    #[error("no buffer")]
    NoBuffer,
    #[error("a {width}×{height} buffer is too big")]
    TooBig { width: u32, height: u32 },
    #[error(transparent)]
    Pixels(#[from] PixelError),
    #[error("cannot read the buffer: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Default)]
pub(crate) struct State {
    outputs: Vec<OutputState>,
    pending: Vec<Pending>,
    toplevels: toplevels::Listing,
    workspaces: workspaces::Listing,
    plasma: plasma::Listing,
    /// A time to give up waiting before `ANSWER_TIMEOUT`, for answers Kirie can do without.
    give_up: Option<std::time::Instant>,
}

/// Lists the globals of the session's compositor (`WAYLAND_DISPLAY`).
pub fn globals() -> Result<Globals, CaptureError> {
    let connection = Connection::connect_to_env()?;
    let (list, _queue) = registry_queue_init::<State>(&connection)?;
    Ok(describe(&list))
}

fn describe(list: &GlobalList) -> Globals {
    list.contents().with_list(|list| {
        let offers = |name: &str| list.iter().any(|global| global.interface == name);
        let mut interfaces: Vec<String> =
            list.iter().map(|global| global.interface.clone()).collect();
        interfaces.sort();
        interfaces.dedup();
        Globals {
            ext_image_copy_capture: offers(EXT_SOURCES) && offers(EXT_COPY),
            wlr_screencopy: offers(WLR_SCREENCOPY),
            layer_shell: offers(LAYER_SHELL),
            data_control: DATA_CONTROL.into_iter().any(offers),
            interfaces,
        }
    })
}

/// The protocol a capture went through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    ExtImageCopyCapture,
    WlrScreencopy,
}

/// The compositor's globals and its screens with where they sit, without capturing them.
pub fn outputs() -> Result<(Globals, Vec<Output>), CaptureError> {
    let connection = Connection::connect_to_env()?;
    let (list, mut queue) = registry_queue_init::<State>(&connection)?;
    let mut state = State::default();
    let handle = queue.handle();
    bind_outputs(&list, &handle, &mut state, &mut queue)?;
    let outputs = state.outputs.iter().map(OutputState::output).collect();
    Ok((describe(&list), outputs))
}

/// Captures every screen with the best protocol the compositor offers.
pub fn capture(cursor: Cursor) -> Result<Capture, CaptureError> {
    let connection = Connection::connect_to_env()?;
    let (list, mut queue) = registry_queue_init::<State>(&connection)?;
    let globals = describe(&list);
    let protocol = if globals.ext_image_copy_capture {
        Protocol::ExtImageCopyCapture
    } else if globals.wlr_screencopy {
        Protocol::WlrScreencopy
    } else {
        return Err(CaptureError::Unsupported);
    };
    let mut state = State::default();
    let handle = queue.handle();
    bind_outputs(&list, &handle, &mut state, &mut queue)?;
    let shm: WlShm = bind(&list, &handle, 1..=1, ())?;
    match protocol {
        Protocol::ExtImageCopyCapture => {
            ext::capture(&list, &shm, &handle, &mut state, &mut queue, cursor)?;
        }
        Protocol::WlrScreencopy => {
            wlr::capture(&list, &shm, &handle, &mut state, &mut queue, cursor)?;
        }
    }
    Ok(Capture {
        backend: Backend::Wayland(protocol),
        frames: frames(&mut state)?,
        layer_shell: globals.layer_shell,
    })
}

/// Binds the global `I`, naming it if the compositor has none in `versions`.
pub(crate) fn bind<I, U>(
    list: &GlobalList,
    handle: &QueueHandle<State>,
    versions: RangeInclusive<u32>,
    udata: U,
) -> Result<I, CaptureError>
where
    I: Proxy + 'static,
    U: Send + Sync + 'static,
    State: Dispatch<I, U>,
{
    list.bind(handle, versions, udata)
        .map_err(|source| CaptureError::Bind {
            interface: I::interface().name,
            source,
        })
}

fn bind_outputs(
    list: &GlobalList,
    handle: &QueueHandle<State>,
    state: &mut State,
    queue: &mut EventQueue<State>,
) -> Result<(), CaptureError> {
    let found = list.contents().with_list(|globals| {
        globals
            .iter()
            .filter(|global| global.interface == "wl_output")
            .map(|global| (global.name, global.version))
            .collect::<Vec<_>>()
    });
    for (index, (name, version)) in found.into_iter().enumerate() {
        let wl =
            list.registry()
                .bind::<wl_output::WlOutput, _, _>(name, version.min(4), handle, index);
        state.outputs.push(OutputState {
            wl: Some(wl),
            scale: 1,
            ..OutputState::default()
        });
    }
    if state.outputs.is_empty() {
        return Err(CaptureError::NoScreens);
    }
    if let Ok(manager) =
        list.bind::<zxdg_output_manager_v1::ZxdgOutputManagerV1, _, _>(handle, 2..=3, ())
    {
        for (index, output) in state.outputs.iter().enumerate() {
            if let Some(wl) = &output.wl {
                manager.get_xdg_output(wl, handle, index);
            }
        }
    }
    queue.roundtrip(state)?;
    queue.roundtrip(state)?;
    Ok(())
}

/// How long a compositor may take to answer a capture.
const ANSWER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Waits until the compositor has answered every pending capture, or gives up after
/// `ANSWER_TIMEOUT` so a compositor that never answers cannot hang Kirie.
fn wait(
    state: &mut State,
    queue: &mut EventQueue<State>,
    done: impl Fn(&Pending) -> bool,
) -> Result<(), CaptureError> {
    wait_until(state, queue, |state| state.pending.iter().all(&done))
}

/// Dispatches until `done` holds, or fails after `ANSWER_TIMEOUT`.
fn wait_until(
    state: &mut State,
    queue: &mut EventQueue<State>,
    done: impl Fn(&State) -> bool,
) -> Result<(), CaptureError> {
    let deadline = std::time::Instant::now() + ANSWER_TIMEOUT;
    let deadline = state
        .give_up
        .map_or(deadline, |give_up| give_up.min(deadline));
    loop {
        queue.dispatch_pending(state)?;
        if done(state) {
            return Ok(());
        }
        queue.flush()?;
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err(CaptureError::Timeout);
        }
        let timeout = rustix::event::Timespec {
            tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(left.subsec_nanos()),
        };
        let fd = guard.connection_fd();
        let mut fds = [rustix::event::PollFd::new(
            &fd,
            rustix::event::PollFlags::IN | rustix::event::PollFlags::ERR,
        )];
        let ready = rustix::event::poll(&mut fds, Some(&timeout))
            .map_err(|error| CaptureError::Io(error.into()))?;
        if ready > 0 {
            guard.read()?;
        }
    }
}

fn frames(state: &mut State) -> Result<Vec<Frame>, CaptureError> {
    let pending = std::mem::take(&mut state.pending);
    state
        .outputs
        .iter()
        .zip(pending)
        .map(|(output, pending)| {
            let transform = pending.transform.unwrap_or(output.transform);
            let image = pending.image().map_err(|reason| CaptureError::Frame {
                output: output.name.clone(),
                reason,
            })?;
            Ok(Frame {
                output: output.output(),
                image: transform.apply(image),
            })
        })
        .collect()
}

impl Pending {
    /// Whether the compositor copied into the buffer.
    fn copied(&self) -> bool {
        matches!(self.finished, Some(Ok(())))
    }

    /// Makes the buffer the compositor described, unless it already answered. A buffer that
    /// cannot be made ends this capture with the reason.
    fn allocate(&mut self, shm: &WlShm, handle: &QueueHandle<State>) -> Option<&WlBuffer> {
        if self.finished.is_some() {
            return None;
        }
        match self.new_buffer(shm, handle) {
            Ok(buffer) => Some(&self.buffer.insert(buffer).buffer),
            Err(reason) => {
                self.finished = Some(Err(reason));
                None
            }
        }
    }

    fn new_buffer(
        &self,
        shm: &WlShm,
        handle: &QueueHandle<State>,
    ) -> Result<shm::ShmBuffer, FrameError> {
        let Layout {
            width,
            height,
            stride,
            format,
        } = self.layout()?;
        shm::ShmBuffer::new(shm, handle, width, height, stride, format)
    }

    /// The buffer to make: the size the compositor named, the best format it offered, and the
    /// stride it asked for, else rows packed tightly.
    fn layout(&self) -> Result<Layout, FrameError> {
        let (width, height) = self.size.ok_or(FrameError::NoSize)?;
        let format =
            ShmFormat::pick(self.shm_formats.iter().copied()).ok_or(FrameError::NoFormat)?;
        let asked = self
            .strides
            .iter()
            .find(|(offered, _)| *offered == format.to_wayland());
        let stride = match asked {
            Some(&(_, stride)) => stride,
            None => width
                .checked_mul(4)
                .ok_or(FrameError::TooBig { width, height })?,
        };
        Ok(Layout {
            width,
            height,
            stride,
            format,
        })
    }

    /// The copied pixels, as the compositor laid them out in the buffer.
    fn image(self) -> Result<image::RgbaImage, FrameError> {
        let y_invert = self.y_invert;
        self.read(|buffer, bytes| {
            Ok(to_rgba(
                buffer.format,
                buffer.width,
                buffer.height,
                buffer.stride,
                bytes,
                y_invert,
            )?)
        })
    }

    /// Looks at the copied pixels in place, for when only a few of them matter.
    fn view<T>(self, look: impl FnOnce(&View) -> T) -> Result<T, FrameError> {
        let y_invert = self.y_invert;
        self.read(|buffer, bytes| {
            let view = View::new(
                buffer.format,
                buffer.width,
                buffer.height,
                buffer.stride,
                bytes,
                y_invert,
            )?;
            Ok(look(&view))
        })
    }

    fn read<T>(
        self,
        convert: impl FnOnce(&shm::ShmBuffer, &[u8]) -> Result<T, FrameError>,
    ) -> Result<T, FrameError> {
        self.finished.ok_or(FrameError::Unanswered)??;
        let buffer = self.buffer.ok_or(FrameError::NoBuffer)?;
        let bytes = buffer.read()?;
        convert(&buffer, &bytes)
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, usize> for State {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.get_mut(*index) else {
            return;
        };
        match event {
            wl_output::Event::Geometry {
                x, y, transform, ..
            } => {
                output.position = (x, y);
                if let WEnum::Value(transform) = transform {
                    output.transform = Transform::from_wayland(transform.into());
                }
            }
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                ..
            } if flags.contains(wl_output::Mode::Current) => output.mode = Some((width, height)),
            wl_output::Event::Scale { factor } => output.scale = factor,
            wl_output::Event::Name { name } => output.name = name,
            wl_output::Event::Description { description } => output.description = description,
            _ => {}
        }
    }
}

impl Dispatch<zxdg_output_v1::ZxdgOutputV1, usize> for State {
    fn event(
        state: &mut Self,
        _: &zxdg_output_v1::ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.get_mut(*index) else {
            return;
        };
        let logical = output.logical.get_or_insert_with(Rect::default);
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => (logical.x, logical.y) = (x, y),
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                (logical.width, logical.height) = (width, height);
            }
            zxdg_output_v1::Event::Name { name } if output.name.is_empty() => output.name = name,
            _ => {}
        }
    }
}

delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore wayland_client::protocol::wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wayland_client::protocol::wl_buffer::WlBuffer);
delegate_noop!(State: zxdg_output_manager_v1::ZxdgOutputManagerV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outputs_without_xdg_output_use_mode_and_scale() {
        let output = OutputState {
            name: "DP-1".into(),
            scale: 2,
            mode: Some((3840, 2160)),
            position: (1920, 0),
            ..OutputState::default()
        };
        assert_eq!(output.output().logical, Rect::new(1920, 0, 1920, 1080));
        let rotated = OutputState {
            transform: Transform::Rotate90,
            mode: Some((1920, 1080)),
            scale: 1,
            ..OutputState::default()
        };
        assert_eq!(rotated.output().logical, Rect::new(0, 0, 1080, 1920));
    }

    #[test]
    fn buffers_use_the_asked_stride_else_packed_rows() {
        let xrgb = ShmFormat::Xrgb8888.to_wayland();
        let mut pending = Pending {
            size: Some((640, 480)),
            shm_formats: vec![xrgb],
            ..Pending::default()
        };
        assert_eq!(pending.layout().unwrap().stride, 2560);
        pending.strides.push((xrgb, 2816));
        assert_eq!(
            pending.layout().unwrap(),
            Layout {
                width: 640,
                height: 480,
                stride: 2816,
                format: ShmFormat::Xrgb8888,
            }
        );
        pending.shm_formats.clear();
        assert!(matches!(pending.layout(), Err(FrameError::NoFormat)));
        assert!(matches!(
            Pending::default().layout(),
            Err(FrameError::NoSize)
        ));
    }

    #[test]
    fn a_frame_keeps_why_it_failed() {
        let refused = Pending {
            finished: Some(Err(FrameError::Refused)),
            ..Pending::default()
        };
        assert!(matches!(refused.image(), Err(FrameError::Refused)));
        assert!(matches!(
            Pending::default().image(),
            Err(FrameError::Unanswered)
        ));
    }

    #[test]
    fn xdg_output_geometry_wins() {
        let output = OutputState {
            scale: 2,
            mode: Some((3840, 2160)),
            logical: Some(Rect::new(0, 0, 2560, 1440)),
            ..OutputState::default()
        };
        assert_eq!(output.output().logical, Rect::new(0, 0, 2560, 1440));
    }
}
