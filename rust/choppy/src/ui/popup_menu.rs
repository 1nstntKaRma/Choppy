//! A right-click menu for Choppy's own windows (Size up's rows and rings): dark like the tray menu, at the mouse,
//! closed by a click anywhere else or Esc; Up / Down / Enter work too. The item picked goes to a callback.

use std::cell::RefCell;
use std::rc::Rc;

use crate::sys::gfx::Rect;
use crate::sys::win::{self, Spec, Win};
use crate::ui::host::{Content, Host, Sizing, Window};
use crate::ui::kit::UiState;
use crate::ui::layout::*;
use crate::ui::theme::*;

const BG: u32 = 0xFF23282F;
const HI: u32 = 0xFF2F353D;
const LINE: u32 = 0xFF3A4048;
const FG: u32 = 0xFFE6E9EE;
const HINT: u32 = 0xFF8A929E;

/// An entry: id 0 = a separator line.
#[derive(Clone)]
pub struct MenuItem {
    pub id: u32,
    pub label: String,
    /// a Segoe Fluent Icons glyph before the label
    pub glyph: &'static str,
    /// the key that does the same, shown on the right ("Del")
    pub hint: &'static str,
    pub enabled: bool,
    /// drawn red (deletes)
    pub danger: bool,
}

impl MenuItem {
    pub fn new(id: u32, glyph: &'static str, label: impl Into<String>, hint: &'static str) -> MenuItem {
        MenuItem { id, label: label.into(), glyph, hint, enabled: true, danger: false }
    }
    pub fn sep() -> MenuItem {
        MenuItem { id: 0, label: String::new(), glyph: "", hint: "", enabled: false, danger: false }
    }
    pub fn danger(mut self) -> MenuItem {
        self.danger = true;
        self
    }
    pub fn enabled(mut self, on: bool) -> MenuItem {
        self.enabled = on;
        self
    }
}

type Pick = Box<dyn FnOnce(u32)>;

pub struct PopupMenu {
    items: Vec<MenuItem>,
    pick: Option<Pick>,
}

pub type PopupMenuWindow = Window<PopupMenu>;

thread_local! {
    static MENU: RefCell<Option<Rc<RefCell<PopupMenuWindow>>>> = const { RefCell::new(None) };
}

impl PopupMenu {
    fn row(ui: &UiState, it: &MenuItem) -> El {
        if it.id == 0 {
            return draw((0.0, 0.0), |cv, r| cv.fill(Rect::new(r.x + 10.0, r.y + 4.0, r.w - 20.0, 1.0), LINE)).h(9.0);
        }
        let hot = it.enabled && ui.is_hot(it.id);
        let fg = if !it.enabled {
            0xFF5D6570
        } else if it.danger {
            if hot { 0xFFFF9C94 } else { BAD }
        } else {
            FG
        };
        let line = grid(&[Len::Px(30.0), Len::Star(1.0), Len::Auto], &[])
            .child(text(it.glyph, icons(14.0), if it.danger || !it.enabled { fg } else if hot { FG } else { 0xFFAEB6C2 }).center())
            .child(text(it.label.clone(), sf(13.0, NORMAL), fg).vcenter().col(1).m(4.0, 0.0, 24.0, 1.0))
            .child(text(it.hint, sf(12.0, NORMAL), HINT).vcenter().col(2).m(0.0, 0.0, 12.0, 1.0).shown(!it.hint.is_empty()));
        border(hot.then_some(Fill::Solid(HI)), None, 0.0, 5.0, Th::default()).h(30.0).m(4.0, 0.0, 4.0, 0.0).id(it.id).child(line)
    }

    fn enabled_ids(&self) -> Vec<u32> {
        self.items.iter().filter(|i| i.id != 0 && i.enabled).map(|i| i.id).collect()
    }
}

impl Content for PopupMenu {
    fn build(&mut self, ui: &UiState) -> El {
        let mut list = vstack().m(0.0, 4.0, 0.0, 4.0);
        for it in &self.items {
            list.push(Self::row(ui, it));
        }
        border(Some(Fill::Solid(BG)), Some(LINE), 1.0, 8.0, Th::default()).min_w(220.0).child(list)
    }

    fn click(&mut self, h: &mut Host, id: u32) {
        if !self.items.iter().any(|i| i.id == id && i.enabled) {
            return;
        }
        h.win.hide();
        if let Some(p) = self.pick.take() {
            win::post_local(Box::new(move || p(id)));
        }
    }

    fn activated(&mut self, h: &mut Host, on: bool) {
        if !on {
            h.win.hide();
            self.pick = None;
        }
    }

    fn key(&mut self, h: &mut Host, vk: u16) -> bool {
        const VK_ESCAPE: u16 = 0x1B;
        const VK_UP: u16 = 0x26;
        const VK_DOWN: u16 = 0x28;
        const VK_RETURN: u16 = 0x0D;
        match vk {
            VK_ESCAPE => {
                h.win.hide();
                self.pick = None;
            }
            VK_UP | VK_DOWN => {
                let ids = self.enabled_ids();
                if ids.is_empty() {
                    return true;
                }
                let at = ids.iter().position(|&i| i == h.ui.hot);
                let n = ids.len();
                let next = match (at, vk == VK_DOWN) {
                    (None, true) => 0,
                    (None, false) => n - 1,
                    (Some(i), true) => (i + 1) % n,
                    (Some(i), false) => (i + n - 1) % n,
                };
                h.ui.hot = ids[next];
            }
            VK_RETURN => {
                let id = h.ui.hot;
                if id != 0 {
                    self.click(h, id);
                }
            }
            _ => return false,
        }
        true
    }
}

/// Shows the menu at the mouse (turned up or left where the screen ends); `pick` gets the id chosen, nothing when it
/// is closed without a choice.
pub fn show(owner: Win, items: Vec<MenuItem>, pick: impl FnOnce(u32) + 'static) {
    // a new window each time: it belongs to the window it was opened over
    if let Some(old) = MENU.with(|m| m.borrow_mut().take())
        && let Ok(o) = old.try_borrow()
    {
        o.host.win.destroy();
    }
    let g = crate::app::gfx();
    let spec = Spec { owner: Some(owner), popup: true, topmost: true, activate: true, ..Default::default() };
    let Some(w) = Window::create(&g, &spec, Sizing::ContentHeight(f64::INFINITY), 0.0, PopupMenu { items, pick: Some(Box::new(pick)) }) else { return };
    MENU.with(|m| *m.borrow_mut() = Some(w.clone()));
    let Ok(mut m) = w.try_borrow_mut() else { return };
    let Window { host, c } = &mut *m;
    let (cx, cy) = win::cursor_screen();
    let (wa, dpi) = win::work_area_at(cx, cy);
    host.dpi = dpi;
    host.fixed_dpi = Some(dpi);
    let s = dpi as f64 / 96.0;
    let lx = Lx { g: &host.g, scale: s, round: true, ideal: false };
    let mut root = c.build(&host.ui);
    root.measure(&lx, (INF, INF));
    let (pw, ph) = ((root.desired().0 * s).ceil() as i32, (root.desired().1 * s).ceil() as i32);
    let x = if cx + pw > wa.2 { cx - pw } else { cx };
    let y = if cy + ph > wa.3 { cy - ph } else { cy };
    if let Some(l) = host.layered.as_mut() {
        l.pos = (x.max(wa.0), y.max(wa.1));
        l.alpha = 255;
    }
    host.ui.hot = 0;
    host.paint(c);
    host.win.show(true);
    win::foreground(host.win);
}

/// The test hook: the open menu's items ("Open|Show in Explorer|-|Delete") and a pick by its label.
pub fn items_for_test() -> String {
    MENU.with(|m| {
        let Some(w) = m.borrow().clone() else { return "no menu".into() };
        let Ok(w) = w.try_borrow() else { return "busy".into() };
        if !w.host.win.is_visible() {
            return "no menu".into();
        }
        w.c.items.iter().map(|i| if i.id == 0 { "-".to_string() } else if i.enabled { i.label.clone() } else { format!("({})", i.label) }).collect::<Vec<_>>().join("|")
    })
}

pub fn pick_for_test(label: &str) -> String {
    let w = MENU.with(|m| m.borrow().clone());
    let Some(w) = w else { return "no menu".into() };
    let Ok(mut w) = w.try_borrow_mut() else { return "busy".into() };
    let Window { host, c } = &mut *w;
    let Some(id) = c.items.iter().find(|i| i.id != 0 && i.label.eq_ignore_ascii_case(label)).map(|i| i.id) else { return "no such item".into() };
    c.click(host, id);
    "ok".into()
}

/// The test hook's "shot menu": the open menu drawn into a PNG.
pub fn shot(path: &std::path::Path) -> bool {
    let w = MENU.with(|m| m.borrow().clone());
    let Some(w) = w else { return false };
    let Ok(mut w) = w.try_borrow_mut() else { return false };
    let Window { host, c } = &mut *w;
    host.shot(c, path, 144.0)
}
