//! BrowserOS の windowserver との 1 本の接続（窓 1 枚につき 1 本）。
//!
//! windowserver は `DISPLAY`（`host:port.N`）の TCP で 1 行ずつの文字の頼みと知らせを受け渡し、窓の画素は
//! `surface` の返事に書かれたファイルに置く。ここは行の読み書きと画素ファイルへの書き込みだけを持ち、
//! 行の意味（入力をどう GPUI の出来事にするか）は `window.rs` が持つ。

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

const DEFAULT_DISPLAY: &str = "127.0.0.1:6000";

/// 窓をもらうのを待つ上限。windowserver が居なければ `surface` は返ってこない
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);

/// windowserver から届いた 1 行
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ServerMessage {
    Surface {
        id: u32,
        path: String,
        width: u32,
        height: u32,
    },
    Configure {
        width: u32,
        height: u32,
    },
    Focus {
        focused: bool,
    },
    /// `button` は X と同じ番号（1 左・2 中・3 右・8 戻る・9 進む）。動いただけの知らせは 0
    Pointer {
        phase: PointerPhase,
        x: f32,
        y: f32,
        button: u32,
    },
    Leave,
    /// 画面の広さ（`watch` を送った接続に、送った直後と広さが変わったときに届く）
    Screen {
        width: u32,
        height: u32,
    },
    Scroll {
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
    },
    /// `code` は evdev のキー番号。`text` はその打鍵が産んだ文字、`symbol` はホストの配列で決まったそのキーの記号
    /// （Ctrl・Alt・⌘ は効かず Shift は効く）
    Key {
        state: KeyState,
        code: u16,
        text: Option<String>,
        symbol: Option<String>,
    },
    /// IME の確定
    Text {
        text: String,
    },
    /// IME の変換中の文字
    Preedit {
        text: String,
    },
    /// 貼り付け板の中身（変わったときと、焦点が来たときに届く）
    Selection {
        text: String,
    },
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PointerPhase {
    Down,
    Move,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyState {
    Down,
    Up,
    Repeat,
}

/// `%XX` をほどく（windowserver の `encodeText` と対）
pub(crate) fn decode_text(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if let Some(value) = bytes
                .get(index + 1..index + 3)
                .and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok())
            {
                out.push(value);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 英数字以外を `%XX` にする（行が空白区切りなので）
pub(crate) fn encode_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub(crate) fn parse_line(line: &str) -> Option<ServerMessage> {
    let mut fields = line.split_ascii_whitespace();
    let kind = fields.next()?;
    let id: u32 = fields.next()?.parse().ok()?;
    let rest: Vec<&str> = fields.collect();
    let number = |at: usize| -> Option<f32> { rest.get(at)?.parse::<f32>().ok() };
    let integer = |at: usize| -> Option<u32> { rest.get(at)?.parse::<u32>().ok() };
    let text = |at: usize| decode_text(rest.get(at).copied().unwrap_or(""));
    Some(match kind {
        "surface" => ServerMessage::Surface {
            id,
            path: (*rest.first()?).to_owned(),
            width: integer(1)?,
            height: integer(2)?,
        },
        "configure" => ServerMessage::Configure {
            width: integer(0)?,
            height: integer(1)?,
        },
        "focus" => ServerMessage::Focus {
            focused: *rest.first()? == "in",
        },
        "pointer" => ServerMessage::Pointer {
            phase: match *rest.first()? {
                "down" => PointerPhase::Down,
                "move" => PointerPhase::Move,
                "up" => PointerPhase::Up,
                _ => return None,
            },
            x: number(1)?,
            y: number(2)?,
            button: integer(3).unwrap_or(1),
        },
        "leave" => ServerMessage::Leave,
        "screen" => ServerMessage::Screen {
            width: integer(0)?,
            height: integer(1)?,
        },
        "scroll" => ServerMessage::Scroll {
            x: number(0)?,
            y: number(1)?,
            delta_x: number(2)?,
            delta_y: number(3)?,
        },
        "key" => {
            let state = match *rest.first()? {
                "down" => KeyState::Down,
                "up" => KeyState::Up,
                "repeat" => KeyState::Repeat,
                _ => return None,
            };
            let code = rest.get(1)?.parse().ok()?;
            // 記号の欄があるときは、文字と記号の 2 つの欄が `=` で始まり、文字の無いキーも文字の欄を空で残す
            let field = |at: usize| {
                Some(decode_text(rest.get(at)?.strip_prefix('=')?)).filter(|value| !value.is_empty())
            };
            let (text, symbol) = match rest.get(3) {
                Some(_) => (field(2), field(3)),
                None => (rest.get(2).map(|text| decode_text(text)), None),
            };
            ServerMessage::Key {
                state,
                code,
                text,
                symbol,
            }
        }
        "text" => ServerMessage::Text { text: text(0) },
        "preedit" => ServerMessage::Preedit { text: text(0) },
        "selection" | "clipboard" => ServerMessage::Selection { text: text(0) },
        "close" => ServerMessage::Close,
        _ => return None,
    })
}

/// 繋ぐ windowserver と、窓を置く画面
#[derive(Debug, PartialEq)]
struct Display {
    /// `/dev/tcp/<host>/<port>`
    path: String,
    /// `host:port.N` の N。読めなければ 0
    screen: u32,
}

/// `DISPLAY`（`host:port.N`）を読む
fn parse_display(display: &str) -> Display {
    let (host, rest) = display.rsplit_once(':').unwrap_or(("", display));
    let host = if host.is_empty() { "127.0.0.1" } else { host };
    let (port, screen) = rest.split_once('.').unwrap_or((rest, ""));
    let port: u16 = port
        .parse()
        .ok()
        .filter(|port| *port != 0)
        .unwrap_or(6000);
    Display {
        path: format!("/dev/tcp/{host}/{port}"),
        screen: screen.parse().unwrap_or(0),
    }
}

/// 窓を 1 つ頼む行。画面 0 は言わない
/// 窓を頼む行。`flags` は `argb`・`override`・`undecorated` など（→ browser-os の windowserver の `surface`）
fn surface_request(width: u32, height: u32, screen: u32, flags: &[&str]) -> String {
    let mut line = format!("surface {width} {height}");
    for flag in flags {
        line.push(' ');
        line.push_str(flag);
    }
    if screen != 0 {
        line.push_str(&format!(" screen={screen}"));
    }
    line.push('\n');
    line
}

/// 窓を頼む前に送る行。言わないと `key` にホストの配列の記号が乗らない
const KEY_SYMBOLS_REQUEST: &str = "key-symbols\n";

fn set_nonblocking(file: &File) -> io::Result<()> {
    let fd = file.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(crate) struct Connection {
    socket: File,
    /// 行の途中で切れて届いたぶん
    pending: Vec<u8>,
    /// 画素のファイル。`surface` の返事で決まる
    pixels: File,
    pub(crate) id: u32,
    pub(crate) closed: bool,
}

impl Connection {
    /// `display`（`DISPLAY` の値）の windowserver に繋いで窓を 1 つもらう（`0 0` なら画面いっぱい）。
    /// 返事（`surface`）が来るまでここで待ち、もらった窓の大きさ（画素）を返す
    pub(crate) fn open(
        display: Option<&str>,
        width: u32,
        height: u32,
        flags: &[&str],
    ) -> io::Result<(Self, u32, u32)> {
        let Display { path, screen } = parse_display(display.unwrap_or(DEFAULT_DISPLAY));
        let mut socket = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("could not connect to the window server at {path}: {error}"),
                )
            })?;
        set_nonblocking(&socket)?;
        socket.write_all(
            format!("{KEY_SYMBOLS_REQUEST}{}", surface_request(width, height, screen, flags)).as_bytes(),
        )?;

        let started = Instant::now();
        let mut pending = Vec::new();
        loop {
            read_available(&mut socket, &mut pending)?;
            while let Some(line) = take_line(&mut pending) {
                if let Some(ServerMessage::Surface {
                    id,
                    path,
                    width,
                    height,
                }) = parse_line(&line)
                {
                    let pixels = OpenOptions::new().write(true).open(&path)?;
                    // 後ろに続く行（係は直後に `configure`・`focus` を送る）は `pending` に残したまま渡す
                    return Ok((
                        Self {
                            socket,
                            pending,
                            pixels,
                            id,
                            closed: false,
                        },
                        width,
                        height,
                    ));
                }
            }
            if started.elapsed() > OPEN_TIMEOUT {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the window server did not answer `surface`",
                ));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    pub(crate) fn send(&mut self, line: &str) {
        let mut bytes = line.as_bytes().to_vec();
        bytes.push(b'\n');
        let mut written = 0;
        // nonblocking なので書き切れないことがある。行を割ると係が読み違えるので書き切る
        while written < bytes.len() {
            match self.socket.write(&bytes[written..]) {
                Ok(0) => return,
                Ok(count) => written += count,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => {
                    self.closed = true;
                    return;
                }
            }
        }
    }

    /// 届いているぶんの行を読む。**待たない**
    pub(crate) fn poll(&mut self) -> Vec<ServerMessage> {
        if read_available(&mut self.socket, &mut self.pending).is_err() {
            self.closed = true;
        }
        let mut messages = Vec::new();
        while let Some(line) = take_line(&mut self.pending) {
            if let Some(message) = parse_line(&line) {
                messages.push(message);
            }
        }
        messages
    }

    /// 窓の `y` 行目から `rgba` を置き、「この行を書き換えた」と言う
    pub(crate) fn present(&mut self, rgba: &[u8], width: u32, y: u32, height: u32) {
        let stride = u64::from(width) * 4;
        if self.pixels.seek(SeekFrom::Start(u64::from(y) * stride)).is_err() {
            return;
        }
        if self.pixels.write_all(rgba).is_err() {
            return;
        }
        let id = self.id;
        self.send(&format!("commit {id} {y} {height}"));
    }
}

/// 読めるだけ読む。**接続が閉じたら `Err`**
fn read_available(socket: &mut File, pending: &mut Vec<u8>) -> io::Result<()> {
    let mut buffer = [0u8; 16 * 1024];
    let mut any = false;
    loop {
        match socket.read(&mut buffer) {
            Ok(0) if any => return Ok(()),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "window server closed",
                ));
            }
            // 短く読めても続けて読む。BrowserOS のソケットは書かれた単位（係の 1 行）で返す
            Ok(count) => {
                pending.extend_from_slice(&buffer[..count]);
                any = true;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}

fn take_line(pending: &mut Vec<u8>) -> Option<String> {
    loop {
        let index = pending.iter().position(|byte| *byte == b'\n')?;
        let line: Vec<u8> = pending.drain(..=index).collect();
        let line = String::from_utf8_lossy(&line[..line.len() - 1])
            .trim()
            .to_owned();
        if !line.is_empty() {
            return Some(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_server_lines() {
        assert_eq!(
            parse_line("surface 3 /dev/shm/windows/6000/3 800 600"),
            Some(ServerMessage::Surface {
                id: 3,
                path: "/dev/shm/windows/6000/3".into(),
                width: 800,
                height: 600
            })
        );
        assert_eq!(
            parse_line("pointer 3 down 10 20 3"),
            Some(ServerMessage::Pointer {
                phase: PointerPhase::Down,
                x: 10.0,
                y: 20.0,
                button: 3
            })
        );
        assert_eq!(
            parse_line("key 3 down 40 =%3A =%3A"),
            Some(ServerMessage::Key {
                state: KeyState::Down,
                code: 40,
                text: Some(":".into()),
                symbol: Some(":".into())
            })
        );
        assert_eq!(
            parse_line("key 3 down 39 = =%3B"),
            Some(ServerMessage::Key {
                state: KeyState::Down,
                code: 39,
                text: None,
                symbol: Some(";".into())
            })
        );
        assert_eq!(
            parse_line("text 3 %E3%81%82"),
            Some(ServerMessage::Text { text: "あ".into() })
        );
        assert_eq!(parse_line("bogus 3"), None);
    }

    #[test]
    fn reads_the_screen_from_display() {
        assert_eq!(
            parse_display("127.0.0.1:6000.2"),
            Display {
                path: "/dev/tcp/127.0.0.1/6000".into(),
                screen: 2
            }
        );
        assert_eq!(
            parse_display(":6001"),
            Display {
                path: "/dev/tcp/127.0.0.1/6001".into(),
                screen: 0
            }
        );
    }

    #[test]
    fn encodes_text() {
        assert_eq!(encode_text("a b"), "a%20b");
        assert_eq!(decode_text(&encode_text("改行\nと 100%")), "改行\nと 100%");
    }
}
