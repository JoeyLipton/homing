//! The settings window: a sidebar of pages, each page a column of cards.

use super::{Ctx, UiCmd, app_mark, wordmark};
use crate::config::{Action, ImageDetection, PointerAfter, Screen, Theme, clean_label_chars};
use crate::scene::{self, LabelStyle};
use crate::setup::WinState;
use crate::ui::icons::{self, Icon};
use crate::ui::style::*;
use crate::ui::widgets::{self, ButtonStyle, FieldEvent, TextBuf};
use crate::ui::{Col, FontKind, R, Ui, id, idn};
use crate::x11::keys;

pub const WIDTH: f32 = 800.0;
pub const HEIGHT: f32 = 560.0;
const SIDEBAR: f32 = 206.0;
const X0: f32 = SIDEBAR + 28.0;
const CW: f32 = WIDTH - X0 - 28.0;
const TOP: f32 = 72.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    General,
    Clicking,
    Scrolling,
    Windows,
    Shortcuts,
    Apps,
    Stats,
    About,
}

impl Page {
    pub const ALL: [Page; 8] = [
        Page::General,
        Page::Clicking,
        Page::Scrolling,
        Page::Windows,
        Page::Shortcuts,
        Page::Apps,
        Page::Stats,
        Page::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Page::General => "General",
            Page::Clicking => "Clicking",
            Page::Scrolling => "Scrolling",
            Page::Windows => "Windows",
            Page::Shortcuts => "Shortcuts",
            Page::Apps => "Apps",
            Page::Stats => "Stats",
            Page::About => "About",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Page::General => Icon::Sliders,
            Page::Clicking => Icon::Pointer,
            Page::Scrolling => Icon::Scroll,
            Page::Windows => Icon::Windows,
            Page::Shortcuts => Icon::Keyboard,
            Page::Apps => Icon::Apps,
            Page::Stats => Icon::Chart,
            Page::About => Icon::Info,
        }
    }

    pub fn parse(s: &str) -> Option<Page> {
        Page::ALL.into_iter().find(|p| p.label().eq_ignore_ascii_case(s))
    }
}

pub struct Settings {
    pub page: Page,
    scroll: f32,
    content_h: f32,
    chars: TextBuf,
    chars_error: bool,
    scroll_keys: [TextBuf; 8],
    /// Each screen's keys as they're being edited, and what the config
    /// held when they were filled in.
    screen_keys: Vec<TextBuf>,
    screen_seen: Vec<Screen>,
    /// The screen row being dragged, and how far below the row's top it
    /// was picked up.
    drag: Option<(usize, f32)>,
    pub recording: Option<Action>,
    confirm: Option<&'static str>,
}

impl Settings {
    pub fn new(page: Page) -> Settings {
        Settings {
            page,
            scroll: 0.0,
            content_h: 0.0,
            chars: TextBuf::default(),
            chars_error: false,
            scroll_keys: Default::default(),
            screen_keys: Vec::new(),
            screen_seen: Vec::new(),
            drag: None,
            recording: None,
            confirm: None,
        }
    }

    pub fn show(&mut self, page: Page, cmds: &mut Vec<UiCmd>) {
        if self.page != page {
            self.page = page;
            self.scroll = 0.0;
            self.confirm = None;
        }
        if page == Page::Apps {
            cmds.push(UiCmd::RefreshApps);
        }
    }

    pub fn view(&mut self, ui: &mut Ui, ctx: &mut Ctx) {
        let full = R::new(0.5, 0.5, WIDTH - 1.0, HEIGHT - 1.0);
        ui.p.rrect_vgrad(full, 18.0, PANEL_TOP, PANEL_BOTTOM);
        ui.p.rrect(R::new(SIDEBAR, 0.5, WIDTH - SIDEBAR - 0.5, HEIGHT - 1.0), 0.0, CONTENT_SHADE);
        ui.p.rrect_stroke(full, 18.0, 1.0, PANEL_EDGE);
        ui.p.line(SIDEBAR, 14.0, SIDEBAR, HEIGHT - 14.0, 1.0, Col(255, 255, 255, 18));

        self.sidebar(ui, ctx);
        self.header(ui);

        let area = R::new(SIDEBAR + 1.0, TOP - 8.0, WIDTH - SIDEBAR - 2.0, HEIGHT - TOP + 7.0);
        if ui.raw_mouse().is_some_and(|(x, y)| area.contains(x, y)) && ui.scroll() != 0.0 {
            self.scroll += ui.scroll() * 48.0;
        }
        let max = (self.content_h - (HEIGHT - TOP - 18.0)).max(0.0);
        self.scroll = self.scroll.clamp(0.0, max);
        ui.p.set_clip(Some(area));
        ui.p.dy = TOP - self.scroll;
        let h = match self.page {
            Page::General => self.general(ui, ctx),
            Page::Clicking => self.clicking(ui, ctx),
            Page::Scrolling => self.scrolling(ui, ctx),
            Page::Windows => self.windows(ui, ctx),
            Page::Shortcuts => self.shortcuts(ui, ctx),
            Page::Apps => self.apps(ui, ctx),
            Page::Stats => self.stats(ui, ctx),
            Page::About => self.about(ui, ctx),
        };
        self.content_h = h;
        ui.p.dy = 0.0;
        ui.p.set_clip(None);
        if max > 0.0 {
            let track_h = HEIGHT - TOP - 24.0;
            let thumb = (track_h * (HEIGHT - TOP) / (self.content_h + 18.0)).max(28.0);
            let ty = TOP + (track_h - thumb) * (self.scroll / max);
            ui.p.rrect(R::new(WIDTH - 9.0, ty, 4.0, thumb), 2.0, Col(255, 255, 255, 40));
        }
    }

    fn sidebar(&mut self, ui: &mut Ui, ctx: &mut Ctx) {
        app_mark(ui, 34.0, 32.0, 28.0, !ctx.st.paused);
        let w = wordmark(ui, 56.0, 21.0, 18.0);
        ui.p.text(
            62.0 + w,
            27.0,
            concat!("v", env!("CARGO_PKG_VERSION")),
            FontKind::Medium,
            10.5,
            FAINT,
        );
        let mut y = 66.0;
        for (i, page) in Page::ALL.into_iter().enumerate() {
            let r = R::new(12.0, y, SIDEBAR - 24.0, 36.0);
            let resp = ui.interact(idn("side", i), r);
            let on = page == self.page;
            if on {
                ui.p.rrect(r, 10.0, Col(0, 0, 0, 70));
            } else if resp.hovered {
                ui.p.rrect(r, 10.0, Col(255, 255, 255, 14));
            }
            widgets::badge_icon(ui, page.icon(), r.x + 20.0, r.cy(), 10.5, on);
            ui.p.text_vc(r.x + 40.0, r.cy(), page.label(), FontKind::Medium, 13.0, TEXT);
            if resp.clicked {
                self.show(page, ctx.cmds);
                self.recording = None;
            }
            y += 38.0;
        }
        let state = if ctx.st.paused { "Paused" } else { "Running" };
        let dot = if ctx.st.paused { WARN } else { GOOD };
        ui.p.circle(26.0, HEIGHT - 32.0, 4.0, dot);
        ui.p.text_vc(36.0, HEIGHT - 32.0, state, FontKind::Medium, 12.0, MUTED);
    }

    fn header(&mut self, ui: &mut Ui) {
        let r = R::new(X0, 22.0, 30.0, 30.0);
        ui.p.rrect(r, 8.0, ACCENT);
        icons::draw(&mut ui.p, self.page.icon(), r.cx(), r.cy(), 17.0, WHITE);
        ui.p.text_vc(X0 + 42.0, r.cy(), self.page.label(), FontKind::Semi, 19.0, TEXT);
    }

    // ---- page helpers ----------------------------------------------------

    /// A card with a title and wrapped description, with `extra` pixels
    /// below for controls and `right` pixels kept free on the right.
    /// Returns the card and the y where the extra space starts.
    fn row(ui: &mut Ui, y: f32, title: &str, desc: &str, extra: f32, right: f32) -> (R, f32) {
        let lines = if desc.is_empty() {
            Vec::new()
        } else {
            ui.p.wrap(desc, FontKind::Medium, 11.5, CW - 32.0 - right)
        };
        let desc_h = lines.len() as f32 * 17.0;
        let h = 14.0 + 19.0 + desc_h + 12.0 + extra;
        let card = R::new(X0, y, CW, h);
        widgets::card(ui, card);
        ui.p.text(X0 + 16.0, y + 13.0, title, FontKind::Semi, 13.5, TEXT);
        for (i, l) in lines.iter().enumerate() {
            ui.p.text(X0 + 16.0, y + 34.0 + i as f32 * 17.0, l, FontKind::Medium, 11.5, MUTED);
        }
        (card, y + 34.0 + desc_h + 6.0)
    }

    fn toggle_row(ui: &mut Ui, y: f32, key: &str, title: &str, desc: &str, on: bool) -> (R, bool) {
        let (card, _) = Self::row(ui, y, title, desc, 0.0, 60.0);
        let clicked = widgets::toggle(ui, id(key), card.right() - 52.0, card.y + 15.0, on);
        (card, clicked)
    }

    /// A card with a segmented control under the text.
    fn choice_row(
        ui: &mut Ui,
        y: f32,
        key: &str,
        title: &str,
        desc: &str,
        labels: &[&str],
        sel: usize,
    ) -> (R, Option<usize>) {
        let (card, cy) = Self::row(ui, y, title, desc, 38.0, 0.0);
        let w = (labels.len() as f32 * 104.0).min(CW - 32.0);
        let picked =
            widgets::segmented(ui, id(key), R::new(X0 + 16.0, cy + 2.0, w, 30.0), labels, sel);
        (card, picked)
    }

    fn slider_row(
        ui: &mut Ui,
        y: f32,
        key: &str,
        title: &str,
        desc: &str,
        v: f32,
        text: &str,
    ) -> (R, Option<f32>) {
        let (card, cy) = Self::row(ui, y, title, desc, 30.0, 0.0);
        let r = R::new(X0 + 16.0, cy + 6.0, CW - 100.0, 16.0);
        let out = widgets::slider(ui, id(key), r, v, true);
        ui.p.text_right(card.right() - 16.0, r.cy(), text, FontKind::Semi, 12.5, TEXT);
        (card, out)
    }

    fn code(ui: &mut Ui, y: f32, lines: &[&str]) -> f32 {
        let r = R::new(X0, y, CW, lines.len() as f32 * 20.0 + 20.0);
        ui.p.rrect(r, 10.0, Col(0, 0, 0, 70));
        for (i, l) in lines.iter().enumerate() {
            ui.p.text(X0 + 14.0, y + 10.0 + i as f32 * 20.0, l, FontKind::Medium, 11.5, MUTED);
        }
        r.bottom()
    }

    /// A button that asks for a second click before doing something
    /// that can't be undone.
    fn confirm_button(&mut self, ui: &mut Ui, key: &'static str, r: R, label: &str) -> bool {
        let armed = self.confirm == Some(key);
        let text = if armed { "Click again to confirm" } else { label };
        if widgets::button(ui, id(key), r, text, ButtonStyle::Outline) {
            if armed {
                self.confirm = None;
                return true;
            }
            self.confirm = Some(key);
        }
        false
    }

    // ---- pages -----------------------------------------------------------

    fn general(&mut self, ui: &mut Ui, ctx: &mut Ctx) -> f32 {
        let mut y = 0.0;
        let (card, clicked) = Self::toggle_row(
            ui,
            y,
            "g.on",
            "Homing is on",
            "Turn it off to leave your shortcuts to other programs for a while. The tray menu still works.",
            !ctx.st.paused,
        );
        if clicked {
            ctx.send(UiCmd::TogglePause);
        }
        y = card.bottom() + 10.0;

        let (card, clicked) = Self::toggle_row(
            ui,
            y,
            "g.tray",
            "Tray icon",
            "Shows Homing in your bar's tray, with a menu for every mode.",
            ctx.cfg.tray_icon,
        );
        if clicked {
            ctx.cfg.tray_icon = !ctx.cfg.tray_icon;
            ctx.changed = true;
        }
        y = card.bottom() + 10.0;

        let desc = if ctx.st.sound_player {
            "A soft tick when Homing clicks, and a low bump when a key matches nothing."
        } else {
            "Needs pw-play, paplay or aplay, and none of them is installed."
        };
        let (card, clicked) = Self::toggle_row(ui, y, "g.sound", "Sounds", desc, ctx.cfg.sounds);
        if clicked {
            ctx.cfg.sounds = !ctx.cfg.sounds;
            ctx.changed = true;
        }
        y = card.bottom() + 10.0;

        let (card, clicked) = Self::toggle_row(
            ui,
            y,
            "g.stats",
            "Usage stats",
            "Counts clicks, scrolls and window switches per day. Only daily totals are kept, on this computer.",
            ctx.cfg.stats,
        );
        if clicked {
            ctx.cfg.stats = !ctx.cfg.stats;
            ctx.changed = true;
        }
        y = card.bottom() + 22.0;

        widgets::caption(ui, X0 + 4.0, y, "Start with i3");
        y += 20.0;
        ui.p.text(
            X0 + 4.0,
            y,
            "Add this line to ~/.config/i3/config:",
            FontKind::Medium,
            11.5,
            MUTED,
        );
        y += 22.0;
        y = Self::code(ui, y, &["exec --no-startup-id homing"]) + 14.0;
        let path = ui.p.ellipsize(
            &format!("Settings are saved in {}", ctx.st.config_path),
            FontKind::Medium,
            11.0,
            CW - 8.0,
        );
        ui.p.text(X0 + 4.0, y, &path, FontKind::Medium, 11.0, FAINT);
        y + 24.0
    }

    fn clicking(&mut self, ui: &mut Ui, ctx: &mut Ctx) -> f32 {
        let mut y = 0.0;
        // Label look, with a live preview on light and dark backgrounds.
        let (card, cy) = Self::row(ui, y, "Labels", "How labels look on screen.", 38.0 + 62.0, 0.0);
        let sel = Theme::ALL.iter().position(|&t| t == ctx.cfg.labels.theme).unwrap_or(0);
        let names: Vec<&str> = Theme::ALL.iter().map(|t| t.label()).collect();
        if let Some(i) = widgets::segmented(
            ui,
            id("c.theme"),
            R::new(X0 + 16.0, cy + 2.0, 416.0, 30.0),
            &names,
            sel,
        ) {
            ctx.cfg.labels.theme = Theme::ALL[i];
            ctx.changed = true;
        }
        let pv = R::new(X0 + 16.0, cy + 42.0, CW - 32.0, 52.0);
        let half = R::new(pv.x, pv.y, pv.w / 2.0, pv.h);
        ui.p.rrect(pv, 10.0, Col(22, 22, 26, 255));
        ui.p.rrect(half, 10.0, Col(244, 244, 247, 255));
        ui.p.rrect(R::new(half.right() - 12.0, half.y, 12.0, half.h), 0.0, Col(244, 244, 247, 255));
        let style = LabelStyle { theme: ctx.cfg.labels.theme, size: ctx.cfg.labels.size };
        for (i, text) in ["as", "df", "jk", "sl", "ag", "ow"].iter().enumerate() {
            let (w, h) = scene::label_size(ui.p.fonts, text, &style);
            let x = pv.x + 22.0 + i as f32 * (pv.w - 44.0) / 6.0 + 10.0;
            let rect = crate::a11y::Rect::new(x as i32, (pv.cy() - h as f32 / 2.0) as i32, w, h);
            let typed = usize::from(i == 2);
            let sprite = scene::Sprite {
                rect,
                kind: scene::Kind::Label { text: text.to_string(), typed, style, selected: false },
            };
            scene::draw(&mut ui.p, &sprite, (0, 0));
        }
        y = card.bottom() + 10.0;

        let size = ctx.cfg.labels.size;
        let (card, v) = Self::slider_row(
            ui,
            y,
            "c.size",
            "Label size",
            "",
            (size - 10.0) / 10.0,
            &format!("{size:.0} px"),
        );
        if let Some(v) = v {
            ctx.cfg.labels.size = (10.0 + v * 10.0).round();
            ctx.changed = true;
        }
        y = card.bottom() + 10.0;

        // Label keys.
        let (card, cy) = Self::row(
            ui,
            y,
            "Label keys",
            "The keys labels are made of, most comfortable first. Home row keys are fastest.",
            40.0,
            0.0,
        );
        if self.chars.text.is_empty() && !self.chars_error {
            self.chars.set(&ctx.cfg.labels.characters);
        }
        let fr = R::new(X0 + 16.0, cy + 2.0, CW - 160.0, 32.0);
        if widgets::text_field(ui, id("c.chars"), fr, &mut self.chars, "asdfjkl…")
            != FieldEvent::None
        {
            match clean_label_chars(&self.chars.text) {
                Some(c) => {
                    self.chars_error = false;
                    if c != ctx.cfg.labels.characters {
                        ctx.cfg.labels.characters = c;
                        ctx.changed = true;
                    }
                }
                None => self.chars_error = true,
            }
        }
        if self.chars_error {
            ui.p.text_vc(
                fr.right() + 12.0,
                fr.cy(),
                "Needs 2 or more",
                FontKind::Medium,
                11.5,
                DANGER,
            );
        } else if widgets::button(
            ui,
            id("c.chars.reset"),
            R::new(card.right() - 132.0, cy + 4.0, 116.0, 28.0),
            "Default",
            ButtonStyle::Outline,
        ) {
            ctx.cfg.labels.characters = crate::config::DEFAULT_CHARS.into();
            self.chars.set(crate::config::DEFAULT_CHARS);
            ctx.changed = true;
        }
        y = card.bottom() + 10.0;
        y = self.screen_keys_card(ui, ctx, y);

        let toggles: [(&str, &str, &str, bool); 5] = [
            (
                "c.chain",
                "Keep clicking",
                "After each click, show labels again until you press Escape. Stops after clicking into a text field.",
                ctx.cfg.click.chain,
            ),
            (
                "c.stable",
                "Stable labels",
                "The same keys for the same buttons, every time, so your fingers learn them.",
                ctx.cfg.labels.stable,
            ),
            (
                "c.hide",
                "Search first",
                "Hide labels until you type, then show only the ones that match.",
                ctx.cfg.labels.hide_until_typed,
            ),
            (
                "c.tray",
                "Label tray icons",
                "Put labels on the icons in your bar's tray too.",
                ctx.cfg.click.tray_icons,
            ),
            (
                "c.ahead",
                "Read windows ahead",
                "Read the windows you're not in while you work, so labels show at once. A window is read again once it stops changing.",
                ctx.cfg.click.read_ahead,
            ),
        ];
        for (key, title, desc, on) in toggles {
            let (card, clicked) = Self::toggle_row(ui, y, key, title, desc, on);
            if clicked {
                match key {
                    "c.chain" => ctx.cfg.click.chain = !on,
                    "c.stable" => ctx.cfg.labels.stable = !on,
                    "c.hide" => ctx.cfg.labels.hide_until_typed = !on,
                    "c.tray" => ctx.cfg.click.tray_icons = !on,
                    _ => ctx.cfg.click.read_ahead = !on,
                }
                ctx.changed = true;
            }
            y = card.bottom() + 10.0;
            if key == "c.stable" && on {
                // A forget button under the stable labels card.
                let n = ctx.st.remembered_labels;
                let r = R::new(X0 + 4.0, y - 2.0, 230.0, 28.0);
                if self.confirm_button(ui, "c.forget", r, &format!("Forget {n} remembered labels"))
                {
                    ctx.send(UiCmd::ClearLabels);
                }
                y += 36.0;
            }
        }

        let opts = [PointerAfter::Stay, PointerAfter::Return, PointerAfter::Hide];
        let sel = opts.iter().position(|&o| o == ctx.cfg.click.pointer_after).unwrap_or(0);
        let (card, picked) = Self::choice_row(
            ui,
            y,
            "c.pointer",
            "After a click, the pointer",
            "",
            &["Stays there", "Goes back", "Hides"],
            sel,
        );
        if let Some(i) = picked {
            ctx.cfg.click.pointer_after = opts[i];
            ctx.changed = true;
        }
        y = card.bottom() + 10.0;

        let opts = [ImageDetection::Auto, ImageDetection::Always, ImageDetection::Never];
        let sel = opts.iter().position(|&o| o == ctx.cfg.click.image_detection).unwrap_or(0);
        let (card, picked) = Self::choice_row(
            ui,
            y,
            "c.image",
            "Look at the picture",
            "For apps that don't tell Homing about their buttons, Homing finds words and icons in a picture of the window. It never leaves your computer.",
            &["When needed", "Always", "Never"],
            sel,
        );
        if let Some(i) = picked {
            ctx.cfg.click.image_detection = opts[i];
            ctx.changed = true;
        }
        card.bottom() + 10.0
    }

    /// Monitors in order of importance, and the keys each one's labels
    /// start with. Rows are dragged to reorder them.
    fn screen_keys_card(&mut self, ui: &mut Ui, ctx: &mut Ctx, y: f32) -> f32 {
        const ROW_H: f32 = 44.0;
        let screens = ctx.cfg.screens.clone();
        let editing = (0..self.screen_keys.len()).any(|i| ui.focused(idn("c.screen", i)));
        if screens != self.screen_seen && !editing && self.drag.is_none() {
            self.screen_keys = screens
                .iter()
                .map(|s| {
                    let mut b = TextBuf::default();
                    b.set(&s.keys);
                    b
                })
                .collect();
            self.screen_seen = screens.clone();
        }
        let rows = self.screen_keys.len().min(screens.len());
        let extra = if rows == 0 { 22.0 } else { rows as f32 * ROW_H + 44.0 };
        let (card, cy) = Self::row(
            ui,
            y,
            "Screens",
            "Drag your main screen to the top. With more than one screen, each one's labels start with keys of its own, so the first key tells you where a label is, and every label is two keys. The main screen gets the most keys, and the easiest ones.",
            extra,
            0.0,
        );
        if rows == 0 {
            self.drag = None;
            ui.p.text(
                X0 + 16.0,
                cy + 2.0,
                "Filled in the first time Homing sees more than one screen.",
                FontKind::Medium,
                11.5,
                MUTED,
            );
            return card.bottom() + 10.0;
        }
        let top = cy + 4.0;
        let slot = |i: usize| top + i as f32 * ROW_H;
        let mouse_y = ui.mouse().map(|m| m.1);
        // Where the dragged row would land, if one is being dragged.
        let drag = self.drag.filter(|(from, _)| *from < rows);
        let target = drag.and_then(|(_, off)| {
            let my = mouse_y?;
            Some(((my - off - top) / ROW_H).round().clamp(0.0, (rows - 1) as f32) as usize)
        });
        let mut held = None;
        let mut edits: Vec<(usize, String)> = Vec::new();
        // The dragged row is drawn last, on top of the others.
        let mut draw_order: Vec<usize> = (0..rows).collect();
        if let Some((from, _)) = drag {
            draw_order.retain(|&i| i != from);
            draw_order.push(from);
        }
        for i in draw_order {
            // Where this row shows: the others make room for the dragged one.
            let (pos, ry) = match (drag, target) {
                (Some((from, off)), Some(to)) => {
                    if i == from {
                        let ry = mouse_y.map_or(slot(i), |my| my - off);
                        (to, ry.clamp(slot(0), slot(rows - 1)))
                    } else {
                        let pos = if from < to && i > from && i <= to {
                            i - 1
                        } else if from > to && i >= to && i < from {
                            i + 1
                        } else {
                            i
                        };
                        (pos, slot(pos))
                    }
                }
                _ => (i, slot(i)),
            };
            let row = R::new(X0 + 8.0, ry, CW - 16.0, ROW_H - 6.0);
            let lifted = drag.is_some_and(|(from, _)| from == i);
            let grip = R::new(row.x, row.y, 220.0, row.h);
            let resp = ui.interact(idn("c.screen.drag", i), grip);
            if resp.pressed {
                held = Some(i);
            }
            let bg = if lifted {
                TILE_ACTIVE
            } else if resp.hovered {
                TILE_HOVER
            } else {
                ROW
            };
            ui.p.rrect(row, 8.0, bg);
            // Six dots: something to grab.
            for (dx, dy) in
                [(0.0, -5.0), (0.0, 0.0), (0.0, 5.0), (5.0, -5.0), (5.0, 0.0), (5.0, 5.0)]
            {
                ui.p.circle(row.x + 12.0 + dx, row.cy() + dy, 1.4, FAINT);
            }
            let name = &screens[i].name;
            let connected = ctx.st.screens.iter().any(|s| s == name);
            let mut x = row.x + 30.0;
            x += ui.p.text_vc(x, row.cy(), &format!("{}.", pos + 1), FontKind::Medium, 12.5, MUTED);
            x += 6.0;
            let shown = ui.p.ellipsize(name, FontKind::Semi, 12.5, 150.0);
            x += ui.p.text_vc(x, row.cy(), &shown, FontKind::Semi, 12.5, TEXT);
            if pos == 0 {
                let w = ui.p.text_w("Main", FontKind::Semi, 10.5) + 12.0;
                let badge = R::new(x + 8.0, row.cy() - 9.0, w, 18.0);
                ui.p.rrect(badge, 9.0, ACCENT_DEEP);
                ui.p.text_center(badge, "Main", FontKind::Semi, 10.5, WHITE);
            } else if !connected {
                ui.p.text_vc(x + 8.0, row.cy(), "not connected", FontKind::Medium, 11.0, FAINT);
            }
            let fr = R::new(X0 + 290.0, row.cy() - 15.0, CW - 314.0, 30.0);
            if widgets::text_field(ui, idn("c.screen", i), fr, &mut self.screen_keys[i], "")
                != FieldEvent::None
                && let Some(keys) = clean_label_chars(&self.screen_keys[i].text)
            {
                edits.push((i, keys));
            }
        }
        for (i, keys) in edits {
            if ctx.cfg.screens[i].keys != keys {
                ctx.cfg.screens[i].keys = keys;
                ctx.changed = true;
            }
        }
        match (self.drag, held) {
            (None, Some(i)) => self.drag = mouse_y.map(|my| (i, my - slot(i))),
            (Some((from, _)), None) => {
                // Let go: move it, and share the keys out again in the new order.
                if let Some(to) = target
                    && to != from
                    && from < ctx.cfg.screens.len()
                {
                    let s = ctx.cfg.screens.remove(from);
                    ctx.cfg.screens.insert(to.min(ctx.cfg.screens.len()), s);
                    for s in &mut ctx.cfg.screens {
                        s.keys.clear();
                    }
                    ctx.changed = true;
                }
                self.drag = None;
            }
            _ => {}
        }
        let by = slot(rows) + 4.0;
        if widgets::button(
            ui,
            id("c.screens.reset"),
            R::new(X0 + 16.0, by, 150.0, 28.0),
            "Split them again",
            ButtonStyle::Outline,
        ) {
            for s in &mut ctx.cfg.screens {
                s.keys.clear();
            }
            ctx.changed = true;
        }
        card.bottom() + 10.0
    }

    fn scrolling(&mut self, ui: &mut Ui, ctx: &mut Ctx) -> f32 {
        let mut y = 0.0;
        let s = ctx.cfg.scroll.speed;
        let (card, v) = Self::slider_row(
            ui,
            y,
            "s.speed",
            "Speed",
            "How fast holding a key scrolls.",
            (s as f32 - 1.0) / 9.0,
            &s.to_string(),
        );
        if let Some(v) = v {
            ctx.cfg.scroll.speed = (1.0 + v * 9.0).round() as u8;
            ctx.changed = true;
        }
        y = card.bottom() + 10.0;
        let s = ctx.cfg.scroll.dash_speed;
        let (card, v) = Self::slider_row(
            ui,
            y,
            "s.dash",
            "Speed with Shift",
            "Hold Shift for this speed instead.",
            (s as f32 - 1.0) / 9.0,
            &s.to_string(),
        );
        if let Some(v) = v {
            ctx.cfg.scroll.dash_speed = (1.0 + v * 9.0).round() as u8;
            ctx.changed = true;
        }
        y = card.bottom() + 10.0;
        let (card, clicked) = Self::toggle_row(
            ui,
            y,
            "s.numbers",
            "Number scrollable areas",
            "When a window has more than one area that scrolls, type its number to switch.",
            ctx.cfg.scroll.show_numbers,
        );
        if clicked {
            ctx.cfg.scroll.show_numbers = !ctx.cfg.scroll.show_numbers;
            ctx.changed = true;
        }
        y = card.bottom() + 10.0;
        let opts = [0u32, 3, 5, 10];
        let sel = opts.iter().position(|&o| o == ctx.cfg.scroll.auto_exit).unwrap_or(0);
        let (card, picked) = Self::choice_row(
            ui,
            y,
            "s.exit",
            "Leave scroll mode",
            "After this long without a key press.",
            &["Never", "3 seconds", "5 seconds", "10 seconds"],
            sel,
        );
        if let Some(i) = picked {
            ctx.cfg.scroll.auto_exit = opts[i];
            ctx.changed = true;
        }
        y = card.bottom() + 22.0;

        widgets::caption(ui, X0 + 4.0, y, "Keys");
        y += 20.0;
        let k = &ctx.cfg.scroll.keys;
        let values =
            [&k.down, &k.up, &k.left, &k.right, &k.half_down, &k.half_up, &k.top, &k.bottom];
        let names =
            ["Down", "Up", "Left", "Right", "Half page down", "Half page up", "Top", "Bottom"];
        let card = R::new(X0, y, CW, 4.0 * 44.0 + 12.0);
        widgets::card(ui, card);
        let mut edits: Vec<(usize, String)> = Vec::new();
        for i in 0..8 {
            if self.scroll_keys[i].text.is_empty()
                && !values[i].is_empty()
                && !ui.focused(idn("s.key", i))
            {
                self.scroll_keys[i].set(values[i]);
            }
            let col = i % 2;
            let row = i / 2;
            let x = X0 + 16.0 + col as f32 * (CW / 2.0);
            let cy = y + 28.0 + row as f32 * 44.0;
            ui.p.text_vc(x, cy, names[i], FontKind::Medium, 12.5, TEXT);
            let fr = R::new(x + CW / 2.0 - 100.0, cy - 15.0, 70.0, 30.0);
            if widgets::text_field(ui, idn("s.key", i), fr, &mut self.scroll_keys[i], "")
                == FieldEvent::Edited
            {
                let t: String = self.scroll_keys[i]
                    .text
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .take(2)
                    .collect();
                if !t.is_empty() {
                    edits.push((i, t));
                }
            }
        }
        for (i, t) in edits {
            let k = &mut ctx.cfg.scroll.keys;
            let slot = [
                &mut k.down,
                &mut k.up,
                &mut k.left,
                &mut k.right,
                &mut k.half_down,
                &mut k.half_up,
                &mut k.top,
                &mut k.bottom,
            ];
            *slot.into_iter().nth(i).expect("8 keys") = t;
            ctx.changed = true;
        }
        y = card.bottom() + 10.0;
        ui.p.text(
            X0 + 4.0,
            y,
            "Arrow keys always work too. Escape, q or Return leaves.",
            FontKind::Medium,
            11.0,
            FAINT,
        );
        y + 24.0
    }

    fn windows(&mut self, ui: &mut Ui, ctx: &mut Ctx) -> f32 {
        let mut y = 0.0;
        let (card, clicked) = Self::toggle_row(
            ui,
            y,
            "w.all",
            "Every workspace",
            "Show windows from hidden workspaces too, not just the ones on screen.",
            ctx.cfg.windows.all_workspaces,
        );
        if clicked {
            ctx.cfg.windows.all_workspaces = !ctx.cfg.windows.all_workspaces;
            ctx.changed = true;
        }
        y = card.bottom() + 10.0;
        let (card, clicked) = Self::toggle_row(
            ui,
            y,
            "w.thumbs",
            "Window pictures",
            "Keep a small picture of each window from the last time it was on screen, to show in the overview. Pictures stay in memory and are never saved.",
            ctx.cfg.windows.thumbnails,
        );
        if clicked {
            ctx.cfg.windows.thumbnails = !ctx.cfg.windows.thumbnails;
            ctx.changed = true;
            if !ctx.cfg.windows.thumbnails {
                ctx.send(UiCmd::ClearThumbs);
            }
        }
        y = card.bottom() + 10.0;
        if widgets::button(
            ui,
            id("w.forget"),
            R::new(X0 + 4.0, y, 160.0, 28.0),
            "Forget pictures",
            ButtonStyle::Outline,
        ) {
            ctx.send(UiCmd::ClearThumbs);
        }
        y += 48.0;
        widgets::caption(ui, X0 + 4.0, y, "In the overview");
        y += 20.0;
        Self::code(
            ui,
            y,
            &[
                "Type a label        go to that window",
                "Shift + label       bring it to this workspace",
                "/ then a few letters    find a window by title or app",
            ],
        )
    }

    fn shortcuts(&mut self, ui: &mut Ui, ctx: &mut Ctx) -> f32 {
        let mut y = 0.0;
        let (card, clicked) = Self::toggle_row(
            ui,
            y,
            "k.on",
            "Shortcuts",
            "Keys that i3 or another program already uses can't be taken; they show as \"In use\".",
            ctx.cfg.shortcuts.enabled,
        );
        if clicked {
            ctx.cfg.shortcuts.enabled = !ctx.cfg.shortcuts.enabled;
            ctx.changed = true;
            ctx.send(UiCmd::Regrab);
        }
        y = card.bottom() + 10.0;

        // While recording, the next key that isn't a modifier becomes the shortcut.
        if let Some(action) = self.recording {
            for k in ui.keys().to_vec() {
                let mods = k.mods & keys::RELEVANT_MODS;
                if mods == 0 && k.base == keys::sym::ESCAPE {
                    self.recording = None;
                } else if mods == 0
                    && (k.base == keys::sym::BACKSPACE || k.base == keys::sym::DELETE)
                {
                    ctx.cfg.shortcuts.set(action, String::new());
                    self.recording = None;
                } else if !keys::is_modifier(k.base)
                    && let Some(s) = keys::format_hotkey(keys::Hotkey { mods, keysym: k.base })
                {
                    ctx.cfg.shortcuts.set(action, s);
                    self.recording = None;
                } else {
                    continue;
                }
                ctx.changed = true;
                ctx.send(UiCmd::Regrab);
                break;
            }
        }

        let card = R::new(X0, y, CW, Action::ALL.len() as f32 * 46.0 + 8.0);
        widgets::card(ui, card);
        for (i, a) in Action::ALL.into_iter().enumerate() {
            let cy = y + 27.0 + i as f32 * 46.0;
            if i > 0 {
                ui.p.line(
                    X0 + 16.0,
                    cy - 23.0,
                    card.right() - 16.0,
                    cy - 23.0,
                    1.0,
                    Col(255, 255, 255, 14),
                );
            }
            ui.p.text_vc(X0 + 16.0, cy, a.label(), FontKind::Semi, 13.0, TEXT);
            let b = R::new(card.right() - 226.0, cy - 15.0, 210.0, 30.0);
            let rec = self.recording == Some(a);
            let resp = ui.interact(idn("k.key", i), b);
            ui.p.rrect(
                b,
                9.0,
                Col(
                    0,
                    0,
                    0,
                    if rec {
                        100
                    } else if resp.hovered {
                        85
                    } else {
                        65
                    },
                ),
            );
            ui.p.rrect_stroke(b, 9.0, 1.0, if rec { ACCENT } else { TILE_EDGE });
            let value = ctx.cfg.shortcuts.get(a);
            let label = if rec { "Press keys…".to_string() } else { keys::pretty(value) };
            let col = if rec {
                ACCENT
            } else if value.is_empty() {
                FAINT
            } else {
                TEXT
            };
            ui.p.text_center(b, &label, FontKind::Semi, 12.0, col);
            if ctx.cfg.shortcuts.enabled
                && !value.is_empty()
                && ctx.st.shortcuts_failed.contains(&a)
            {
                ui.p.text_right(b.x - 10.0, cy, "In use", FontKind::Semi, 11.0, DANGER);
            }
            if resp.clicked {
                self.recording = if rec { None } else { Some(a) };
            }
        }
        y = card.bottom() + 10.0;
        if let Some(action) = self.recording {
            // Modifiers on their own can't be pressed "as a combo", so offer them.
            ui.p.text(X0 + 4.0, y, "Or tap a key on its own:", FontKind::Medium, 11.5, MUTED);
            y += 22.0;
            let mut x = X0 + 4.0;
            for (i, (name, label, _)) in keys::TAPS.iter().take(5).enumerate() {
                let w = ui.p.text_w(label, FontKind::Semi, 11.5) + 26.0;
                if widgets::chip(ui, idn("k.tap", i), R::new(x, y, w, 28.0), label, false) {
                    ctx.cfg.shortcuts.set(action, (*name).to_string());
                    self.recording = None;
                    ctx.changed = true;
                    ctx.send(UiCmd::Regrab);
                }
                x += w + 8.0;
            }
            y += 40.0;
        } else {
            ui.p.text(
                X0 + 4.0,
                y,
                "While recording: Escape cancels, Backspace clears. A tap of Right Ctrl (and others) works too.",
                FontKind::Medium,
                11.0,
                FAINT,
            );
            y += 30.0;
        }

        let (card, clicked) = Self::toggle_row(
            ui,
            y,
            "k.hyper",
            "Caps Lock as Hyper",
            "Turns Caps Lock into a Hyper key, a modifier nothing else uses, so Hyper + any key is free for Homing (or for you).",
            ctx.cfg.caps_lock_hyper,
        );
        if clicked {
            ctx.cfg.caps_lock_hyper = !ctx.cfg.caps_lock_hyper;
            ctx.changed = true;
        }
        y = card.bottom() + 22.0;

        widgets::caption(ui, X0 + 4.0, y, "Or bind the commands in your i3 config");
        y += 20.0;
        Self::code(
            ui,
            y,
            &[
                "bindsym $mod+c exec --no-startup-id homing click",
                "bindsym $mod+Shift+s exec --no-startup-id homing scroll",
                "bindsym $mod+o exec --no-startup-id homing windows",
            ],
        )
    }

    fn apps(&mut self, ui: &mut Ui, ctx: &mut Ctx) -> f32 {
        let mut y = 0.0;
        let on = ctx.st.accessibility;
        let desc = match on {
            Some(true) => "On. Apps you open show Homing their buttons, links and fields.",
            Some(false) => {
                "Off. Turn it on so apps show Homing their buttons. Apps that are already open need a restart."
            }
            None => "Can't reach the accessibility service. Is at-spi2-core installed?",
        };
        let (card, clicked) =
            Self::toggle_row(ui, y, "a.on", "Accessibility", desc, on == Some(true));
        if clicked && on.is_some() {
            ctx.send(UiCmd::SetAccessibility(on != Some(true)));
        }
        y = card.bottom() + 10.0;

        let pending = &ctx.st.chromium_pending;
        let desc = if pending.is_empty() {
            "Apps built on Chromium (Chrome, Discord, Obsidian, VS Code, Spotify) need a flag to show their buttons. Yours are set up.".to_string()
        } else {
            format!(
                "Apps built on Chromium need a flag to show their buttons. Not set up yet: {}.",
                pending.join(", ")
            )
        };
        let (card, cy) = Self::row(ui, y, "Chromium apps", &desc, 38.0, 0.0);
        if !pending.is_empty()
            && widgets::button(
                ui,
                id("a.setup"),
                R::new(X0 + 16.0, cy + 2.0, 150.0, 30.0),
                "Set them up",
                ButtonStyle::Primary,
            )
        {
            ctx.send(UiCmd::SetupChromium);
        }
        let ux = if pending.is_empty() { X0 + 16.0 } else { X0 + 176.0 };
        if widgets::button(
            ui,
            id("a.undo"),
            R::new(ux, cy + 2.0, 110.0, 30.0),
            "Undo",
            ButtonStyle::Outline,
        ) {
            ctx.send(UiCmd::UndoChromium);
        }
        if let Some(n) = &ctx.st.note {
            ui.p.text_vc(ux + 124.0, cy + 17.0, n, FontKind::Medium, 11.5, MUTED);
        }
        y = card.bottom() + 22.0;

        widgets::caption(ui, X0 + 4.0, y, "Open windows");
        if widgets::link(ui, id("a.refresh"), card.right() - 50.0, y + 6.0, "Check again", false) {
            ctx.send(UiCmd::RefreshApps);
        }
        y += 20.0;
        let rows = &ctx.st.apps;
        let card = R::new(X0, y, CW, (rows.len().max(1) as f32) * 40.0 + 8.0);
        widgets::card(ui, card);
        if rows.is_empty() {
            ui.p.text_vc(X0 + 16.0, y + 24.0, "Looking…", FontKind::Medium, 12.0, MUTED);
        }
        for (i, r) in rows.iter().enumerate() {
            let cy = y + 24.0 + i as f32 * 40.0;
            if i > 0 {
                ui.p.line(
                    X0 + 16.0,
                    cy - 20.0,
                    card.right() - 16.0,
                    cy - 20.0,
                    1.0,
                    Col(255, 255, 255, 12),
                );
            }
            let (icon, col, text) = match r.state {
                WinState::Ok(n) => (Icon::Check, GOOD, format!("{n} things to click")),
                WinState::Hidden => (Icon::Check, GOOD, "On another workspace".into()),
                WinState::NotOnBus => (Icon::Warning, DANGER, "Restart it".into()),
                WinState::NeedsFlag => (Icon::Warning, WARN, "Needs the Chromium flag".into()),
                WinState::NoButtons => (Icon::Info, MUTED, "Homing looks at the picture".into()),
            };
            icons::draw(&mut ui.p, icon, X0 + 26.0, cy, 14.0, col);
            let name = ui.p.ellipsize(&r.class, FontKind::Semi, 12.5, 180.0);
            ui.p.text_vc(X0 + 44.0, cy, &name, FontKind::Semi, 12.5, TEXT);
            ui.p.text_vc(X0 + 236.0, cy, &text, FontKind::Medium, 12.0, MUTED);
            let ignored = ctx.cfg.ignores(&r.class);
            let cr = R::new(card.right() - 96.0, cy - 13.0, 80.0, 26.0);
            if widgets::chip(
                ui,
                idn("a.ignore", i),
                cr,
                if ignored { "Ignored" } else { "Ignore" },
                ignored,
            ) {
                ctx.cfg.toggle_ignored(&r.class);
                ctx.changed = true;
            }
        }
        y = card.bottom() + 10.0;
        let extra: Vec<&String> = ctx
            .cfg
            .ignored_apps
            .iter()
            .filter(|a| !rows.iter().any(|r| r.class.eq_ignore_ascii_case(a)))
            .collect();
        if !extra.is_empty() {
            let names: Vec<&str> = extra.iter().map(|s| s.as_str()).collect();
            ui.p.text(
                X0 + 4.0,
                y,
                &format!("Also ignored: {}", names.join(", ")),
                FontKind::Medium,
                11.0,
                FAINT,
            );
            y += 20.0;
        }
        ui.p.text(
            X0 + 4.0,
            y,
            "Homing stays out of ignored apps. The window overview still lists them.",
            FontKind::Medium,
            11.0,
            FAINT,
        );
        y + 24.0
    }

    fn stats(&mut self, ui: &mut Ui, ctx: &mut Ctx) -> f32 {
        let mut y = 0.0;
        let s = &ctx.st.stats;
        if !ctx.cfg.stats {
            let (card, clicked) = Self::toggle_row(
                ui,
                y,
                "st.on",
                "Usage stats are off",
                "Turn them on to count your clicks, streaks and most-used apps.",
                false,
            );
            if clicked {
                ctx.cfg.stats = true;
                ctx.changed = true;
            }
            return card.bottom() + 10.0;
        }
        // Three big numbers.
        let tiles = [
            (s.today.clicks.to_string(), "clicks today"),
            (s.streak.to_string(), if s.streak == 1 { "day in a row" } else { "days in a row" }),
            (s.all.clicks.to_string(), "clicks in all"),
        ];
        let tw = (CW - 20.0) / 3.0;
        for (i, (n, label)) in tiles.iter().enumerate() {
            let r = R::new(X0 + i as f32 * (tw + 10.0), y, tw, 84.0);
            widgets::card(ui, r);
            ui.p.text(r.x + 16.0, r.y + 14.0, n, FontKind::Bold, 28.0, TEXT);
            ui.p.text(r.x + 16.0, r.y + 54.0, label, FontKind::Medium, 12.0, MUTED);
        }
        y += 96.0;

        // A heatmap of the last 16 weeks.
        let (card, cy) = Self::row(
            ui,
            y,
            "Activity",
            "Each square is a day; brighter means more.",
            7.0 * 15.0 + 8.0,
            0.0,
        );
        let days = &s.recent;
        let max = days.iter().copied().max().unwrap_or(0).max(1);
        let cell = 13.0;
        for (i, &n) in days.iter().enumerate() {
            let col_i = i / 7;
            let row_i = i % 7;
            let x = X0 + 16.0 + col_i as f32 * (cell + 2.0);
            let yy = cy + 2.0 + row_i as f32 * (cell + 2.0);
            let c = if n == 0 {
                Col(255, 255, 255, 14)
            } else {
                let t = (n as f32 / max as f32).sqrt();
                ACCENT.fade(0.25 + 0.75 * t)
            };
            ui.p.rrect(R::new(x, yy, cell, cell), 3.0, c);
        }
        y = card.bottom() + 10.0;

        // Top apps.
        let top: Vec<&(String, u32)> = s.top.iter().take(6).collect();
        let (card, cy) = Self::row(
            ui,
            y,
            "Most clicked apps",
            "The last 30 days.",
            top.len().max(1) as f32 * 26.0 + 4.0,
            0.0,
        );
        if top.is_empty() {
            ui.p.text(X0 + 16.0, cy + 2.0, "Nothing yet.", FontKind::Medium, 12.0, FAINT);
        }
        let most = top.first().map_or(1, |t| t.1).max(1);
        for (i, (app, n)) in top.iter().enumerate() {
            let ry = cy + i as f32 * 26.0;
            let name = ui.p.ellipsize(app, FontKind::Medium, 12.0, 150.0);
            ui.p.text_vc(X0 + 16.0, ry + 10.0, &name, FontKind::Medium, 12.0, TEXT);
            let bw = (CW - 260.0) * (*n as f32 / most as f32);
            ui.p.rrect(R::new(X0 + 176.0, ry + 4.0, bw.max(4.0), 12.0), 6.0, ACCENT.fade(0.8));
            ui.p.text_vc(X0 + 186.0 + bw, ry + 10.0, &n.to_string(), FontKind::Medium, 11.5, MUTED);
        }
        y = card.bottom() + 12.0;
        let others =
            format!("{} scrolls and {} window switches in all", s.all.scrolls, s.all.windows);
        ui.p.text(X0 + 4.0, y, &others, FontKind::Medium, 11.5, MUTED);
        y += 26.0;
        if self.confirm_button(ui, "st.reset", R::new(X0 + 4.0, y, 170.0, 28.0), "Reset stats") {
            ctx.send(UiCmd::ResetStats);
        }
        y + 40.0
    }

    fn about(&mut self, ui: &mut Ui, ctx: &mut Ctx) -> f32 {
        let mut y = 6.0;
        app_mark(ui, X0 + 36.0, y + 34.0, 64.0, true);
        ui.p.text(X0 + 86.0, y + 6.0, "Homing", FontKind::Bold, 26.0, TEXT);
        ui.p.text(
            X0 + 88.0,
            y + 42.0,
            concat!("Version ", env!("CARGO_PKG_VERSION")),
            FontKind::Medium,
            12.5,
            MUTED,
        );
        y += 92.0;
        y += ui.p.paragraph(
            X0 + 4.0,
            y,
            CW - 8.0,
            "Click anything on your screen without touching the mouse. Homing puts a label on every button, link and field; type it and Homing clicks. It also scrolls, and jumps between windows on every workspace.",
            FontKind::Medium,
            12.5,
            TEXT,
        ) + 12.0;
        y += ui.p.paragraph(
            X0 + 4.0,
            y,
            CW - 8.0,
            "Inspired by Homerow, which is Mac-only. Homing is a separate project and isn't affiliated with it.",
            FontKind::Medium,
            11.5,
            MUTED,
        ) + 16.0;
        let url = "https://github.com/JoeyLipton/homing";
        if widgets::button(
            ui,
            id("ab.web"),
            R::new(X0 + 4.0, y, 190.0, 32.0),
            "Homing on GitHub",
            ButtonStyle::Primary,
        ) {
            ctx.send(UiCmd::OpenUrl(url.into()));
        }
        if widgets::button(
            ui,
            id("ab.issue"),
            R::new(X0 + 206.0, y, 170.0, 32.0),
            "Report a problem",
            ButtonStyle::Outline,
        ) {
            ctx.send(UiCmd::OpenUrl(format!("{url}/issues/new/choose")));
        }
        y += 52.0;
        widgets::caption(ui, X0 + 4.0, y, "Handy commands");
        y += 20.0;
        Self::code(
            ui,
            y,
            &[
                "homing check     what works, and why not",
                "homing dump      what Homing sees in the focused window",
                "homing stats     your usage numbers",
            ],
        ) + 12.0
    }
}
