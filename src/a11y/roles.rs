//! AT-SPI roles and states, by their numbers on the wire.

pub mod role {
    pub const CHECK_BOX: u32 = 7;
    pub const CHECK_MENU_ITEM: u32 = 8;
    pub const COMBO_BOX: u32 = 11;
    pub const DIALOG: u32 = 16;
    pub const FRAME: u32 = 23;
    pub const ICON: u32 = 26;
    pub const LIST_ITEM: u32 = 32;
    pub const MENU: u32 = 33;
    pub const MENU_ITEM: u32 = 35;
    pub const PAGE_TAB: u32 = 37;
    pub const PASSWORD_TEXT: u32 = 40;
    pub const PUSH_BUTTON: u32 = 43;
    pub const RADIO_BUTTON: u32 = 44;
    pub const RADIO_MENU_ITEM: u32 = 45;
    pub const SCROLL_PANE: u32 = 49;
    pub const SLIDER: u32 = 51;
    pub const SPIN_BUTTON: u32 = 52;
    pub const TABLE_CELL: u32 = 56;
    pub const TERMINAL: u32 = 60;
    pub const TEXT: u32 = 61;
    pub const TOGGLE_BUTTON: u32 = 62;
    pub const VIEWPORT: u32 = 68;
    pub const WINDOW: u32 = 69;
    pub const APPLICATION: u32 = 75;
    pub const AUTOCOMPLETE: u32 = 76;
    pub const ENTRY: u32 = 79;
    pub const DOCUMENT_FRAME: u32 = 82;
    pub const LINK: u32 = 88;
    pub const TREE_ITEM: u32 = 91;
    pub const DOCUMENT_WEB: u32 = 95;
    pub const LIST_BOX: u32 = 98;
    pub const PUSH_BUTTON_MENU: u32 = 129;
    pub const SWITCH: u32 = 130;

    /// Things worth a label: what people click.
    pub const CLICKABLE: &[u32] = &[
        PUSH_BUTTON,
        PUSH_BUTTON_MENU,
        TOGGLE_BUTTON,
        SWITCH,
        CHECK_BOX,
        RADIO_BUTTON,
        LINK,
        MENU,
        MENU_ITEM,
        CHECK_MENU_ITEM,
        RADIO_MENU_ITEM,
        PAGE_TAB,
        COMBO_BOX,
        ENTRY,
        PASSWORD_TEXT,
        SPIN_BUTTON,
        SLIDER,
        LIST_ITEM,
        TREE_ITEM,
        TABLE_CELL,
        ICON,
        AUTOCOMPLETE,
    ];

    /// Areas that scroll.
    pub const SCROLLABLE: &[u32] = &[SCROLL_PANE, DOCUMENT_WEB, DOCUMENT_FRAME, TERMINAL];

    /// Whether an element with this role and these states gets a label (or
    /// counts as a scrollable area). GTK 3 text fields have the plain
    /// "text" role, so text counts too when it's editable.
    pub fn wanted(r: u32, states: super::state::States) -> bool {
        CLICKABLE.contains(&r)
            || SCROLLABLE.contains(&r)
            || (r == TEXT && states.has(super::state::EDITABLE))
    }

    /// Places you type into. Clicking one ends a click chain.
    pub fn is_text_input(r: u32) -> bool {
        matches!(r, ENTRY | PASSWORD_TEXT | TEXT | SPIN_BUTTON | AUTOCOMPLETE | TERMINAL)
    }

    /// Short name used in `homing dump`.
    pub fn name(r: u32) -> &'static str {
        match r {
            CHECK_BOX => "check box",
            CHECK_MENU_ITEM => "check menu item",
            COMBO_BOX => "combo box",
            DIALOG => "dialog",
            FRAME => "frame",
            ICON => "icon",
            LIST_ITEM => "list item",
            MENU => "menu",
            MENU_ITEM => "menu item",
            PAGE_TAB => "tab",
            PASSWORD_TEXT => "password",
            PUSH_BUTTON => "button",
            RADIO_BUTTON => "radio button",
            RADIO_MENU_ITEM => "radio menu item",
            SCROLL_PANE => "scroll pane",
            SLIDER => "slider",
            SPIN_BUTTON => "spin button",
            TABLE_CELL => "cell",
            TERMINAL => "terminal",
            TEXT => "text",
            TOGGLE_BUTTON => "toggle button",
            VIEWPORT => "viewport",
            WINDOW => "window",
            APPLICATION => "application",
            AUTOCOMPLETE => "autocomplete",
            ENTRY => "entry",
            DOCUMENT_FRAME => "document",
            LINK => "link",
            TREE_ITEM => "tree item",
            DOCUMENT_WEB => "web page",
            LIST_BOX => "list box",
            PUSH_BUTTON_MENU => "menu button",
            SWITCH => "switch",
            _ => "element",
        }
    }

    /// The role bit set AT-SPI match rules use: five 32-bit words.
    pub fn bitset(roles: &[u32]) -> [i32; 5] {
        let mut words = [0u32; 5];
        for &r in roles {
            if r < 160 {
                words[(r / 32) as usize] |= 1 << (r % 32);
            }
        }
        words.map(|w| w as i32)
    }
}

pub mod state {
    pub const ACTIVE: u32 = 1;
    pub const EDITABLE: u32 = 7;
    pub const DEFUNCT: u32 = 6;
    pub const ICONIFIED: u32 = 15;
    pub const SHOWING: u32 = 25;
    pub const VISIBLE: u32 = 30;

    /// A state set as it comes off the wire (two 32-bit words).
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct States(pub u64);

    impl States {
        pub fn from_words(words: &[u32]) -> States {
            let lo = words.first().copied().unwrap_or(0) as u64;
            let hi = words.get(1).copied().unwrap_or(0) as u64;
            States(lo | hi << 32)
        }
        pub fn has(self, s: u32) -> bool {
            s < 64 && self.0 & (1 << s) != 0
        }
        /// On screen as far as the app knows.
        pub fn shown(self) -> bool {
            self.has(SHOWING) && self.has(VISIBLE) && !self.has(DEFUNCT)
        }
    }

    pub fn words(states: &[u32]) -> [i32; 2] {
        let mut v = 0u64;
        for &s in states {
            v |= 1 << s;
        }
        [v as u32 as i32, (v >> 32) as u32 as i32]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitsets_match_libatspi() {
        // What libatspi sends for SHOWING + VISIBLE.
        assert_eq!(state::words(&[state::SHOWING, state::VISIBLE]), [1107296256, 0]);
        let b = role::bitset(&[role::PUSH_BUTTON, role::LINK, role::SWITCH]);
        assert_eq!(b[1], 1 << (43 - 32));
        assert_eq!(b[2], 1 << (88 - 64));
        assert_eq!(b[4], 1 << (130 - 128));
    }

    #[test]
    fn editable_text_is_wanted() {
        use state::States;
        let editable = States(1 << state::EDITABLE);
        assert!(role::wanted(role::TEXT, editable));
        assert!(!role::wanted(role::TEXT, States::default()), "plain text isn't");
        assert!(role::wanted(role::PUSH_BUTTON, States::default()));
    }

    #[test]
    fn states_from_the_wire() {
        let s = state::States::from_words(&[1 << 25 | 1 << 30, 0]);
        assert!(s.shown());
        assert!(!state::States::from_words(&[1 << 25, 0]).shown());
        assert!(!state::States::from_words(&[1 << 25 | 1 << 30 | 1 << 6]).shown());
    }
}
