//! BrowserOS の windowserver の窓 1 枚。
//!
//! 窓 1 枚 = windowserver への接続 1 本。GPUI が渡す `Scene` を CPU で塗り（→ `renderer.rs`）、変わった行だけを
//! 窓の画素ファイルに書いて `commit` する。windowserver の知らせ（大きさ・焦点・ポインター・キー・IME・貼り付け板）を
//! GPUI の出来事にして、GPUI の窓へ渡す。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyWindowHandle, Bounds, Capslock, Decorations, DispatchEventResult, GpuSpecs, KeyDownEvent,
    KeyUpEvent, Tiling, WindowControls,
    Keystroke, Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseExitEvent,
    MouseMoveEvent, MouseUpEvent, NavigationDirection, Pixels, PlatformAtlas, PlatformDisplay,
    PlatformInput, PlatformInputHandler, PlatformWindow, Point, PromptButton, PromptLevel,
    RequestFrameOptions, Scene, ScrollDelta, ScrollWheelEvent, Size, TouchPhase, WindowAppearance,
    WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowVisibility, point, px, size,
};

use super::atlas::CpuAtlas;
use super::keymap::{self, Modifier};
use super::protocol::{Connection, KeyState, PointerPhase, ServerMessage, encode_text};
use super::renderer::Renderer;

/// 2 度押しと数える間隔と距離（GPUI の X11 版と同じ）
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);
const DOUBLE_CLICK_DISTANCE: f32 = 5.0;

#[derive(Default)]
struct Callbacks {
    request_frame: Option<Box<dyn FnMut(RequestFrameOptions)>>,
    input: Option<Box<dyn FnMut(PlatformInput) -> DispatchEventResult>>,
    active_status_change: Option<Box<dyn FnMut(bool)>>,
    hover_status_change: Option<Box<dyn FnMut(bool)>>,
    resize: Option<Box<dyn FnMut(Size<Pixels>, f32)>>,
    should_close: Option<Box<dyn FnMut() -> bool>>,
    close: Option<Box<dyn FnOnce()>>,
    appearance_changed: Option<Box<dyn FnMut()>>,
}

#[derive(Default, Clone, Copy)]
struct Held {
    shift: u8,
    control: u8,
    alt: u8,
    platform: u8,
    caps_lock: bool,
}

impl Held {
    /// GPUI に見せる修飾キー。⌘ は Ctrl として渡す。
    ///
    /// アプリは Linux として組まれ、貼り付けもコピーも `ctrl-` に割り当てられている。Mac のホストは ⌘ を ⌘ のまま
    /// 送ってくるので、そのまま渡すと ⌘V がどの割り当てにも当たらない
    fn modifiers(&self) -> Modifiers {
        Modifiers {
            control: self.control > 0 || self.platform > 0,
            alt: self.alt > 0,
            shift: self.shift > 0,
            platform: false,
            function: false,
        }
    }

    fn set(&mut self, modifier: Modifier, down: bool) {
        let count = match modifier {
            Modifier::Shift => &mut self.shift,
            Modifier::Control => &mut self.control,
            Modifier::Alt => &mut self.alt,
            Modifier::Platform => &mut self.platform,
            Modifier::CapsLock => {
                if down {
                    self.caps_lock = !self.caps_lock;
                }
                return;
            }
        };
        *count = if down { count.saturating_add(1) } else { count.saturating_sub(1) };
    }
}

struct State {
    connection: Connection,
    renderer: Renderer,
    /// 前に窓へ渡した絵。変わった行だけを書くのに比べる
    previous: Vec<u8>,
    scale: f32,
    title: String,
    input_handler: Option<PlatformInputHandler>,
    mouse_position: Point<Pixels>,
    pressed_button: Option<MouseButton>,
    held: Held,
    active: bool,
    hovered: bool,
    fullscreen: bool,
    /// 直前に押したボタン・位置・時刻・数（2 度押し・3 度押しを数える）
    last_click: Option<(MouseButton, Point<Pixels>, Instant, usize)>,
    /// IME で変換中
    composing: bool,
    /// 言った IME の位置（同じなら言い直さない）
    ime_area: Option<(i32, i32, i32, i32)>,
}

pub(crate) struct BrowserOsWindowInner {
    pub(crate) handle: AnyWindowHandle,
    state: RefCell<State>,
    callbacks: RefCell<Callbacks>,
    atlas: Arc<CpuAtlas>,
    display: Rc<dyn PlatformDisplay>,
    /// アプリ全体の貼り付け板（windowserver の `selection` で知る）
    clipboard: Rc<RefCell<Option<String>>>,
    /// 窓が閉じた（接続が切れた・閉じるのを頼まれた）
    pub(crate) closed: Cell<bool>,
    /// 次の frame で、変わっていなくても塗り直す
    force_render: Cell<bool>,
    /// 開いているあいだ持つ（開いている窓があるかを数えるのに使う）
    _lease: Rc<()>,
    /// 画面の広さ（論理の画素）。`watch` した窓が `screen` を受けて書く
    screen: Rc<Cell<Size<Pixels>>>,
    /// 係に飾りを付けてもらわず、GPUI が自分で題名の帯を描く窓
    undecorated: bool,
    /// 係を通さない窓の置き場所（画面の画素）。大きさを変えるときに言い直す
    overlay_origin: Option<(i32, i32)>,
}

/// 窓の開き方（`WindowParams` から決める。→ mod.rs の `open_window`）
pub(crate) struct OpenOptions {
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) scale: f32,
    pub(crate) app_id: Option<String>,
    /// 係を通さず自分で置き場所を決める窓（GPUI の `WindowKind::PopUp`。トーストなど）
    pub(crate) overlay: bool,
    /// 透けてよい窓
    pub(crate) transparent: bool,
    pub(crate) undecorated: bool,
    /// この窓の接続で画面の広さを見張る（アプリの最初の窓だけ）
    pub(crate) watch_screen: bool,
}

pub(crate) struct BrowserOsWindow(pub(crate) Rc<BrowserOsWindowInner>);

impl BrowserOsWindow {
    pub(crate) fn open(
        handle: AnyWindowHandle,
        display_name: Option<&str>,
        options: OpenOptions,
        display: Rc<dyn PlatformDisplay>,
        screen: Rc<Cell<Size<Pixels>>>,
        clipboard: Rc<RefCell<Option<String>>>,
        lease: Rc<()>,
    ) -> anyhow::Result<Self> {
        let OpenOptions {
            bounds,
            scale,
            app_id,
            overlay,
            transparent,
            undecorated,
            watch_screen,
        } = options;
        let requested = bounds.size;
        let mut flags = Vec::new();
        if transparent {
            flags.push("argb");
        }
        if overlay {
            flags.push("override");
        }
        if undecorated {
            flags.push("undecorated");
        }
        let width = (f32::from(requested.width) * scale).round().max(1.0) as u32;
        let height = (f32::from(requested.height) * scale).round().max(1.0) as u32;
        let (mut connection, width, height) = Connection::open(display_name, width, height, &flags)?;
        let id = connection.id;
        if let Some(app_id) = app_id.as_deref() {
            connection.send(&format!("app {id} {}", encode_text(app_id)));
        }
        // 係を通さない窓（トーストなど）は自分で置き場所を言う（画面の座標）
        let overlay_origin = overlay.then(|| {
            let x = (f32::from(bounds.origin.x) * scale).round() as i32;
            let y = (f32::from(bounds.origin.y) * scale).round() as i32;
            connection.send(&format!("place {id} {x} {y} {width} {height}"));
            (x, y)
        });
        // 画面の広さを知る（GPUI は display の広さからトーストの置き場所を決める）
        if watch_screen {
            connection.send("watch");
        }
        let renderer = Renderer::new(width as usize, height as usize, transparent);
        let previous = Vec::new();
        Ok(Self(Rc::new(BrowserOsWindowInner {
            handle,
            state: RefCell::new(State {
                connection,
                renderer,
                previous,
                scale,
                title: String::new(),
                input_handler: None,
                mouse_position: Point::default(),
                pressed_button: None,
                held: Held::default(),
                active: true,
                hovered: false,
                fullscreen: false,
                last_click: None,
                composing: false,
                ime_area: None,
            }),
            callbacks: RefCell::new(Callbacks::default()),
            atlas: Arc::new(CpuAtlas::default()),
            display,
            clipboard,
            closed: Cell::new(false),
            force_render: Cell::new(true),
            _lease: lease,
            screen,
            undecorated,
            overlay_origin,
        })))
    }
}

impl BrowserOsWindowInner {
    /// 届いている知らせを読んで GPUI に渡す
    pub(crate) fn process(&self) {
        let messages = {
            let mut state = self.state.borrow_mut();
            let messages = state.connection.poll();
            if state.connection.closed {
                drop(state);
                self.close();
                return;
            }
            messages
        };
        for message in messages {
            self.handle_message(message);
            if self.closed.get() {
                return;
            }
        }
    }

    /// GPUI に次の絵を頼む（変わっていなければ GPUI は塗らない）
    pub(crate) fn refresh(&self) {
        let callback = self.callbacks.borrow_mut().request_frame.take();
        if let Some(mut callback) = callback {
            callback(RequestFrameOptions {
                require_presentation: false,
                force_render: self.force_render.replace(false),
                signal_at: None,
                signal_source: gpui::FrameRequestSource::LocalSchedule,
            });
            let mut callbacks = self.callbacks.borrow_mut();
            if callbacks.request_frame.is_none() {
                callbacks.request_frame = Some(callback);
            }
        }
    }

    pub(crate) fn send(&self, line: &str) {
        self.state.borrow_mut().connection.send(line);
    }

    pub(crate) fn id(&self) -> u32 {
        self.state.borrow().connection.id
    }

    pub(crate) fn is_active(&self) -> bool {
        self.state.borrow().active
    }

    fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        let close = self.callbacks.borrow_mut().close.take();
        if let Some(close) = close {
            close();
        }
    }

    fn scale(&self) -> f32 {
        self.state.borrow().scale
    }

    fn logical(&self, x: f32, y: f32) -> Point<Pixels> {
        let scale = self.scale();
        point(px(x / scale), px(y / scale))
    }

    fn dispatch(&self, input: PlatformInput) -> DispatchEventResult {
        let callback = self.callbacks.borrow_mut().input.take();
        let Some(mut callback) = callback else {
            return DispatchEventResult::default();
        };
        let result = callback(input);
        let mut callbacks = self.callbacks.borrow_mut();
        if callbacks.input.is_none() {
            callbacks.input = Some(callback);
        }
        result
    }

    fn with_input_handler(&self, f: impl FnOnce(&mut PlatformInputHandler)) {
        let handler = self.state.borrow_mut().input_handler.take();
        if let Some(mut handler) = handler {
            f(&mut handler);
            let mut state = self.state.borrow_mut();
            if state.input_handler.is_none() {
                state.input_handler = Some(handler);
            }
        }
    }

    fn handle_message(&self, message: ServerMessage) {
        match message {
            ServerMessage::Surface { .. } => {}
            ServerMessage::Screen { width, height } => {
                let scale = self.scale();
                self.screen.set(size(px(width as f32 / scale), px(height as f32 / scale)));
            }
            ServerMessage::Configure { width, height } => self.resize_to(width, height),
            ServerMessage::Focus { focused } => {
                {
                    let mut state = self.state.borrow_mut();
                    state.active = focused;
                    if !focused {
                        // 焦点の外で離されたキーは届かないので、押したままにしない
                        state.held = Held {
                            caps_lock: state.held.caps_lock,
                            ..Held::default()
                        };
                    }
                }
                let callback = self.callbacks.borrow_mut().active_status_change.take();
                if let Some(mut callback) = callback {
                    callback(focused);
                    self.callbacks.borrow_mut().active_status_change.get_or_insert(callback);
                }
                if !focused {
                    let modifiers = self.state.borrow().held.modifiers();
                    self.dispatch(PlatformInput::ModifiersChanged(ModifiersChangedEvent {
                        modifiers,
                        capslock: self.capslock(),
                    }));
                }
            }
            ServerMessage::Pointer { phase, x, y, button } => self.pointer(phase, x, y, button),
            ServerMessage::Leave => {
                let (position, pressed_button, modifiers) = {
                    let mut state = self.state.borrow_mut();
                    state.hovered = false;
                    (state.mouse_position, state.pressed_button, state.held.modifiers())
                };
                self.set_hovered(false);
                self.dispatch(PlatformInput::MouseExited(MouseExitEvent {
                    position,
                    pressed_button,
                    modifiers,
                }));
            }
            ServerMessage::Scroll {
                x,
                y,
                delta_x,
                delta_y,
            } => {
                let position = self.logical(x, y);
                let scale = self.scale();
                let modifiers = {
                    let mut state = self.state.borrow_mut();
                    state.mouse_position = position;
                    state.held.modifiers()
                };
                // 届くのは画素で、ブラウザーの wheel と同じ向き（下へ巻くと正）。GPUI は逆向き
                self.dispatch(PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(-delta_x / scale), px(-delta_y / scale))),
                    modifiers,
                    touch_phase: TouchPhase::Moved,
                }));
            }
            ServerMessage::Key {
                state,
                code,
                text,
                symbol,
            } => self.key(state, code, text, symbol),
            ServerMessage::Text { text } => {
                self.state.borrow_mut().composing = false;
                self.with_input_handler(|handler| handler.replace_text_in_range(None, &text));
            }
            ServerMessage::Preedit { text } => {
                let was_composing = std::mem::replace(&mut self.state.borrow_mut().composing, !text.is_empty());
                if text.is_empty() {
                    if was_composing {
                        self.with_input_handler(|handler| {
                            if let Some(marked) = handler.marked_text_range() {
                                handler.replace_text_in_range(Some(marked), "");
                            }
                            handler.unmark_text();
                        });
                    }
                } else {
                    self.with_input_handler(|handler| {
                        handler.replace_and_mark_text_in_range(None, &text, None)
                    });
                }
            }
            ServerMessage::Selection { text } => {
                *self.clipboard.borrow_mut() = Some(text);
            }
            ServerMessage::Close => {
                let callback = self.callbacks.borrow_mut().should_close.take();
                let close = match callback {
                    Some(mut callback) => {
                        let close = callback();
                        self.callbacks.borrow_mut().should_close.get_or_insert(callback);
                        close
                    }
                    None => true,
                };
                if close {
                    self.close();
                }
            }
        }
    }

    fn resize_to(&self, width: u32, height: u32) {
        let (size, scale) = {
            let mut state = self.state.borrow_mut();
            state.renderer.resize(width as usize, height as usize);
            state.previous.clear();
            let scale = state.scale;
            (
                size(px(width as f32 / scale), px(height as f32 / scale)),
                scale,
            )
        };
        self.force_render.set(true);
        let callback = self.callbacks.borrow_mut().resize.take();
        if let Some(mut callback) = callback {
            callback(size, scale);
            self.callbacks.borrow_mut().resize.get_or_insert(callback);
        }
    }

    fn set_hovered(&self, hovered: bool) {
        let callback = self.callbacks.borrow_mut().hover_status_change.take();
        if let Some(mut callback) = callback {
            callback(hovered);
            self.callbacks.borrow_mut().hover_status_change.get_or_insert(callback);
        }
    }

    fn pointer(&self, phase: PointerPhase, x: f32, y: f32, button: u32) {
        let position = self.logical(x, y);
        let entered = {
            let mut state = self.state.borrow_mut();
            state.mouse_position = position;
            !std::mem::replace(&mut state.hovered, true)
        };
        if entered {
            self.set_hovered(true);
        }
        let modifiers = self.state.borrow().held.modifiers();
        let button = match button {
            1 => Some(MouseButton::Left),
            2 => Some(MouseButton::Middle),
            3 => Some(MouseButton::Right),
            8 => Some(MouseButton::Navigate(NavigationDirection::Back)),
            9 => Some(MouseButton::Navigate(NavigationDirection::Forward)),
            _ => None,
        };
        match (phase, button) {
            (PointerPhase::Down, Some(button)) => {
                let click_count = {
                    let mut state = self.state.borrow_mut();
                    let now = Instant::now();
                    let count = match state.last_click {
                        Some((last_button, last_position, at, count))
                            if last_button == button
                                && now.duration_since(at) < DOUBLE_CLICK_INTERVAL
                                && (f32::from(last_position.x - position.x)).abs() < DOUBLE_CLICK_DISTANCE
                                && (f32::from(last_position.y - position.y)).abs() < DOUBLE_CLICK_DISTANCE =>
                        {
                            count + 1
                        }
                        _ => 1,
                    };
                    state.last_click = Some((button, position, now, count));
                    state.pressed_button = Some(button);
                    count
                };
                self.dispatch(PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position,
                    modifiers,
                    click_count,
                    first_mouse: false,
                }));
            }
            (PointerPhase::Up, Some(button)) => {
                let click_count = {
                    let mut state = self.state.borrow_mut();
                    state.pressed_button = None;
                    state.last_click.map(|(.., count)| count).unwrap_or(1)
                };
                self.dispatch(PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position,
                    modifiers,
                    click_count,
                }));
            }
            _ => {
                let pressed_button = self.state.borrow().pressed_button;
                self.dispatch(PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button,
                    modifiers,
                }));
            }
        }
    }

    fn key(&self, state: KeyState, code: u16, text: Option<String>, symbol: Option<String>) {
        if let Some(modifier) = keymap::modifier(code) {
            if state == KeyState::Repeat {
                return;
            }
            let modifiers = {
                let mut window = self.state.borrow_mut();
                window.held.set(modifier, state == KeyState::Down);
                window.held.modifiers()
            };
            self.dispatch(PlatformInput::ModifiersChanged(ModifiersChangedEvent {
                modifiers,
                capslock: self.capslock(),
            }));
            return;
        }
        let Some(key) = keymap::key_name(code, symbol.as_deref()) else {
            return;
        };
        let (modifiers, composing) = {
            let window = self.state.borrow();
            (window.held.modifiers(), window.composing)
        };
        // 変換中のキーは IME が受け持つ（確定は `text`、変換中の文字は `preedit` で届く）
        if composing {
            return;
        }
        // 文字はホストが添えたものだけを使う（制御文字は文字として打たない）
        let key_char = text.filter(|text| !text.chars().any(char::is_control));
        let keystroke = Keystroke {
            modifiers,
            key,
            key_char,
        };
        match state {
            KeyState::Up => {
                self.dispatch(PlatformInput::KeyUp(KeyUpEvent { keystroke }));
            }
            KeyState::Down | KeyState::Repeat => {
                let result = self.dispatch(PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: state == KeyState::Repeat,
                    prefer_character_input: false,
                }));
                if !result.propagate {
                    return;
                }
                // 打たれた文字を入れる（GPUI の X11 版と同じく、Shift のほかの修飾が無いときだけ）
                if keystroke.modifiers.is_subset_of(&Modifiers::shift()) {
                    if let Some(key_char) = keystroke.key_char.clone() {
                        self.with_input_handler(|handler| handler.replace_text_in_range(None, &key_char));
                    }
                }
            }
        }
    }

    fn capslock(&self) -> Capslock {
        Capslock {
            on: self.state.borrow().held.caps_lock,
        }
    }

    fn draw(&self, scene: &Scene) {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        state.renderer.draw(scene, &self.atlas);
        let width = state.renderer.width;
        let stride = width * 4;
        let pixels = &state.renderer.pixels;
        let changed = if state.previous.len() != pixels.len() {
            Some((0, state.renderer.height))
        } else {
            changed_rows(&state.previous, pixels, stride)
        };
        if let Some((top, rows)) = changed {
            state.connection.present(
                &pixels[top * stride..(top + rows) * stride],
                width as u32,
                top as u32,
                rows as u32,
            );
            state.previous.clone_from(pixels);
        }
    }
}

/// `before` と `after` で変わった行の範囲（先頭の行と行数）
fn changed_rows(before: &[u8], after: &[u8], stride: usize) -> Option<(usize, usize)> {
    let rows = after.len() / stride;
    let same = |row: usize| before[row * stride..(row + 1) * stride] == after[row * stride..(row + 1) * stride];
    let top = (0..rows).find(|row| !same(*row))?;
    let bottom = (top..rows).rev().find(|row| !same(*row)).unwrap_or(top);
    Some((top, bottom - top + 1))
}

/// GPUI のポインターの形を windowserver の名前（CSS の cursor と同じ）に
pub(crate) fn cursor_shape(style: gpui::CursorStyle) -> &'static str {
    use gpui::CursorStyle;
    match style {
        CursorStyle::Arrow => "default",
        CursorStyle::IBeam => "text",
        CursorStyle::IBeamCursorForVerticalLayout => "vertical-text",
        CursorStyle::Crosshair => "crosshair",
        CursorStyle::ClosedHand => "grabbing",
        CursorStyle::OpenHand => "grab",
        CursorStyle::PointingHand => "pointer",
        CursorStyle::ResizeLeft | CursorStyle::ResizeRight | CursorStyle::ResizeLeftRight => "ew-resize",
        CursorStyle::ResizeUp | CursorStyle::ResizeDown | CursorStyle::ResizeUpDown => "ns-resize",
        CursorStyle::ResizeUpLeftDownRight => "nwse-resize",
        CursorStyle::ResizeUpRightDownLeft => "nesw-resize",
        CursorStyle::ResizeColumn => "col-resize",
        CursorStyle::ResizeRow => "row-resize",
        CursorStyle::OperationNotAllowed => "not-allowed",
        CursorStyle::DragLink => "alias",
        CursorStyle::DragCopy => "copy",
        CursorStyle::ContextualMenu => "context-menu",
        #[allow(unreachable_patterns)]
        _ => "default",
    }
}

impl raw_window_handle::HasWindowHandle for BrowserOsWindow {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        Err(raw_window_handle::HandleError::NotSupported)
    }
}

impl raw_window_handle::HasDisplayHandle for BrowserOsWindow {
    fn display_handle(
        &self,
    ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        Err(raw_window_handle::HandleError::NotSupported)
    }
}

impl PlatformWindow for BrowserOsWindow {
    fn bounds(&self) -> Bounds<Pixels> {
        Bounds {
            origin: Point::default(),
            size: self.content_size(),
        }
    }

    fn is_maximized(&self) -> bool {
        true
    }

    fn window_bounds(&self) -> WindowBounds {
        WindowBounds::Windowed(self.bounds())
    }

    fn content_size(&self) -> Size<Pixels> {
        let state = self.0.state.borrow();
        size(
            px(state.renderer.width as f32 / state.scale),
            px(state.renderer.height as f32 / state.scale),
        )
    }

    fn resize(&mut self, size: Size<Pixels>) {
        // ふつうの窓の大きさは windowserver（か窓の管理係）が決める（`configure` で知らせてくる）。
        // 係を通さない窓は自分で決めてよいので、置き場所ごと言い直す（答えの `configure` で描き直す）
        let Some((x, y)) = self.0.overlay_origin else {
            return;
        };
        let scale = self.0.scale();
        let width = (f32::from(size.width) * scale).round().max(1.0) as u32;
        let height = (f32::from(size.height) * scale).round().max(1.0) as u32;
        let id = self.0.id();
        self.0.send(&format!("place {id} {x} {y} {width} {height}"));
    }

    fn scale_factor(&self) -> f32 {
        self.0.scale()
    }

    fn appearance(&self) -> WindowAppearance {
        WindowAppearance::Light
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(self.0.display.clone())
    }

    fn mouse_position(&self) -> Point<Pixels> {
        self.0.state.borrow().mouse_position
    }

    fn modifiers(&self) -> Modifiers {
        self.0.state.borrow().held.modifiers()
    }

    fn capslock(&self) -> Capslock {
        self.0.capslock()
    }

    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        self.0.state.borrow_mut().input_handler = Some(input_handler);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.0.state.borrow_mut().input_handler.take()
    }

    fn prompt(
        &self,
        _level: PromptLevel,
        _msg: &str,
        _detail: Option<&str>,
        _answers: &[PromptButton],
    ) -> Option<futures::channel::oneshot::Receiver<usize>> {
        // GPUI が自分で描く問いの窓を使う
        None
    }

    fn activate(&self) {
        let id = self.0.id();
        self.0.send(&format!("focus {id}"));
    }

    fn is_active(&self) -> bool {
        self.0.is_active()
    }

    fn visibility(&self) -> WindowVisibility {
        WindowVisibility::Visible
    }

    fn is_hovered(&self) -> bool {
        self.0.state.borrow().hovered
    }

    fn background_appearance(&self) -> WindowBackgroundAppearance {
        WindowBackgroundAppearance::Opaque
    }

    fn set_title(&mut self, title: &str) {
        let id = self.0.id();
        let mut state = self.0.state.borrow_mut();
        if state.title != title {
            state.title = title.to_owned();
            state.connection.send(&format!("title {id} {}", encode_text(title)));
        }
    }

    fn get_title(&self) -> String {
        self.0.state.borrow().title.clone()
    }

    fn set_background_appearance(&self, _background: WindowBackgroundAppearance) {}

    fn minimize(&self) {
        let id = self.0.id();
        self.0.send(&format!("minimize {id}"));
    }

    fn zoom(&self) {}

    fn toggle_fullscreen(&self) {
        let id = self.0.id();
        let fullscreen = {
            let mut state = self.0.state.borrow_mut();
            state.fullscreen = !state.fullscreen;
            state.fullscreen
        };
        let request = if fullscreen { "set-fullscreen" } else { "unset-fullscreen" };
        self.0.send(&format!("{request} {id}"));
    }

    fn is_fullscreen(&self) -> bool {
        self.0.state.borrow().fullscreen
    }

    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        self.0.callbacks.borrow_mut().request_frame = Some(callback);
    }

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {
        self.0.callbacks.borrow_mut().input = Some(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.0.callbacks.borrow_mut().active_status_change = Some(callback);
    }

    fn on_visibility_change(&self, _callback: Box<dyn FnMut(WindowVisibility)>) {}

    fn on_hover_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.0.callbacks.borrow_mut().hover_status_change = Some(callback);
    }

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.0.callbacks.borrow_mut().resize = Some(callback);
    }

    fn on_moved(&self, _callback: Box<dyn FnMut()>) {}

    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>) {
        self.0.callbacks.borrow_mut().should_close = Some(callback);
    }

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.0.callbacks.borrow_mut().close = Some(callback);
    }

    fn on_hit_test_window_control(&self, _callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
    }

    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        self.0.callbacks.borrow_mut().appearance_changed = Some(callback);
    }

    fn draw(&self, scene: &Scene) {
        self.0.draw(scene);
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.0.atlas.clone()
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        false
    }

    fn update_ime_position(&self, bounds: Bounds<Pixels>) {
        let scale = self.0.scale();
        let area = (
            (f32::from(bounds.origin.x) * scale) as i32,
            (f32::from(bounds.origin.y) * scale) as i32,
            ((f32::from(bounds.size.width) * scale) as i32).max(1),
            ((f32::from(bounds.size.height) * scale) as i32).max(1),
        );
        let id = self.0.id();
        let mut state = self.0.state.borrow_mut();
        if state.ime_area != Some(area) {
            state.ime_area = Some(area);
            let (x, y, w, h) = area;
            state.connection.send(&format!("cursor {id} {x} {y} {w} {h}"));
        }
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        None
    }

    fn start_window_move(&self) {
        // 押している最中に頼むと、離すまで windowserver（か窓の管理係）が窓を指に付けて動かす
        let id = self.0.id();
        self.0.send(&format!("move {id}"));
    }

    fn window_decorations(&self) -> Decorations {
        if self.0.undecorated {
            // 敷き詰めた窓と答え、GPUI に影のための余白（client inset）と角の丸めを取らせない。
            // windowserver の窓は描いた四角そのもので、余白は透けずに黒く見え、窓の管理係の置き場所もずれる
            Decorations::Client {
                tiling: Tiling::tiled(),
            }
        } else {
            Decorations::Server
        }
    }

    fn window_controls(&self) -> WindowControls {
        WindowControls {
            fullscreen: true,
            maximize: false,
            minimize: true,
            window_menu: false,
        }
    }
}

impl Drop for BrowserOsWindow {
    fn drop(&mut self) {
        // GPUI が窓を手放した。windowserver の窓は接続を閉じれば消える（接続は内側と一緒に落ちる）
        self.0.closed.set(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mac_command_key_acts_as_control() {
        let mut held = Held::default();
        held.set(Modifier::Platform, true);
        assert_eq!(held.modifiers(), Modifiers::control());
        held.set(Modifier::Control, true);
        held.set(Modifier::Platform, false);
        assert_eq!(held.modifiers(), Modifiers::control());
        held.set(Modifier::Control, false);
        assert_eq!(held.modifiers(), Modifiers::default());
    }
}
