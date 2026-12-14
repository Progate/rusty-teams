//! evdev のキー番号（`linux/input-event-codes.h` の `KEY_*`）から GPUI のキーの名前へ。
//!
//! windowserver が送るのは物理キーの番号で、打った文字は打鍵に添えて（`key … =<文字> =<記号>`）、IME の確定は `text` で届く。
//! だからここは「どのキーか」だけを決め、文字はホストが添えたものだけを使う（US 配列の文字を補うと二重に打たれる）。

/// 修飾キー
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Modifier {
    Shift,
    Control,
    Alt,
    /// macOS の ⌘・Windows のキー。ホストは ⌘ を `KEY_LEFTMETA`（125）で送る
    Platform,
    CapsLock,
}

pub(crate) fn modifier(code: u16) -> Option<Modifier> {
    Some(match code {
        42 | 54 => Modifier::Shift,
        29 | 97 => Modifier::Control,
        56 | 100 => Modifier::Alt,
        125 | 126 => Modifier::Platform,
        58 => Modifier::CapsLock,
        _ => return None,
    })
}

/// 文字を打たないキーの名前（GPUI の keymap が使う名前）
pub(crate) fn named_key(code: u16) -> Option<&'static str> {
    Some(match code {
        1 => "escape",
        14 => "backspace",
        15 => "tab",
        28 | 96 => "enter",
        57 => "space",
        59 => "f1",
        60 => "f2",
        61 => "f3",
        62 => "f4",
        63 => "f5",
        64 => "f6",
        65 => "f7",
        66 => "f8",
        67 => "f9",
        68 => "f10",
        87 => "f11",
        88 => "f12",
        102 => "home",
        103 => "up",
        104 => "pageup",
        105 => "left",
        106 => "right",
        107 => "end",
        108 => "down",
        109 => "pagedown",
        110 => "insert",
        111 => "delete",
        127 => "menu",
        158 => "back",
        159 => "forward",
        _ => return None,
    })
}

/// US 配列でそのキーの位置にある文字（Shift なし）。ホストが記号を添えなかったキーの名前に使う
pub(crate) fn us_key(code: u16) -> Option<&'static str> {
    Some(match code {
        2 => "1",
        3 => "2",
        4 => "3",
        5 => "4",
        6 => "5",
        7 => "6",
        8 => "7",
        9 => "8",
        10 => "9",
        11 => "0",
        12 => "-",
        13 => "=",
        16 => "q",
        17 => "w",
        18 => "e",
        19 => "r",
        20 => "t",
        21 => "y",
        22 => "u",
        23 => "i",
        24 => "o",
        25 => "p",
        26 => "[",
        27 => "]",
        30 => "a",
        31 => "s",
        32 => "d",
        33 => "f",
        34 => "g",
        35 => "h",
        36 => "j",
        37 => "k",
        38 => "l",
        39 => ";",
        40 => "'",
        41 => "`",
        43 => "\\",
        44 => "z",
        45 => "x",
        46 => "c",
        47 => "v",
        48 => "b",
        49 => "n",
        50 => "m",
        51 => ",",
        52 => ".",
        53 => "/",
        55 => "*",
        74 => "-",
        78 => "+",
        98 => "/",
        _ => return None,
    })
}

/// 打鍵の GPUI のキーの名前。`symbol` はホストが添えたそのキーの記号（Shift は効いている）。
///
/// GPUI の Linux 版と同じく、英字は Shift を外した小文字にする（Shift は修飾として別に持つ）。英字でない記号は
/// ホストの記号をそのまま使い、JIS の `:` のキーは `:` になる
pub(crate) fn key_name(code: u16, symbol: Option<&str>) -> Option<String> {
    if let Some(name) = named_key(code) {
        return Some(name.to_owned());
    }
    if let Some(symbol) = symbol {
        let mut chars = symbol.chars();
        if let (Some(first), None) = (chars.next(), chars.clone().next()) {
            if first.is_alphabetic() {
                return Some(first.to_lowercase().collect());
            }
            return Some(symbol.to_owned());
        }
    }
    us_key(code).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keys() {
        assert_eq!(key_name(30, Some("A")).as_deref(), Some("a"));
        assert_eq!(key_name(30, None).as_deref(), Some("a"));
        assert_eq!(key_name(28, Some("\r")).as_deref(), Some("enter"));
        assert_eq!(key_name(40, Some(":")).as_deref(), Some(":"));
        assert_eq!(key_name(105, None).as_deref(), Some("left"));
        assert_eq!(key_name(240, None), None);
    }
}
