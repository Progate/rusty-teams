//! BrowserOS（wasm32-browseros-linux-musl）の windowserver に繋ぐ表示の口。
//!
//! BrowserOS には Wayland・X11 のライブラリも GPU も無い。窓は windowserver（`DISPLAY` の TCP の 1 行ずつの頼み）から
//! もらい、絵は CPU で塗って窓の画素ファイルに書く。窓 1 枚 = 接続 1 本なので、ここ（アプリ全体）が持つのは
//! 開いている窓の一覧と、窓を回す時計と、貼り付け板だけ。

mod atlas;
mod keymap;
mod protocol;
mod renderer;
mod window;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use calloop::{LoopHandle, RegistrationToken};
use gpui::{
    AnyWindowHandle, Bounds, ClipboardItem, CursorStyle, DisplayId, GraphicalEnvironment, Pixels,
    PlatformDisplay, PlatformWindow, Point, Size, WindowKind,
    WindowParams, px, size,
};
use uuid::Uuid;

use self::window::{BrowserOsWindow, BrowserOsWindowInner, OpenOptions, cursor_shape};
use super::LinuxCommon;
use self::protocol::encode_text;

/// 窓を回す間隔（知らせを読み、GPUI に次の絵を頼む）
const FRAME_INTERVAL: Duration = Duration::from_micros(1_000_000 / 60);

/// 画面の画素と見た目の 1px の比。ホストが渡す（`GDK_SCALE` か `WINIT_SCALE_FACTOR`）
fn scale_factor() -> f32 {
    ["GPUI_SCALE_FACTOR", "GDK_SCALE", "WINIT_SCALE_FACTOR"]
        .iter()
        .find_map(|name| std::env::var(name).ok()?.parse::<f32>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(1.0)
}

/// 画面（windowserver の画面 0）。広さは最初の窓が `watch` で知ったもの
#[derive(Debug)]
pub(crate) struct BrowserOsDisplay {
    size: Rc<Cell<Size<Pixels>>>,
}

impl PlatformDisplay for BrowserOsDisplay {
    fn id(&self) -> DisplayId {
        DisplayId::new(0)
    }

    fn uuid(&self) -> anyhow::Result<Uuid> {
        Ok(Uuid::nil())
    }

    fn bounds(&self) -> Bounds<Pixels> {
        Bounds {
            origin: Point::default(),
            size: self.size.get(),
        }
    }
}

pub(crate) struct BrowserOsConnection {
    handle: LoopHandle<'static, ()>,
    timer: Option<RegistrationToken>,
    environment: GraphicalEnvironment,
    display: Rc<dyn PlatformDisplay>,
    /// 画面の広さ（論理の画素）。窓が知るまでは仮の広さ
    screen: Rc<Cell<Size<Pixels>>>,
    /// 画面の広さを見張る窓を開いたか
    watching: Cell<bool>,
    windows: Rc<RefCell<Vec<Weak<BrowserOsWindowInner>>>>,
    clipboard: Rc<RefCell<Option<String>>>,
    /// 開いている窓が持つ写し。数で窓があるかを知る
    window_lease: Rc<()>,
    cursor_style: RefCell<CursorStyle>,
}

impl BrowserOsConnection {
    pub(crate) fn attach(
        handle: LoopHandle<'static, ()>,
        _common: Rc<RefCell<LinuxCommon>>,
        environment: &GraphicalEnvironment,
    ) -> anyhow::Result<Self> {
        let windows: Rc<RefCell<Vec<Weak<BrowserOsWindowInner>>>> = Rc::default();
        let timer = handle
            .insert_source(calloop::timer::Timer::immediate(), {
                let windows = Rc::downgrade(&windows);
                move |mut deadline, (), _| {
                    let Some(windows) = windows.upgrade() else {
                        return calloop::timer::TimeoutAction::Drop;
                    };
                    let open: Vec<Rc<BrowserOsWindowInner>> = {
                        let mut windows = windows.borrow_mut();
                        windows.retain(|window| window.upgrade().is_some_and(|window| !window.closed.get()));
                        windows.iter().filter_map(Weak::upgrade).collect()
                    };
                    for window in &open {
                        window.process();
                        if !window.closed.get() {
                            window.refresh();
                        }
                    }
                    let now = Instant::now();
                    while deadline <= now {
                        deadline += FRAME_INTERVAL;
                    }
                    calloop::timer::TimeoutAction::ToInstant(deadline)
                }
            })
            .map_err(|error| anyhow::anyhow!("could not start the window timer: {error}"))?;
        let screen = Rc::new(Cell::new(size(px(1280.), px(800.))));
        Ok(Self {
            handle,
            timer: Some(timer),
            environment: environment.clone(),
            display: Rc::new(BrowserOsDisplay { size: screen.clone() }),
            screen,
            watching: Cell::new(false),
            windows,
            clipboard: Rc::default(),
            window_lease: Rc::new(()),
            cursor_style: RefCell::new(CursorStyle::Arrow),
        })
    }

    fn open(&self) -> Vec<Rc<BrowserOsWindowInner>> {
        self.windows
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|window| !window.closed.get())
            .collect()
    }

    pub(crate) fn compositor_name(&self) -> &'static str {
        "BrowserOS windowserver"
    }

    pub(crate) fn has_windows(&self) -> bool {
        Rc::strong_count(&self.window_lease) > 1
    }

    pub(crate) fn graphical_environment(&self) -> GraphicalEnvironment {
        self.environment.clone()
    }

    pub(crate) fn keyboard_layout(&self) -> Box<dyn gpui::PlatformKeyboardLayout> {
        Box::new(super::LinuxKeyboardLayout::new("us".into()))
    }

    pub(crate) fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        vec![self.display.clone()]
    }

    pub(crate) fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(self.display.clone())
    }

    pub(crate) fn open_window(
        &self,
        handle: AnyWindowHandle,
        params: WindowParams,
    ) -> anyhow::Result<Box<dyn PlatformWindow>> {
        let display = self
            .environment
            .x11_display
            .as_ref()
            .and_then(|display| display.to_str())
            .map(str::to_owned);
        let overlay = params.kind == WindowKind::PopUp;
        let options = OpenOptions {
            bounds: params.bounds,
            scale: scale_factor(),
            app_id: params.app_id.clone(),
            overlay,
            // GPUI は背景の透け方を窓を作った後に言う（`set_background_appearance`）。係を通さない窓は透けるものとして頼む
            transparent: overlay,
            // GPUI が自分で題名の帯を描く窓（`appears_transparent`）と、係を通さない窓には飾りを付けてもらわない
            undecorated: overlay
                || params
                    .titlebar
                    .as_ref()
                    .is_some_and(|titlebar| titlebar.appears_transparent),
            watch_screen: !overlay && !self.watching.get(),
        };
        let watch_screen = options.watch_screen;
        let window = BrowserOsWindow::open(
            handle,
            display.as_deref(),
            options,
            self.display.clone(),
            self.screen.clone(),
            self.clipboard.clone(),
            self.window_lease.clone(),
        )?;
        if watch_screen {
            self.watching.set(true);
        }
        self.windows.borrow_mut().push(Rc::downgrade(&window.0));
        let shape = cursor_shape(*self.cursor_style.borrow());
        window.0.send(&format!("cursor-shape {} {shape}", window.0.id()));
        Ok(Box::new(window))
    }

    pub(crate) fn active_window(&self) -> Option<AnyWindowHandle> {
        self.open()
            .into_iter()
            .find(|window| window.is_active())
            .map(|window| window.handle)
    }

    pub(crate) fn window_stack(&self) -> Option<Vec<AnyWindowHandle>> {
        Some(self.open().into_iter().map(|window| window.handle).collect())
    }

    pub(crate) fn set_cursor_style(&self, style: CursorStyle) {
        if *self.cursor_style.borrow() == style {
            return;
        }
        *self.cursor_style.borrow_mut() = style;
        let shape = cursor_shape(style);
        for window in self.open() {
            window.send(&format!("cursor-shape {} {shape}", window.id()));
        }
    }

    pub(crate) fn hide_cursor_until_mouse_moves(&self) {}

    pub(crate) fn is_cursor_visible(&self) -> bool {
        true
    }

    pub(crate) fn open_uri(&self, uri: &str) {
        // 世界の xdg-open に任せる（無ければ何もしない）
        let _ = std::process::Command::new("xdg-open").arg(uri).spawn();
    }

    pub(crate) fn reveal_path(&self, path: PathBuf) {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }

    pub(crate) fn write_to_primary(&self, _item: ClipboardItem) {}

    pub(crate) fn write_to_clipboard(&self, item: ClipboardItem) {
        let Some(text) = item.text() else { return };
        *self.clipboard.borrow_mut() = Some(text.clone());
        // windowserver は焦点のある窓からの `clipboard-set` だけを受ける
        let windows = self.open();
        if let Some(window) = windows.iter().find(|window| window.is_active()).or(windows.first()) {
            window.send(&format!("clipboard-set {} {}", window.id(), encode_text(&text)));
        }
    }

    pub(crate) fn read_from_primary(&self) -> Option<ClipboardItem> {
        None
    }

    pub(crate) fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        self.clipboard.borrow().clone().map(ClipboardItem::new_string)
    }
}

impl Drop for BrowserOsConnection {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            self.handle.remove(timer);
        }
    }
}
