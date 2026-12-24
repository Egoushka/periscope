//! Key names and modifiers mapped to CDP `Input.dispatchKeyEvent` fields and BiDi key codepoints.

use serde_json::{json, Value};

use crate::error::{Error, Result};
use crate::types::MouseButton;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Mods {
    pub alt: bool,
    pub ctrl: bool,
    pub meta: bool,
    pub shift: bool,
}

impl Mods {
    /// CDP `modifiers` bit mask: Alt 1, Ctrl 2, Meta 4, Shift 8.
    pub fn cdp(self) -> u32 {
        (self.alt as u32) | (self.ctrl as u32) << 1 | (self.meta as u32) << 2 | (self.shift as u32) << 3
    }

    /// Modifier key names in press order.
    pub fn names(self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.ctrl {
            v.push("Control");
        }
        if self.shift {
            v.push("Shift");
        }
        if self.alt {
            v.push("Alt");
        }
        if self.meta {
            v.push("Meta");
        }
        v
    }

    /// Sets or clears the modifier named by `name`; false when the name is not a modifier key.
    pub(crate) fn set_named(&mut self, name: &str, on: bool) -> bool {
        match name.to_ascii_lowercase().as_str() {
            "control" | "ctrl" => self.ctrl = on,
            "shift" => self.shift = on,
            "alt" | "option" => self.alt = on,
            "meta" | "cmd" | "command" | "super" => self.meta = on,
            "controlormeta" => {
                if cfg!(target_os = "macos") {
                    self.meta = on;
                } else {
                    self.ctrl = on;
                }
            }
            _ => return false,
        }
        true
    }
}

/// Modifier names, as `locator.click({ modifiers })` takes them, as a bit mask.
pub(crate) fn from_names(names: &[String]) -> Result<Mods> {
    let mut mods = Mods::default();
    for name in names {
        if !mods.set_named(name, true) {
            return Err(Error::Unsupported(format!("unknown modifier \"{name}\"")));
        }
    }
    Ok(mods)
}

/// `Control+a` -> (ctrl, "a"). A trailing `+` key (`Control++`) is the plus sign.
pub(crate) fn parse_key(spec: &str) -> Result<(Mods, String)> {
    let mut mods = Mods::default();
    let mut rest = spec;
    loop {
        let Some(i) = rest.find('+') else { break };
        if i == 0 || i + 1 >= rest.len() {
            break;
        }
        let head = &rest[..i];
        let tail = &rest[i + 1..];
        match head.to_ascii_lowercase().as_str() {
            "control" | "ctrl" => mods.ctrl = true,
            "shift" => mods.shift = true,
            "alt" | "option" => mods.alt = true,
            "meta" | "cmd" | "command" | "super" => mods.meta = true,
            "controlormeta" => {
                if cfg!(target_os = "macos") {
                    mods.meta = true;
                } else {
                    mods.ctrl = true;
                }
            }
            _ => return Err(Error::Unsupported("unknown modifier in key".to_string())),
        }
        rest = tail;
    }
    if rest.is_empty() {
        return Err(Error::Unsupported("empty key".to_string()));
    }
    Ok((mods, canonical(rest)))
}

fn canonical(name: &str) -> String {
    let n = match name.to_ascii_lowercase().as_str() {
        "enter" | "return" => "Enter",
        "tab" => "Tab",
        "esc" | "escape" => "Escape",
        "backspace" => "Backspace",
        "delete" | "del" => "Delete",
        "space" | "spacebar" => " ",
        "up" | "arrowup" => "ArrowUp",
        "down" | "arrowdown" => "ArrowDown",
        "left" | "arrowleft" => "ArrowLeft",
        "right" | "arrowright" => "ArrowRight",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "control" | "ctrl" => "Control",
        "shift" => "Shift",
        "alt" | "option" => "Alt",
        "meta" | "cmd" | "command" => "Meta",
        _ => return name.to_string(),
    };
    n.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CdpKey {
    pub key: String,
    pub code: String,
    pub vk: u32,
    /// Text a keypress inserts (printable keys, Enter, Tab).
    pub text: Option<String>,
}

pub(crate) fn cdp_key(name: &str) -> CdpKey {
    let fixed = |key: &str, code: &str, vk: u32, text: Option<&str>| CdpKey { key: key.into(), code: code.into(), vk, text: text.map(str::to_string) };
    match name {
        "Enter" => fixed("Enter", "Enter", 13, Some("\r")),
        "Tab" => fixed("Tab", "Tab", 9, Some("\t")),
        "Escape" => fixed("Escape", "Escape", 27, None),
        "Backspace" => fixed("Backspace", "Backspace", 8, None),
        "Delete" => fixed("Delete", "Delete", 46, None),
        "ArrowLeft" => fixed("ArrowLeft", "ArrowLeft", 37, None),
        "ArrowUp" => fixed("ArrowUp", "ArrowUp", 38, None),
        "ArrowRight" => fixed("ArrowRight", "ArrowRight", 39, None),
        "ArrowDown" => fixed("ArrowDown", "ArrowDown", 40, None),
        "Home" => fixed("Home", "Home", 36, None),
        "End" => fixed("End", "End", 35, None),
        "PageUp" => fixed("PageUp", "PageUp", 33, None),
        "PageDown" => fixed("PageDown", "PageDown", 34, None),
        "Control" => fixed("Control", "ControlLeft", 17, None),
        "Shift" => fixed("Shift", "ShiftLeft", 16, None),
        "Alt" => fixed("Alt", "AltLeft", 18, None),
        "Meta" => fixed("Meta", "MetaLeft", 91, None),
        " " => fixed(" ", "Space", 32, Some(" ")),
        s => {
            let mut chars = s.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => {
                    let (code, vk) = if c.is_ascii_alphabetic() {
                        (format!("Key{}", c.to_ascii_uppercase()), c.to_ascii_uppercase() as u32)
                    } else if c.is_ascii_digit() {
                        (format!("Digit{c}"), c as u32)
                    } else {
                        (String::new(), 0)
                    };
                    CdpKey { key: s.into(), code, vk, text: Some(s.into()) }
                }
                _ => CdpKey { key: s.into(), code: s.into(), vk: 0, text: None },
            }
        }
    }
}

/// A chord the engine itself maps to copy, cut or paste. The engine has one clipboard for every session on it, so these keys are never sent.
pub(crate) fn uses_clipboard(mods: Mods, key: &str) -> bool {
    match key.to_ascii_lowercase().as_str() {
        "c" | "x" | "v" | "keyc" | "keyx" | "keyv" => mods.ctrl || mods.meta,
        "insert" => mods.ctrl || mods.shift,
        "delete" => mods.shift,
        "copy" | "cut" | "paste" => true,
        _ => false,
    }
}

/// Editing command Chromium needs for a shortcut in headless mode (no OS keymap).
pub(crate) fn shortcut_command(mods: Mods, key: &str) -> Option<&'static str> {
    if !(mods.ctrl || mods.meta) || mods.alt {
        return None;
    }
    match (key.to_ascii_lowercase().as_str(), mods.shift) {
        ("a", false) => Some("selectAll"),
        // No copy, cut or paste: those commands use the browser process's one clipboard, which every person's session on the engine shares.
        ("z", false) => Some("undo"),
        ("z", true) | ("y", false) => Some("redo"),
        _ => None,
    }
}

/// `Input.dispatchKeyEvent` params for one phase. `kind` is `down`, `up`.
pub(crate) fn cdp_key_event(kind: &str, mods: Mods, key: &str) -> Value {
    let k = cdp_key(key);
    let is_modifier = matches!(key, "Control" | "Shift" | "Alt" | "Meta");
    // Ctrl/Meta chords must not insert text.
    let text = if mods.ctrl || mods.meta || mods.alt { None } else { k.text.clone() };
    let ty = match (kind, &text) {
        ("up", _) => "keyUp",
        (_, Some(_)) => "keyDown",
        _ => "rawKeyDown",
    };
    let mut p = json!({
        "type": ty,
        "modifiers": mods.cdp(),
        "key": k.key,
        "code": k.code,
        "windowsVirtualKeyCode": k.vk,
        "nativeVirtualKeyCode": k.vk,
    });
    if kind == "down" {
        if let Some(t) = text {
            let t = if mods.shift && t.chars().count() == 1 { t.to_uppercase() } else { t };
            p["text"] = json!(t);
            p["unmodifiedText"] = json!(k.text.unwrap_or_default());
        }
        if !is_modifier {
            if let Some(c) = shortcut_command(mods, key) {
                p["commands"] = json!([c]);
            }
        }
    }
    p
}

pub(crate) fn cdp_button(b: MouseButton) -> &'static str {
    match b {
        MouseButton::Left => "left",
        MouseButton::Middle => "middle",
        MouseButton::Right => "right",
    }
}

/// CDP `buttons` bit mask while a button is held.
pub(crate) fn cdp_buttons(b: MouseButton) -> u32 {
    match b {
        MouseButton::Left => 1,
        MouseButton::Right => 2,
        MouseButton::Middle => 4,
    }
}

#[allow(dead_code)] // used by the BiDi backend
/// WebDriver BiDi key value (private-use codepoints for named keys).
pub(crate) fn bidi_key(name: &str) -> String {
    let c = match name {
        "Enter" => "\u{E007}",
        "Tab" => "\u{E004}",
        "Escape" => "\u{E00C}",
        "Backspace" => "\u{E003}",
        "Delete" => "\u{E017}",
        "ArrowLeft" => "\u{E012}",
        "ArrowUp" => "\u{E013}",
        "ArrowRight" => "\u{E014}",
        "ArrowDown" => "\u{E015}",
        "Home" => "\u{E011}",
        "End" => "\u{E010}",
        "PageUp" => "\u{E00E}",
        "PageDown" => "\u{E00F}",
        "Control" => "\u{E009}",
        "Shift" => "\u{E008}",
        "Alt" => "\u{E00A}",
        "Meta" => "\u{E03D}",
        other => return other.to_string(),
    };
    c.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chords() {
        let (m, k) = parse_key("Control+a").unwrap();
        assert!(m.ctrl && !m.shift);
        assert_eq!(k, "a");
        let (m, k) = parse_key("ctrl+Shift+Tab").unwrap();
        assert_eq!((m.ctrl, m.shift, k.as_str()), (true, true, "Tab"));
        let (m, k) = parse_key("ControlOrMeta+k").unwrap();
        assert_eq!((m.ctrl, m.meta, k.as_str()), (!cfg!(target_os = "macos"), cfg!(target_os = "macos"), "k"));
        assert_eq!(parse_key("Enter").unwrap().1, "Enter");
        assert_eq!(parse_key("esc").unwrap().1, "Escape");
        assert_eq!(parse_key("+").unwrap().1, "+");
        assert_eq!(parse_key("Control++").unwrap().1, "+");
        assert!(parse_key("Hyper+a").is_err());
        assert!(parse_key("").is_err());
    }

    #[test]
    fn clipboard_chords_are_recognised() {
        for spec in ["Control+c", "Control+x", "Control+v", "Meta+V", "Control+Shift+v", "Shift+Insert", "Control+Insert", "Shift+Delete", "Paste"] {
            let (m, k) = parse_key(spec).unwrap();
            assert!(uses_clipboard(m, &k), "{spec}");
        }
        for spec in ["c", "v", "Control+a", "Delete", "Insert", "Shift+v", "Alt+c"] {
            let (m, k) = parse_key(spec).unwrap();
            assert!(!uses_clipboard(m, &k), "{spec}");
        }
    }

    #[test]
    fn modifier_mask() {
        let m = Mods { alt: true, ctrl: true, meta: true, shift: true };
        assert_eq!(m.cdp(), 15);
        assert_eq!(Mods { ctrl: true, ..Default::default() }.cdp(), 2);
        assert_eq!(Mods { shift: true, ..Default::default() }.cdp(), 8);
        assert_eq!(Mods::default().cdp(), 0);
    }

    #[test]
    fn cdp_keys() {
        let k = cdp_key("Enter");
        assert_eq!((k.vk, k.text.as_deref()), (13, Some("\r")));
        let k = cdp_key("a");
        assert_eq!((k.code.as_str(), k.vk, k.text.as_deref()), ("KeyA", 65, Some("a")));
        assert_eq!(cdp_key("7").code, "Digit7");
        assert_eq!(cdp_key("ArrowDown").vk, 40);
        assert_eq!(cdp_key("Escape").text, None);
    }

    #[test]
    fn key_events() {
        let e = cdp_key_event("down", Mods::default(), "a");
        assert_eq!(e["type"], "keyDown");
        assert_eq!(e["text"], "a");
        let e = cdp_key_event("down", Mods { ctrl: true, ..Default::default() }, "a");
        assert_eq!(e["type"], "rawKeyDown");
        assert!(e.get("text").is_none());
        assert_eq!(e["commands"][0], "selectAll");
        assert_eq!(e["modifiers"], 2);
        let e = cdp_key_event("up", Mods::default(), "Enter");
        assert_eq!(e["type"], "keyUp");
        assert_eq!(cdp_key_event("down", Mods { shift: true, ..Default::default() }, "a")["text"], "A");
        assert_eq!(cdp_key_event("down", Mods::default(), "Escape")["type"], "rawKeyDown");
    }

    #[test]
    fn bidi_codepoints() {
        assert_eq!(bidi_key("Enter"), "\u{E007}");
        assert_eq!(bidi_key("ArrowDown"), "\u{E015}");
        assert_eq!(bidi_key("Meta"), "\u{E03D}");
        assert_eq!(bidi_key("x"), "x");
    }

    #[test]
    fn buttons() {
        assert_eq!(cdp_button(MouseButton::Right), "right");
        assert_eq!(cdp_buttons(MouseButton::Left), 1);
    }
}
