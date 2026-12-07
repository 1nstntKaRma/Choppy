//! Size up (2.07): what fills a drive, a folder or the whole PC. Opened from the right-click menu of a folder or a
//! drive, or with Choppy itself (its start page: the drives, the whole PC, a folder to choose). The scan shows
//! while it runs: the folder tree (biggest first, opened as far as you like), the rings around the folder picked,
//! its kinds of files and its biggest files. Right-click: open, show in Explorer, properties, copy the path, delete.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::sync::atomic::Ordering::Relaxed;
use std::time::Instant;

use crate::sizeup::bin;
use crate::sizeup::delete::{self, Finished, Way};
use crate::sizeup::force;
use crate::sizeup::kinds::{KINDS, KindMap};
use crate::sizeup::scan::{self, Scan, lock};
use crate::sizeup::tree::{self, Tree};
use crate::sizeup::view::{self, Item, Row, Seg, SortBy, Summary};
use crate::sys::force::{LinkInfo, link_info};
use crate::sys::gfx::{Cap, Image, Rect};
use crate::sys::win::{self, Spec};
use crate::ui::dialogs;
use crate::ui::format::{self, When};
use crate::ui::host::{Content, Host, Sizing, T_USER, Window};
use crate::ui::kit::*;
use crate::ui::layout::*;
use crate::ui::popup_menu::{self, MenuItem};
use crate::ui::theme::*;
use crate::wstr::WString;

// ids
const MIN: u32 = 1;
const MAX: u32 = 2;
const CLOSE: u32 = 3;
const HOME: u32 = 4;
const SETTINGS: u32 = 5;
const STOP: u32 = 6;
const RESCAN: u32 = 7;
const BAR: u32 = 8;
const RINGS: u32 = 9;
const SIZE_TAB: u32 = 10;
const DISK_TAB: u32 = 11;
const KINDS_TAB: u32 = 12;
const BIG_TAB: u32 = 13;
const SIDE_BAR: u32 = 14;
const WHOLE: u32 = 15;
const PICK: u32 = 16;
const STOP_DELETE: u32 = 17;
const HELD: u32 = 18;
const ADMIN_READ: u32 = 19;
const COL_NAME: u32 = 20;
const COL_SIZE: u32 = 21;
const COL_FILES: u32 = 22;
const COL_MOD: u32 = 23;
const UNDO: u32 = 24;
/// the parts of the path above the rings: CRUMB + n
const CRUMB: u32 = 100;
/// the start page's drives: DRIVE + n
const DRIVE: u32 = 300;
/// the kinds list: KIND + n
const KIND: u32 = 400;
/// the biggest files: BIG + n
const BIG: u32 = 1000;
/// the tree's rows: ROW + n
const ROW: u32 = 1_000_000;

// menu
const M_OPEN: u32 = 1;
const M_SHOW: u32 = 2;
const M_PROPS: u32 = 3;
const M_COPY: u32 = 4;
const M_RESCAN: u32 = 5;
const M_DELETE: u32 = 6;
const M_PURGE: u32 = 7;
const M_FORCE: u32 = 8;
const M_RESCAN_HERE: u32 = 9;

const T_TICK: usize = T_USER + 1;
const T_DRIVES: usize = T_USER + 2;

/// a row of the tree
const RH: f64 = 26.0;
/// each level in
const INDENT: f64 = 16.0;
/// the columns right of the name
const W_SIZE: f64 = 86.0;
const W_PCT: f64 = 118.0;
const W_FILES: f64 = 86.0;
const W_MOD: f64 = 104.0;
/// the scroll bar's room
const GUTTER: f64 = 8.0;
/// the right side (rings, kinds)
const SIDE_W: f64 = 392.0;
const RING_H: f64 = 300.0;
/// rings drawn around the center
const DEPTH: u8 = 4;
/// the side list's rows
const SIDE_RH: f64 = 46.0;

const SEL_BG: u32 = 0xFF1C3148;
/// "Link to ..." after a link's name, and its icon
const LINK_TO: u32 = 0xFF8FB4D9;
const HOT_BG: u32 = 0xFF242A31;
const FOLDER: u32 = 0xFFE3B25A;

pub type SizeupWindow = Window<SizeupContent>;

/// A drive on the start page.
#[derive(Clone)]
pub struct DriveCard {
    root: WString,
    title: String,
    total: u64,
    free: u64,
    fixed: bool,
}

pub struct SizeupContent {
    icon: Option<Image>,
    is_max: bool,
    scan: Option<Arc<Scan>>,
    /// the start page's drives (None while they are looked at)
    drives: Option<Vec<DriveCard>>,
    // what the tree shows
    open: HashSet<u32>,
    sel: Option<Item>,
    sort: SortBy,
    desc: bool,
    on_disk: bool,
    /// the tree scrolled (DIPs), its scroll bar held at
    top: f64,
    grab: Option<f64>,
    side_top: f64,
    side_grab: Option<f64>,
    tab_big: bool,
    // worked out from the tree, kept until what they show changes
    rows: Vec<Row>,
    rows_key: Option<(u64, u64, u64)>,
    /// bumped by every change of what the tree shows (opened, sorted)
    ver: u64,
    /// bumped by the scan's timer while it runs
    tick: u64,
    km: KindMap,
    sum: Option<Summary>,
    sum_key: Option<(u32, u64, bool, bool)>,
    sum_at: Instant,
    segs: Vec<Seg>,
    segs_key: Option<(u32, u64, u64, bool)>,
    seg_hot: Option<usize>,
    /// the picked row is scrolled into view at the next build
    reveal: bool,
    /// local time - UTC (100 ns)
    offset: i64,
    /// the tree's and the side list's height (from the last paint)
    list_h: f64,
    side_h: f64,
    /// the moving bar under the totals while the scan runs
    anim: f64,
    /// a delete (or a rescan of one folder) running: one at a time
    deleting: Option<Deleting>,
    /// what the last delete did, shown in the header until the next scan
    note: Option<String>,
    /// folders another program keeps to itself: who keeps them, and closing them to read the folders
    held: Option<Held>,
    /// programs (lower case .exe names) the user chose not to close: not asked about again while the window is open
    held_skip: HashSet<String>,
    /// folders closed to the user's account being listed by an administrator Choppy (the user clicked "Read as
    /// administrator"): the scan, how many, each one's tree (or why not) as it comes
    admin_run: Option<(Arc<Scan>, Vec<u32>, Arc<Mutex<Vec<(usize, Result<Tree, String>)>>>)>,
    /// the links shown and where they lead, each read once (path -> the link; None: it couldn't be read)
    links: HashMap<String, Option<LinkInfo>>,
    /// what this window moved to the Recycle Bin in this scan, the last on top: Undo (Ctrl+Z) puts it back
    undo: Vec<Undo>,
    /// the last delete went to the Recycle Bin (or an Undo ran): "Undo" is offered beside the note
    undo_offer: bool,
}

/// One item moved to the Recycle Bin: where it is there, and what the tree took out for it.
struct Undo {
    scan: Arc<Scan>,
    binned: bin::Binned,
    removed: tree::Removed,
    name: String,
    item: Item,
}

/// A program keeping folders to itself.
#[derive(Clone)]
struct Holder {
    exe: String,
    pids: Vec<u32>,
    dirs: Vec<u32>,
}

/// The programs keeping the folders of a scan to themselves (looked for on a thread once it ends).
struct Held {
    scan: Arc<Scan>,
    /// filled by the thread looking
    found: Arc<Mutex<Option<Vec<Holder>>>>,
    /// what it found (None while it looks)
    holders: Option<Vec<Holder>>,
    /// asked already when the scan ended (or the user chose)
    asked: bool,
    /// closing them and reading the folders: the programs that wouldn't close, each folder read again
    run: Option<Arc<Mutex<Option<HeldDone>>>>,
    reading: usize,
}

struct HeldDone {
    not_closed: Vec<String>,
    read: Vec<(u32, Tree)>,
}

/// "MEGAsync.exe" -> "MEGAsync"
fn program_name(exe: &str) -> &str {
    if exe.len() > 4 && exe[exe.len() - 4..].eq_ignore_ascii_case(".exe") { &exe[..exe.len() - 4] } else { exe }
}

fn folders(n: usize) -> String {
    if n == 1 { "1 folder".into() } else { format!("{} folders", format::count(n as i64)) }
}

/// Who keeps these folders open (programs of Windows' own left out), grouped by program.
fn find_holders(dirs: Vec<(u32, String)>) -> Vec<Holder> {
    use crate::sys::force as sf;
    let names: std::collections::HashMap<u32, String> = sf::processes().into_iter().collect();
    let mut out: Vec<Holder> = Vec::new();
    for (d, path) in dirs {
        for pid in sf::pids_using_path(&path) {
            let Some(exe) = names.get(&pid) else { continue };
            if sf::critical(exe) {
                continue;
            }
            let at = match out.iter().position(|x| x.exe.eq_ignore_ascii_case(exe)) {
                Some(i) => i,
                None => {
                    out.push(Holder { exe: exe.clone(), pids: Vec::new(), dirs: Vec::new() });
                    out.len() - 1
                }
            };
            let x = &mut out[at];
            if !x.pids.contains(&pid) {
                x.pids.push(pid);
            }
            if !x.dirs.contains(&d) {
                x.dirs.push(d);
            }
        }
    }
    out
}

struct Deleting {
    run: Arc<delete::Run>,
    /// the scan whose tree it changes (a new scan meanwhile: the result only reports)
    scan: Arc<Scan>,
    items: Vec<Item>,
}

impl SizeupContent {
    fn new() -> SizeupContent {
        SizeupContent {
            icon: None,
            is_max: false,
            scan: None,
            drives: None,
            open: HashSet::new(),
            sel: None,
            sort: SortBy::Size,
            desc: false,
            on_disk: false,
            top: 0.0,
            grab: None,
            side_top: 0.0,
            side_grab: None,
            tab_big: false,
            rows: Vec::new(),
            rows_key: None,
            ver: 0,
            tick: 0,
            km: KindMap::default(),
            sum: None,
            sum_key: None,
            sum_at: Instant::now(),
            segs: Vec::new(),
            segs_key: None,
            seg_hot: None,
            reveal: false,
            offset: format::local_offset(),
            list_h: 800.0,
            side_h: 300.0,
            anim: 0.0,
            deleting: None,
            note: None,
            held: None,
            held_skip: HashSet::new(),
            admin_run: None,
            links: HashMap::new(),
            undo: Vec::new(),
            undo_offer: false,
        }
    }

    // ================= scanning =================

    /// Scans these places (several drives = "This PC" above them).
    pub fn start(&mut self, h: &mut Host, roots: Vec<WString>) {
        if roots.is_empty() {
            return;
        }
        if let Some(s) = self.scan.take() {
            s.cancel();
        }
        let threads = roots.iter().map(scan::threads_for).max().unwrap_or(16);
        let s = Scan::start(&roots, threads);
        self.scan = Some(s);
        self.open.clear();
        self.open.insert(0);
        self.sel = Some(Item::Dir(0));
        self.top = 0.0;
        self.side_top = 0.0;
        self.km = KindMap::default();
        self.sum = None;
        self.sum_key = None;
        self.segs_key = None;
        self.rows_key = None;
        self.seg_hot = None;
        self.note = None;
        self.held = None;
        // Undo belongs to the scan it was deleted in (the Recycle Bin keeps it after that); links are read again
        self.undo.clear();
        self.undo_offer = false;
        self.links.clear();
        self.ver += 1;
        self.tick += 1;
        h.win.set_timer(T_TICK, 100);
        h.win.set_title(&format!("{} - Chopping Trees", self.root_text()));
        h.invalidate();
    }

    fn rescan(&mut self, h: &mut Host) {
        if self.deleting.is_some() {
            return;
        }
        let Some(s) = &self.scan else { return };
        let roots = s.roots.clone();
        self.start(h, roots);
    }

    fn stop(&mut self, h: &mut Host) {
        if let Some(s) = &self.scan {
            s.cancel();
        }
        h.invalidate();
    }

    /// Back to the start page (a scan running stops; what it found goes).
    fn home(&mut self, h: &mut Host) {
        if let Some(s) = self.scan.take() {
            s.cancel();
        }
        if self.deleting.is_none() {
            h.win.kill_timer(T_TICK);
        }
        self.rows.clear();
        self.segs.clear();
        self.sum = None;
        h.win.set_title("Choppy");
        crate::sizeup::table::warm_up();
        self.look_at_drives(h);
        h.invalidate();
    }

    fn root_text(&self) -> String {
        match &self.scan {
            Some(s) if s.roots.len() == 1 => crate::engine::paths::to_short(&s.roots[0]).to_string_lossy(),
            Some(_) => "This PC".into(),
            None => String::new(),
        }
    }

    /// The start page's drives, looked at on a thread of their own (a network drive that is gone can take seconds).
    fn look_at_drives(&mut self, h: &mut Host) {
        self.drives = None;
        let w = h.win.raw();
        std::thread::spawn(move || {
            let found = std::panic::catch_unwind(drives_now).unwrap_or_default();
            win::post(Box::new(move || {
                crate::app::with_sizeup(move |c, h| {
                    if h.win.raw() != w {
                        return;
                    }
                    c.drives = Some(found);
                    h.invalidate();
                })
            }));
        });
    }

    // ================= what is shown, from the tree =================

    fn center(&self, t: &Tree) -> u32 {
        match self.sel {
            Some(it) if view::alive(t, it) => view::folder_of(t, it),
            _ => 0,
        }
    }

    fn ensure_rows(&mut self, t: &Tree) {
        let key = (self.ver, self.tick, t.generation);
        if self.rows_key == Some(key) {
            return;
        }
        self.rows_key = Some(key);
        self.rows = view::rows(t, 0, &self.open, self.sort, self.desc, self.on_disk);
    }

    fn ensure_rings(&mut self, t: &Tree, center: u32) {
        let key = (center, self.tick, t.generation, self.on_disk);
        if self.segs_key == Some(key) {
            return;
        }
        self.segs_key = Some(key);
        self.segs = view::rings(t, center, DEPTH, self.on_disk);
        self.seg_hot = None;
    }

    fn ensure_summary(&mut self, t: &Tree, center: u32, running: bool) {
        let key = (center, t.generation, self.on_disk, running);
        // while the scan runs, once a second at most (a whole drive's files are counted each time)
        let fresh = self.sum_key == Some(key) && (!running || self.sum_at.elapsed().as_millis() < 1000);
        if fresh && self.sum.is_some() {
            return;
        }
        self.km.update(&t.exts);
        self.sum = Some(view::summary(t, center, &self.km, self.on_disk));
        self.sum_key = Some(key);
        self.sum_at = Instant::now();
    }

    /// The picked row is brought into view.
    fn scroll_to_sel(&mut self) {
        let Some(sel) = self.sel else { return };
        let Some(i) = self.rows.iter().position(|r| r.item == sel) else { return };
        let y = i as f64 * RH;
        let view_h = self.list_h.max(RH);
        if y < self.top {
            self.top = y;
        } else if y + RH > self.top + view_h {
            self.top = y + RH - view_h;
        }
    }

    fn sel_index(&self) -> Option<usize> {
        let sel = self.sel?;
        self.rows.iter().position(|r| r.item == sel)
    }

    /// Picks an item anywhere in the tree: the folders above it open so it shows.
    fn reveal_item(&mut self, t: &Tree, it: Item) {
        let it = match it {
            Item::Files(d) => {
                self.open.insert(d);
                Item::Dir(d)
            }
            x => x,
        };
        let parent = view::parent_of(t, it);
        if parent != tree::NONE {
            for a in t.ancestors(parent) {
                self.open.insert(a);
            }
        }
        self.sel = Some(it);
        self.ver += 1;
        self.reveal = true;
    }

    fn day(&self, ft: i64) -> String {
        if ft <= 0 {
            return String::new();
        }
        format::day(&When::from_local_file_time(ft + self.offset))
    }

    fn pct_text(p: f64) -> String {
        if p >= 9.95 {
            format!("{}%", format::num(p, 0, 0))
        } else if p > 0.0 {
            format!("{}%", format::num(p, 1, 0))
        } else {
            "0%".into()
        }
    }

    // ================= building =================

    fn title_bar(&self, ui: &UiState) -> El {
        let mut left = hstack().vcenter().m(16.0, 0.0, 0.0, 0.0).child(image(self.icon.clone()).size(20.0, 20.0));
        if self.scan.is_some() {
            left.push(text("Chopping Trees", sf(15.0, SEMI), 0xFFE9ECF0).m(10.0, 0.0, 0.0, 1.0).vcenter());
            left.push(text(self.root_text(), sf(14.0, NORMAL), DIM).m(12.0, 0.0, 0.0, 1.0).vcenter());
        } else {
            left.push(text("Choppy", sf(15.0, SEMI), 0xFFE9ECF0).m(10.0, 0.0, 0.0, 1.0).vcenter());
        }
        let mut right = hstack();
        if self.scan.is_some() {
            right.push(title_button(ui, HOME, false, "\u{E80F}", 13.0, 46.0).tip("Start page: drives, the whole PC or a folder"));
        }
        right.push(title_button(ui, SETTINGS, false, G_SETTINGS, 13.0, 46.0).tip("Settings"));
        right.push(fill(SEP, 0.0).size(1.0, 18.0).vcenter().m(4.0, 0.0, 4.0, 0.0));
        right.push(title_button(ui, MIN, false, G_MINIMIZE, 10.0, 46.0).tip("Minimize"));
        right.push(title_button(ui, MAX, false, if self.is_max { G_RESTORE } else { G_MAXIMIZE }, 10.0, 46.0).tip(if self.is_max { "Restore" } else { "Maximize" }));
        right.push(title_button(ui, CLOSE, true, G_CLOSE, 12.0, 46.0).tip("Close"));
        grid(&[Len::Star(1.0), Len::Auto], &[]).child(left).child(right.col(1))
    }

    // ---------- the start page ----------

    fn start_page(&self, ui: &UiState) -> El {
        let card = |id: u32, glyph: &str, title: String, sub: String, bar: Option<f64>| -> El {
            let hot = ui.is_hot(id);
            let mut g = grid(&[Len::Px(40.0), Len::Star(1.0)], &[Len::Auto, Len::Auto, Len::Auto])
                .child(text(glyph, icons(22.0), if hot { ACCENT_TEXT } else { 0xFFAEB6C2 }).top().m(0.0, 2.0, 0.0, 0.0))
                .child(text(title, sf(14.5, SEMI), TEXT).trimmed().col(1));
            if let Some(f) = bar {
                let c = if f > 0.9 { WARN } else { ACCENT };
                g.push(
                    draw((0.0, 0.0), move |cv, r| {
                        cv.fill_round(r, 3.0, TRACK);
                        if f > 0.0 {
                            cv.fill_round(Rect::new(r.x, r.y, (r.w * f).max(6.0), r.h), 3.0, c);
                        }
                    })
                    .h(6.0)
                    .cell(1, 1)
                    .m(0.0, 9.0, 0.0, 7.0),
                );
            }
            g.push(text(sub, sf(12.5, NORMAL), DIM).trimmed().cell(2, 1).m(0.0, if bar.is_some() { 0.0 } else { 6.0 }, 0.0, 0.0));
            border(Some(Fill::Solid(if hot { 0xFF1D2229 } else { CARD })), Some(if hot { 0xFF3D4652 } else { CARD_BORDER }), 1.0, 10.0, Th::new(14.0, 14.0, 16.0, 14.0))
                .w(292.0)
                .m(0.0, 0.0, 14.0, 14.0)
                .id(id)
                .hand()
                .child(g)
        };
        let mut drives = wrap();
        let mut fixed_used = 0u64;
        let mut fixed_names = Vec::new();
        match &self.drives {
            None => drives.push(text("Looking at the drives...", sf(14.0, NORMAL), FAINT).m(0.0, 0.0, 0.0, 14.0)),
            Some(list) => {
                for (i, d) in list.iter().enumerate() {
                    let used = d.total.saturating_sub(d.free);
                    if d.fixed {
                        fixed_used += used;
                        fixed_names.push(d.root.to_string_lossy().trim_end_matches('\\').to_string());
                    }
                    let f = if d.total > 0 { used as f64 / d.total as f64 } else { 0.0 };
                    let sub = if d.total > 0 {
                        format!("{} used of {}  ·  {} free", format::size(used as i64), format::size(d.total as i64), format::size(d.free as i64))
                    } else {
                        "Not ready".into()
                    };
                    drives.push(card(DRIVE + i as u32, "\u{EDA2}", d.title.clone(), sub, Some(f)));
                }
            }
        }
        let whole_sub = match fixed_names.len() {
            0 => "Every drive inside this PC".to_string(),
            1 => format!("{}  ·  {} used", fixed_names[0], format::size(fixed_used as i64)),
            n => format!("{} and {} together  ·  {} used", fixed_names[..n - 1].join(", "), fixed_names[n - 1], format::size(fixed_used as i64)),
        };
        let more = wrap()
            .child(card(WHOLE, "\u{E977}", "Whole PC".into(), whole_sub, None))
            .child(card(PICK, "\u{ED25}", "Choose a folder...".into(), "Any folder, on any drive or the network".into(), None));
        let page = vstack()
            .m(36.0, 26.0, 22.0, 20.0)
            .child(text("What should Choppy look into?", display(24.0, SEMI), TEXT))
            .child(
                text("See what fills a drive, a folder or the whole PC. Explorer's right-click menu has it too: SizeUp Folder and SizeUp Drive.", sf(14.0, NORMAL), DIM)
                    .wrapped()
                    .m(0.0, 6.0, 0.0, 22.0),
            )
            .child(text("DRIVES", T_CAP, LABEL).m(0.0, 0.0, 0.0, 10.0))
            .child(drives)
            .child(text("MORE", T_CAP, LABEL).m(0.0, 10.0, 0.0, 10.0))
            .child(more);
        scroll(0.0, page)
    }

    // ---------- the results ----------

    fn results(&mut self, ui: &UiState, s: &Arc<Scan>) -> El {
        let running = !s.done();
        let t = lock(&s.tree);
        self.ensure_rows(&t);
        if self.reveal {
            self.reveal = false;
            self.scroll_to_sel();
        }
        let center = self.center(&t);
        self.ensure_rings(&t, center);
        self.ensure_summary(&t, center, running);
        let n = self.rows.len();
        self.top = self.top.clamp(0.0, (n as f64 * RH - self.list_h).max(0.0));

        // ---- the totals and what the scan is doing
        let root = &t.dirs[0];
        let total = view::amount(&root.total, self.on_disk);
        let root_failed = root.flags & (tree::DENIED | tree::FAILED) != 0 && root.total.files == 0 && root.children.is_empty();
        let counts = if root_failed {
            if root.flags & tree::DENIED != 0 { "Windows didn't let Choppy look inside this folder.".to_string() } else { "Choppy couldn't open this folder - is it still there?".to_string() }
        } else {
            format!(
            "{}  ·  {}{}",
            if root.total.files == 1 { "1 file".to_string() } else { format!("{} files", format::count(root.total.files as i64)) },
            folders(root.total.dirs as usize),
            if self.on_disk { "  ·  on the disk".to_string() } else { format!("  ·  {} on the disk", format::size(root.total.alloc as i64)) }
        )
        };
        let secs = s.elapsed().as_secs_f64();
        let took = if secs < 10.0 { format!("{} s", format::num(secs, 1, 1)) } else { format::short(s.elapsed()) };
        let unread = s.unread();
        let mut status = hstack().right().vcenter();
        let tabs = hstack()
            .child(Self::tab(ui, SIZE_TAB, !self.on_disk, "Size", "The files' sizes"))
            .child(Self::tab(ui, DISK_TAB, self.on_disk, "On disk", "The room the files take on the disk (compressed files take less, files kept only online take none)"));
        status.push(border(Some(Fill::Solid(0xFF1E2228)), Some(0xFF333A43), 1.0, 8.0, Th::all(3.0)).child(tabs).vcenter().m(0.0, 0.0, 18.0, 0.0));
        let held_reading = self.held.as_ref().filter(|x| x.run.is_some()).map(|x| x.reading);
        let admin_reading = self.admin_run.as_ref().filter(|r| Arc::ptr_eq(&r.0, s)).map(|r| r.1.len());
        if let Some(n) = admin_reading {
            status.push(text(format!("Reading {} as administrator...", folders(n)), sf(13.5, NORMAL), TEXT2).vcenter().m(0.0, 0.0, 16.0, 0.0));
        } else if let Some(n) = held_reading {
            status.push(text(format!("Reading {}...", folders(n)), sf(13.5, NORMAL), TEXT2).vcenter().m(0.0, 0.0, 16.0, 0.0));
        } else if unread > 0 && !running {
            let holders = self.held_holders(s);
            let mut tip = "Windows didn't let Choppy open these folders (some system folders, or folders another program keeps to itself), so what is in them isn't counted.".to_string();
            if !holders.is_empty() {
                let who: Vec<String> = holders.iter().map(|x| format!("{} keeps {} to itself", program_name(&x.exe), folders(x.dirs.len()))).collect();
                tip += &format!(" {}. Click to choose whether to close {} and read them.", who.join(", "), if holders.len() == 1 { "it" } else { "them" });
            }
            let hot = !holders.is_empty() && ui.is_hot(HELD);
            let fg = if hot { TEXT } else { WARN };
            let mut el = hstack()
                .vcenter()
                .m(0.0, 0.0, 16.0, 0.0)
                .child(text(G_WARNING, icons(13.0), fg).vcenter().m(0.0, 1.0, 6.0, 0.0))
                .child(text(format!("{} {} not read", format::count(unread as i64), if unread == 1 { "folder" } else { "folders" }), sf(13.0, NORMAL), fg).vcenter())
                .tip(tip);
            if !holders.is_empty() {
                el = el.id(HELD).hand();
            }
            status.push(el);
            if self.deleting.is_none() && crate::sizeup::table::admin_on_ask() && !s.closed().is_empty() {
                let hot = ui.is_hot(ADMIN_READ);
                status.push(
                    text("Read as administrator", sf(13.0, NORMAL), if hot { ACCENT_TEXT } else { LINK })
                        .vcenter()
                        .id(ADMIN_READ)
                        .hand()
                        .m(0.0, 0.0, 16.0, 0.0)
                        .tip("Lists the folders closed to your account with an administrator's rights. Windows asks for an administrator's OK first."),
                );
            }
        }
        if let Some(d) = &self.deleting {
            let p = &d.run.progress;
            let n = p.deleted.load(Relaxed);
            let phase = p.phase();
            let mut line = format!("{}...", if phase.is_empty() { "Starting" } else { &phase });
            if n > 0 {
                line += &format!("  {} gone", format::count(n as i64));
            }
            let cur = p.current();
            let cur = cur.rsplit('\\').next().unwrap_or("").to_string();
            status.push(text(line, sf(13.5, NORMAL), TEXT2).vcenter().m(0.0, 0.0, 12.0, 0.0));
            if !cur.is_empty() {
                status.push(text(cur, sf(12.5, NORMAL), DIM).max_w(240.0).trimmed().vcenter().m(0.0, 0.0, 14.0, 0.0));
            }
            let can_stop = matches!(d.run.way, Way::Permanent | Way::Force) && !p.cancel.load(Relaxed);
            status.push(button(ui, STOP_DELETE, &BTN_CANCEL, Th::hv(16.0, 0.0), can_stop, |fg| text("Stop", sf(13.5, SEMI), fg)).h(34.0).min_w(70.0).vcenter());
        } else if running {
            let line = match s.table_percent() {
                // the first part of a table can take a few seconds before anything moves
                Some(0) => format!("Reading the drive {}...  {took}", if s.roots.len() > 1 { "tables" } else { "table" }),
                Some(pct) => format!("Scanning...  {pct}%  ·  {took}"),
                None => format!("Scanning...  {took}"),
            };
            status.push(text(line, sf(13.5, NORMAL), TEXT2).vcenter().m(0.0, 0.0, 14.0, 0.0));
            status.push(button(ui, STOP, &BTN_CANCEL, Th::hv(16.0, 0.0), true, |fg| text("Stop", sf(13.5, SEMI), fg)).h(34.0).min_w(70.0).vcenter());
        } else {
            let what = if s.canceled() { format!("Stopped after {took}") } else { format!("Scanned in {took}") };
            if let Some(n) = &self.note {
                status.push(text(G_CHECK, icons(12.0), GOOD).vcenter().m(0.0, 1.0, 6.0, 0.0));
                status.push(text(n.clone(), sf(13.5, NORMAL), TEXT2).vcenter().m(0.0, 0.0, 16.0, 0.0));
                if self.undo_offer
                    && let Some(u) = self.undo.last()
                {
                    let hot = ui.is_hot(UNDO);
                    status.push(
                        text("Undo", sf(13.5, SEMI), if hot { ACCENT_TEXT } else { LINK })
                            .vcenter()
                            .id(UNDO)
                            .hand()
                            .m(0.0, 0.0, 18.0, 0.0)
                            .tip(format!("Brings {} back from the Recycle Bin (Ctrl+Z)", u.name)),
                    );
                }
            }
            status.push(text(what, sf(13.5, NORMAL), DIM).vcenter().m(0.0, 0.0, 14.0, 0.0));
            status.push(
                button(ui, RESCAN, &BTN, Th::hv(14.0, 0.0), true, |fg| {
                    hstack().child(text(G_REFRESH, icons(13.0), fg).vcenter().m(0.0, 1.0, 8.0, 0.0)).child(text("Rescan", sf(13.5, SEMI), fg).vcenter())
                })
                .h(34.0)
                .vcenter()
                .tip("Scans it again (F5)"),
            );
        }
        let head = grid(&[Len::Auto, Len::Star(1.0)], &[])
            .m(22.0, 8.0, 18.0, 12.0)
            .child(
                vstack()
                    .child(text(format::size(total as i64), display(28.0, SEMI), TEXT))
                    .child(text(counts, sf(13.0, NORMAL), DIM).m(1.0, 1.0, 0.0, 0.0)),
            )
            .child(status.col(1));
        let anim = self.anim;
        let busy = running || self.deleting.is_some();
        let progress = draw((0.0, 0.0), move |cv, r| {
            if !busy {
                cv.fill(Rect::new(r.x, r.y + r.h - 1.0, r.w, 1.0), SEP);
                return;
            }
            cv.fill(r, 0xFF1F242B);
            let w = r.w * 0.22;
            let x = r.x + (r.w + w) * anim - w;
            let seg = Rect::new(x.max(r.x), r.y, (x + w).min(r.r()) - x.max(r.x), r.h);
            if seg.w > 0.0 {
                cv.fill_gradient(seg, 0.0, &[(0.0, 0x000E72E6), (0.5, ACCENT_TEXT), (1.0, 0x000E72E6)], (0.0, 0.0), (1.0, 0.0));
            }
        })
        .h(2.0);

        // ---- the tree
        let col_head = |id: u32, label: &str, by: Option<SortBy>, right: bool| -> El {
            let on = by == Some(self.sort);
            let arrow = if on { if self.desc ^ (self.sort == SortBy::Name) { G_CHEVRON_UP } else { G_CHEVRON_DOWN } } else { "" };
            let fg = if ui.is_hot(id) { TEXT2 } else if on { 0xFFAEB6C2 } else { LABEL };
            let mut hs = hstack().vcenter();
            if right {
                hs = hs.right();
            }
            hs = hs.child(text(label, T_CAP, fg).vcenter());
            if on {
                hs.push(text(arrow, icons(9.0), fg).vcenter().m(5.0, 1.0, 0.0, 0.0));
            }
            panel().id(id).hand().child(hs.m(if right { 0.0 } else { 10.0 }, 0.0, if right { 12.0 } else { 0.0 }, 0.0))
        };
        let header = grid(&[Len::Star(1.0), Len::Px(W_SIZE), Len::Px(W_PCT), Len::Px(W_FILES), Len::Px(W_MOD), Len::Px(GUTTER)], &[])
            .h(30.0)
            .child(col_head(COL_NAME, "NAME", Some(SortBy::Name), false))
            .child(col_head(COL_SIZE, if self.on_disk { "ON DISK" } else { "SIZE" }, Some(SortBy::Size), true).col(1))
            .child(text("OF FOLDER", T_CAP, LABEL).vcenter().m(10.0, 0.0, 0.0, 0.0).col(2))
            .child(col_head(COL_FILES, "FILES", Some(SortBy::Files), true).col(3))
            .child(col_head(COL_MOD, "MODIFIED", Some(SortBy::Modified), false).col(4));
        let bar_on = n as f64 * RH > self.list_h + 0.5;
        let first = ((self.top / RH).floor().max(0.0) as usize).min(n);
        let last = (first + (self.list_h / RH).ceil() as usize + 2).min(n);
        // where the links on screen lead: read once each (not on network drives, where it can be slow)
        for i in first..last {
            if let Item::Dir(d) = self.rows[i].item
                && t.dirs[d as usize].flags & tree::LINK != 0
            {
                self.links.entry(t.path(d).to_string_lossy()).or_insert_with_key(|p| if force::is_network(p) { None } else { link_info(p) });
            }
        }
        let mut list = vstack().m(0.0, 0.0, if bar_on { 0.0 } else { GUTTER }, 0.0).child(panel().h(first as f64 * RH));
        for i in first..last {
            let r = self.rows[i];
            list.push(self.row_el(ui, &t, i, r));
        }
        list.push(panel().h((n - last) as f64 * RH));
        let list = scroll(self.top, list).bar(BAR, ui.hot == BAR || ui.pressed == BAR).named("List");
        let left = grid(&[], &[Len::Px(30.0), Len::Px(1.0), Len::Star(1.0)])
            .child(header)
            .child(fill(SEP, 0.0).row(1))
            .child(panel().row(2).clip().child(list));

        // ---- the side: the path, the rings, kinds / biggest files
        let side = self.side(ui, &t, center);
        drop(t);
        let main = grid(&[Len::Star(1.0), Len::Px(1.0), Len::Px(SIDE_W)], &[])
            .child(left.m(8.0, 0.0, 4.0, 0.0))
            .child(fill(SEP, 0.0).col(1))
            .child(side.col(2));
        grid(&[], &[Len::Auto, Len::Px(2.0), Len::Star(1.0)]).child(head).child(progress.row(1)).child(main.row(2))
    }

    fn tab(ui: &UiState, id: u32, on: bool, label: &str, tip: &str) -> El {
        let hot = ui.is_hot(id);
        let (bg, fg) = if on { (Some(Fill::Solid(0xFF333A44)), TEXT) } else { (hot.then_some(Fill::Solid(0xFF262B32)), if hot { TEXT2 } else { DIM }) };
        border(bg, None, 0.0, 6.0, Th::new(12.0, 5.0, 12.0, 6.0)).id(id).hand().tip(tip).child(text(label, sf(13.0, if on { SEMI } else { NORMAL }), fg))
    }

    /// A drive's top folder ("C:\"): the scan's root, or one of the drives under "This PC".
    fn is_drive(t: &Tree, d: u32) -> bool {
        let name = t.name(t.dirs[d as usize].name);
        let parent = t.dirs[d as usize].parent;
        let top = parent == tree::NONE || t.dirs[parent as usize].flags & tree::VIRTUAL != 0;
        top && name.len() == 3 && name[1] == b':' as u16 && name[2] == b'\\' as u16
    }

    fn row_el(&self, ui: &UiState, t: &Tree, i: usize, r: Row) -> El {
        let id = ROW + i as u32;
        let picked = self.sel == Some(r.item);
        let hot = ui.is_hot(id);
        let lead = 8.0 + r.depth as f64 * INDENT;
        // a link: where it leads (after its name), and what that means (its tip)
        let mut link_to: Option<(String, String)> = None;
        let (name, size, pct, files, modified, icon, dim): (String, String, f64, String, String, El, bool) = match r.item {
            Item::Dir(d) => {
                let dir = &t.dirs[d as usize];
                let v = view::amount(&dir.total, self.on_disk);
                let parent = dir.parent;
                let pv = if parent == tree::NONE { v } else { view::amount(&t.dirs[parent as usize].total, self.on_disk) };
                let pct = if pv > 0 { v as f64 * 100.0 / pv as f64 } else { 0.0 };
                let denied = dir.flags & (tree::DENIED | tree::FAILED) != 0;
                let link = dir.flags & tree::LINK != 0;
                if link {
                    let name = String::from_utf16_lossy(t.name(dir.name));
                    let l = self.links.get(&t.path(d).to_string_lossy()).cloned().flatten();
                    link_to = Some(link_words(&name, l.as_ref()));
                }
                let size = if link {
                    String::new()
                } else if denied && dir.total.files == 0 {
                    "no access".into()
                } else if dir.flags & tree::LISTED == 0 {
                    "...".into()
                } else {
                    format::size(v as i64)
                };
                let glyph = if link {
                    link_icon()
                } else if denied {
                    text("\u{E72E}", icons(13.0), FAINT)
                } else if dir.flags & tree::VIRTUAL != 0 {
                    text("\u{E977}", icons(14.0), 0xFFAEB6C2)
                } else if Self::is_drive(t, d) {
                    text("\u{EDA2}", icons(14.0), 0xFFAEB6C2)
                } else {
                    folder_icon()
                };
                let listed = dir.flags & tree::LISTED != 0 && !link;
                let files = if listed { format::count(dir.total.files as i64) } else { String::new() };
                (String::from_utf16_lossy(t.name(dir.name)), size, if listed { pct } else { -1.0 }, files, self.day(dir.newest), glyph, denied || link)
            }
            Item::File(f) => {
                let file = &t.files[f as usize];
                let v = if self.on_disk { file.alloc } else { file.size };
                let pv = view::amount(&t.dirs[file.dir as usize].total, self.on_disk);
                let pct = if pv > 0 { v as f64 * 100.0 / pv as f64 } else { 0.0 };
                let k = self.km.of(file.ext) as usize;
                let dot = ellipse(7.0, 7.0, KINDS.get(k).map(|k| k.color).unwrap_or(FAINT)).center();
                (String::from_utf16_lossy(view::name_of(t, r.item)), format::size(v as i64), pct, String::new(), self.day(file.mtime), dot, false)
            }
            Item::Files(_) => return panel().h(RH),
        };
        let chevron = if r.kids {
            text(if r.open { "\u{E70D}" } else { "\u{E76C}" }, icons(9.0), if hot || picked { TEXT2 } else { FAINT }).center()
        } else {
            panel()
        };
        let bar_c = if picked { ACCENT_TEXT } else { 0xFF4A90D9 };
        // -1: not read yet (or a link): no bar
        let no_bar = pct < 0.0;
        let fpct = (pct / 100.0).clamp(0.0, 1.0);
        let bar = draw((0.0, 0.0), move |cv, r| {
            cv.fill_round(r, 2.0, TRACK);
            if fpct > 0.0 {
                cv.fill_round(Rect::new(r.x, r.y, (r.w * fpct).max(2.0), r.h), 2.0, bar_c);
            }
        })
        .size(54.0, 5.0)
        .vcenter();
        let fg = if dim { DIM } else if matches!(r.item, Item::File(_)) { TEXT2 } else { TEXT };
        let weight = if matches!(r.item, Item::Dir(_)) { SEMI } else { NORMAL };
        let label = match &link_to {
            Some((to, _)) => runs(vec![run(name, 13.0, weight, fg), run(format!("    {to}"), 13.0, NORMAL, LINK_TO)]),
            None => text(name, sf(13.0, weight), fg),
        };
        let name_cell = grid(&[Len::Px(lead), Len::Px(16.0), Len::Px(24.0), Len::Star(1.0)], &[])
            .child(chevron.col(1))
            .child(icon.col(2).vcenter())
            .child(label.trimmed().vcenter().col(3));
        let g = grid(&[Len::Star(1.0), Len::Px(W_SIZE), Len::Px(W_PCT), Len::Px(W_FILES), Len::Px(W_MOD)], &[])
            .child(name_cell)
            .child(text(size, sf(13.0, NORMAL), if dim { FAINT } else { TEXT2 }).right().vcenter().m(0.0, 0.0, 12.0, 0.0).col(1))
            .child(
                hstack()
                    .vcenter()
                    .m(10.0, 0.0, 0.0, 0.0)
                    .shown(!no_bar)
                    .child(bar)
                    .child(text(Self::pct_text(pct), sf(12.0, NORMAL), DIM).vcenter().m(8.0, 0.0, 0.0, 0.0))
                    .col(2),
            )
            .child(text(files, sf(13.0, NORMAL), DIM).right().vcenter().m(0.0, 0.0, 12.0, 0.0).col(3))
            .child(text(modified, sf(12.5, NORMAL), FAINT).vcenter().m(10.0, 0.0, 0.0, 0.0).col(4));
        let bg = if picked {
            Some(Fill::Solid(SEL_BG))
        } else if hot {
            Some(Fill::Solid(HOT_BG))
        } else {
            None
        };
        border(bg, None, 0.0, 5.0, Th::default()).h(RH).id(id).tip_opt(link_to.map(|(_, tip)| tip)).child(g)
    }

    fn side(&mut self, ui: &UiState, t: &Tree, center: u32) -> El {
        // the path to the folder in the middle: each part goes there
        let chain: Vec<u32> = {
            let mut v: Vec<u32> = t.ancestors(center).collect();
            v.reverse();
            v
        };
        let mut crumbs = wrap().m(14.0, 12.0, 12.0, 0.0);
        let skip = chain.len().saturating_sub(4);
        if skip > 0 {
            crumbs.push(text("...", sf(13.0, NORMAL), FAINT).vcenter().m(4.0, 3.0, 2.0, 0.0));
            crumbs.push(text("\u{E76C}", icons(8.0), FAINT).vcenter().m(2.0, 4.0, 2.0, 0.0));
        }
        for (k, &d) in chain.iter().enumerate().skip(skip) {
            let last = k + 1 == chain.len();
            let label = String::from_utf16_lossy(t.name(t.dirs[d as usize].name));
            let id = CRUMB + k as u32;
            let fg = if last { TEXT } else if ui.is_hot(id) { LINK } else { DIM };
            crumbs.push(
                border(ui.is_hot(id).then_some(Fill::Solid(0xFF262B32)), None, 0.0, 5.0, Th::hv(5.0, 3.0))
                    .id(id)
                    .hand()
                    .child(text(label, sf(13.0, if last { SEMI } else { NORMAL }), fg).trimmed().max_w(170.0)),
            );
            if !last {
                crumbs.push(text("\u{E76C}", icons(8.0), FAINT).vcenter().m(2.0, 4.0, 2.0, 0.0));
            }
        }

        // the rings, and in the middle what is under the mouse (or the folder itself)
        let segs = self.segs.clone();
        let hot = self.seg_hot;
        let rings = draw((0.0, 0.0), move |cv, r| draw_rings(cv, r, &segs, hot));
        let shown = hot.and_then(|i| self.segs.get(i)).map(|s| s.item).unwrap_or(Item::Dir(center));
        let (label, amount) = match shown {
            Item::Files(d) => (format!("Files in {}", String::from_utf16_lossy(t.name(t.dirs[d as usize].name))), view::item_amount(t, shown, self.on_disk)),
            it => (String::from_utf16_lossy(view::name_of(t, it)), view::item_amount(t, it, self.on_disk)),
        };
        let center_total = view::amount(&t.dirs[center as usize].total, self.on_disk);
        let sub = if hot.is_some() && center_total > 0 {
            format!("{} of {}", Self::pct_text(amount as f64 * 100.0 / center_total as f64), String::from_utf16_lossy(t.name(t.dirs[center as usize].name)))
        } else {
            let d = &t.dirs[center as usize];
            format!("{} {}", format::count(d.total.files as i64), if d.total.files == 1 { "file" } else { "files" })
        };
        // a link picked: it has nothing of its own - where it leads instead
        let (big, sub) = match shown {
            Item::Dir(d) if t.dirs[d as usize].flags & tree::LINK != 0 => {
                let to = self.links.get(&t.path(d).to_string_lossy()).cloned().flatten().and_then(|l| l.target);
                ("Link".to_string(), to.map(|x| format!("to {x}")).unwrap_or_else(|| "to another place".into()))
            }
            _ => (format::size(amount as i64), sub),
        };
        let middle = vstack()
            .center()
            .max_w(128.0)
            .child(text(label, sf(12.5, SEMI), TEXT2).trimmed().ha(Al::Center))
            .child(text(big, display(19.0, SEMI), TEXT).ha(Al::Center).m(0.0, 1.0, 0.0, 1.0))
            .child(text(sub, sf(11.5, NORMAL), DIM).trimmed().ha(Al::Center));
        let ring_panel = panel().h(RING_H).m(8.0, 4.0, 8.0, 0.0).id(RINGS).named("Rings").child(rings).child(middle);

        // kinds or the biggest files
        let tabs = border(Some(Fill::Solid(0xFF1E2228)), Some(0xFF333A43), 1.0, 8.0, Th::all(3.0))
            .left()
            .m(14.0, 8.0, 0.0, 8.0)
            .child(
                hstack()
                    .child(Self::tab(ui, KINDS_TAB, !self.tab_big, "Kinds of files", "What kinds of files fill this folder"))
                    .child(Self::tab(ui, BIG_TAB, self.tab_big, "Biggest files", "The biggest files anywhere in this folder")),
            );
        let list = self.side_list(ui, t, center);
        grid(&[], &[Len::Auto, Len::Auto, Len::Auto, Len::Star(1.0)])
            .child(crumbs)
            .child(ring_panel.row(1))
            .child(tabs.row(2))
            .child(panel().row(3).clip().child(list))
    }

    fn side_list(&mut self, ui: &UiState, t: &Tree, center: u32) -> El {
        let Some(sum) = &self.sum else { return panel() };
        let n = if self.tab_big { sum.biggest.len() } else { KINDS.len() };
        let total: u64 = sum.kinds.iter().map(|k| if self.on_disk { k.alloc } else { k.bytes }).sum();
        // the kinds biggest first; those with nothing left out
        let mut order: Vec<usize> = (0..KINDS.len()).filter(|&k| sum.kinds[k].files > 0).collect();
        order.sort_by_key(|&k| std::cmp::Reverse(if self.on_disk { sum.kinds[k].alloc } else { sum.kinds[k].bytes }));
        let n = if self.tab_big { n } else { order.len() };
        if n == 0 {
            let msg = if self.scan.as_ref().is_some_and(|s| !s.done()) { "Counting..." } else { "No files here." };
            return text(msg, sf(13.0, NORMAL), FAINT).m(16.0, 6.0, 0.0, 0.0);
        }
        self.side_top = self.side_top.clamp(0.0, (n as f64 * SIDE_RH - self.side_h).max(0.0));
        let bar_on = n as f64 * SIDE_RH > self.side_h + 0.5;
        let first = ((self.side_top / SIDE_RH).floor().max(0.0) as usize).min(n);
        let last = (first + (self.side_h / SIDE_RH).ceil() as usize + 2).min(n);
        let mut v = vstack().m(6.0, 0.0, if bar_on { 2.0 } else { 10.0 }, 0.0).child(panel().h(first as f64 * SIDE_RH));
        for i in first..last {
            let row = match order.get(i) {
                Some(&k) if !self.tab_big => self.kind_row(ui, t, sum, k, total),
                _ => self.big_row(ui, t, sum, i),
            };
            v.push(row);
        }
        v.push(panel().h((n - last) as f64 * SIDE_RH));
        let _ = center;
        scroll(self.side_top, v).bar(SIDE_BAR, ui.hot == SIDE_BAR || ui.pressed == SIDE_BAR).named("Side")
    }

    fn kind_row(&self, ui: &UiState, t: &Tree, sum: &Summary, k: usize, total: u64) -> El {
        let ks = sum.kinds[k];
        let v = if self.on_disk { ks.alloc } else { ks.bytes };
        let f = if total > 0 { v as f64 / total as f64 } else { 0.0 };
        let color = KINDS[k].color;
        let exts: Vec<String> = sum.top_exts[k].iter().map(|(e, _)| t.exts[*e as usize].to_string_lossy()).collect();
        let tip = sum.top_exts[k].iter().map(|(e, b)| format!(".{}  {}", t.exts[*e as usize].to_string_lossy(), format::size(*b as i64))).collect::<Vec<_>>().join("\n");
        let files = format!("{} {}", format::count(ks.files as i64), if ks.files == 1 { "file" } else { "files" });
        let sub = if exts.is_empty() { files } else { format!("{files}  ·  {}", exts.join(", ")) };
        let id = KIND + k as u32;
        let bar = draw((0.0, 0.0), move |cv, r| {
            cv.fill_round(r, 2.0, TRACK);
            if f > 0.0 {
                cv.fill_round(Rect::new(r.x, r.y, (r.w * f).max(3.0), r.h), 2.0, color);
            }
        })
        .size(64.0, 5.0)
        .vcenter();
        let g = grid(&[Len::Px(22.0), Len::Star(1.0), Len::Auto], &[Len::Auto, Len::Auto])
            .child(ellipse(9.0, 9.0, color).center())
            .child(text(KINDS[k].name, sf(13.5, SEMI), TEXT).vcenter().col(1))
            .child(
                hstack()
                    .right()
                    .col(2)
                    .child(text(Self::pct_text(f * 100.0), sf(12.0, NORMAL), DIM).vcenter().m(0.0, 0.0, 10.0, 0.0))
                    .child(text(format::size(v as i64), sf(13.5, SEMI), TEXT).vcenter()),
            )
            .child(
                grid(&[Len::Auto, Len::Star(1.0)], &[])
                    .cell(1, 1)
                    .col_span(2)
                    .m(0.0, 4.0, 0.0, 0.0)
                    .child(bar)
                    .child(text(sub, sf(12.0, NORMAL), FAINT).trimmed().vcenter().m(10.0, 0.0, 0.0, 0.0).col(1)),
            );
        border(ui.is_hot(id).then_some(Fill::Solid(HOT_BG)), None, 0.0, 6.0, Th::new(6.0, 6.0, 8.0, 6.0)).h(SIDE_RH).id(id).tip(tip).child(g)
    }

    fn big_row(&self, ui: &UiState, t: &Tree, sum: &Summary, i: usize) -> El {
        let fi = sum.biggest[i];
        let Some(file) = t.files.get(fi as usize).copied() else { return panel().h(SIDE_RH) };
        let id = BIG + i as u32;
        if file.dir == tree::NONE {
            return panel().h(SIDE_RH);
        }
        let v = if self.on_disk { file.alloc } else { file.size };
        let k = self.km.of(file.ext) as usize;
        let name = String::from_utf16_lossy(view::name_of(t, Item::File(fi)));
        let folder = t.path(file.dir).to_string_lossy();
        let picked = self.sel == Some(Item::File(fi));
        let g = grid(&[Len::Px(22.0), Len::Star(1.0), Len::Auto], &[Len::Auto, Len::Auto])
            .child(ellipse(8.0, 8.0, KINDS.get(k).map(|k| k.color).unwrap_or(FAINT)).center())
            .child(text(name, sf(13.0, SEMI), TEXT).trimmed().vcenter().col(1))
            .child(text(format::size(v as i64), sf(13.0, SEMI), TEXT).right().vcenter().m(10.0, 0.0, 0.0, 0.0).col(2))
            .child(text(folder.clone(), sf(12.0, NORMAL), FAINT).trimmed().cell(1, 1).col_span(2).m(0.0, 2.0, 0.0, 0.0));
        let bg = if picked {
            Some(Fill::Solid(SEL_BG))
        } else if ui.is_hot(id) {
            Some(Fill::Solid(HOT_BG))
        } else {
            None
        };
        border(bg, None, 0.0, 6.0, Th::new(6.0, 5.0, 8.0, 5.0)).h(SIDE_RH).id(id).tip(format!("{folder}\nDouble-click to open, right-click for more")).child(g)
    }

    // ================= what the controls do =================

    fn with_tree<R>(&self, f: impl FnOnce(&Tree) -> R) -> Option<R> {
        let s = self.scan.as_ref()?;
        let t = lock(&s.tree);
        Some(f(&t))
    }

    fn item_path(&self, it: Item) -> Option<WString> {
        self.with_tree(|t| match it {
            Item::Dir(d) | Item::Files(d) => {
                if t.dirs[d as usize].flags & tree::VIRTUAL != 0 {
                    None
                } else {
                    Some(t.path(d))
                }
            }
            Item::File(f) => Some(t.file_path(&t.files[f as usize])),
        })
        .flatten()
    }

    fn open_item(&mut self, it: Item) {
        let Some(p) = self.item_path(it) else { return };
        let p = p.to_string_lossy();
        match it {
            Item::File(_) => {
                win::shell_open(&p, None);
            }
            _ => {
                win::shell_open("explorer.exe", Some(&format!("\"{p}\"")));
            }
        }
    }

    fn toggle(&mut self, d: u32) {
        if !self.open.remove(&d) {
            self.open.insert(d);
        }
        self.ver += 1;
    }

    fn pick_row(&mut self, i: usize) {
        if let Some(r) = self.rows.get(i) {
            self.sel = Some(r.item);
            self.reveal = true;
        }
    }

    /// The right-click menu for an item.
    fn menu(&mut self, h: &mut Host, it: Item) {
        let it = match it {
            Item::Files(d) => Item::Dir(d),
            x => x,
        };
        let has_path = self.item_path(it).is_some();
        let file = matches!(it, Item::File(_));
        let can_delete = has_path && self.can_delete(it);
        let dir_here = has_path && !file && self.deleting.is_none() && self.scan.as_ref().is_some_and(|s| s.done());
        let items = vec![
            MenuItem::new(M_OPEN, if file { "\u{E8E5}" } else { "\u{E8A7}" }, if file { "Open" } else { "Open in Explorer" }, "Enter").enabled(has_path),
            MenuItem::new(M_SHOW, "\u{ED25}", "Show in Explorer", "").enabled(has_path),
            MenuItem::new(M_PROPS, "\u{E946}", "Properties", "").enabled(has_path),
            MenuItem::new(M_COPY, "\u{E8C8}", "Copy path", "Ctrl+C").enabled(has_path),
            MenuItem::sep(),
            MenuItem::new(M_DELETE, "\u{E74D}", "Delete", "Del").enabled(can_delete),
            MenuItem::new(M_PURGE, "\u{E711}", "Delete permanently...", "Shift+Del").enabled(can_delete),
            MenuItem::new(M_FORCE, "\u{E7BA}", "Force delete...", "").danger().enabled(can_delete),
            MenuItem::sep(),
            MenuItem::new(M_RESCAN_HERE, G_REFRESH, "Rescan this folder", "").enabled(dir_here),
            MenuItem::new(M_RESCAN, G_REFRESH, "Rescan", "F5").enabled(self.deleting.is_none()),
        ];
        let w = h.win;
        popup_menu::show(w, items, move |id| crate::app::with_sizeup(move |c, h| c.menu_pick(h, it, id)));
    }

    fn menu_pick(&mut self, h: &mut Host, it: Item, id: u32) {
        match id {
            M_OPEN => self.open_item(it),
            M_SHOW => {
                if let Some(p) = self.item_path(it) {
                    crate::sys::show_in_explorer(&p);
                }
            }
            M_PROPS => {
                if let Some(p) = self.item_path(it) {
                    crate::sys::properties(h.win.raw(), &p);
                }
            }
            M_COPY => {
                if let Some(p) = self.item_path(it) {
                    win::set_clipboard_text(&p.to_string_lossy());
                }
            }
            M_RESCAN => self.rescan(h),
            M_DELETE => self.ask_delete(h, it, Way::Recycle),
            M_PURGE => self.ask_delete(h, it, Way::Permanent),
            M_FORCE => self.ask_delete(h, it, Way::Force),
            M_RESCAN_HERE => self.begin(h, it, Way::Rescan),
            _ => {}
        }
        h.invalidate();
    }

    // ================= deleting =================

    /// A folder or file of a finished scan (not the place scanned itself), while no other delete runs.
    fn can_delete(&self, it: Item) -> bool {
        if self.deleting.is_some() || !self.scan.as_ref().is_some_and(|s| s.done()) {
            return false;
        }
        match it {
            Item::Files(_) | Item::Dir(0) => false,
            _ => self.with_tree(|t| view::alive(t, it)).unwrap_or(false),
        }
    }

    /// Asks first (what it is, how big, what the way of deleting means), then deletes.
    fn ask_delete(&mut self, h: &mut Host, it: Item, way: Way) {
        let it = match it {
            Item::Files(d) => Item::Dir(d),
            x => x,
        };
        if !self.can_delete(it) {
            return;
        }
        let Some(path) = self.item_path(it) else { return };
        let path = path.to_string_lossy();
        // a link: only the link goes, never what it leads to - said so, with where it leads
        let link = matches!(it, Item::Dir(d) if self.with_tree(|t| t.dirs[d as usize].flags & tree::LINK != 0).unwrap_or(false));
        let led_to = if link { link_info(&path).and_then(|l| l.target) } else { None };
        let Some((name, what)) = self.with_tree(|t| {
            let name = String::from_utf16_lossy(view::name_of(t, it));
            let what = match it {
                Item::Dir(_) if link => match &led_to {
                    Some(to) => format!("Link to {to}"),
                    None => "Link to another place".into(),
                },
                Item::Dir(d) => {
                    let s = &t.dirs[d as usize].total;
                    let n = |v: u64, one: &str, many: &str| format!("{} {}", format::count(v as i64), if v == 1 { one } else { many });
                    format!("{}  ·  {}  ·  {}", format::size(s.bytes as i64), n(s.files, "file", "files"), n(s.dirs, "folder", "folders"))
                }
                Item::File(f) => format::size(t.files[f as usize].size as i64),
                Item::Files(_) => String::new(),
            };
            (name, what)
        }) else {
            return;
        };
        if let Some(why) = force::blocked(&path) {
            dialogs::show(Some(h.win), "Chopping Trees won't delete this", &format!("{name} is {why}."), "OK", None, |_| {});
            return;
        }
        let warn = force::warning(&path).map(|w| format!("\n\n{w}")).unwrap_or_default();
        let only = match (&led_to, link) {
            (Some(to), _) => format!("\n\nOnly the link goes: {to} and what is in it stay as they are."),
            (None, true) => "\n\nOnly the link goes: the folder it leads to stays as it is.".into(),
            _ => String::new(),
        };
        let head = format!("{name}\n{what}{only}");
        let (title, text, yes) = match way {
            Way::Recycle => ("Move it to the Recycle Bin?", format!("{head}{warn}"), "Delete"),
            Way::Permanent => (
                "Delete it for good?",
                format!("{head}\n\nIt won't go to the Recycle Bin, and this can't be undone. Delete (Del) moves it to the Recycle Bin instead, where Undo can bring it back.{warn}"),
                "Delete for good",
            ),
            _ => (
                "Force delete it?",
                format!(
                    "{head}\n\nChoppy closes programs running from inside it, takes it over and closes other programs' hold on it. What Windows still holds goes at the next restart. This can't be undone.{}{warn}",
                    if crate::sys::is_admin() { "" } else { "\n\nWindows asks for an administrator's OK first." }
                ),
                "Force delete",
            ),
        };
        dialogs::ask(Some(h.win), title, &text, yes, "Cancel", move |ok| {
            if ok {
                crate::app::with_sizeup(move |c, h| c.begin(h, it, way));
            }
        });
    }

    /// Starts a delete (asked already) or the rescan of one folder.
    fn begin(&mut self, h: &mut Host, it: Item, way: Way) {
        let it = match it {
            Item::Files(d) => Item::Dir(d),
            x => x,
        };
        let ok = if way == Way::Rescan {
            self.deleting.is_none() && self.scan.as_ref().is_some_and(|s| s.done()) && matches!(it, Item::Dir(_))
        } else {
            self.can_delete(it)
        };
        let (Some(s), Some(path)) = (self.scan.clone(), self.item_path(it)) else { return };
        if !ok {
            return;
        }
        let target = delete::Target { path: path.to_string_lossy(), dir: matches!(it, Item::Dir(_)) };
        let run = delete::Run::start(way, vec![target], h.win.raw());
        self.deleting = Some(Deleting { run, scan: s, items: vec![it] });
        self.note = None;
        h.win.set_timer(T_TICK, 100);
        h.invalidate();
    }

    /// Undo (Ctrl+Z): the last item this window moved to the Recycle Bin goes back where it was, and into the tree
    /// as it was.
    fn undo(&mut self, h: &mut Host) {
        if self.deleting.is_some() || !self.scan.as_ref().is_some_and(|s| s.done()) {
            return;
        }
        let Some(u) = self.undo.pop() else { return };
        match bin::restore(&u.binned) {
            Ok(()) => {
                let back = self.scan.as_ref().filter(|s| Arc::ptr_eq(s, &u.scan)).is_some_and(|s| lock(&s.tree).put_back(&u.removed));
                if back {
                    self.sel = Some(u.item);
                    self.reveal = true;
                }
                self.note = Some(if back { format!("{} is back", u.name) } else { format!("{} is back - rescan to see it here", u.name) });
                self.undo_offer = true;
                self.ver += 1;
                self.tick += 1;
            }
            Err(why) => {
                self.note = None;
                dialogs::show(Some(h.win), "Couldn't bring it back", &why, "OK", None, |_| {});
            }
        }
        h.invalidate();
    }

    /// A delete ended: the tree loses what is gone and gets a fresh scan of what is still there; problems are told.
    fn finish(&mut self, h: &mut Host, d: Deleting, f: Finished) {
        let way = d.run.way;
        let o = &f.outcome;
        if let Some(s) = self.scan.clone().filter(|s| Arc::ptr_eq(s, &d.scan)) {
            let mut t = lock(&s.tree);
            let before = t.dirs[0].total.bytes;
            let parents: Vec<u32> = d.items.iter().map(|&it| view::parent_of(&t, it)).collect();
            let mut undone = Vec::new();
            let mut went: Vec<String> = Vec::new();
            for (i, &it) in d.items.iter().enumerate() {
                if f.gone.get(i) == Some(&true) {
                    let name = String::from_utf16_lossy(view::name_of(&t, it));
                    went.push(name.clone());
                    let removed = match it {
                        Item::Dir(x) => Some(t.remove_dir(x)),
                        Item::File(x) => Some(t.remove_file(x as usize)),
                        Item::Files(_) => None,
                    };
                    // in the Recycle Bin: Undo can put it back
                    if let (Some(removed), Some(Some(binned))) = (removed, f.binned.get(i)) {
                        undone.push(Undo { scan: s.clone(), binned: binned.clone(), removed, name, item: it });
                    }
                } else if let (Some(Some(fresh)), Item::Dir(x)) = (f.fresh.get(i), it) {
                    t.graft(x, fresh);
                }
            }
            let freed = before.saturating_sub(t.dirs[0].total.bytes);
            if self.sel.is_none_or(|it| !view::alive(&t, it))
                && let Some(&p) = parents.first()
                && p != tree::NONE
            {
                self.sel = Some(Item::Dir(p));
                self.reveal = true;
            }
            let gone_any = !went.is_empty() || freed > 0;
            // what went: its size, or (a link, empty files: nothing freed) its name
            let what = match went.as_slice() {
                _ if freed > 0 => format::size(freed as i64),
                [one] => one.clone(),
                many => format!("{} items", format::count(many.len() as i64)),
            };
            self.note = match way {
                Way::Rescan => None,
                _ if !gone_any => None,
                Way::Recycle => Some(format!("{what} moved to the Recycle Bin")),
                _ if !o.at_restart.is_empty() => Some(format!("{what} deleted  ·  the rest at the next restart")),
                _ => Some(format!("{what} deleted")),
            };
            match way {
                Way::Rescan => {}
                Way::Recycle => {
                    self.undo_offer = !undone.is_empty();
                    self.undo.extend(undone);
                }
                // deleted for good: nothing to undo for it
                _ => self.undo_offer = false,
            }
            self.ver += 1;
            self.tick += 1;
        }
        // what to tell
        let mut lines: Vec<String> = Vec::new();
        if let Some(e) = &f.error {
            lines.push(e.clone());
        }
        if !o.failures.is_empty() {
            let n = o.failures.len();
            lines.push(format!("{} couldn't be deleted:", if n == 1 { "1 item".to_string() } else { format!("{} items", format::count(n as i64)) }));
            for x in o.failures.iter().take(8) {
                lines.push(format!("    {}  -  {}", x.path.rsplit('\\').next().unwrap_or(&x.path), x.why));
            }
            if n > 8 {
                lines.push(format!("    ...and {} more", format::count((n - 8) as i64)));
            }
        }
        if !o.at_restart.is_empty() {
            let n = o.at_restart.len();
            lines.push(if n == 1 { "1 item is still held by Windows: it goes at the next restart.".into() } else { format!("{} items are still held by Windows: they go at the next restart.", format::count(n as i64)) });
        }
        for n in o.notes.iter().take(6) {
            lines.push(n.clone());
        }
        let trouble = f.error.is_some() || !o.failures.is_empty();
        if trouble || (way == Way::Force && !lines.is_empty()) {
            let title = if o.canceled && o.deleted == 0 && o.failures.is_empty() {
                "Nothing was deleted"
            } else if !trouble {
                "Force delete is done"
            } else if way == Way::Recycle {
                "Not everything went to the Recycle Bin"
            } else if way == Way::Rescan {
                "The folder couldn't be scanned"
            } else {
                "Not everything was deleted"
            };
            dialogs::show(Some(h.win), title, &lines.join("\n"), "OK", None, |_| {});
        }
        h.invalidate();
    }

    // ================= folders another program keeps to itself =================

    /// The programs found keeping folders of this scan to themselves (none while they are looked for).
    fn held_holders(&self, s: &Arc<Scan>) -> Vec<Holder> {
        self.held.as_ref().filter(|x| Arc::ptr_eq(&x.scan, s) && x.run.is_none()).and_then(|x| x.holders.clone()).unwrap_or_default()
    }

    /// Looks (on a thread) for who keeps the scan's held folders.
    fn look_for_holders(&mut self, s: &Arc<Scan>, asked: bool) {
        let dirs = s.held();
        let paths: Vec<(u32, String)> = {
            let t = lock(&s.tree);
            dirs.iter().map(|&d| (d, t.path(d).to_string_lossy())).collect()
        };
        let found = Arc::new(Mutex::new(None));
        let f = found.clone();
        std::thread::spawn(move || {
            let r = find_holders(paths);
            *lock(&f) = Some(r);
        });
        self.held = Some(Held { scan: s.clone(), found, holders: None, asked, run: None, reading: 0 });
    }

    /// At each tick: once a scan ends, who keeps its held folders; their answer; closing them and reading the folders.
    fn held_tick(&mut self, h: &mut Host) {
        let Some(s) = self.scan.clone() else { return };
        if !s.done() || s.canceled() {
            return;
        }
        if self.held.as_ref().is_none_or(|x| !Arc::ptr_eq(&x.scan, &s)) {
            if s.held().is_empty() {
                return;
            }
            self.look_for_holders(&s, false);
        }
        let Some(x) = self.held.as_mut() else { return };
        let found = if x.holders.is_none() { lock(&x.found).take() } else { None };
        if let Some(found) = found {
            x.holders = Some(found);
            if !x.asked {
                x.asked = true;
                self.ask_held(h, true);
            }
            h.invalidate();
        }
        let done = self.held.as_ref().and_then(|x| x.run.as_ref()).and_then(|r| lock(r).take());
        if let Some(d) = done {
            self.held_done(h, &s, d);
        }
    }

    /// Asks whether to close the programs keeping folders to themselves (`auto`: the scan just ended, so programs
    /// the user skipped aren't asked about again).
    fn ask_held(&mut self, h: &mut Host, auto: bool) {
        let Some(s) = self.scan.clone() else { return };
        let holders: Vec<Holder> = self.held_holders(&s).into_iter().filter(|x| !auto || !self.held_skip.contains(&x.exe.to_lowercase())).collect();
        if holders.is_empty() || self.deleting.is_some() {
            return;
        }
        let names: Vec<&str> = holders.iter().map(|x| program_name(&x.exe)).collect();
        let (title, text, yes) = if holders.len() == 1 {
            let n = names[0];
            (
                format!("{n} keeps some folders to itself"),
                format!("{n} keeps {} to itself, so what is in them isn't counted.\n\nClose {n} to read them? Anything unsaved in it is lost.", folders(holders[0].dirs.len())),
                format!("Close {n} and read"),
            )
        } else {
            let who: Vec<String> = holders.iter().map(|x| format!("    {}  -  {}", program_name(&x.exe), folders(x.dirs.len()))).collect();
            (
                "Some programs keep folders to themselves".to_string(),
                format!(
                    "These programs keep folders to themselves, so what is in them isn't counted:\n{}\n\nClose them to read the folders? Anything unsaved in them is lost.",
                    who.join("\n")
                ),
                "Close them and read".to_string(),
            )
        };
        dialogs::ask(Some(h.win), &title, &text, &yes, "Skip", move |ok| {
            crate::app::with_sizeup(move |c, h| {
                if ok {
                    c.close_held(h, holders);
                } else {
                    c.held_skip.extend(holders.iter().map(|x| x.exe.to_lowercase()));
                }
            })
        });
    }

    /// Closes these programs (only their processes found keeping the folders) and reads the folders again, on a thread.
    fn close_held(&mut self, h: &mut Host, holders: Vec<Holder>) {
        let Some(s) = self.scan.clone() else { return };
        let Some(x) = self.held.as_mut().filter(|x| Arc::ptr_eq(&x.scan, &s) && x.run.is_none()) else { return };
        let mut dirs: Vec<u32> = holders.iter().flat_map(|x| x.dirs.iter().copied()).collect();
        dirs.sort_unstable();
        dirs.dedup();
        let paths: Vec<(u32, String)> = {
            let t = lock(&s.tree);
            dirs.iter().map(|&d| (d, t.path(d).to_string_lossy())).collect()
        };
        let out = Arc::new(Mutex::new(None));
        let o = out.clone();
        std::thread::spawn(move || {
            let mut not_closed = Vec::new();
            for x in &holders {
                let mut all = true;
                for &pid in &x.pids {
                    // gone already counts as closed
                    if !crate::sys::force::kill(pid) && crate::sys::force::image_path(pid).is_some() {
                        all = false;
                    }
                }
                if !all {
                    not_closed.push(program_name(&x.exe).to_string());
                }
            }
            let read = paths.into_iter().map(|(d, p)| (d, delete::rescan(&p))).collect();
            *lock(&o) = Some(HeldDone { not_closed, read });
        });
        x.reading = dirs.len();
        x.run = Some(out);
        h.win.set_timer(T_TICK, 100);
        h.invalidate();
    }

    /// The programs were closed and the folders read again: they go in the tree; what didn't work is told.
    fn held_done(&mut self, h: &mut Host, s: &Arc<Scan>, d: HeldDone) {
        let mut read = 0usize;
        let mut failed = 0usize;
        for (dir, sub) in &d.read {
            if s.held_read(*dir, sub) {
                read += 1;
            } else {
                failed += 1;
            }
        }
        self.ver += 1;
        self.tick += 1;
        self.sum_key = None;
        self.segs_key = None;
        self.rows_key = None;
        self.note = (read > 0).then(|| format!("{} read", folders(read)));
        // who keeps what is still held (no asking)
        self.look_for_holders(s, true);
        let mut lines = Vec::new();
        for n in &d.not_closed {
            lines.push(format!("{n} didn't close."));
        }
        if failed > 0 {
            lines.push(format!(
                "{} still couldn't be read{}.",
                folders(failed),
                if d.not_closed.is_empty() { " - another program may have opened them again" } else { "" }
            ));
        }
        if !lines.is_empty() {
            dialogs::show(Some(h.win), "Not every folder could be read", &lines.join("\n"), "OK", None, |_| {});
        }
        h.invalidate();
    }

    // ================= folders closed to the user's account, read as administrator =================

    /// Has an administrator Choppy list the folders closed to the user's account (Windows asks for its OK first).
    fn read_as_admin(&mut self, h: &mut Host) {
        let Some(s) = self.scan.clone() else { return };
        if !s.done() || self.admin_run.is_some() || self.deleting.is_some() {
            return;
        }
        let dirs = s.closed();
        if dirs.is_empty() {
            return;
        }
        let paths: Vec<crate::sizeup::table::Work> = {
            let t = lock(&s.tree);
            dirs.iter().map(|&d| crate::sizeup::table::Work::List(crate::engine::paths::to_long(&t.path(d)))).collect()
        };
        let out = Arc::new(Mutex::new(Vec::new()));
        let o = out.clone();
        let progress = (0..dirs.len()).map(|_| Arc::new(crate::sizeup::mft::Progress::default())).collect();
        crate::sizeup::table::read(paths, progress, Arc::new(move |k, r| lock(&o).push((k, r))));
        self.admin_run = Some((s, dirs, out));
        h.win.set_timer(T_TICK, 100);
        h.invalidate();
    }

    /// The administrator Choppy's lists, once all are in: they go in the tree; what didn't work is told.
    fn admin_tick(&mut self, h: &mut Host) {
        let Some((s, dirs, out)) = &self.admin_run else { return };
        if lock(out).len() < dirs.len() {
            return;
        }
        let (s, dirs, out) = (s.clone(), dirs.clone(), std::mem::take(&mut *lock(out)));
        self.admin_run = None;
        let same = self.scan.as_ref().is_some_and(|x| Arc::ptr_eq(x, &s));
        let (mut read, mut failed) = (0usize, 0usize);
        let mut why: Option<String> = None;
        for (k, r) in out {
            match r {
                Ok(sub) if same => {
                    if s.closed_read(dirs[k], &sub) {
                        read += 1;
                    } else {
                        failed += 1;
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    failed += 1;
                    why.get_or_insert(e);
                }
            }
        }
        if same {
            self.ver += 1;
            self.tick += 1;
            self.sum_key = None;
            self.segs_key = None;
            self.rows_key = None;
            self.note = (read > 0).then(|| format!("{} read", folders(read)));
        }
        if failed > 0 {
            let mut text = format!("{} couldn't be read as administrator.", folders(failed));
            if let Some(w) = why {
                text += &format!("

{w}");
            }
            dialogs::show(Some(h.win), if read == 0 { "The folders weren't read" } else { "Not every folder could be read" }, &text, "OK", None, |_| {});
        }
        h.invalidate();
    }

    /// The ring piece at a point of the window (None: not on a piece; Some(None): the middle).
    fn ring_at(&self, h: &Host, x: f64, y: f64) -> Option<Option<usize>> {
        let r = h.last.as_ref()?.find("Rings")?.rect;
        let (cx, cy, r_in, rw) = ring_geo(r);
        let (dx, dy) = (x - cx, y - cy);
        let dist = (dx * dx + dy * dy).sqrt();
        if dist < r_in - 2.0 {
            return Some(None);
        }
        let ring = ((dist - r_in) / rw).floor();
        if ring < 0.0 || ring >= DEPTH as f64 {
            return None;
        }
        let angle = dx.atan2(-dy).to_degrees();
        view::seg_at(&self.segs, ring as u8, angle).map(Some)
    }

    fn bar_press(&mut self, h: &mut Host, name: &str, y: f64, side: bool) {
        let Some(e) = h.last.as_ref().and_then(|t| t.find(name)) else { return };
        let Some(t) = e.scroll_thumb() else { return };
        let grab = if y < t.y {
            let to = (e.scroll_offset() - e.extent.1).max(0.0);
            self.set_top(side, to);
            None
        } else if y > t.b() {
            let to = (e.scroll_offset() + e.extent.1).min(e.scroll_max());
            self.set_top(side, to);
            None
        } else {
            Some(y - t.y)
        };
        if side {
            self.side_grab = grab;
        } else {
            self.grab = grab;
        }
        h.invalidate();
    }

    fn set_top(&mut self, side: bool, v: f64) {
        if side {
            self.side_top = v;
        } else {
            self.top = v;
        }
    }

    /// Up / Down / Page Up / Page Down / Home / End: the pick moves along the rows.
    fn move_sel(&mut self, by: isize) {
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        let at = self.sel_index().unwrap_or(0) as isize;
        let to = (at + by).clamp(0, n as isize - 1) as usize;
        self.pick_row(to);
    }

    pub fn for_test(&mut self, h: &mut Host, arg: &str) -> String {
        let (cmd, rest) = arg.trim().split_once(' ').unwrap_or((arg.trim(), ""));
        match cmd {
            "scan" => {
                let roots: Vec<WString> = rest.split('|').map(|s| WString::from(s.trim())).filter(|s| !s.is_empty()).collect();
                self.start(h, roots);
                "ok".into()
            }
            "home" => {
                self.home(h);
                "ok".into()
            }
            "state" => {
                let Some(s) = &self.scan else { return format!("home drives={}", self.drives.as_ref().map(|d| d.len() as i64).unwrap_or(-1)) };
                let t = lock(&s.tree);
                let sel = self.sel.map(|i| String::from_utf16_lossy(view::name_of(&t, i))).unwrap_or_default();
                format!(
                    "done={} files={} folders={} bytes={} rows={} sel={} segs={} secs={:.3} table={} unread={} held={} closed={} admin={} holders={}",
                    s.done() as i32,
                    t.dirs[0].total.files,
                    t.dirs[0].total.dirs,
                    t.dirs[0].total.bytes,
                    self.rows.len(),
                    sel,
                    self.segs.len(),
                    s.elapsed().as_secs_f64(),
                    s.table_percent().map(|p| p as i64).unwrap_or(-1),
                    s.unread(),
                    s.held().len(),
                    s.closed().len(),
                    crate::sizeup::table::admin_on_ask() as i32,
                    match &self.held {
                        None => "-".to_string(),
                        Some(x) if x.run.is_some() => "reading".to_string(),
                        Some(x) => x.holders.as_ref().map(|v| v.iter().map(|x| format!("{}:{}", x.exe, x.dirs.len())).collect::<Vec<_>>().join(",")).unwrap_or_else(|| "looking".into()),
                    }
                )
            }
            "rows" => {
                let Some(s) = &self.scan else { return "no scan".into() };
                let t = lock(&s.tree);
                self.rows
                    .iter()
                    .take(rest.parse().unwrap_or(30))
                    .map(|r| {
                        // a link: what its row says after the name (once it was on screen)
                        let link = match r.item {
                            Item::Dir(d) if t.dirs[d as usize].flags & tree::LINK != 0 => {
                                let l = self.links.get(&t.path(d).to_string_lossy()).cloned().flatten();
                                format!(" [{}{}]", link_words("", l.as_ref()).0, if l.is_some_and(|l| l.windows_own()) { ", Windows' own" } else { "" })
                            }
                            _ => String::new(),
                        };
                        format!("{}{}{}{link}", "  ".repeat(r.depth as usize), String::from_utf16_lossy(view::name_of(&t, r.item)), if r.open { "/" } else { "" })
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            }
            "key" => {
                let vk = u16::from_str_radix(rest.trim_start_matches("0x"), 16).unwrap_or(0);
                self.key(h, vk);
                h.invalidate();
                "ok".into()
            }
            "click" => {
                let id = match rest {
                    "stop" => STOP,
                    "rescan" => RESCAN,
                    "home" => HOME,
                    "whole" => WHOLE,
                    "ondisk" => DISK_TAB,
                    "size" => SIZE_TAB,
                    "big" => BIG_TAB,
                    "kinds" => KINDS_TAB,
                    "name" => COL_NAME,
                    "sortsize" => COL_SIZE,
                    "files" => COL_FILES,
                    "modified" => COL_MOD,
                    "held" => HELD,
                    "admin" => ADMIN_READ,
                    "undo" => UNDO,
                    r if r.starts_with("drive ") => DRIVE + r[6..].parse::<u32>().unwrap_or(0),
                    r if r.starts_with("row ") => ROW + r[4..].parse::<u32>().unwrap_or(0),
                    _ => return "unknown".into(),
                };
                if id >= ROW {
                    self.pick_row((id - ROW) as usize);
                } else {
                    self.click(h, id);
                }
                h.invalidate();
                "ok".into()
            }
            "toggle" => {
                // row n opened / shut
                let i: usize = rest.parse().unwrap_or(0);
                if let Some(Item::Dir(d)) = self.rows.get(i).map(|r| r.item) {
                    self.toggle(d);
                }
                h.invalidate();
                "ok".into()
            }
            "del" | "ask" => {
                // "del recycle|permanent|force|rescan <row>": starts it without asking; "ask ...": asks first
                let (w, row) = rest.split_once(' ').unwrap_or((rest, "0"));
                let way = match w {
                    "recycle" => Way::Recycle,
                    "permanent" => Way::Permanent,
                    "force" => Way::Force,
                    "rescan" => Way::Rescan,
                    _ => return "unknown way".into(),
                };
                let Some(it) = row.trim().parse::<usize>().ok().and_then(|i| self.rows.get(i)).map(|r| r.item) else { return "no such row".into() };
                self.sel = Some(it);
                if cmd == "ask" {
                    self.ask_delete(h, it, way);
                } else {
                    self.begin(h, it, way);
                }
                h.invalidate();
                if cmd == "del" && self.deleting.is_none() { "refused".into() } else { "ok".into() }
            }
            "deleting" => match &self.deleting {
                Some(d) => format!("busy phase={} deleted={}", d.run.progress.phase(), d.run.progress.deleted.load(Relaxed)),
                None => format!("idle note={} undo={}{}", self.note.clone().unwrap_or_default(), self.undo.len(), if self.undo_offer { " offered" } else { "" }),
            },
            "undo" => {
                // Ctrl+Z
                self.undo(h);
                format!("note={} undo={}", self.note.clone().unwrap_or_default(), self.undo.len())
            }
            "menu" => {
                // the right-click menu of the picked item
                if let Some(it) = self.sel {
                    self.menu(h, it);
                    return "ok".into();
                }
                "nothing picked".into()
            }
            _ => "unknown sizeup command".into(),
        }
    }
}

/// A small folder (the icon fonts differ between Windows versions: this one is drawn).
fn folder_icon() -> El {
    draw((16.0, 13.0), |cv, r| {
        let (x, y) = (r.x, r.y + (r.h - 13.0) / 2.0);
        cv.fill_round(Rect::new(x, y, 7.0, 4.0), 1.5, 0xFFB8893A);
        cv.fill_round(Rect::new(x, y + 2.0, 16.0, 11.0), 2.0, FOLDER);
        cv.fill(Rect::new(x + 1.0, y + 4.0, 14.0, 1.0), 0x30FFFFFF);
    })
    .size(16.0, 13.0)
}

/// A link to another folder: an outlined folder with an arrow, as Windows marks a shortcut - not a folder of its own.
fn link_icon() -> El {
    draw((16.0, 13.0), |cv, r| {
        let (x, y) = (r.x, r.y + (r.h - 13.0) / 2.0);
        cv.stroke_round(Rect::new(x + 0.5, y + 2.5, 15.0, 10.0), 2.0, LINK_TO, 1.0);
        cv.fill_round(Rect::new(x + 0.5, y + 0.5, 6.0, 3.0), 1.0, LINK_TO);
        // the shortcut's arrow, bottom left
        cv.fill_round(Rect::new(x, y + 6.0, 8.0, 7.0), 1.5, 0xFF1A1E24);
        if let Some(p) = cv.path(|b| {
            b.begin(x + 1.8, y + 12.0, false);
            b.bezier((x + 1.8, y + 9.0), (x + 3.0, y + 8.2), (x + 6.2, y + 8.2));
            b.end(false);
        }) {
            cv.stroke_path(&p, TEXT2, 1.3, Cap::Round);
        }
        if let Some(p) = cv.path(|b| {
            b.begin(x + 4.4, y + 6.6, false);
            b.line(x + 6.6, y + 8.2);
            b.line(x + 4.4, y + 9.8);
            b.end(false);
        }) {
            cv.stroke_path(&p, TEXT2, 1.3, Cap::Round);
        }
    })
    .size(16.0, 13.0)
}

/// What a link's row says after its name ("Link to C:\ProgramData"), and its tip.
fn link_words(name: &str, l: Option<&LinkInfo>) -> (String, String) {
    let to = l.and_then(|l| l.target.clone());
    let short = match &to {
        Some(t) => format!("Link to {t}"),
        None => "Link to another place".into(),
    };
    let mut tip = match &to {
        Some(t) => format!("{name} is a link to {t}: the same folder, reached from here too. What is in it is counted in {t}, not here."),
        None => format!("{name} is a link to another place: what is in it is counted there, not here."),
    };
    if l.is_some_and(|l| l.windows_own()) {
        tip += " Windows keeps this link for programs that still use its old name, so Chopping Trees won't delete it.";
    } else {
        tip += " Deleting it deletes only the link.";
    }
    (short, tip)
}

/// The rings' middle and size in a box: (center x, y, inner radius, ring width).
fn ring_geo(r: Rect) -> (f64, f64, f64, f64) {
    let size = (r.w.min(r.h) - 8.0).max(10.0);
    let outer = size / 2.0;
    let r_in = outer * 0.38;
    (r.x + r.w / 2.0, r.y + r.h / 2.0, r_in, (outer - r_in) / DEPTH as f64)
}

fn draw_rings(cv: &mut crate::sys::gfx::Canvas, r: Rect, segs: &[Seg], hot: Option<usize>) {
    let (cx, cy, r_in, rw) = ring_geo(r);
    cv.ellipse(cx, cy, r_in - 3.0, r_in - 3.0, 0xFF1E232A);
    if segs.is_empty() {
        cv.stroke_ellipse(cx, cy, r_in + rw / 2.0, TRACK, rw - 2.0);
        return;
    }
    for (i, s) in segs.iter().enumerate() {
        let mid = r_in + rw * (s.ring as f64 + 0.5);
        let thick = rw - 2.0;
        let color = if hot == Some(i) { view::mix(s.color, 0xFFFFFFFF, 0.35) } else { s.color };
        let sweep = s.a1 - s.a0;
        if sweep >= 359.99 {
            cv.stroke_ellipse(cx, cy, mid, color, thick);
            continue;
        }
        // a gap of about a pixel and a half between pieces
        let gap = (1.2 / mid).to_degrees().min(sweep * 0.25);
        let a0 = (s.a0 + gap / 2.0 - 90.0).to_radians();
        let a1 = (s.a1 - gap / 2.0 - 90.0).to_radians();
        if a1 <= a0 {
            continue;
        }
        if let Some(g) = cv.path(|pb| {
            pb.begin(cx + mid * a0.cos(), cy + mid * a0.sin(), false);
            pb.arc(cx + mid * a1.cos(), cy + mid * a1.sin(), mid, (a1 - a0) > std::f64::consts::PI);
            pb.end(false);
        }) {
            cv.stroke_path(&g, color, thick, Cap::Flat);
        }
    }
}

/// The drives the start page offers: every drive with something in it, the fixed ones first.
fn drives_now() -> Vec<DriveCard> {
    let mask = crate::sys::get_logical_drives();
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = WString::from(format!("{letter}:\\").as_str());
        // 2 removable, 3 fixed, 4 network, 5 CD / DVD, 6 RAM disk
        let kind = crate::sys::get_drive_type(&root);
        if !matches!(kind, 2..=4 | 6) {
            continue;
        }
        let Some((spc, bps, free, total)) = crate::sys::get_disk_free_space(&root) else { continue };
        let cluster = spc as u64 * bps as u64;
        let label = crate::sys::get_volume_information(&root, true).map(|v| v.label.to_string_lossy()).unwrap_or_default();
        let label = if label.is_empty() {
            match kind {
                2 => "USB drive".to_string(),
                4 => "Network drive".to_string(),
                _ => "Local Disk".to_string(),
            }
        } else {
            label
        };
        // "Whole PC" = the fixed drives that are volumes of this PC (not a cloud drive that only looks like one)
        let fixed = kind == 3 && crate::sys::get_volume_name_for_mount_point(&root).is_some();
        out.push(DriveCard { root, title: format!("{label} ({letter}:)"), total: total as u64 * cluster, free: free as u64 * cluster, fixed });
    }
    out.sort_by_key(|d| (!d.fixed, d.root.to_string_lossy()));
    out
}

impl Content for SizeupContent {
    fn build(&mut self, ui: &UiState) -> El {
        let title = self.title_bar(ui);
        let body = match self.scan.clone() {
            None => self.start_page(ui),
            Some(s) => self.results(ui, &s),
        };
        let root = grid(&[], &[Len::Px(46.0), Len::Star(1.0)]).child(title).child(body.row(1));
        border(Some(window_bg()), Some(WIN_BORDER), 1.0, 0.0, Th::default()).child(root)
    }

    fn click(&mut self, h: &mut Host, id: u32) {
        match id {
            MIN => h.win.minimize(),
            MAX => {
                if h.win.is_maximized() {
                    h.win.restore();
                } else {
                    h.win.maximize();
                }
            }
            CLOSE => h.close(),
            HOME => self.home(h),
            SETTINGS => crate::app::show_settings(Some(h.win)),
            STOP => self.stop(h),
            STOP_DELETE => {
                if let Some(d) = &self.deleting {
                    d.run.cancel();
                }
            }
            RESCAN => self.rescan(h),
            HELD => self.ask_held(h, false),
            ADMIN_READ => self.read_as_admin(h),
            UNDO => self.undo(h),
            SIZE_TAB | DISK_TAB => {
                self.on_disk = id == DISK_TAB;
                self.ver += 1;
            }
            KINDS_TAB | BIG_TAB => {
                self.tab_big = id == BIG_TAB;
                self.side_top = 0.0;
            }
            COL_NAME | COL_SIZE | COL_FILES | COL_MOD => {
                let by = match id {
                    COL_NAME => SortBy::Name,
                    COL_SIZE => SortBy::Size,
                    COL_FILES => SortBy::Files,
                    _ => SortBy::Modified,
                };
                if self.sort == by {
                    self.desc = !self.desc;
                } else {
                    self.sort = by;
                    self.desc = false;
                }
                self.ver += 1;
                self.reveal = true;
            }
            WHOLE => {
                let roots: Vec<WString> = self.drives.iter().flatten().filter(|d| d.fixed).map(|d| d.root.clone()).collect();
                if !roots.is_empty() {
                    self.start(h, roots);
                }
            }
            PICK => {
                if let Some(p) = crate::sys::pick_folder(h.win.raw(), "Choose a folder to look into") {
                    self.start(h, vec![p]);
                }
            }
            _ if (DRIVE..DRIVE + 26).contains(&id) => {
                if let Some(d) = self.drives.as_ref().and_then(|l| l.get((id - DRIVE) as usize)) {
                    let r = d.root.clone();
                    self.start(h, vec![r]);
                }
            }
            _ => {}
        }
        h.invalidate();
    }

    fn press(&mut self, h: &mut Host, id: u32, x: f64, y: f64) {
        match id {
            BAR => self.bar_press(h, "List", y, false),
            SIDE_BAR => self.bar_press(h, "Side", y, true),
            RINGS => {
                let Some(hit) = self.ring_at(h, x, y) else { return };
                let s = self.scan.clone();
                let Some(s) = s else { return };
                let t = lock(&s.tree);
                match hit {
                    // the middle: one folder up
                    None => {
                        let c = self.center(&t);
                        let p = t.dirs[c as usize].parent;
                        if p != tree::NONE {
                            self.reveal_item(&t, Item::Dir(p));
                        }
                    }
                    Some(i) => {
                        if let Some(seg) = self.segs.get(i).copied() {
                            self.reveal_item(&t, seg.item);
                        }
                    }
                }
                self.seg_hot = None;
            }
            _ if id >= ROW => {
                let i = (id - ROW) as usize;
                let Some(r) = self.rows.get(i).copied() else { return };
                let chevron = h.rect_of(id).map(|rc| {
                    let x0 = rc.x + 8.0 + r.depth as f64 * INDENT;
                    x >= x0 - 2.0 && x < x0 + 18.0
                });
                if r.kids
                    && chevron == Some(true)
                    && let Item::Dir(d) = r.item
                {
                    self.toggle(d);
                }
                self.sel = Some(r.item);
            }
            _ if (BIG..BIG + view::BIGGEST as u32).contains(&id) => {
                let Some(f) = self.sum.as_ref().and_then(|s| s.biggest.get((id - BIG) as usize).copied()) else { return };
                if let Some(s) = self.scan.clone() {
                    let t = lock(&s.tree);
                    // the file shows in the tree; the side keeps showing the folder it was picked in
                    let keep = self.sel;
                    self.reveal_item(&t, Item::File(f));
                    let _ = keep;
                }
            }
            _ => {}
        }
        h.invalidate();
    }

    fn double_click(&mut self, h: &mut Host, id: u32, x: f64, _y: f64) {
        if id >= ROW {
            let Some(r) = self.rows.get((id - ROW) as usize).copied() else { return };
            match r.item {
                Item::Dir(d) => {
                    let on_chevron = h.rect_of(id).is_some_and(|rc| {
                        let x0 = rc.x + 8.0 + r.depth as f64 * INDENT;
                        x >= x0 - 2.0 && x < x0 + 18.0
                    });
                    if r.kids && !on_chevron {
                        self.toggle(d);
                    }
                }
                it => self.open_item(it),
            }
        } else if (BIG..BIG + view::BIGGEST as u32).contains(&id)
            && let Some(f) = self.sum.as_ref().and_then(|s| s.biggest.get((id - BIG) as usize).copied())
        {
            self.open_item(Item::File(f));
        }
        h.invalidate();
    }

    fn drag(&mut self, h: &mut Host, id: u32, _x: f64, y: f64) {
        let (name, side, grab) = match id {
            BAR => ("List", false, self.grab),
            SIDE_BAR => ("Side", true, self.side_grab),
            _ => return,
        };
        let Some(g) = grab else { return };
        let Some(e) = h.last.as_ref().and_then(|t| t.find(name)) else { return };
        let to = e.scroll_for_thumb(y - g);
        if (to - e.scroll_offset()).abs() > 0.01 {
            self.set_top(side, to);
            h.invalidate();
        }
    }

    fn mouse_move(&mut self, h: &mut Host, x: f64, y: f64) {
        if self.scan.is_none() {
            return;
        }
        let hot = self.ring_at(h, x, y).flatten();
        if hot != self.seg_hot {
            self.seg_hot = hot;
            h.invalidate();
        }
    }

    fn mouse_inside(&mut self, h: &mut Host, inside: bool) {
        if !inside && self.seg_hot.is_some() {
            self.seg_hot = None;
            h.invalidate();
        }
    }

    fn wheel(&mut self, h: &mut Host, delta: i32, x: f64, y: f64) {
        let side = h.last.as_ref().and_then(|t| t.find("Side")).is_some_and(|e| e.rect.contains(x, y));
        let name = if side { "Side" } else { "List" };
        let Some(e) = h.last.as_ref().and_then(|t| t.find(name)) else { return };
        let to = (e.scroll_offset() - delta as f64 / 120.0 * 3.0 * RH).clamp(0.0, e.scroll_max());
        self.set_top(side, to);
        h.invalidate();
    }

    fn right_up(&mut self, h: &mut Host, x: f64, y: f64) {
        if self.scan.is_none() {
            return;
        }
        let id = h.hit_at(x, y).map(|h| h.id).unwrap_or(0);
        if id >= ROW {
            if let Some(r) = self.rows.get((id - ROW) as usize).copied() {
                self.sel = Some(r.item);
                h.invalidate();
                self.menu(h, r.item);
            }
        } else if id == RINGS {
            if let Some(Some(i)) = self.ring_at(h, x, y)
                && let Some(seg) = self.segs.get(i).copied()
            {
                self.menu(h, seg.item);
            }
        } else if (BIG..BIG + view::BIGGEST as u32).contains(&id)
            && let Some(f) = self.sum.as_ref().and_then(|s| s.biggest.get((id - BIG) as usize).copied())
        {
            self.menu(h, Item::File(f));
        }
    }

    fn key(&mut self, h: &mut Host, vk: u16) -> bool {
        const VK_BACK: u16 = 0x08;
        const VK_RETURN: u16 = 0x0D;
        const VK_PRIOR: u16 = 0x21;
        const VK_NEXT: u16 = 0x22;
        const VK_END: u16 = 0x23;
        const VK_HOME: u16 = 0x24;
        const VK_LEFT: u16 = 0x25;
        const VK_UP: u16 = 0x26;
        const VK_RIGHT: u16 = 0x27;
        const VK_DOWN: u16 = 0x28;
        const VK_APPS: u16 = 0x5D;
        const VK_F5: u16 = 0x74;
        const VK_C: u16 = 0x43;
        const VK_Z: u16 = 0x5A;
        const VK_DELETE: u16 = 0x2E;
        if self.scan.is_none() {
            return false;
        }
        let page = ((self.list_h / RH).floor() as isize - 1).max(1);
        let ctrl = win::key_down(0x11);
        match vk {
            VK_UP => self.move_sel(-1),
            VK_DOWN => self.move_sel(1),
            VK_PRIOR => self.move_sel(-page),
            VK_NEXT => self.move_sel(page),
            VK_HOME => self.move_sel(-(self.rows.len() as isize)),
            VK_END => self.move_sel(self.rows.len() as isize),
            VK_RIGHT => {
                if let Some(i) = self.sel_index() {
                    let r = self.rows[i];
                    if let Item::Dir(d) = r.item
                        && r.kids
                    {
                        if r.open {
                            self.move_sel(1);
                        } else {
                            self.toggle(d);
                        }
                    }
                }
            }
            VK_LEFT | VK_BACK => {
                if let Some(i) = self.sel_index() {
                    let r = self.rows[i];
                    if let (Item::Dir(d), true, VK_LEFT) = (r.item, r.open, vk) {
                        self.toggle(d);
                    } else if let Some(p) = self.with_tree(|t| view::parent_of(t, r.item))
                        && p != tree::NONE
                    {
                        self.sel = Some(Item::Dir(p));
                        self.reveal = true;
                    }
                }
            }
            VK_RETURN => {
                if let Some(i) = self.sel_index() {
                    let r = self.rows[i];
                    match r.item {
                        Item::Dir(d) if r.kids => self.toggle(d),
                        Item::File(_) => self.open_item(r.item),
                        _ => {}
                    }
                }
            }
            VK_APPS => {
                if let Some(it) = self.sel {
                    self.menu(h, it);
                }
            }
            VK_F5 => self.rescan(h),
            VK_DELETE => {
                if let Some(it) = self.sel {
                    let way = if win::key_down(0x10) { Way::Permanent } else { Way::Recycle };
                    self.ask_delete(h, it, way);
                }
            }
            VK_C if ctrl => {
                if let Some(p) = self.sel.and_then(|it| self.item_path(it)) {
                    win::set_clipboard_text(&p.to_string_lossy());
                }
            }
            VK_Z if ctrl => self.undo(h),
            _ => return false,
        }
        self.reveal = true;
        h.invalidate();
        true
    }

    fn timer(&mut self, h: &mut Host, id: usize) {
        match id {
            T_TICK => {
                self.tick += 1;
                self.anim = (self.anim + 0.035) % 1.0;
                if let Some(f) = self.deleting.as_ref().and_then(|d| d.run.take())
                    && let Some(d) = self.deleting.take()
                {
                    self.finish(h, d, f);
                }
                self.held_tick(h);
                self.admin_tick(h);
                if self.scan.as_ref().is_none_or(|s| s.done()) && self.deleting.is_none() && self.held.as_ref().is_none_or(|x| x.holders.is_some() && x.run.is_none()) && self.admin_run.is_none() {
                    h.win.kill_timer(T_TICK);
                }
                h.invalidate();
            }
            T_DRIVES => {
                h.win.kill_timer(T_DRIVES);
                if self.scan.is_none() {
                    self.look_at_drives(h);
                }
            }
            _ => {}
        }
    }

    /// A drive came or went: the start page looks again.
    fn device_change(&mut self, h: &mut Host, _w: usize, volume: bool) {
        if volume && self.scan.is_none() {
            h.win.set_timer(T_DRIVES, 600);
        }
    }

    fn state(&mut self, h: &mut Host, st: u32) {
        const SIZE_MAXIMIZED: u32 = 2;
        self.is_max = st == SIZE_MAXIMIZED;
        h.invalidate();
    }

    fn after_paint(&mut self, h: &Host) {
        let mut again = false;
        if let Some(e) = h.last.as_ref().and_then(|t| t.find("List")) {
            let vh = e.extent.1;
            if (vh - self.list_h).abs() > 0.5 {
                again = vh > self.list_h;
                self.list_h = vh;
            }
        }
        if let Some(e) = h.last.as_ref().and_then(|t| t.find("Side")) {
            let vh = e.extent.1;
            if (vh - self.side_h).abs() > 0.5 {
                again |= vh > self.side_h;
                self.side_h = vh;
            }
        }
        // the window grew: rows that weren't built show at the next paint
        if again {
            h.invalidate();
        }
    }

    fn closed(&mut self, _h: &mut Host) {
        if let Some(s) = self.scan.take() {
            s.cancel();
        }
        crate::sizeup::table::cool_down();
        crate::app::sizeup_closed();
    }
}

/// Makes the Size up window (on the start page, or scanning `roots`) and shows it.
pub fn create(roots: Option<Vec<WString>>) -> Option<Rc<RefCell<SizeupWindow>>> {
    let g = crate::app::gfx();
    // the administrator Choppy a drive's reading uses gets going while the window opens
    crate::sizeup::table::warm_up();
    let park = crate::testhook::park();
    let spec = Spec { title: "Choppy".into(), resizable: true, minimize: true, maximize: true, taskbar: !park, ..Default::default() };
    let w = Window::create(&g, &spec, Sizing::Free(false), 46.0, SizeupContent::new())?;
    {
        let mut m = w.borrow_mut();
        let Window { host, c } = &mut *m;
        host.resize = 6.0;
        c.icon = host.g.icon_image(crate::ui::ICO, (20.0 * crate::ui::icon_scale()).round() as u32);
        let (cx, cy) = if park { (0, 0) } else { win::cursor_screen() };
        let (wa, dpi) = win::work_area_at(cx, cy);
        host.dpi = dpi;
        let s = dpi as f64 / 96.0;
        let (aw, ah) = (wa.2 - wa.0, wa.3 - wa.1);
        let pw = ((1220.0 * s) as i32).min(aw * 94 / 100);
        let ph = ((780.0 * s) as i32).min(ah * 92 / 100);
        let (x, y) = if park { (-32000, 0) } else { (wa.0 + (aw - pw) / 2, wa.1 + (ah - ph) / 2) };
        host.win.set_pos(x, y, pw, ph);
        let d = host.win.dpi();
        if d != host.dpi && !park {
            host.dpi = d;
            host.win.set_icons();
        }
        host.win.set_min_track((900.0 * s) as i32, (560.0 * s) as i32);
        match roots {
            Some(r) if !r.is_empty() => c.start(host, r),
            _ => c.look_at_drives(host),
        }
        host.paint(c);
        host.win.show_drawn(!park);
    }
    Some(w)
}
