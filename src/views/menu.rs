//! The tray icon's menu.

use super::{Ctx, Status, UiCmd};
use crate::config::{Action, Config};
use crate::ui::icons::{self, Icon};
use crate::ui::style::*;
use crate::ui::{Col, FontKind, R, Ui, idn};
use crate::x11::keys;

pub const WIDTH: f32 = 248.0;
const ITEM: f32 = 30.0;

enum Item {
    Entry(Icon, String, Option<String>, UiCmd),
    Separator,
}

fn items(cfg: &Config, st: &Status) -> Vec<Item> {
    use Item::{Entry, Separator};
    let key = |a: Action| {
        let k = cfg.shortcuts.get(a);
        (!k.is_empty() && cfg.shortcuts.enabled).then(|| keys::pretty(k).replace(" + ", "+"))
    };
    vec![
        Entry(Icon::Pointer, "Click".into(), key(Action::Click), UiCmd::Start(Action::Click)),
        Entry(Icon::Scroll, "Scroll".into(), key(Action::Scroll), UiCmd::Start(Action::Scroll)),
        Entry(Icon::Windows, "Windows".into(), key(Action::Windows), UiCmd::Start(Action::Windows)),
        Entry(Icon::Grid, "Grid".into(), key(Action::Grid), UiCmd::Start(Action::Grid)),
        Separator,
        if st.paused {
            Entry(Icon::Power, "Resume Homing".into(), None, UiCmd::TogglePause)
        } else {
            Entry(Icon::Pause, "Pause Homing".into(), None, UiCmd::TogglePause)
        },
        Entry(Icon::Sliders, "Settings…".into(), None, UiCmd::OpenSettings(None)),
        Separator,
        Entry(Icon::Close, "Quit Homing".into(), None, UiCmd::Quit),
    ]
}

pub fn height(cfg: &Config, st: &Status) -> f32 {
    12.0 + items(cfg, st)
        .iter()
        .map(|i| if matches!(i, Item::Separator) { 9.0 } else { ITEM })
        .sum::<f32>()
}

pub fn view(ui: &mut Ui, ctx: &mut Ctx) {
    let h = height(ctx.cfg, ctx.st);
    let panel = R::new(0.5, 0.5, WIDTH - 1.0, h - 1.0);
    ui.p.rrect_vgrad(panel, 12.0, PANEL_TOP, PANEL_BOTTOM);
    ui.p.rrect_stroke(panel, 12.0, 1.0, PANEL_EDGE);
    let mut y = 6.0;
    for (i, item) in items(ctx.cfg, ctx.st).into_iter().enumerate() {
        match item {
            Item::Separator => {
                ui.p.line(14.0, y + 4.5, WIDTH - 14.0, y + 4.5, 1.0, Col(255, 255, 255, 22));
                y += 9.0;
            }
            Item::Entry(icon, label, shortcut, cmd) => {
                let r = R::new(6.0, y, WIDTH - 12.0, ITEM);
                let resp = ui.interact(idn("menu", i), r);
                if resp.hovered {
                    ui.p.rrect(r, 8.0, ACCENT.fade(0.85));
                }
                let fg = if resp.hovered { WHITE } else { TEXT };
                icons::draw(&mut ui.p, icon, r.x + 16.0, r.cy(), 13.0, fg);
                ui.p.text_vc(r.x + 34.0, r.cy(), &label, FontKind::Medium, 12.5, fg);
                if let Some(k) = shortcut {
                    let c = if resp.hovered { Col(255, 255, 255, 200) } else { FAINT };
                    ui.p.text_right(r.right() - 10.0, r.cy(), &k, FontKind::Medium, 11.0, c);
                }
                if resp.clicked {
                    ctx.send(UiCmd::CloseMenu);
                    ctx.send(cmd);
                }
                y += ITEM;
            }
        }
    }
}
