# rusty-teams on BrowserOS

This branch (`browseros`) builds the app for BrowserOS, the Linux-like OS that runs inside a web page
(`wasm32-browseros-linux-musl`, see Progate/packages `packages/browser-teams`). It never talks to
Microsoft: it talks to a Teams-compatible server instead (see "Server" below), and calling, camera, microphone
and screen sharing are stand-ins.

The target reports `target_os = "linux"`, `target_env = "musl"`, `target_family = "unix"` and `"wasm"`,
`target_arch = "wasm32"`, `target_vendor = "browseros"`. Crates that read `target_family = "wasm"` or
`target_arch = "wasm32"` as "a web page" are narrowed to `not(target_vendor = "browseros")`, so the target
takes their Linux paths.

## Server

`crates/session/src/server.rs`. Every request to a Microsoft host keeps its path and query and goes to
`TEAMS_SERVER` (default `http://127.0.0.1:8100`); plain HTTP is allowed there. The push socket (Trouter's
socket.io framing) goes to the same server over `ws://`. There is no sign-in: `ServerTransport` stands where the
signed-in web app would be and answers every token script with a placeholder JWT, which the server does not
check. `--demo`, `--personal` and `--endpoint` are ignored, and the store lives in memory, so the server is the
only copy of the chats.

## Window and drawing

`vendor/gpui-pre-linux/src/linux/browseros/` is a GPUI backend for the BrowserOS windowserver: one TCP
connection per window, a line protocol, and a shared-memory buffer the app draws into.

- `protocol.rs`: the connection (`surface` / `configure` / `pointer` / `key` / `text` / `selection` /
  `screen` …).
- `renderer.rs`: GPUI's scene drawn on the CPU (a port of the wgpu backend's shaders: quads, shadows,
  underlines, glyphs, images, paths), split into row bands over rayon.
- `atlas.rs`: the sprite atlas, kept in memory.
- `keymap.rs`: evdev key codes to GPUI keys. The host's ⌘ is handed to GPUI as Ctrl (`window.rs`), since the app
  carries the Linux key bindings.
- `window.rs` / `mod.rs`: `PlatformWindow` and the display connection. A `WindowKind::PopUp` window (the
  notification toasts) asks for an override window and places itself. The first window watches the screen
  size. A window that draws its own title bar is undecorated and uses `move` for `start_window_move`.

The backend is chosen when a windowed mode is asked for (`select_backend`). `gpui-pre-wgpu` gives only its
cosmic-text text system on this target. The default UI family is Noto Sans JP, which BrowserOS installs.

## Crates changed in `vendor/`

| crate | change |
| --- | --- |
| gpui-pre, gpui-base, gpui-component, gpui-kit, gpui-kit-assets, gpui-pre-platform, gpui-pre-scheduler, gpui-pre-reqwest, gpui-pre-reqwest-client | wasm cfgs narrowed to the web |
| gpui-pre-linux | the BrowserOS backend above |
| gpui-pre-wgpu | wgpu off on BrowserOS; the text system stays |
| libwebrtc | `src/browseros/` stand-ins (the native library is `src/lib_native.rs`) |
| tokio | the signal driver duplicates its receiver with `fcntl(F_DUPFD_CLOEXEC)` |
| async-channel, async-lock, event-listener, event-listener-strategy, instant, socket2 | wasm cfgs narrowed to the web |

The std of this target refuses `OwnedFd::try_clone` on every wasm32 (Unsupported), which is why tokio and
mio duplicate descriptors themselves.

## Crates taken from Progate forks (`[patch.crates-io]`, pinned by SHA)

| crate | fork |
| --- | --- |
| libc | Progate/rust-libc: BrowserOS's musl read with the riscv32 definitions (upstream reads wasm32 musl as WALI) |
| mio | Progate/mio `browseros-1.2.5`: epoll on this target, `try_clone` by `fcntl` |
| rustix, linux-raw-sys | Progate/rustix, Progate/linux-raw-sys |
| blocking | Progate/blocking: a thread pool on this target |
| dirs | Progate/dirs-rs |

## App crates

The interface calls the app "Teams Simulator" ("Teams シミュレーター" in Japanese): `app_name` in
`crates/app-base/locales/` and `localized_app_name` in `crates/app-base/src/lib.rs`. The ids and paths stay
`rusty-teams`, because the desktop and saved settings refer to them.

The Microsoft Teams logo (`crates/app/assets/icon/microsoft-teams-256.png`) is not built in on BrowserOS, and the
app icon setting offers only the Rusty Teams icon (`crates/app-base/src/appearance.rs`).

`crates/app`, `crates/app-base` and `crates/app-state` keep their Linux-only parts (the hidden Teams web
login, Wayland and X11 clipboard and notification paths, PulseAudio) under
`all(target_os = "linux", not(target_vendor = "browseros"))`. `crates/calling` has `src/browseros/`
stand-ins for calls, audio, video, camera and screen capture.
