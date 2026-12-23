use crate::model::{KeyEvent, Modifiers};

pub const VK_BACK: u32 = 0x08;
pub const VK_TAB: u32 = 0x09;
pub const VK_RETURN: u32 = 0x0D;
pub const VK_SHIFT: u32 = 0x10;
pub const VK_CONTROL: u32 = 0x11;
pub const VK_MENU: u32 = 0x12;
pub const VK_CAPITAL: u32 = 0x14;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_SPACE: u32 = 0x20;
pub const VK_PRIOR: u32 = 0x21;
pub const VK_NEXT: u32 = 0x22;
pub const VK_END: u32 = 0x23;
pub const VK_HOME: u32 = 0x24;
pub const VK_LEFT: u32 = 0x25;
pub const VK_UP: u32 = 0x26;
pub const VK_RIGHT: u32 = 0x27;
pub const VK_DOWN: u32 = 0x28;
pub const VK_INSERT: u32 = 0x2D;
pub const VK_DELETE: u32 = 0x2E;

pub const XK_SPACE: u32 = 0x0020;
pub const XK_RETURN: u32 = 0xFF0D;
pub const XK_BACKSPACE: u32 = 0xFF08;
pub const XK_TAB: u32 = 0xFF09;
pub const XK_ESCAPE: u32 = 0xFF1B;
pub const XK_LEFT: u32 = 0xFF51;
pub const XK_UP: u32 = 0xFF52;
pub const XK_RIGHT: u32 = 0xFF53;
pub const XK_DOWN: u32 = 0xFF54;
pub const XK_PRIOR: u32 = 0xFF55;
pub const XK_NEXT: u32 = 0xFF56;
pub const XK_END: u32 = 0xFF57;
pub const XK_HOME: u32 = 0xFF50;
pub const XK_INSERT: u32 = 0xFF63;
pub const XK_DELETE: u32 = 0xFFFF;

pub fn is_shift_left(vk: u32, scan_code: u32) -> bool {
    vk == VK_SHIFT && scan_code == 0x2A
}

pub fn is_letter_or_digit(vk: u32) -> bool {
    (0x41..=0x5A).contains(&vk) || (0x30..=0x39).contains(&vk)
}

pub fn is_printable_key(vk: u32) -> bool {
    is_letter_or_digit(vk)
        || matches!(
            vk,
            0xBA..=0xC0 | 0xDB..=0xDE | VK_SPACE
        )
}

pub fn map_key(vk: u32, modifiers: Modifiers) -> Option<KeyEvent> {
    let keysym = match vk {
        0x41..=0x5A => 0x61 + (vk - 0x41),
        0x30..=0x39 => 0x30 + (vk - 0x30),
        VK_SPACE => XK_SPACE,
        VK_RETURN => XK_RETURN,
        VK_BACK => XK_BACKSPACE,
        VK_TAB => XK_TAB,
        VK_ESCAPE => XK_ESCAPE,
        VK_LEFT => XK_LEFT,
        VK_UP => XK_UP,
        VK_RIGHT => XK_RIGHT,
        VK_DOWN => XK_DOWN,
        VK_PRIOR => XK_PRIOR,
        VK_NEXT => XK_NEXT,
        VK_END => XK_END,
        VK_HOME => XK_HOME,
        VK_INSERT => XK_INSERT,
        VK_DELETE => XK_DELETE,
        0xBA => 0x3B,
        0xBB => 0x3D,
        0xBC => 0x2C,
        0xBD => 0x2D,
        0xBE => 0x2E,
        0xBF => 0x2F,
        0xC0 => 0x60,
        0xDB => 0x5B,
        0xDC => 0x5C,
        0xDD => 0x5D,
        0xDE => 0x27,
        _ => return None,
    };

    Some(KeyEvent::new(keysym, modifiers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_letters_to_lowercase_keysyms() {
        let event = map_key(0x41, Modifiers::default()).expect("A should map");
        assert_eq!(event.keysym, 0x61);
        let event = map_key(0x5A, Modifiers::default()).expect("Z should map");
        assert_eq!(event.keysym, 0x7A);
    }

    #[test]
    fn maps_digits_and_control_keys() {
        assert_eq!(map_key(0x31, Modifiers::default()).expect("1 should map").keysym, 0x31);
        assert_eq!(
            map_key(VK_RETURN, Modifiers::default())
                .expect("return should map")
                .keysym,
            XK_RETURN
        );
        assert_eq!(
            map_key(VK_BACK, Modifiers::default())
                .expect("backspace should map")
                .keysym,
            XK_BACKSPACE
        );
    }

    #[test]
    fn left_shift_is_not_a_rime_key() {
        assert!(is_shift_left(VK_SHIFT, 0x2A));
        assert!(!is_shift_left(VK_SHIFT, 0x36));
        assert!(map_key(VK_SHIFT, Modifiers::default()).is_none());
    }
}
