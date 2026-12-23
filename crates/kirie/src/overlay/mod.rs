//! The on-screen mode: every screen frozen on a surface of its own, where the user picks a
//! region, marks it up, and copies or saves it.

mod canvas;
mod region;
mod toolbar;
mod view;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use iced::widget::image;
use iced::{Event, Point, Rectangle, Size, Subscription, Task, Vector, event, keyboard, window};
use iced_layershell::actions::{LayerShellCustomAction, LayerShellCustomActionWithId};
use iced_layershell::reexport::{
    Anchor, KeyboardInteractivity, Layer, NewLayerShellSettings, OutputOption,
};
use kirie_annotate::{Document, Kind, Op, StyleId, Tool, Typesetter};
use kirie_capture::{Frame, geometry};
use kirie_ui::Palette;

use crate::annotate::annotator::{Annotator, Change, Effect};
use crate::annotate::drawing::Drawing;
use crate::annotate::picker;
use crate::annotate::selection::Hit;
use crate::annotate::swatches::Swatches;

pub const NAMESPACE: &str = "kirie-overlay";
/// How close to a handle a press grabs it, in logical pixels.
const HANDLE_REACH: f32 = 8.0;
/// How close to a mark the select tool picks it, in logical pixels.
const MARK_REACH: f64 = 6.0;
/// How long the flash that tells the screen was taken takes to fade.
const FLASH: std::time::Duration = std::time::Duration::from_millis(200);
/// How bright the flash starts, as the opacity of white over the screens.
const FLASH_START: f32 = 0.35;

/// One frozen screen.
#[derive(Debug)]
struct Screen {
    handle: image::Handle,
    area: Rectangle,
    scale: f64,
}

#[derive(Debug, Clone, Copy)]
pub enum Pointer {
    Pressed(Point),
    Moved(Point),
    Released(Point),
}

/// What to do with the finished picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Copy,
    Save,
    /// Closes the overlay and asks where to save, and as what.
    SaveAs,
    /// Hands the selection and its marks to the editor.
    Edit,
}

#[derive(Debug, Clone)]
pub enum Message {
    Pointer(Pointer),
    Modifiers(keyboard::Modifiers),
    PickTool(Option<Tool>),
    /// An edit the editor offers too.
    Annotate(Change),
    Escape,
    Finish(Action),
    /// Enter: the action the overlay was opened for.
    Accept,
    Region(region::Event),
    /// Shows or hides the magnifier while a region is picked, for this and later screenshots.
    ToggleMagnifier,
    Finished(Result<Outcome, String>),
    Resized(window::Id, Size),
    Toolbar(toolbar::Event),
    Layer(LayerShellCustomActionWithId),
    /// Time passes while the flash fades.
    Flash(std::time::Instant),
    /// The window's data device, for the clipboard.
    Dropped(crate::desktop::drops::Dropped),
}

/// The flash over the screens as the overlay opens, like a camera's.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Flash {
    /// When it started fading: at the first tick after the surfaces showed.
    since: Option<std::time::Instant>,
    /// The opacity of the white over the screens.
    level: f32,
}

impl Flash {
    fn new() -> Self {
        Self {
            since: None,
            level: FLASH_START,
        }
    }

    /// The flash at `now`, or `None` once it has faded.
    fn at(self, now: std::time::Instant) -> Option<Self> {
        let since = self.since.unwrap_or(now);
        let done = now.saturating_duration_since(since).as_secs_f32() / FLASH.as_secs_f32();
        (done < 1.0).then(|| Self {
            since: Some(since),
            level: FLASH_START * (1.0 - done).powi(2),
        })
    }
}

/// How the overlay's surfaces are made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    /// A layer-shell surface on every screen, above everything.
    Layer,
    /// One fullscreen window, for desktops without layer-shell (GNOME without Kirie's
    /// extension).
    Window,
    /// A window per screen, titled so Kirie's GNOME Shell extension puts each on its screen
    /// and above everything.
    Shell,
}

impl TryInto<LayerShellCustomActionWithId> for Message {
    type Error = Self;

    fn try_into(self) -> Result<LayerShellCustomActionWithId, Self> {
        match self {
            Self::Layer(action) => Ok(action),
            message => Err(message),
        }
    }
}

/// How the overlay ended.
#[derive(Debug, Clone, Default)]
pub enum Outcome {
    #[default]
    Canceled,
    /// The picture was saved here, and put on the clipboard too if `copied`.
    Saved {
        path: PathBuf,
        copied: bool,
    },
    /// The picture and its marks, to save where the user picks once the overlay is gone.
    SaveAs(Box<kirie_annotate::project::Project>),
    Copied,
    /// A project for the editor to open.
    Edit(PathBuf),
    Failed(String),
}

pub struct Overlay {
    /// The windows on screen, topmost first, with their titles.
    windows: Vec<(Rectangle, String)>,
    captures: Vec<Frame>,
    screens: Vec<Screen>,
    surfaces: HashMap<window::Id, usize>,
    desktop: Rectangle,
    region: region::Region,
    pointer: Option<Point>,
    palette: Palette,
    tool: Option<Tool>,
    annotator: Annotator,
    /// The tool the current pointer gesture draws with, if it draws at all.
    drawing: Option<Tool>,
    toolbar: toolbar::Drag,
    busy: bool,
    /// What Enter does.
    primary: Action,
    host: Host,
    /// The flash as the overlay opens, while it fades.
    flash: Option<Flash>,
    /// The magnifier shows while a region is picked.
    magnifier: bool,
    typesetter: RefCell<Typesetter>,
    patches: RefCell<HashMap<crate::annotate::paint::PatchKey, image::Handle>>,
    pictures: RefCell<HashMap<u64, image::Handle>>,
    outcome: Arc<Mutex<Outcome>>,
    /// Offers the picture on the clipboard where no other program may, as on GNOME.
    device: Option<crate::desktop::drops::Device>,
}

impl std::fmt::Debug for Overlay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Overlay")
            .field("screens", &self.screens.len())
            .field("tool", &self.tool)
            .finish_non_exhaustive()
    }
}

fn area(rect: geometry::Rect) -> Rectangle {
    #[allow(clippy::cast_precision_loss)]
    Rectangle::new(
        Point::new(rect.x as f32, rect.y as f32),
        Size::new(rect.width as f32, rect.height as f32),
    )
}

/// The capture under `at`, a point on the desktop, and the pixel of its image there.
fn pixel_at(captures: &[Frame], at: Point) -> Option<(&Frame, i64, i64)> {
    let capture = captures
        .iter()
        .find(|capture| area(capture.output.logical).contains(at))?;
    let logical = capture.output.logical;
    let scale = capture.scale();
    #[allow(clippy::cast_possible_truncation)]
    let pixel = |at: f32, from: i32| ((f64::from(at) - f64::from(from)) * scale).floor() as i64;
    Some((capture, pixel(at.x, logical.x), pixel(at.y, logical.y)))
}

#[allow(clippy::cast_possible_truncation)]
fn whole(area: Rectangle) -> geometry::Rect {
    let (x, y) = (area.x.round() as i32, area.y.round() as i32);
    geometry::Rect::new(
        x,
        y,
        (area.x + area.width).round() as i32 - x,
        (area.y + area.height).round() as i32 - y,
    )
}

/// The frozen screens, ready to show.
fn screens(frames: &[Frame]) -> Vec<Screen> {
    frames
        .iter()
        .map(|frame| Screen {
            handle: image::Handle::from_rgba(
                frame.image.width(),
                frame.image.height(),
                frame.image.as_raw().clone(),
            ),
            area: area(frame.output.logical),
            scale: frame.scale(),
        })
        .collect()
}

/// The topmost of `windows` under `at`.
fn window_at(windows: &[(Rectangle, String)], at: Point) -> Option<Rectangle> {
    windows
        .iter()
        .find(|(area, _)| area.contains(at))
        .map(|(area, _)| *area)
}

fn to_kurbo(point: Point) -> kurbo::Point {
    kurbo::Point::new(f64::from(point.x), f64::from(point.y))
}

impl Overlay {
    pub fn boot(
        frames: Vec<Frame>,
        windows: Vec<kirie_capture::windows::Window>,
        primary: Action,
        host: Host,
        outcome: Arc<Mutex<Outcome>>,
    ) -> (Self, Task<Message>) {
        let screens = screens(&frames);
        let desktop = screens
            .iter()
            .map(|screen| screen.area)
            .reduce(|all, area| all.union(&area))
            .unwrap_or_default();
        let mut surfaces = HashMap::new();
        let open: Vec<Task<Message>> = match host {
            Host::Layer => frames
                .iter()
                .enumerate()
                .map(|(index, frame)| {
                    let id = window::Id::unique();
                    surfaces.insert(id, index);
                    Task::done(Message::Layer(LayerShellCustomActionWithId::new(
                        None,
                        LayerShellCustomAction::NewLayerShell {
                            settings: surface_settings(&frame.output.name),
                            id,
                        },
                    )))
                })
                .collect(),
            // Without layer-shell the compositor puts the window on a screen of its choosing;
            // which one it is shows once the window has its size.
            Host::Window => {
                let (id, open) = window::open(window_settings());
                surfaces.insert(id, 0);
                vec![open.then(clipboard_device)]
            }
            Host::Shell => (0..frames.len())
                .map(|index| {
                    let (id, open) = window::open(window_settings());
                    surfaces.insert(id, index);
                    open.discard()
                })
                .collect(),
        };
        let drawing = Drawing::load();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let document = drawing.styled(Document::new(
            (desktop.x + desktop.width).max(1.0) as u32,
            (desktop.y + desktop.height).max(1.0) as u32,
            1.0,
        ));
        let windows = windows
            .into_iter()
            .map(|window| (area(window.rect), window.title))
            .collect();
        let swatches = Swatches::load();
        let paint = drawing.paint_for(None, &swatches);
        let overlay = Self {
            windows,
            captures: frames,
            screens,
            surfaces,
            desktop,
            region: region::Region::recalled(desktop),
            pointer: None,
            palette: Palette::DARK,
            tool: None,
            annotator: Annotator::new(document, paint, swatches),
            drawing: None,
            toolbar: toolbar::Drag::default(),
            busy: false,
            primary,
            host,
            flash: Some(Flash::new()),
            magnifier: crate::storage::settings::Settings::load().magnifier,
            typesetter: RefCell::new(Typesetter::new()),
            patches: RefCell::new(HashMap::new()),
            pictures: RefCell::new(HashMap::new()),
            outcome,
            device: None,
        };
        let overlay = if std::env::var_os("KIRIE_OVERLAY_DEMO").is_some() {
            overlay.with_demo()
        } else {
            overlay
        };
        (overlay, Task::batch(open))
    }

    /// Whether the overlay is one window on one of several screens: without layer-shell a
    /// window cannot pick its screen, so the others cannot be shown.
    fn covers_one_of_many(&self) -> bool {
        self.host == Host::Window && self.screens.len() > 1
    }

    /// A selection with a few marks, for screenshots of the overlay and the smoke test.
    fn with_demo(mut self) -> Self {
        // A screenshot of the overlay shows it as it stays, not as it opens.
        self.flash = None;
        let Some(screen) = self.screens.first() else {
            return self;
        };
        let area = screen.area;
        let selected = Rectangle::new(
            Point::new(area.x + area.width * 0.2, area.y + area.height * 0.15),
            Size::new(area.width * 0.6, area.height * 0.5),
        );
        self.region = region::Region::of(selected);
        self.tool = Some(Tool::Select);
        let point = |x: f32, y: f32| {
            kurbo::Point::new(
                f64::from(selected.x + selected.width * x),
                f64::from(selected.y + selected.height * y),
            )
        };
        for kind in [
            Kind::Rectangle {
                rect: kurbo::Rect::from_points(point(0.08, 0.15), point(0.45, 0.55)),
            },
            Kind::Arrow {
                from: point(0.8, 0.85),
                to: point(0.5, 0.5),
            },
            Kind::Counter {
                at: point(0.1, 0.15),
                number: 1,
            },
            Kind::Text {
                at: point(0.55, 0.15),
                text: "Kirie".into(),
            },
        ] {
            self.annotator.history.apply(Op::Add {
                kind,
                paint: self.annotator.paint,
            });
        }
        let first = self.document().shapes().next().cloned();
        if let Some(first) = first {
            self.annotator.history.apply(Op::Reshape {
                id: first.id,
                kind: first.kind,
                rotation: -0.12,
            });
            self.annotator.picked = vec![first.id];
        }
        self
    }

    fn document(&self) -> &Document {
        self.annotator.history.current()
    }

    fn style(&self) -> StyleId {
        self.document().style
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Pointer(pointer) if self.toolbar.dragging() => {
                if let Pointer::Released(_) = pointer {
                    self.drag_toolbar(toolbar::Event::Dropped);
                }
                Task::none()
            }
            Message::Pointer(pointer) => self.pointer(pointer),
            Message::Toolbar(event) => {
                self.drag_toolbar(event);
                Task::none()
            }
            Message::Modifiers(modifiers) => {
                self.annotator.modifiers = modifiers;
                Task::none()
            }
            Message::PickTool(tool) => {
                self.annotator.pick_tool(tool);
                self.tool = tool;
                Task::none()
            }
            Message::Annotate(change) => {
                let effect = self.annotator.update(change);
                self.annotated(effect)
            }
            Message::Escape => self.escape(),
            Message::Region(event) => {
                self.region_event(event);
                Task::none()
            }
            Message::ToggleMagnifier => self.toggle_magnifier(),
            Message::Finish(action) => self.finish(action),
            Message::Accept => self.finish(self.primary),
            Message::Finished(Ok(outcome)) => self.close(outcome),
            Message::Finished(Err(error)) => self.close(Outcome::Failed(error)),
            Message::Resized(id, size) => {
                self.place(id, size);
                Task::none()
            }
            Message::Flash(now) => {
                self.flash = self.flash.and_then(|flash| flash.at(now));
                Task::none()
            }
            Message::Dropped(crate::desktop::drops::Dropped::Ready(device)) => {
                self.device = Some(device);
                Task::none()
            }
            Message::Layer(_) | Message::Dropped(_) => Task::none(),
        }
    }

    /// Moving the toolbar by its grip.
    fn drag_toolbar(&mut self, event: toolbar::Event) {
        match event {
            toolbar::Event::Hover(at) => self.toolbar.hover(at),
            toolbar::Event::Grab => {
                let placed = self.toolbar_place().map(|(at, _)| at);
                self.toolbar.grab(placed);
            }
            toolbar::Event::Moved(id, at) => {
                let surface = self
                    .surfaces
                    .get(&id)
                    .and_then(|&index| self.screens.get(index))
                    .map(|screen| screen.area);
                if let Some(surface) = surface {
                    self.toolbar
                        .follow(Point::new(at.x + surface.x, at.y + surface.y));
                }
            }
            toolbar::Event::Dropped => {
                let placed = self.toolbar_place().map(|(at, _)| at);
                self.toolbar.release(placed);
            }
        }
    }

    /// Picking the region by keys and buttons.
    fn region_event(&mut self, event: region::Event) {
        match event {
            region::Event::Nudge(by) => self.region.nudge(by, self.desktop),
            region::Event::SelectAll => self.region.select(self.desktop),
            region::Event::SelectScreen(index) => {
                if let Some(screen) = self.screens.get(index) {
                    self.region.select(screen.area);
                }
            }
            region::Event::Clear => self.clear_region(),
            region::Event::ToggleRemember => self.region.toggle_remember(),
        }
    }

    /// Back to picking a region on the same screenshot. The marks stay, as they do when a drag
    /// outside the selection draws a new one.
    fn clear_region(&mut self) {
        if self.busy || self.toolbar.dragging() || self.region.rect().is_none() {
            return;
        }
        // The picker hides with the toolbar, and while it is open the overlay's keys are off.
        self.annotator.picker = None;
        self.annotator.pick_tool(None);
        self.tool = None;
        self.drawing = None;
        self.region.clear();
    }

    /// Keeps the choice for later screenshots, on top of whatever else was set meanwhile.
    fn toggle_magnifier(&mut self) -> Task<Message> {
        self.magnifier = !self.magnifier;
        let settings = crate::storage::settings::Settings {
            magnifier: self.magnifier,
            ..crate::storage::settings::Settings::load()
        };
        if let Err(error) = settings.save() {
            tracing::warn!(%error, "magnifier choice not kept");
        }
        Task::none()
    }

    /// Shows the screen a fullscreen window landed on: the one with the window's size.
    fn place(&mut self, id: window::Id, size: Size) {
        let Some((index, area)) = self
            .screens
            .iter()
            .map(|screen| screen.area)
            .enumerate()
            .find(|(_, area)| {
                (area.width - size.width).abs() < 1.0 && (area.height - size.height).abs() < 1.0
            })
        else {
            return;
        };
        if self.surfaces.len() > 1 {
            return;
        }
        if let Some(shown) = self.surfaces.get_mut(&id)
            && *shown != index
        {
            *shown = index;
            if self.surfaces.len() == 1 {
                self.desktop = area;
                // A remembered region on another screen stays remembered for when it fits.
                self.region = region::Region::recalled(self.desktop);
            }
        }
    }

    fn escape(&mut self) -> Task<Message> {
        if self.toolbar.dragging() {
            self.drag_toolbar(toolbar::Event::Dropped);
            return Task::none();
        }
        // A save or copy on its way finishes first; leaving now would drop it half done.
        if self.busy {
            return Task::none();
        }
        if self.annotator.sampling() {
            let effect = self.annotator.edit_color(picker::Event::Eyedropper);
            return self.annotated(effect);
        }
        if let Some(effect) = self.annotator.put_down() {
            return self.annotated(effect);
        }
        if self.tool.take().is_some() {
            return Task::none();
        }
        self.close(Outcome::Canceled)
    }

    fn pointer(&mut self, pointer: Pointer) -> Task<Message> {
        let at = match pointer {
            Pointer::Pressed(at) | Pointer::Moved(at) | Pointer::Released(at) => at,
        };
        self.pointer = Some(at);
        if self.annotator.sampling() {
            if let Pointer::Pressed(at) = pointer {
                self.sample(at);
            }
            return Task::none();
        }
        // A gesture stays with what its press started, whatever happens on the way.
        if let Pointer::Pressed(at) = pointer {
            let inside = self.region.hit(at, HANDLE_REACH) == Some(Hit::Inside)
                || self.on_grip(to_kurbo(at));
            self.drawing = match self.tool {
                Some(tool) if inside => Some(tool),
                _ => None,
            };
        }
        let task = if let Some(tool) = self.drawing {
            self.annotate(tool, pointer)
        } else {
            self.select(pointer);
            Task::none()
        };
        if let Pointer::Released(_) = pointer {
            self.drawing = None;
        }
        task
    }

    /// Hands the picker the frozen screens' color at `at`.
    fn sample(&mut self, at: Point) {
        let Some((capture, column, row)) = pixel_at(&self.captures, at) else {
            return;
        };
        let Some(&::image::Rgba([r, g, b, _])) = u32::try_from(column)
            .ok()
            .zip(u32::try_from(row).ok())
            .and_then(|(column, row)| capture.image.get_pixel_checked(column, row))
        else {
            return;
        };
        let effect = self
            .annotator
            .edit_color(picker::Event::Sampled(kirie_annotate::Rgba::rgb(r, g, b)));
        let _ = self.annotated(effect);
    }

    /// Whether `at` is on a grip of the lone picked mark.
    fn on_grip(&self, at: kurbo::Point) -> bool {
        let [id] = self.annotator.picked[..] else {
            return false;
        };
        self.tool == Some(Tool::Select)
            && self.document().shape(id).is_some_and(|shape| {
                kirie_annotate::edit::grip_at(shape, at, MARK_REACH, 1.0).is_some()
            })
    }

    /// Picks the region; a click takes the window under it, else its screen.
    fn select(&mut self, pointer: Pointer) {
        let (windows, screens, desktop) = (&self.windows, &self.screens, self.desktop);
        self.region.follow(pointer, HANDLE_REACH, desktop, |at| {
            window_at(windows, at)
                .and_then(|window| window.intersection(&desktop))
                .or_else(|| {
                    screens
                        .iter()
                        .find(|screen| screen.area.contains(at))
                        .map(|screen| screen.area)
                })
        });
    }

    fn annotate(&mut self, tool: Tool, pointer: Pointer) -> Task<Message> {
        let effect = match pointer {
            Pointer::Pressed(at) => self.annotator.press(tool, to_kurbo(at), at, MARK_REACH),
            Pointer::Moved(at) => {
                self.annotator.drag(to_kurbo(at));
                return Task::none();
            }
            Pointer::Released(at) => self.annotator.release(to_kurbo(at)),
        };
        self.annotated(effect)
    }

    /// Acts on what an edit did: the text box takes the keyboard, the drawing options are kept
    /// for the next time, and colors that could not be kept are logged.
    fn annotated(&mut self, effect: Effect) -> Task<Message> {
        if effect.settled {
            Drawing::load()
                .with_marks(self.annotator.paint, self.document())
                .save();
        }
        if let Some(error) = effect.error {
            tracing::warn!(%error, "colors not saved");
        }
        if effect.focus {
            iced::widget::operation::focus(view::TEXT_INPUT)
        } else {
            Task::none()
        }
    }

    /// The selection's pixels at the highest scale of the screens it covers, and the marks
    /// moved onto them.
    fn project(&self) -> Result<kirie_annotate::project::Project, String> {
        let region = self.region.rect().ok_or("nothing is selected")?;
        let region = whole(region);
        let image = geometry::crop(&self.captures, region).ok_or("the selection is empty")?;
        let scale = f64::from(image.width()) / f64::from(region.width.max(1));
        let transform = kurbo::Affine::translate((-f64::from(region.x), -f64::from(region.y)))
            .then_scale(scale);
        let document = self
            .document()
            .transformed(transform, image.width(), image.height(), scale);
        Ok(kirie_annotate::project::Project { image, document })
    }

    /// The selection with every mark drawn on it.
    fn picture(&self) -> Result<::image::RgbaImage, String> {
        let project = self.project()?;
        kirie_annotate::render::render(
            &project.document,
            &project.image,
            &mut self.typesetter.borrow_mut(),
        )
        .map_err(|error| error.to_string())
    }

    fn finish(&mut self, action: Action) -> Task<Message> {
        self.annotator.commit_text();
        if self.busy || self.region.rect().is_none() {
            return Task::none();
        }
        self.busy = true;
        if action == Action::Edit {
            let handed = self
                .project()
                .and_then(|project| crate::storage::save::save_handoff(&project));
            return match handed {
                Ok(path) => self.close(Outcome::Edit(path)),
                Err(error) => self.close(Outcome::Failed(error)),
            };
        }
        // The file dialog would open under the overlay, so it waits for the overlay to close.
        if action == Action::SaveAs {
            return match self.project() {
                Ok(project) => self.close(Outcome::SaveAs(Box::new(project))),
                Err(error) => self.close(Outcome::Failed(error)),
            };
        }
        let picture = match self.picture() {
            Ok(picture) => picture,
            Err(error) => return self.close(Outcome::Failed(error)),
        };
        match action {
            Action::Save => Task::perform(
                crate::storage::save::save_and_copy(picture, self.device.clone()),
                |saved| {
                    Message::Finished(saved.map(|(path, copied)| Outcome::Saved { path, copied }))
                },
            ),
            Action::Copy => Task::perform(
                crate::desktop::clipboard::copy_from(picture, self.device.clone()),
                |copied| Message::Finished(copied.map(|()| Outcome::Copied)),
            ),
            Action::Edit | Action::SaveAs => Task::none(),
        }
    }

    fn close(&mut self, outcome: Outcome) -> Task<Message> {
        if let Ok(mut slot) = self.outcome.lock() {
            *slot = outcome;
        }
        let handed = self.device.clone().map_or_else(Task::none, |device| {
            Task::future(tokio::task::spawn_blocking(move || {
                if !device.wait_handed(HANDOVER) {
                    tracing::warn!("nothing took the clipboard before the overlay closed");
                }
            }))
            .discard()
        });
        if self.host == Host::Layer {
            return handed.chain(iced::exit());
        }
        // GNOME 46 can leave a window on screen when its process ends before the compositor
        // has seen it closed.
        handed
            .chain(Task::batch(
                self.surfaces.keys().copied().map(window::close),
            ))
            .chain(Task::future(tokio::time::sleep(TEARDOWN)).discard())
            .chain(iced::exit())
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let keys = if self.annotator.typing.is_some() || self.annotator.picker.is_some() {
            event::listen_with(typing_key)
        } else {
            event::listen_with(key)
        };
        let toolbar = if self.toolbar.dragging() {
            event::listen_with(toolbar::dragging)
        } else {
            Subscription::none()
        };
        let flash = if self.flash.is_some() {
            iced::time::every(std::time::Duration::from_millis(16)).map(Message::Flash)
        } else {
            Subscription::none()
        };
        Subscription::batch([
            keys,
            toolbar,
            flash,
            window::resize_events().map(|(id, size)| Message::Resized(id, size)),
        ])
    }

    /// What Kirie's GNOME Shell extension reads to put a window on its screen.
    pub fn title(&self, id: window::Id) -> String {
        format!(
            "kirie-overlay-{}",
            self.surfaces.get(&id).copied().unwrap_or(0)
        )
    }

    #[expect(
        clippy::unused_self,
        reason = "the overlay is always dark over a dimmed screen"
    )]
    pub fn theme(&self, _: window::Id) -> iced::Theme {
        iced::Theme::Dark
    }
}

/// How long the closed overlay windows get to reach the compositor before the process ends.
const TEARDOWN: std::time::Duration = std::time::Duration::from_millis(100);
/// How long the overlay waits for GNOME to take what its window put on the clipboard, which it
/// keeps once the window is gone.
const HANDOVER: std::time::Duration = std::time::Duration::from_secs(2);

/// The data device of window `id`, through which it can offer the clipboard itself.
fn clipboard_device(id: window::Id) -> Task<Message> {
    window::run(id, crate::desktop::wayland::display).then(|display| {
        display.map_or_else(Task::none, |display| {
            Task::run(crate::desktop::drops::drops(display), Message::Dropped)
        })
    })
}

fn window_settings() -> window::Settings {
    window::Settings {
        decorations: false,
        fullscreen: true,
        // A window of fixed size stays that size when GNOME 46 makes it fullscreen.
        resizable: true,
        level: window::Level::AlwaysOnTop,
        exit_on_close_request: true,
        platform_specific: window::settings::PlatformSpecific {
            application_id: crate::APP_ID.to_owned(),
            ..window::settings::PlatformSpecific::default()
        },
        ..window::Settings::default()
    }
}

fn surface_settings(output: &str) -> NewLayerShellSettings {
    NewLayerShellSettings {
        size: Some((0, 0)),
        layer: Layer::Overlay,
        anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
        exclusive_zone: Some(-1),
        margin: Some((0, 0, 0, 0)),
        keyboard_interactivity: KeyboardInteractivity::Exclusive,
        output_option: OutputOption::OutputName(output.to_owned()),
        events_transparent: false,
        namespace: Some(NAMESPACE.to_owned()),
    }
}

#[allow(clippy::needless_pass_by_value)]
fn typing_key(event: Event, _: event::Status, _: window::Id) -> Option<Message> {
    match event {
        Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
            Some(Message::Modifiers(modifiers))
        }
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::Escape),
            ..
        }) => Some(Message::Escape),
        _ => None,
    }
}

#[allow(clippy::needless_pass_by_value)]
fn key(event: Event, status: event::Status, _: window::Id) -> Option<Message> {
    use keyboard::key::Named;
    if let Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) = event {
        return Some(Message::Modifiers(modifiers));
    }
    let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else {
        return None;
    };
    if status == event::Status::Captured {
        return None;
    }
    let step = if modifiers.shift() { 10.0 } else { 1.0 };
    let command = modifiers.command();
    if command
        && let keyboard::Key::Character(written) = key.as_ref()
        && let Some(to) = kirie_annotate::marks::restack_key(written)
    {
        return Some(Message::Annotate(Change::Restack(to)));
    }
    match key.as_ref() {
        keyboard::Key::Named(Named::Escape) => Some(Message::Escape),
        keyboard::Key::Named(Named::Enter) if modifiers.shift() || command => {
            Some(Message::Finish(Action::Save))
        }
        keyboard::Key::Named(Named::Enter) => Some(Message::Accept),
        keyboard::Key::Named(Named::Delete | Named::Backspace) => {
            Some(Message::Annotate(Change::Delete))
        }
        keyboard::Key::Named(Named::ArrowLeft) => Some(nudge(-step, 0.0)),
        keyboard::Key::Named(Named::ArrowRight) => Some(nudge(step, 0.0)),
        keyboard::Key::Named(Named::ArrowUp) => Some(nudge(0.0, -step)),
        keyboard::Key::Named(Named::ArrowDown) => Some(nudge(0.0, step)),
        keyboard::Key::Character("z") if command && modifiers.shift() => {
            Some(Message::Annotate(Change::Redo))
        }
        keyboard::Key::Character("z") if command => Some(Message::Annotate(Change::Undo)),
        keyboard::Key::Character("y") if command => Some(Message::Annotate(Change::Redo)),
        keyboard::Key::Character("a") if command && modifiers.shift() => {
            Some(Message::Region(region::Event::Clear))
        }
        keyboard::Key::Character("a") if command => Some(Message::Region(region::Event::SelectAll)),
        keyboard::Key::Character("s") if command && modifiers.shift() => {
            Some(Message::Finish(Action::SaveAs))
        }
        keyboard::Key::Character("s") if command => Some(Message::Finish(Action::Save)),
        keyboard::Key::Character("c") if command => Some(Message::Finish(Action::Copy)),
        keyboard::Key::Character("e") if command => Some(Message::Finish(Action::Edit)),
        keyboard::Key::Character("d") if command => Some(Message::Annotate(Change::Duplicate)),
        keyboard::Key::Character("m" | "M") if !command => Some(Message::ToggleMagnifier),
        keyboard::Key::Character(c) if !command => c
            .chars()
            .next()
            .and_then(Tool::from_key)
            .map(|tool| Message::PickTool(Some(tool))),
        _ => None,
    }
}

fn nudge(x: f32, y: f32) -> Message {
    Message::Region(region::Event::Nudge(Vector::new(x, y)))
}

/// Shows the overlay until the user is done: layer-shell surfaces on every screen where the
/// compositor has layer-shell, else one fullscreen window.
pub fn run(
    frames: Vec<Frame>,
    windows: Vec<kirie_capture::windows::Window>,
    primary: Action,
    host: Host,
) -> Result<Outcome, String> {
    use iced_layershell::settings::{LayerShellSettings, Settings, StartMode};

    if frames.is_empty() {
        return Err("there is no screen to show".to_owned());
    }
    let outcome = Arc::new(Mutex::new(Outcome::Canceled));
    let shared = outcome.clone();
    let start = Mutex::new(Some((frames, windows)));
    let boot = move || {
        let (frames, windows) = start
            .lock()
            .ok()
            .and_then(|mut start| start.take())
            .unwrap_or_default();
        Overlay::boot(frames, windows, primary, host, shared.clone())
    };
    let style = |_: &Overlay, _: &iced::Theme| iced::theme::Style {
        background_color: iced::Color::TRANSPARENT,
        text_color: iced::Color::WHITE,
    };
    let ran = match host {
        Host::Layer => iced_layershell::daemon(boot, NAMESPACE, Overlay::update, Overlay::view)
            .theme(Overlay::theme)
            .subscription(Overlay::subscription)
            .style(style)
            .settings(Settings {
                id: Some(crate::APP_ID.to_owned()),
                layer_settings: LayerShellSettings {
                    start_mode: StartMode::Background,
                    ..LayerShellSettings::default()
                },
                antialiasing: true,
                fonts: vec![kirie_annotate::text::EMOJI_FONT.into()],
                ..Settings::default()
            })
            .run()
            .map_err(|error| error.to_string()),
        Host::Window | Host::Shell => iced::daemon(boot, Overlay::update, Overlay::view)
            .antialiasing(true)
            .font(kirie_annotate::text::EMOJI_FONT)
            .title(Overlay::title)
            .theme(Overlay::theme)
            .subscription(Overlay::subscription)
            .style(style)
            .run()
            .map_err(|error| error.to_string()),
    };
    ran?;
    Ok(outcome
        .lock()
        .map(|outcome| outcome.clone())
        .unwrap_or_default())
}

/// `change` as the message the views send for it.
fn annotate<T>(change: impl Fn(T) -> Change + Clone) -> impl Fn(T) -> Message + Clone {
    move |value| Message::Annotate(change(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixels_are_found_on_the_screen_under_the_point() {
        let screen = |x: i32, scale: u32| Frame {
            output: kirie_capture::Output {
                logical: geometry::Rect::new(x, 0, 100, 50),
                ..kirie_capture::Output::default()
            },
            image: ::image::RgbaImage::new(100 * scale, 50 * scale),
        };
        let captures = [screen(0, 1), screen(100, 2)];
        let (capture, column, row) = pixel_at(&captures, Point::new(10.5, 20.9)).unwrap();
        assert_eq!((capture.output.logical.x, column, row), (0, 10, 20));
        let (capture, column, row) = pixel_at(&captures, Point::new(150.25, 49.0)).unwrap();
        assert_eq!((capture.output.logical.x, column, row), (100, 100, 98));
        assert!(pixel_at(&captures, Point::new(250.0, 10.0)).is_none());
    }

    #[test]
    fn no_screens_is_an_error_not_an_overlay() {
        assert!(run(Vec::new(), Vec::new(), Action::Copy, Host::Window).is_err());
    }

    #[test]
    fn a_surface_without_its_screen_shows_nothing() {
        let outcome = Arc::new(Mutex::new(Outcome::Canceled));
        let (mut overlay, _) =
            Overlay::boot(Vec::new(), Vec::new(), Action::Copy, Host::Window, outcome);
        for id in overlay.surfaces.keys().copied().collect::<Vec<_>>() {
            let _ = overlay.view(id);
            let _ = overlay.update(Message::Toolbar(toolbar::Event::Moved(id, Point::ORIGIN)));
        }
    }

    fn pressed(letter: &str, modifiers: keyboard::Modifiers) -> Event {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character(letter.into()),
            modified_key: keyboard::Key::Character(letter.into()),
            physical_key: keyboard::key::Physical::Unidentified(
                keyboard::key::NativeCode::Unidentified,
            ),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        })
    }

    /// An overlay with a selection, a tool in hand and a few marks.
    fn marked_up() -> Overlay {
        let frame = Frame {
            output: kirie_capture::Output {
                logical: geometry::Rect::new(0, 0, 1000, 800),
                ..kirie_capture::Output::default()
            },
            image: ::image::RgbaImage::new(1000, 800),
        };
        let outcome = Arc::new(Mutex::new(Outcome::Canceled));
        let (overlay, _) =
            Overlay::boot(vec![frame], Vec::new(), Action::Copy, Host::Window, outcome);
        overlay.with_demo()
    }

    #[test]
    fn clearing_the_selection_starts_over_on_the_same_screenshot() {
        let mut overlay = marked_up();
        let marks = overlay.document().shapes().count();
        let _ = overlay.update(Message::Annotate(Change::EditColor(picker::Target::New)));
        assert!(overlay.annotator.picker.is_some());
        let _ = overlay.update(Message::Region(region::Event::Clear));
        assert_eq!(overlay.region.rect(), None);
        assert_eq!(overlay.tool, None);
        assert!(overlay.annotator.picked.is_empty());
        assert!(
            overlay.annotator.picker.is_none(),
            "a hidden picker would keep the keyboard"
        );
        assert!(overlay.toolbar_place().is_none());
        assert_eq!(overlay.document().shapes().count(), marks);

        let (from, to) = (Point::new(300.0, 300.0), Point::new(500.0, 400.0));
        for pointer in [
            Pointer::Pressed(from),
            Pointer::Moved(to),
            Pointer::Released(to),
        ] {
            let _ = overlay.update(Message::Pointer(pointer));
        }
        assert_eq!(
            overlay.region.rect(),
            Some(Rectangle::new(from, Size::new(200.0, 100.0)))
        );
    }

    #[test]
    fn the_selection_stays_while_it_is_being_saved() {
        let mut overlay = marked_up();
        overlay.busy = true;
        let _ = overlay.update(Message::Region(region::Event::Clear));
        assert!(overlay.region.rect().is_some());
    }

    #[test]
    fn ctrl_a_selects_everything_and_with_shift_nothing() {
        let id = window::Id::unique();
        let press = |modifiers| key(pressed("a", modifiers), event::Status::Ignored, id);
        assert!(matches!(
            press(keyboard::Modifiers::CTRL),
            Some(Message::Region(region::Event::SelectAll))
        ));
        assert!(matches!(
            press(keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT),
            Some(Message::Region(region::Event::Clear))
        ));
    }

    #[test]
    fn every_tool_key_picks_its_tool() {
        let id = window::Id::unique();
        for tool in Tool::ALL {
            let letter = tool.key().to_string();
            let pressed = pressed(&letter, keyboard::Modifiers::empty());
            assert!(
                matches!(
                    key(pressed, event::Status::Ignored, id),
                    Some(Message::PickTool(Some(picked))) if picked == tool
                ),
                "{letter} picks {tool:?}"
            );
        }
    }

    #[test]
    fn the_flash_fades_from_its_first_tick() {
        let start = std::time::Instant::now();
        let first = Flash::new().at(start + FLASH * 5).unwrap();
        assert!(
            (first.level - FLASH_START).abs() < 1e-6,
            "a late first tick starts the fade"
        );
        let half = first.at(start + FLASH * 5 + FLASH / 2).unwrap();
        assert!(half.level < first.level && half.level > 0.0);
        assert!(first.at(start + FLASH * 6).is_none());
    }
}
