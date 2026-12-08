//! Copy history (opened from Settings only): the last 100 copies, newest first - what, where to, when, how it ended;
//! a copy with failed files has Retry (it copies those files again, as the copy window's "Retry failed" does).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use crate::engine::model::OpKind;
use crate::engine::paths;
use crate::history::{self, Entry};
use crate::sys::gfx::Image;
use crate::sys::win::{self, Spec, Win};
use crate::ui::format::{self, When};
use crate::ui::host::{Content, Host, Place, Sizing, Window};
use crate::ui::kit::*;
use crate::ui::layout::*;
use crate::ui::theme::*;

const CLOSE: u32 = 1;
const DONE: u32 = 2;
const CLEAR: u32 = 3;
const BAR: u32 = 4;
/// Retry of the n-th copy: RETRY + n; its destination folder (opens it): OPEN + n.
const RETRY: u32 = 1000;
const OPEN: u32 = 2000;

/// The list's height before it scrolls.
const LIST_MAX: f64 = 430.0;

pub type HistoryWindow = Window<HistoryContent>;

pub struct HistoryContent {
    entries: Vec<Entry>,
    scroll: f64,
    grab: Option<f64>,
    icon: Option<Image>,
}

impl HistoryContent {
    fn new(entries: Vec<Entry>) -> HistoryContent {
        HistoryContent { entries, scroll: 0.0, grab: None, icon: None }
    }

    /// The history read again (a copy ended while it was open).
    pub fn reload(&mut self, h: &mut Host, entries: Vec<Entry>) {
        self.entries = entries;
        h.fit(self);
        h.invalidate();
    }

    /// "Copied photos", "Moved 12 items", "Copied 3 files again".
    fn what(e: &Entry) -> String {
        let verb = if e.op == OpKind::Move { "Moved" } else { "Copied" };
        if e.given > 0 {
            return format!("{verb} {} {} again", e.given, if e.given == 1 { "file" } else { "files" });
        }
        if e.sources.len() == 1 {
            return format!("{verb} {}", paths::file_name(&paths::to_short(&e.sources[0])));
        }
        format!("{verb} {} items", e.sources.len())
    }

    /// "1,234 files · 1.2 GB · 2 min 3 s" (what got there).
    fn amount(e: &Entry) -> String {
        let mut s = format!("{} {}", format::count(e.files as i64), if e.files == 1 { "file" } else { "files" });
        if e.bytes > 0 {
            s += &format!("  ·  {}", format::size(e.bytes));
        }
        if e.seconds >= 1.0 {
            s += &format!("  ·  {}", format::short(Duration::from_secs_f64(e.seconds)));
        }
        s
    }

    fn row(&self, ui: &UiState, i: usize, e: &Entry, now: &When) -> El {
        let dest = paths::to_short(&e.dest).to_string_lossy();
        let when = crate::sys::file_time_to_local(e.finished).map(|t| When {
            year: t.year as i32,
            month: t.month as u32,
            day: t.day as u32,
            hour: t.hour as u32,
            minute: t.minute as u32,
        });
        let when = when.map(|w| format::when(&w, now)).unwrap_or_default();
        let sources: Vec<String> = e.sources.iter().map(|s| paths::to_short(s).to_string_lossy()).collect();
        let tip = format!("{}\nto {dest}", if sources.len() > 4 { format!("{}\n...", sources[..4].join("\n")) } else { sources.join("\n") });
        let id = i as u32;
        // how it ended: Done / Canceled / "2 failed" with Retry / Failed (no files to retry: the copy stopped)
        let end: El = if e.failed > 0 {
            hstack()
                .right()
                .child(text(format!("{} failed", format::count(e.failed as i64)), sf(13.0, SEMI), BAD).vcenter())
                .child(
                    button(ui, RETRY + id, &BTN_MINI, Th::hv(10.0, 0.0), true, |fg| text("Retry", sf(13.0, SEMI), fg))
                        .h(24.0)
                        .m(10.0, 0.0, 0.0, 0.0)
                        .vcenter()
                        .tip("Copies the files that failed again"),
                )
        } else if e.done() {
            text("Done", sf(13.0, SEMI), GOOD).right()
        } else if e.canceled() {
            text("Canceled", sf(13.0, SEMI), DIM).right()
        } else {
            text("Failed", sf(13.0, SEMI), BAD).right()
        };
        let link = link_button(ui, OPEN + id, text(format!("to {dest}"), sf(13.0, NORMAL), if ui.is_hot(OPEN + id) { LINK } else { DIM }).trimmed())
            .m(-6.0, 0.0, 0.0, 0.0)
            .left()
            .tip(format!("Opens {dest}"));
        let grid_el = grid(&[Len::Star(1.0), Len::Auto], &[Len::Auto, Len::Auto, Len::Auto])
            .child(text(Self::what(e), sf(14.0, SEMI), TEXT).trimmed().vcenter().tip(tip))
            .child(text(when, sf(13.0, NORMAL), FAINT).right().vcenter().m(12.0, 0.0, 0.0, 0.0).col(1))
            .child(link.row(1))
            .child(text(Self::amount(e), sf(13.0, NORMAL), FAINT).trimmed().row(2))
            .child(end.cell(1, 1).m(12.0, 0.0, 0.0, 0.0).vcenter().col_span(1))
            .named("HistoryRow");
        border(None, Some(SEP), 0.0, 0.0, Th::new(0.0, 10.0, 0.0, 10.0)).sides(Th::new(0.0, 0.0, 0.0, 1.0)).child(grid_el)
    }

    /// The thumb held to drag it, the track clicked pages up or down (as the Benchmark's results).
    fn bar_press(&mut self, h: &mut Host, y: f64) {
        let Some(e) = h.last.as_ref().and_then(|t| t.find("HistoryScroll")) else { return };
        let Some(t) = e.scroll_thumb() else { return };
        self.grab = None;
        if y < t.y {
            self.scroll = (e.scroll_offset() - e.extent.1).max(0.0);
        } else if y > t.b() {
            self.scroll = (e.scroll_offset() + e.extent.1).min(e.scroll_max());
        } else {
            self.grab = Some(y - t.y);
        }
        h.invalidate();
    }

    pub fn press_for_test(&mut self, h: &mut Host, what: &str) {
        match what.split_once(' ') {
            Some(("retry", n)) => {
                if let Ok(n) = n.trim().parse::<u32>() {
                    self.click(h, RETRY + n.saturating_sub(1));
                }
            }
            _ if what == "clear" => self.click(h, CLEAR),
            _ => {}
        }
    }

    /// "3 | Copied a · Done | Moved b · 2 failed" for the tests.
    pub fn summary_for_test(&self) -> String {
        let mut s = self.entries.len().to_string();
        for e in &self.entries {
            s += &format!(" | {} · {} · {} files · {}", Self::what(e), e.phase, e.files, e.failed);
        }
        s
    }
}

impl Content for HistoryContent {
    fn build(&mut self, ui: &UiState) -> El {
        let now = crate::sys::file_time_to_local(crate::sys::now_file_time())
            .map(|t| When { year: t.year as i32, month: t.month as u32, day: t.day as u32, hour: t.hour as u32, minute: t.minute as u32 })
            .unwrap_or(When { year: 0, month: 1, day: 1, hour: 0, minute: 0 });
        let mut list = vstack().named("HistoryList");
        for (i, e) in self.entries.iter().enumerate() {
            list.push(self.row(ui, i, e, &now));
        }
        let body = if self.entries.is_empty() {
            text("No copies yet. Each copy shows up here when it ends.", sf(14.0, NORMAL), FAINT).m(0.0, 28.0, 0.0, 28.0).center()
        } else {
            scroll(self.scroll, list).bar(BAR, ui.hot == BAR || ui.pressed == BAR).max_h(LIST_MAX).named("HistoryScroll")
        };
        let link = |id: u32, t: &str| link_button(ui, id, text(t, sf(14.0, NORMAL), LINK).tpad(Th::new(0.0, 0.0, 0.0, 2.0)));
        let bottom = grid(&[Len::Star(1.0), Len::Auto], &[])
            .m(0.0, 14.0, 0.0, 0.0)
            .child(link(CLEAR, "Clear history").m(-6.0, 0.0, 0.0, 0.0).left().vcenter().shown(!self.entries.is_empty()))
            .child(button(ui, DONE, &BTN_PRIMARY, Th::hv(22.0, 0.0), true, |fg| text("Done", sf(14.0, SEMI), fg)).h(38.0).min_w(74.0).col(1));
        let sp = vstack().m(22.0, 0.0, 22.0, 16.0).child(body).child(bottom);
        let title = grid(&[Len::Auto, Len::Star(1.0), Len::Auto], &[])
            .child(
                hstack()
                    .vcenter()
                    .m(18.0, 0.0, 0.0, 0.0)
                    .child(image(self.icon.clone()).size(20.0, 20.0))
                    .child(text("Copy history", sf(15.0, SEMI), 0xFFE9ECF0).m(10.0, 0.0, 0.0, 1.0).vcenter()),
            )
            .child(title_button(ui, CLOSE, true, G_CLOSE, 12.0, 46.0).col(2));
        let root = grid(&[], &[Len::Px(46.0), Len::Auto]).child(title).child(sp.row(1));
        border(Some(window_bg()), Some(WIN_BORDER), 1.0, 0.0, Th::default()).child(root)
    }

    fn click(&mut self, h: &mut Host, id: u32) {
        match id {
            CLOSE | DONE => h.close(),
            CLEAR => {
                crate::ui::dialogs::ask(Some(h.win), "Clear the copy history?", "The list of past copies goes. The copied files stay where they are.", "Clear", "Keep it", |yes| {
                    if yes {
                        // the records go on a thread (the disk can be busy with a copy)
                        crate::app::off_thread("History", history::clear, |_| crate::app::history_changed());
                    }
                });
            }
            _ if (RETRY..RETRY + 1000).contains(&id) => {
                let Some(e) = self.entries.get((id - RETRY) as usize).cloned() else { return };
                // its failed files are read on a thread (the disk can be busy with a copy)
                crate::app::off_thread("History", move || history::retry_spec(&e), |spec| match spec {
                    Some(spec) => crate::app::retry_from_history(spec),
                    None => crate::ui::dialogs::show(
                        crate::app::with(|a| a.history.clone()).flatten().and_then(|w| w.try_borrow().ok().map(|w| w.host.win)),
                        "Nothing to retry",
                        "This copy's list of failed files is gone.",
                        "OK",
                        None,
                        |_| {},
                    ),
                });
            }
            _ if (OPEN..OPEN + 1000).contains(&id) => {
                let Some(e) = self.entries.get((id - OPEN) as usize) else { return };
                let dest = paths::to_short(&e.dest).to_string_lossy();
                win::shell_open("explorer.exe", Some(&format!("\"{dest}\"")));
            }
            _ => {}
        }
        h.invalidate();
    }

    fn press(&mut self, h: &mut Host, id: u32, _x: f64, y: f64) {
        if id == BAR {
            self.bar_press(h, y);
        }
    }

    fn drag(&mut self, h: &mut Host, id: u32, _x: f64, y: f64) {
        let Some(g) = self.grab.filter(|_| id == BAR) else { return };
        let Some(e) = h.last.as_ref().and_then(|t| t.find("HistoryScroll")) else { return };
        let to = e.scroll_for_thumb(y - g);
        if (to - e.scroll_offset()).abs() > 0.01 {
            self.scroll = to;
            h.invalidate();
        }
    }

    /// The wheel anywhere in the window scrolls the list, three lines a notch.
    fn wheel(&mut self, h: &mut Host, delta: i32, _x: f64, _y: f64) {
        let Some(e) = h.last.as_ref().and_then(|t| t.find("HistoryScroll")) else { return };
        self.scroll = (e.scroll_offset() - delta as f64 / 120.0 * 48.0).clamp(0.0, e.scroll_max());
        h.invalidate();
    }

    fn key(&mut self, h: &mut Host, vk: u16) -> bool {
        if vk == 0x1B {
            h.close();
            return true;
        }
        false
    }

    fn closed(&mut self, _h: &mut Host) {
        crate::app::history_closed();
    }
}

/// Makes the history window and shows it (on its owner, Settings).
pub fn create(owner: Option<Win>, entries: Vec<Entry>) -> Option<Rc<RefCell<HistoryWindow>>> {
    let g = crate::app::gfx();
    let owner = owner.filter(|o| o.is_visible());
    let park = crate::testhook::park();
    let spec = Spec { title: "Choppy copy history".into(), owner, taskbar: !park, ..Default::default() };
    let w = Window::create(&g, &spec, Sizing::ContentHeight(560.0), 46.0, HistoryContent::new(entries))?;
    {
        let mut m = w.borrow_mut();
        let Window { host, c } = &mut *m;
        c.icon = host.g.icon_image(crate::ui::ICO, (20.0 * crate::ui::icon_scale()).round() as u32);
        let at = if park {
            Place::At(-32000, 0)
        } else {
            match owner {
                Some(o) => Place::Owner(o),
                None => Place::Screen,
            }
        };
        host.place(c, at);
        host.paint(c);
        host.win.show_drawn(!park);
    }
    Some(w)
}
