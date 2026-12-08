//! Size up (2.07): what fills a drive, a folder or My Computer. Opened from the right-click menu of a folder or a
//! drive, or with Choppy itself (its start page: the drives, My Computer, a folder to choose). The scan shows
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
use crate::sizeup::scan::{Scan, lock};
use crate::sizeup::tree::{self, Tree};
use crate::sizeup::view::{self, Item, Row, Seg, SortBy, Summary};
use crate::sys::force::{LinkInfo, link_info};
use crate::sys::gfx::{Canvas, Cap, Font, Image, Rect, TextOpts};
use crate::engine::settings::Settings;
use crate::sys::win::{self, Cursor, Spec};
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
const STOP_DELETE: u32 = 17;
const HELD: u32 = 18;
const ADMIN_READ: u32 = 19;
const COL_NAME: u32 = 20;
const COL_SIZE: u32 = 21;
const COL_FILES: u32 = 22;
const COL_MOD: u32 = 23;
const UNDO: u32 = 24;
/// the dividers between the panes (dragged to size them)
const SPLIT_SIDE: u32 = 25;
const SPLIT_RINGS: u32 = 26;
const SPLIT_PLACES: u32 = 27;
const PLACES_BAR: u32 = 28;
const PAGE_BAR: u32 = 29;
/// the start page's settings: My Computer takes in the network and cloud drives; the percent shows used / free
const ALL_DRIVES: u32 = 30;
const PCT_USED: u32 = 31;
const PCT_FREE: u32 = 32;
/// the "..." at the start of the path above the rings (parts left out for room): a menu of them
const CRUMB_MORE: u32 = 33;
/// the parts of the path above the rings: CRUMB + n
const CRUMB: u32 = 100;
/// the parts of that path above the scan's own folder (My Computer, its drive, the folders over it): PRE + n
const PRE: u32 = 250;
/// the start page's drives: DRIVE + n
const DRIVE: u32 = 300;
/// the kinds list: KIND + n
const KIND: u32 = 400;
/// the biggest files: BIG + n
const BIG: u32 = 1000;
/// the start page's places (My Computer, the drives, the folders under them, Desktop...): PLACE + n
const PLACE: u32 = 10_000;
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
const M_COPY_FILES: u32 = 10;
const M_PASTE: u32 = 11;

const T_TICK: usize = T_USER + 1;
const T_DRIVES: usize = T_USER + 2;
/// the layout is saved a moment after it was changed
const T_SAVE: usize = T_USER + 3;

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
/// the title bar's height (the window is dragged by it)
const CAPTION: f64 = 46.0;
/// a divider between two panes
const SPLIT: f64 = 7.0;
/// the side (rings, kinds) and the tree at least
const SIDE_MIN: f64 = 360.0;
const TREE_MIN: f64 = 440.0;
/// the rings' area and the list under them at least
const RINGS_MIN: f64 = 220.0;
const LIST_MIN: f64 = 140.0;
/// the start page's places pane: its width, its rows
const PLACES_MIN: f64 = 190.0;
const PLACES_MAX: f64 = 480.0;
const PLACE_RH: f64 = 30.0;
const PLACE_INDENT: f64 = 14.0;
/// "File Type / File Size", stacked in the rings' bottom left corner (not a row of their own)
const TABS_W: f64 = 110.0;
const TAB_H: f64 = 29.0;
const TABS_H: f64 = 2.0 * TAB_H + 10.0;
const TABS_M: f64 = 10.0;
/// rings drawn around the center
const DEPTH: u8 = 4;
/// the side list's rows
const SIDE_RH: f64 = 46.0;
/// Open (Enter) on several items opens this many at most
const OPEN_MAX: usize = 15;

/// the start page's drive cards: their width; the total's and the free room's colors, the bar's empty part
const CARD_W: f64 = 292.0;
/// the start page's settings box (on the page's right side)
const SETTINGS_W: f64 = 350.0;
/// a drive's size: dark purple; what is free on it: blue
const TOTAL_C: u32 = 0xFF9A5BE8;
const FREE_C: u32 = 0xFF3DA5FF;
const FREE_TRACK: u32 = 0xFF26303B;

const SEL_BG: u32 = 0xFF1C3148;
const SEL_HOT_BG: u32 = 0xFF213955;
/// the focused row's frame when several are picked
const FOCUS_EDGE: u32 = 0xFF3F6E9E;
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
    /// a drive inside this PC (My Computer scans these)
    fixed: bool,
    group: DriveGroup,
}

/// What a drive is: a disk of this PC's (inside it or on USB), a share on the network, or a drive a cloud storage
/// app makes (no disk behind it).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum DriveGroup {
    Local,
    Network,
    Cloud,
}

impl DriveGroup {
    fn glyph(self) -> &'static str {
        match self {
            DriveGroup::Local => "\u{EDA2}",
            DriveGroup::Network => "\u{E8CE}",
            DriveGroup::Cloud => "\u{E753}",
        }
    }
}

/// A folder of the user's the places pane offers (Desktop, Documents...): its name, path, glyph and the glyph's color.
#[derive(Clone)]
pub struct Known {
    label: String,
    path: WString,
    glyph: &'static str,
    color: u32,
    /// a little room above it (the first of a group)
    gap: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum PlaceKind {
    /// My Computer: every drive inside it
    Pc,
    Drive,
    /// Desktop, Documents...: index into `known`
    Known(usize),
    Folder,
}

/// A line of the start page's places pane, as Explorer's own pane: My Computer and its drives, the folders in them (each
/// opened with its arrow), the user's own folders. A click scans it.
struct Place {
    label: String,
    /// empty: My Computer
    path: WString,
    kind: PlaceKind,
    depth: u16,
    open: bool,
    /// its folders (indexes into `places`): None until they are listed
    kids: Option<Vec<usize>>,
    listing: bool,
    /// a hidden folder: shown dimmer
    hidden: bool,
    /// a little room above it (the user's folders after the drives)
    gap: bool,
}

/// A line of the places pane: a place, or "Looking..." under one being listed.
#[derive(Clone, Copy)]
enum PlaceRow {
    At(usize),
    Looking(u16),
}

/// The window as the user left it (Settings' TreesWindow): where it was (not maximized: screen pixels, left, top,
/// width, height), maximized or not, the panes (the side's share of the width, the rings' share of the side's height,
/// the places pane's width), the side's list.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    rect: Option<(i32, i32, i32, i32)>,
    max: bool,
    side: f64,
    rings: f64,
    places: f64,
    big: bool,
}

impl Layout {
    const DEFAULT: Layout = Layout { rect: None, max: false, side: 0.42, rings: 0.56, places: 250.0, big: false };

    fn parse(s: &str) -> Layout {
        let v: Vec<f64> = s.split(',').map(|x| x.trim().parse::<f64>().unwrap_or(f64::NAN)).collect();
        let mut l = Layout::DEFAULT;
        if v.len() < 9 {
            return l;
        }
        if v[..4].iter().all(|x| x.is_finite()) && v[2] >= 200.0 && v[3] >= 150.0 {
            l.rect = Some((v[0] as i32, v[1] as i32, v[2] as i32, v[3] as i32));
        }
        l.max = v[4] == 1.0;
        if v[5].is_finite() {
            l.side = v[5].clamp(0.1, 0.9);
        }
        if v[6].is_finite() {
            l.rings = v[6].clamp(0.1, 0.9);
        }
        if v[7].is_finite() {
            l.places = v[7].clamp(PLACES_MIN, PLACES_MAX);
        }
        l.big = v[8] == 1.0;
        l
    }

    fn text(&self) -> String {
        let (x, y, w, h) = self.rect.unwrap_or((0, 0, 0, 0));
        format!("{x},{y},{w},{h},{},{:.4},{:.4},{:.0},{}", self.max as i32, self.side, self.rings, self.places, self.big as i32)
    }

    fn saved() -> Layout {
        Settings::current().trees_window.as_deref().map(Layout::parse).unwrap_or(Layout::DEFAULT)
    }
}

/// A scrolled list of the window.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Pane {
    /// the folder tree
    List,
    /// kinds / biggest files
    Side,
    /// the start page's places
    Places,
    /// the start page itself
    Page,
}

impl Pane {
    fn name(self) -> &'static str {
        match self {
            Pane::List => "List",
            Pane::Side => "Side",
            Pane::Places => "Places",
            Pane::Page => "Page",
        }
    }
}

pub struct SizeupContent {
    icon: Option<Image>,
    is_max: bool,
    scan: Option<Arc<Scan>>,
    /// the start page's drives (None while they are looked at), and which look they came from (the last one counts)
    drives: Option<Vec<DriveCard>>,
    drives_look: u64,
    // what the tree shows
    open: HashSet<u32>,
    /// the item the keys move from and the rings show (Explorer's focus)
    sel: Option<Item>,
    /// what is picked (a click: one; Ctrl+click adds or takes away; Shift+click: from the anchor to it)
    marked: HashSet<Item>,
    /// where a Shift+click or Shift+arrow range starts
    anchor: Option<Item>,
    /// what the items picked take together, and what it was worked out for
    picked_sum: Option<((usize, u64, u64, bool), u64)>,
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
    /// the links shown and where they lead, each read once (path -> the link; None: it couldn't be read, or isn't yet)
    links: HashMap<String, Option<LinkInfo>>,
    /// what the links' thread read, for `links` (see read_links), and the links on screen it is to read next
    links_read: Arc<Mutex<Vec<(String, Option<LinkInfo>)>>>,
    links_ask: Vec<String>,
    /// a delete's items are being looked at before the question (see ask_delete); an Undo's are going back
    asking: bool,
    restoring: bool,
    /// what this window moved to the Recycle Bin in this scan, each delete's items together, the last on top: Undo
    /// (Ctrl+Z) puts the last delete's back
    undo: Vec<Vec<Undo>>,
    /// the last delete went to the Recycle Bin (or an Undo ran): "Undo" is offered beside the note
    undo_offer: bool,
    // ---- the layout (kept in the settings)
    /// the side's share of the width, the rings' share of the side's height, the places pane's width (DIPs)
    side_frac: f64,
    rings_frac: f64,
    places_w: f64,
    /// where the window is while neither maximized nor minimized (screen pixels: left, top, width, height)
    normal: Option<(i32, i32, i32, i32)>,
    /// the window's size (DIPs, as last painted)
    win_size: (f64, f64),
    /// a divider held: where on it the mouse took it
    split_grab: f64,
    /// the title the window has now (Choppy / Chopping Trees / Trees Chopped)
    title: String,
    // ---- the start page
    /// My Computer takes in the network and cloud drives too; the drives' percent is what is free (else used)
    all_drives: bool,
    free_pct: bool,
    known: Vec<Known>,
    places: Vec<Place>,
    /// the places opened (lower-case paths; "" = My Computer), kept when the drives change
    place_open: HashSet<String>,
    places_top: f64,
    places_grab: Option<f64>,
    page_top: f64,
    page_grab: Option<f64>,
    /// the press on a place hit its arrow (it opened or closed): no scan on its click
    place_arrow: bool,
    /// when a click on a place started a scan (a double click's second press is left alone)
    started: Option<Instant>,
    /// the inner ring's folders and their colors
    ring_colors: HashMap<u32, u32>,
    /// the parts of the path above the rings left out for room (behind its "..."): their ids and names
    crumbs_hidden: Vec<(u32, String)>,
    /// My Computer is scanned once the drives are known (Explorer's "SizeUp My Computer")
    pending_computer: bool,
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
        let l = Layout::saved();
        let (all_drives, free_pct) = {
            let s = Settings::current();
            (s.trees_all_drives, s.trees_free_pct)
        };
        SizeupContent {
            all_drives,
            free_pct,
            side_frac: l.side,
            rings_frac: l.rings,
            places_w: l.places,
            normal: l.rect,
            win_size: (0.0, 0.0),
            split_grab: 0.0,
            title: String::new(),
            known: Vec::new(),
            places: Vec::new(),
            place_open: std::iter::once(String::new()).collect(),
            places_top: 0.0,
            places_grab: None,
            page_top: 0.0,
            page_grab: None,
            place_arrow: false,
            started: None,
            ring_colors: HashMap::new(),
            crumbs_hidden: Vec::new(),
            pending_computer: false,
            icon: None,
            is_max: false,
            scan: None,
            drives: None,
            drives_look: 0,
            open: HashSet::new(),
            sel: None,
            marked: HashSet::new(),
            anchor: None,
            picked_sum: None,
            sort: SortBy::Size,
            desc: false,
            on_disk: false,
            top: 0.0,
            grab: None,
            side_top: 0.0,
            side_grab: None,
            tab_big: l.big,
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
            links_read: Arc::new(Mutex::new(Vec::new())),
            links_ask: Vec::new(),
            asking: false,
            restoring: false,
            undo: Vec::new(),
            undo_offer: false,
        }
    }

    // ================= scanning =================

    /// Scans these places (several drives = "My Computer" above them).
    pub fn start(&mut self, h: &mut Host, roots: Vec<WString>) {
        if roots.is_empty() {
            return;
        }
        if let Some(s) = self.scan.take() {
            s.cancel();
        }
        // the drives are looked at on a thread (a network drive asleep or a hard disk spinning up can take seconds)
        let s = Scan::start_soon(&roots);
        self.scan = Some(s);
        self.open.clear();
        self.open.insert(0);
        self.select_only(Item::Dir(0));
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
        self.sync_title(h);
        h.invalidate();
    }

    /// My Computer scanned (Explorer's "SizeUp My Computer"): at once when the drives are known, else as soon as
    /// they are.
    pub fn scan_computer(&mut self, h: &mut Host) {
        if self.drives.is_some() {
            self.start_computer(h);
        } else {
            self.pending_computer = true;
            self.look_at_drives(h);
        }
    }

    /// Scans every drive My Computer takes in (the start page's setting says whether the network and cloud drives
    /// count).
    fn start_computer(&mut self, h: &mut Host) {
        let roots: Vec<WString> = self.computer_drives().iter().map(|d| d.root.clone()).collect();
        if !roots.is_empty() {
            self.start(h, roots);
        }
    }

    /// Above a scan of one folder or drive, the parts of its path for the path above the rings: My Computer (None;
    /// not for a network path), the drive (or \\server\share) and each folder over the scan's own one, with the path
    /// each scans; and the scan's own folder by its own name ("Library", "C:\"). Nothing for My Computer's scan.
    fn path_above(&self) -> (Vec<(String, Option<WString>)>, Option<String>) {
        let none = (Vec::new(), None);
        let Some(s) = &self.scan else { return none };
        if s.roots.len() != 1 {
            return none;
        }
        let root = s.roots[0].to_string_lossy();
        let p = root.trim_end_matches('\\');
        let (base, rest, computer) = if let Some(r) = p.strip_prefix("\\\\") {
            // \\server\share\...; not \\?\ or \\.\ paths
            if r.starts_with('?') || r.starts_with('.') {
                return none;
            }
            let mut it = r.splitn(3, '\\');
            let (Some(server), Some(share)) = (it.next(), it.next()) else { return none };
            (format!("\\\\{server}\\{share}"), it.next().unwrap_or(""), false)
        } else if p.len() >= 2 && p.as_bytes()[1] == b':' && p.as_bytes()[0].is_ascii_alphabetic() {
            (format!("{}\\", &p[..2]), p.get(3..).unwrap_or(""), true)
        } else {
            return none;
        };
        let folders: Vec<&str> = rest.split('\\').filter(|x| !x.is_empty()).collect();
        let mut above: Vec<(String, Option<WString>)> = Vec::new();
        if computer {
            above.push(("My Computer".to_string(), None));
        }
        let Some((own, over)) = folders.split_last() else { return (above, Some(base)) };
        above.push((base.clone(), Some(WString::from(base.as_str()))));
        let mut path = WString::from(base.as_str());
        for f in over {
            path = crate::engine::paths::combine(&path, &WString::from(*f));
            above.push((f.to_string(), Some(path.clone())));
        }
        (above, Some(own.to_string()))
    }

    /// A part of the path above the rings: above the scan's own folder, a new scan of it (My Computer: every drive in
    /// it); within the scan, that folder goes in the middle.
    fn crumb_click(&mut self, h: &mut Host, id: u32) {
        if (PRE..PRE + 50).contains(&id) {
            let (above, _) = self.path_above();
            if let Some((_, target)) = above.get((id - PRE) as usize).cloned() {
                match target {
                    None => self.scan_computer(h),
                    Some(p) => self.start(h, vec![p]),
                }
            }
        } else if let Some(s) = self.scan.clone() {
            let t = lock(&s.tree);
            let mut chain: Vec<u32> = t.ancestors(self.center(&t)).collect();
            chain.reverse();
            if let Some(&d) = chain.get((id - CRUMB) as usize) {
                self.reveal_item(&t, Item::Dir(d));
            }
        }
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
        crate::sizeup::table::warm_up();
        self.look_at_drives(h);
        self.sync_title(h);
        h.invalidate();
    }

    fn root_text(&self) -> String {
        match &self.scan {
            Some(s) if s.roots.len() == 1 => crate::engine::paths::to_short(&s.roots[0]).to_string_lossy(),
            Some(_) => "My Computer".into(),
            None => String::new(),
        }
    }

    /// The start page's drives, looked at on threads of their own (a network drive that is gone can take seconds):
    /// the ones that answer within a moment show then, a later one as soon as it answers.
    fn look_at_drives(&mut self, h: &mut Host) {
        self.drives = None;
        self.drives_look += 1;
        let (w, look) = (h.win.raw(), self.drives_look);
        let _ = std::thread::Builder::new().name("Drives look".into()).spawn(move || {
            look_around(|drives, known| {
                win::post(Box::new(move || {
                    crate::app::with_sizeup(move |c, h| {
                        // a newer look (the page asked again) wins
                        if h.win.raw() != w || c.drives_look != look {
                            return;
                        }
                        c.drives = Some(drives);
                        if let Some(k) = known {
                            c.known = k;
                        }
                        c.make_places(h);
                        if std::mem::take(&mut c.pending_computer) {
                            c.start_computer(h);
                        }
                        h.invalidate();
                    })
                }));
            });
        });
    }

    // ================= the places pane =================

    /// "" for My Computer, else the lower-case path: what stays open when the places are made again.
    fn place_key(p: &WString) -> String {
        p.to_string_lossy().trim_end_matches('\\').to_lowercase()
    }

    /// The places again (the drives were looked at): My Computer with its drives, the user's own folders. What was open
    /// stays open (its folders are listed again).
    fn make_places(&mut self, h: &mut Host) {
        self.places.clear();
        let place = |label: String, path: WString, kind: PlaceKind, depth: u16, gap: bool, open: &HashSet<String>| Place {
            open: open.contains(&Self::place_key(&path)),
            label,
            path,
            kind,
            depth,
            kids: None,
            listing: false,
            hidden: false,
            gap,
        };
        let mut pc = place("My Computer".into(), WString::new(), PlaceKind::Pc, 0, false, &self.place_open);
        // the drives right after it
        pc.kids = Some((1..=self.drives.as_ref().map_or(0, |d| d.len())).collect());
        self.places.push(pc);
        let drives: Vec<DriveCard> = self.drives.iter().flatten().cloned().collect();
        for d in drives {
            self.places.push(place(d.title.clone(), d.root.clone(), PlaceKind::Drive, 1, false, &self.place_open));
        }
        for (i, k) in self.known.iter().enumerate() {
            self.places.push(place(k.label.clone(), k.path.clone(), PlaceKind::Known(i), 0, k.gap, &self.place_open));
        }
        for i in 0..self.places.len() {
            if self.places[i].open {
                self.list_place(h, i);
            }
        }
    }

    /// Lists a place's folders on a thread (a drive asleep or a network drive can take seconds).
    fn list_place(&mut self, h: &Host, i: usize) {
        let Some(p) = self.places.get_mut(i) else { return };
        if p.listing || p.kids.is_some() || p.path.is_empty() {
            return;
        }
        p.listing = true;
        let path = p.path.clone();
        let w = h.win.raw();
        std::thread::spawn(move || {
            let found = std::panic::catch_unwind(|| folders_in(&path)).unwrap_or_default();
            win::post(Box::new(move || {
                crate::app::with_sizeup(move |c, h| {
                    if h.win.raw() != w {
                        return;
                    }
                    c.listed(h, &path, found);
                    h.invalidate();
                })
            }));
        });
    }

    /// A place's folders came: they go under it (the ones open before are listed too).
    fn listed(&mut self, h: &Host, path: &WString, found: Vec<(String, WString, bool)>) {
        let Some(i) = self.places.iter().position(|p| p.listing && p.path == *path) else { return };
        let depth = self.places[i].depth + 1;
        let mut kids = Vec::new();
        for (label, path, hidden) in found {
            let open = self.place_open.contains(&Self::place_key(&path));
            kids.push(self.places.len());
            self.places.push(Place { label, path, kind: PlaceKind::Folder, depth, open, kids: None, listing: false, hidden, gap: false });
        }
        self.places[i].listing = false;
        self.places[i].kids = Some(kids.clone());
        for k in kids {
            if self.places[k].open {
                self.list_place(h, k);
            }
        }
    }

    /// The places pane's lines, as far as places are open.
    fn place_rows(&self) -> Vec<PlaceRow> {
        let mut out = Vec::new();
        let mut is_kid = vec![false; self.places.len()];
        for p in &self.places {
            for &k in p.kids.iter().flatten() {
                if k < is_kid.len() {
                    is_kid[k] = true;
                }
            }
        }
        fn walk(c: &SizeupContent, i: usize, out: &mut Vec<PlaceRow>) {
            out.push(PlaceRow::At(i));
            let p = &c.places[i];
            if !p.open {
                return;
            }
            match &p.kids {
                Some(kids) => {
                    for &k in kids {
                        walk(c, k, out);
                    }
                }
                None if p.listing => out.push(PlaceRow::Looking(p.depth + 1)),
                None => {}
            }
        }
        for (i, kid) in is_kid.iter().enumerate() {
            if !kid {
                walk(self, i, &mut out);
            }
        }
        out
    }

    /// A place opened or closed (its folders listed the first time).
    fn toggle_place(&mut self, h: &Host, i: usize) {
        let Some(p) = self.places.get_mut(i) else { return };
        p.open = !p.open;
        let key = Self::place_key(&p.path);
        if p.open {
            self.place_open.insert(key);
            self.list_place(h, i);
        } else {
            self.place_open.remove(&key);
        }
    }

    /// A place clicked: it is scanned (My Computer: every drive inside it).
    fn scan_place(&mut self, h: &mut Host, i: usize) {
        let Some(p) = self.places.get(i) else { return };
        match p.kind {
            PlaceKind::Pc => self.start_computer(h),
            _ => {
                let r = p.path.clone();
                self.start(h, vec![r]);
            }
        }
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
        // what went out of view (its folder closed, deleted) is no longer picked: a delete never takes what can't be seen
        if !self.marked.is_empty() {
            let shown: HashSet<Item> = self.rows.iter().map(|r| r.item).collect();
            self.marked.retain(|it| shown.contains(it));
        }
    }

    /// Picks only this item (a plain click, the arrows, the rings): a Shift range starts from it.
    fn select_only(&mut self, it: Item) {
        self.sel = Some(it);
        self.marked.clear();
        self.marked.insert(it);
        self.anchor = Some(it);
    }

    /// Ctrl+click: the item is picked too, or no longer picked.
    fn toggle_mark(&mut self, it: Item) {
        if !self.marked.remove(&it) {
            self.marked.insert(it);
        }
        self.sel = Some(it);
        self.anchor = Some(it);
    }

    /// Shift+click / Shift+arrow: the rows from the anchor to row `i` are picked (with Ctrl: added to what is picked).
    fn select_range(&mut self, i: usize, add: bool) {
        let Some(it) = self.rows.get(i).map(|r| r.item) else { return };
        let a = match self.anchor.and_then(|a| self.rows.iter().position(|r| r.item == a)) {
            Some(a) => a,
            None => {
                self.anchor = Some(it);
                i
            }
        };
        if !add {
            self.marked.clear();
        }
        let (lo, hi) = if a <= i { (a, i) } else { (i, a) };
        for r in &self.rows[lo..=hi] {
            if !matches!(r.item, Item::Files(_)) {
                self.marked.insert(r.item);
            }
        }
        self.sel = Some(it);
    }

    /// A press on row `i`, as in Explorer: alone, only it is picked; with Ctrl it is picked too (or no longer); with
    /// Shift, the rows from the anchor to it (Ctrl+Shift: added). On its arrow the folder opens or closes, and what is
    /// picked stays when several are (or a key is held).
    fn row_click(&mut self, i: usize, ctrl: bool, shift: bool, on_arrow: bool) {
        let Some(r) = self.rows.get(i).copied() else { return };
        if on_arrow {
            if let Item::Dir(d) = r.item {
                self.toggle(d);
            }
            if !(ctrl || shift || self.marked.len() > 1) {
                self.select_only(r.item);
            }
        } else if shift {
            self.select_range(i, ctrl);
        } else if ctrl {
            self.toggle_mark(r.item);
        } else {
            self.select_only(r.item);
        }
    }

    /// Ctrl+A: every row under the place scanned (not the place itself, which can't be deleted).
    fn select_all(&mut self) {
        self.marked = self.rows.iter().map(|r| r.item).filter(|it| !matches!(it, Item::Files(_) | Item::Dir(0))).collect();
        if self.marked.is_empty()
            && let Some(r) = self.rows.first()
        {
            self.marked.insert(r.item);
        }
    }

    /// What the items picked take together (an item inside a folder also picked counted once), kept until they or
    /// the tree change.
    fn picked_size(&mut self, t: &Tree) -> u64 {
        let mut mix = 0u64;
        for it in &self.marked {
            let (k, v) = match *it {
                Item::Dir(d) => (1u64, d as u64),
                Item::File(f) => (2, f as u64),
                Item::Files(d) => (3, d as u64),
            };
            mix ^= (v ^ (k << 60)).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(23);
        }
        let key = (self.marked.len(), mix, t.generation, self.on_disk);
        if let Some((k, v)) = self.picked_sum
            && k == key
        {
            return v;
        }
        let dirs: HashSet<u32> = self.marked.iter().filter_map(|it| if let Item::Dir(d) = it { Some(*d) } else { None }).collect();
        let mut sum = 0u64;
        for &it in &self.marked {
            if !view::alive(t, it) {
                continue;
            }
            let p = view::parent_of(t, it);
            if p != tree::NONE && t.ancestors(p).any(|a| dirs.contains(&a)) {
                continue;
            }
            sum += match it {
                Item::Dir(d) => view::amount(&t.dirs[d as usize].total, self.on_disk),
                Item::File(f) => {
                    let x = &t.files[f as usize];
                    if self.on_disk { x.alloc } else { x.size }
                }
                Item::Files(_) => 0,
            };
        }
        self.picked_sum = Some((key, sum));
        sum
    }

    /// What is picked, in the tree's order.
    fn picked(&self) -> Vec<Item> {
        let mut out: Vec<Item> = self.rows.iter().map(|r| r.item).filter(|it| self.marked.contains(it)).collect();
        if out.len() < self.marked.len() {
            let seen: HashSet<Item> = out.iter().copied().collect();
            out.extend(self.marked.iter().filter(|it| !seen.contains(it)).copied());
        }
        out
    }

    /// What the keys and the menu key act on: what is picked, or the focused item when nothing is.
    fn acted_on(&self) -> Vec<Item> {
        let p = self.picked();
        if p.is_empty() { self.sel.into_iter().collect() } else { p }
    }

    fn ensure_rings(&mut self, t: &Tree, center: u32) {
        let key = (center, self.tick, t.generation, self.on_disk);
        if self.segs_key == Some(key) {
            return;
        }
        self.segs_key = Some(key);
        self.segs = view::rings(t, center, DEPTH, self.on_disk);
        self.seg_hot = None;
        // the folder's own folders: their bars in the tree take their colors in the rings
        self.ring_colors = self.segs.iter().filter(|s| s.ring == 0).filter_map(|s| if let Item::Dir(d) = s.item { Some((d, s.color)) } else { None }).collect();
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
        self.select_only(it);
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

    /// Choppy on the start page; Chopping Trees while a scan runs, Trees Chopped once it is done.
    fn state_title(&self) -> &'static str {
        match &self.scan {
            None => "Choppy",
            Some(s) if s.done() => "Trees Chopped",
            Some(_) => "Chopping Trees",
        }
    }

    /// The window's own title (the taskbar, Alt+Tab).
    fn window_title(&self) -> String {
        match &self.scan {
            None => "Choppy".into(),
            Some(_) => format!("{} - {}", self.root_text(), self.state_title()),
        }
    }

    /// The window's title as things stand (also while it is minimized and not drawn: the taskbar shows it).
    fn sync_title(&mut self, h: &Host) {
        let title = self.window_title();
        if title != self.title {
            h.win.set_title(&title);
            self.title = title;
        }
    }

    /// The left of the title bar over the tree: the icon, the title, what was scanned (dragging it moves the window).
    fn title_left(&self) -> El {
        grid(&[Len::Auto, Len::Auto, Len::Star(1.0)], &[])
            .m(16.0, 0.0, 8.0, 0.0)
            .child(image(self.icon.clone()).size(20.0, 20.0).vcenter())
            .child(text(self.state_title(), sf(15.0, SEMI), 0xFFE9ECF0).m(10.0, 0.0, 0.0, 1.0).vcenter().col(1))
            .child(text(self.root_text(), sf(14.0, NORMAL), DIM).trimmed().m(12.0, 0.0, 0.0, 1.0).vcenter().col(2))
    }

    /// The title bar's buttons: the start page (while a scan shows), Settings, minimize, maximize, close.
    fn caption_buttons(&self, ui: &UiState) -> El {
        let mut right = hstack().right().top();
        if self.scan.is_some() {
            right.push(title_button(ui, HOME, false, "\u{E80F}", 13.0, CAPTION).tip("Start page: another drive or folder"));
        }
        right.push(title_button(ui, SETTINGS, false, G_SETTINGS, 13.0, CAPTION).tip("Settings"));
        right.push(fill(SEP, 0.0).size(1.0, 18.0).vcenter().m(4.0, 0.0, 4.0, 0.0));
        right.push(title_button(ui, MIN, false, G_MINIMIZE, 10.0, CAPTION).tip("Minimize"));
        right.push(title_button(ui, MAX, false, if self.is_max { G_RESTORE } else { G_MAXIMIZE }, 10.0, CAPTION).tip(if self.is_max { "Restore" } else { "Maximize" }));
        right.push(title_button(ui, CLOSE, true, G_CLOSE, 12.0, CAPTION).tip("Close"));
        right
    }

    /// The Files and Modified columns' widths: in a narrow tree they give their room to the names (Modified first),
    /// so a name is not cut to a few letters.
    fn col_widths(&self) -> (f64, f64) {
        const NAME_MIN: f64 = 240.0;
        if self.win_size.0 <= 0.0 {
            return (W_FILES, W_MOD);
        }
        let tree_w = (1.0 - self.side_share()) * (self.win_size.0 - 2.0 - SPLIT);
        let room = tree_w - W_SIZE - W_PCT - GUTTER - 30.0;
        if room - W_FILES - W_MOD >= NAME_MIN {
            (W_FILES, W_MOD)
        } else if room - W_FILES >= NAME_MIN {
            (W_FILES, 0.0)
        } else {
            (0.0, 0.0)
        }
    }

    /// The side's share of the width: as the user left it, kept inside what this window's width allows.
    fn side_share(&self) -> f64 {
        let w = self.win_size.0 - 2.0 - SPLIT;
        if w <= 0.0 {
            return self.side_frac;
        }
        let (lo, hi) = (SIDE_MIN / w, 1.0 - TREE_MIN / w);
        if lo > hi { SIDE_MIN / (SIDE_MIN + TREE_MIN) } else { self.side_frac.clamp(lo, hi) }
    }

    /// The rings' share of the side's height (under its title bar), likewise.
    fn rings_share(&self) -> f64 {
        let h = self.win_size.1 - 2.0 - CAPTION - SPLIT;
        if h <= 0.0 {
            return self.rings_frac;
        }
        let (lo, hi) = (RINGS_MIN / h, 1.0 - LIST_MIN / h);
        if lo > hi { RINGS_MIN / (RINGS_MIN + LIST_MIN) } else { self.rings_frac.clamp(lo, hi) }
    }

    /// The places pane's width (DIPs), leaving the start page room.
    fn places_width(&self) -> f64 {
        let max = if self.win_size.0 > 0.0 { (self.win_size.0 - 2.0 - SPLIT - 420.0).max(PLACES_MIN) } else { PLACES_MAX };
        self.places_w.clamp(PLACES_MIN, PLACES_MAX.min(max))
    }

    // ---------- the start page ----------

    /// The start page: the places pane down the left (My Computer, its drives, the folders in them, the user's own
    /// folders), the drives as cards on the right.
    fn start_page(&mut self, ui: &UiState) -> El {
        let free_pct = self.free_pct;
        // the drives in their groups: this PC's disks, the network's, the cloud's (each card keeps its place in the list)
        let mut groups = [(DriveGroup::Local, "DRIVES", wrap(), 0), (DriveGroup::Network, "NETWORK DRIVES", wrap(), 0), (DriveGroup::Cloud, "CLOUD DRIVES", wrap(), 0)];
        if let Some(list) = &self.drives {
            for (i, d) in list.iter().enumerate() {
                let used = d.total.saturating_sub(d.free);
                if let Some(g) = groups.iter_mut().find(|g| g.0 == d.group) {
                    g.2.push(drive_card(ui, DRIVE + i as u32, d.group.glyph(), d.title.clone(), String::new(), used, d.total, free_pct, CARD_W).tip(d.root.to_string_lossy()));
                    g.3 += 1;
                }
            }
        }
        // My Computer: its drives together (their letters beside its name), two cards wide, its settings beside it
        let mine = self.computer_drives();
        let letters: Vec<String> = mine.iter().map(|d| d.root.to_string_lossy().trim_end_matches('\\').to_string()).collect();
        let total: u64 = mine.iter().map(|d| d.total).sum();
        let used: u64 = mine.iter().map(|d| d.total.saturating_sub(d.free)).sum();
        let tip = if self.all_drives { "Scans every drive: this PC's disks, the network drives and the cloud drives" } else { "Scans every drive inside this PC" };
        // two cards wide, the settings on the page's right side; in a window too narrow for both in a row, the card as
        // wide as there is room and the settings under it, on the right
        let avail = if self.win_size.0 > 0.0 { self.win_size.0 - 2.0 - SPLIT - self.places_width() - 32.0 - 22.0 } else { 3.0 * (CARD_W + 14.0) };
        let beside = avail - (SETTINGS_W + 8.0) - 14.0 - 2.0;
        let top = if beside >= CARD_W {
            let wide = beside.min(2.0 * CARD_W + 14.0);
            let computer = drive_card(ui, WHOLE, "\u{E977}", "My Computer".into(), letters.join("  "), used, total, free_pct, wide).tip(tip);
            // one row: the settings as tall as the card
            grid(&[Len::Px(wide + 14.0), Len::Star(1.0), Len::Auto], &[]).child(computer).child(self.page_settings(ui).col(2))
        } else {
            let wide = (avail - 14.0 - 2.0).clamp(CARD_W, 2.0 * CARD_W + 14.0);
            let computer = drive_card(ui, WHOLE, "\u{E977}", "My Computer".into(), letters.join("  "), used, total, free_pct, wide).tip(tip);
            vstack().child(computer.left()).child(self.page_settings(ui).right())
        };
        // My Computer first, above its drives (a folder anywhere: the places pane on the left)
        let mut page = vstack().m(32.0, 10.0, 22.0, 22.0).child(top);
        if self.drives.is_none() {
            page.push(text("DRIVES", T_CAP, LABEL).m(0.0, 10.0, 0.0, 10.0));
            page.push(text("Looking at the drives...", sf(14.0, NORMAL), FAINT).m(0.0, 0.0, 0.0, 14.0));
        }
        for (_, head, cards, n) in groups {
            if n > 0 {
                page.push(text(head, T_CAP, LABEL).m(0.0, 10.0, 0.0, 10.0));
                page.push(cards);
            }
        }
        // the heading in the title bar, beside the window's buttons: no row of its own
        let band = grid(&[Len::Star(1.0), Len::Auto], &[])
            .child(text("Select folder / drive to scan", display(21.0, SEMI), TEXT).trimmed().vcenter().m(32.0, 2.0, 12.0, 0.0))
            .child(self.caption_buttons(ui).col(1));
        let right = grid(&[], &[Len::Px(CAPTION), Len::Star(1.0)])
            .child(band)
            .child(scroll(self.page_top, page).bar(PAGE_BAR, ui.hot == PAGE_BAR || ui.pressed == PAGE_BAR).named("Page").row(1));
        grid(&[Len::Px(self.places_width()), Len::Px(SPLIT), Len::Star(1.0)], &[])
            .child(self.places_pane(ui))
            .child(divider(ui, SPLIT_PLACES, true).col(1))
            .child(right.col(2))
    }

    /// What My Computer scans: the disks inside this PC, and (its switch on) the network and cloud drives that answer.
    fn computer_drives(&self) -> Vec<&DriveCard> {
        self.drives.iter().flatten().filter(|d| d.fixed || (self.all_drives && d.group != DriveGroup::Local && d.total > 0)).collect()
    }

    /// The start page's own settings, on its right side: whether My Computer takes in the network and cloud drives,
    /// and what the drives' percent shows. Kept in the settings.
    fn page_settings(&self, ui: &UiState) -> El {
        let label = |icon: El, s: &str| hstack().child(icon.size(16.0, 16.0).vcenter().m(0.0, 0.0, 10.0, 0.0)).child(text(s, sf(13.0, NORMAL), TEXT2).vcenter());
        let all = toggle(ui, ALL_DRIVES, self.all_drives, Some(label(text("\u{E753}", icons(14.0), FAINT).center(), "Network & Cloud @ My Computer"))).tip(
            "On: My Computer counts the network and cloud drives too (when they answer), in its total and its scan. Off: only the drives inside this PC.",
        );
        let pct = grid(&[Len::Star(1.0), Len::Auto], &[])
            .m(0.0, 10.0, 0.0, 0.0)
            .child(label(text("%", sf(14.0, SEMI), FAINT).center(), "Percent shows").vcenter())
            .child(
                border(Some(Fill::Solid(0xFF1E2228)), Some(0xFF333A43), 1.0, 8.0, Th::all(2.0))
                    .col(1)
                    .child(
                        hstack()
                            .child(Self::small_tab(ui, PCT_USED, !self.free_pct, "Used", "The percent beside each drive is how much of it is used"))
                            .child(Self::small_tab(ui, PCT_FREE, self.free_pct, "Free", "The percent beside each drive is how much of it is free")),
                    ),
            );
        border(None, Some(CARD_BORDER), 1.0, 10.0, Th::new(16.0, 12.0, 14.0, 12.0)).w(SETTINGS_W).m(0.0, 0.0, 8.0, 14.0).child(vstack().vcenter().child(all).child(pct))
    }

    fn small_tab(ui: &UiState, id: u32, on: bool, label: &str, tip: &str) -> El {
        let hot = ui.is_hot(id);
        let (bg, fg) = if on { (Some(Fill::Solid(0xFF333A44)), TEXT) } else { (hot.then_some(Fill::Solid(0xFF262B32)), if hot { TEXT2 } else { DIM }) };
        border(bg, None, 0.0, 6.0, Th::new(11.0, 3.0, 11.0, 4.0)).id(id).hand().tip(tip).child(text(label, sf(12.5, if on { SEMI } else { NORMAL }), fg))
    }

    /// The places pane, top to bottom of the window: Choppy's name on top (the title bar), then the places.
    fn places_pane(&self, ui: &UiState) -> El {
        let band = hstack()
            .vcenter()
            .m(16.0, 0.0, 0.0, 0.0)
            .child(image(self.icon.clone()).size(20.0, 20.0).vcenter())
            .child(text("Choppy", sf(15.0, SEMI), 0xFFE9ECF0).m(10.0, 0.0, 0.0, 1.0).vcenter());
        let rows = self.place_rows();
        let mut list = vstack().m(6.0, 2.0, 8.0, 12.0);
        if rows.is_empty() {
            list.push(text("Looking at the drives...", sf(13.0, NORMAL), FAINT).m(12.0, 6.0, 0.0, 0.0));
        }
        for r in rows {
            match r {
                PlaceRow::At(i) => {
                    if self.places[i].gap {
                        list.push(fill(SEP, 0.0).h(1.0).m(10.0, 7.0, 10.0, 7.0));
                    }
                    list.push(self.place_row(ui, i));
                }
                PlaceRow::Looking(depth) => {
                    list.push(panel().h(PLACE_RH).child(text("Looking...", sf(12.5, NORMAL), FAINT).vcenter().m(4.0 + depth as f64 * PLACE_INDENT + 42.0, 0.0, 0.0, 0.0)))
                }
            }
        }
        let pane = grid(&[], &[Len::Px(CAPTION), Len::Star(1.0)])
            .child(band)
            .child(scroll(self.places_top, list).bar(PLACES_BAR, ui.hot == PLACES_BAR || ui.pressed == PLACES_BAR).named("Places").row(1));
        border(Some(Fill::Solid(0x26000000)), None, 0.0, 0.0, Th::default()).child(pane)
    }

    /// A line of the places pane: its arrow (opens it), its icon and name; "Scan" shows on it under the mouse.
    fn place_row(&self, ui: &UiState, i: usize) -> El {
        let p = &self.places[i];
        let id = PLACE + i as u32;
        let hot = ui.is_hot(id);
        let lead = 4.0 + p.depth as f64 * PLACE_INDENT;
        let arrow = if Self::can_open(p) {
            text(if p.open { "\u{E70D}" } else { "\u{E76C}" }, icons(9.0), if hot { TEXT2 } else { FAINT }).center()
        } else {
            panel()
        };
        let icon = match p.kind {
            PlaceKind::Pc => text("\u{E977}", icons(15.0), 0xFFAEB6C2),
            PlaceKind::Drive => {
                let g = self.drives.iter().flatten().find(|d| d.root == p.path).map_or(DriveGroup::Local, |d| d.group);
                text(g.glyph(), icons(15.0), 0xFFAEB6C2)
            }
            PlaceKind::Known(k) => match self.known.get(k) {
                Some(k) => text(k.glyph, icons(15.0), k.color),
                None => folder_icon(),
            },
            PlaceKind::Folder => folder_icon(),
        };
        let mut g = grid(&[Len::Px(lead), Len::Px(16.0), Len::Px(28.0), Len::Star(1.0), Len::Auto], &[])
            .child(arrow.col(1))
            .child(icon.center().col(2))
            .child(text(p.label.clone(), sf(13.5, NORMAL), if p.hidden { DIM } else { TEXT }).trimmed().vcenter().col(3));
        if hot {
            g.push(text("Scan", sf(12.5, SEMI), ACCENT_TEXT).vcenter().m(8.0, 0.0, 10.0, 0.0).col(4));
        }
        let tip = match p.kind {
            PlaceKind::Pc => if self.all_drives { "Every drive: this PC's disks, the network drives and the cloud drives" } else { "Every drive inside this PC" }.to_string(),
            _ => p.path.to_string_lossy(),
        };
        border(hot.then_some(Fill::Solid(HOT_BG)), None, 0.0, 6.0, Th::default()).h(PLACE_RH).id(id).hand().tip(tip).child(g)
    }

    /// A place has (or may have) folders to show under it.
    fn can_open(p: &Place) -> bool {
        p.kids.as_ref().is_none_or(|k| !k.is_empty())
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
        // Size / On disk: beside the total it changes, not a row of its own
        let size_tabs = border(Some(Fill::Solid(0xFF1E2228)), Some(0xFF333A43), 1.0, 8.0, Th::all(3.0)).child(
            hstack()
                .child(Self::tab(ui, SIZE_TAB, !self.on_disk, "Size", "The files' sizes"))
                .child(Self::tab(ui, DISK_TAB, self.on_disk, "On disk", "The room the files take on the disk (compressed files take less, files kept only online take none)")),
        );
        // several picked: how many and how big together, as Explorer's status bar
        if self.marked.len() > 1 {
            let bytes = self.picked_size(&t);
            status.push(
                text(format!("{} picked  ·  {}", format::count(self.marked.len() as i64), format::size(bytes as i64)), sf(13.5, SEMI), ACCENT_TEXT)
                    .vcenter()
                    .m(0.0, 0.0, 18.0, 0.0)
                    .tip("Ctrl+click picks or drops one more, Shift+click picks a run of rows, Ctrl+A picks them all"),
            );
        }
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
                // capped: a long note never runs over the size and its Size / On disk switch
                status.push(text(n.clone(), sf(13.5, NORMAL), TEXT2).max_w(340.0).trimmed().vcenter().m(0.0, 0.0, 16.0, 0.0).tip(n.clone()));
                if self.undo_offer
                    && let Some(what) = self.undo_what()
                {
                    let hot = ui.is_hot(UNDO);
                    status.push(
                        text("Undo", sf(13.5, SEMI), if hot { ACCENT_TEXT } else { LINK })
                            .vcenter()
                            .id(UNDO)
                            .hand()
                            .m(0.0, 0.0, 18.0, 0.0)
                            .tip(format!("Brings {what} back from the Recycle Bin (Ctrl+Z)")),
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
        let head = grid(&[Len::Star(1.0), Len::Auto], &[])
            .m(22.0, 0.0, 16.0, 12.0)
            .child(
                vstack()
                    .child(hstack().child(text(format::size(total as i64), display(28.0, SEMI), TEXT).vcenter()).child(size_tabs.vcenter().m(16.0, 3.0, 0.0, 0.0)))
                    .child(text(counts, sf(13.0, NORMAL), DIM).trimmed().m(1.0, 1.0, 0.0, 0.0)),
            )
            .child(status.vcenter().m(12.0, 0.0, 0.0, 0.0).col(1));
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
        let (w_files, w_mod) = self.col_widths();
        let header = grid(&[Len::Star(1.0), Len::Px(W_SIZE), Len::Px(W_PCT), Len::Px(w_files), Len::Px(w_mod), Len::Px(GUTTER)], &[])
            .h(30.0)
            .child(col_head(COL_NAME, "NAME", Some(SortBy::Name), false))
            .child(col_head(COL_SIZE, if self.on_disk { "ON DISK" } else { "SIZE" }, Some(SortBy::Size), true).col(1))
            .child(text("OF FOLDER", T_CAP, LABEL).vcenter().m(10.0, 0.0, 0.0, 0.0).col(2))
            .child(col_head(COL_FILES, "FILES", Some(SortBy::Files), true).col(3).shown(w_files > 0.0))
            .child(col_head(COL_MOD, "MODIFIED", Some(SortBy::Modified), false).col(4).shown(w_mod > 0.0));
        let bar_on = n as f64 * RH > self.list_h + 0.5;
        let first = ((self.top / RH).floor().max(0.0) as usize).min(n);
        let last = (first + (self.list_h / RH).ceil() as usize + 2).min(n);
        // where the links on screen lead: read once each, on a thread (see read_links)
        self.links.extend(lock(&self.links_read).drain(..));
        for i in first..last {
            if let Item::Dir(d) = self.rows[i].item
                && t.dirs[d as usize].flags & tree::LINK != 0
            {
                let p = t.path(d).to_string_lossy();
                if !self.links.contains_key(&p) {
                    self.links.insert(p.clone(), None);
                    self.links_ask.push(p);
                }
            }
        }
        let mut list = vstack().m(0.0, 0.0, if bar_on { 0.0 } else { GUTTER }, 0.0).child(panel().h(first as f64 * RH));
        for i in first..last {
            let r = self.rows[i];
            list.push(self.row_el(ui, &t, i, r));
        }
        list.push(panel().h((n - last) as f64 * RH));
        let list = scroll(self.top, list).bar(BAR, ui.hot == BAR || ui.pressed == BAR).named("List");
        let tree = grid(&[], &[Len::Px(30.0), Len::Px(1.0), Len::Star(1.0)])
            .m(8.0, 0.0, 2.0, 0.0)
            .child(header)
            .child(fill(SEP, 0.0).row(1))
            .child(panel().row(2).clip().child(list));
        let left = grid(&[], &[Len::Px(CAPTION), Len::Auto, Len::Px(2.0), Len::Star(1.0)])
            .child(self.title_left())
            .child(head.row(1))
            .child(progress.row(2))
            .child(tree.row(3));

        // ---- the side, top to bottom of the window: the path, the rings, kinds / biggest files
        let side = self.side(ui, &t, center);
        drop(t);
        let f = self.side_share();
        grid(&[Len::Star(1.0 - f), Len::Px(SPLIT), Len::Star(f)], &[])
            .child(left)
            .child(divider(ui, SPLIT_SIDE, true).col(1))
            .child(side.col(2))
    }

    fn tab(ui: &UiState, id: u32, on: bool, label: &str, tip: &str) -> El {
        let hot = ui.is_hot(id);
        let (bg, fg) = if on { (Some(Fill::Solid(0xFF333A44)), TEXT) } else { (hot.then_some(Fill::Solid(0xFF262B32)), if hot { TEXT2 } else { DIM }) };
        border(bg, None, 0.0, 6.0, Th::new(12.0, 5.0, 12.0, 6.0)).id(id).hand().tip(tip).child(text(label, sf(13.0, if on { SEMI } else { NORMAL }), fg))
    }

    /// A drive's top folder ("C:\"): the scan's root, or one of the drives under "My Computer".
    fn is_drive(t: &Tree, d: u32) -> bool {
        let name = t.name(t.dirs[d as usize].name);
        let parent = t.dirs[d as usize].parent;
        let top = parent == tree::NONE || t.dirs[parent as usize].flags & tree::VIRTUAL != 0;
        top && name.len() == 3 && name[1] == b':' as u16 && name[2] == b'\\' as u16
    }

    fn row_el(&self, ui: &UiState, t: &Tree, i: usize, r: Row) -> El {
        let id = ROW + i as u32;
        let picked = self.marked.contains(&r.item);
        // among several picked (or none), the row the keys move from has a thin frame, as in Explorer
        let focus = self.sel == Some(r.item) && (self.marked.len() > 1 || !picked);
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
        // a folder in the rings' inner ring: its color there, so the tree and the rings read together
        let ring_c = match r.item {
            Item::Dir(d) => self.ring_colors.get(&d).copied(),
            _ => None,
        };
        let bar_c = if picked { ACCENT_TEXT } else { ring_c.unwrap_or(0xFF4A90D9) };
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
        let (w_files, w_mod) = self.col_widths();
        let g = grid(&[Len::Star(1.0), Len::Px(W_SIZE), Len::Px(W_PCT), Len::Px(w_files), Len::Px(w_mod)], &[])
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
            .child(text(files, sf(13.0, NORMAL), DIM).right().vcenter().m(0.0, 0.0, 12.0, 0.0).col(3).shown(w_files > 0.0))
            .child(text(modified, sf(12.5, NORMAL), FAINT).vcenter().m(10.0, 0.0, 0.0, 0.0).col(4).shown(w_mod > 0.0));
        let bg = if picked {
            Some(Fill::Solid(if hot { SEL_HOT_BG } else { SEL_BG }))
        } else if hot {
            Some(Fill::Solid(HOT_BG))
        } else {
            None
        };
        border(bg, focus.then_some(FOCUS_EDGE), 1.0, 5.0, Th::default()).h(RH).id(id).tip_opt(link_to.map(|(_, tip)| tip)).child(g)
    }

    /// The side, top to bottom of the window: the path to the folder in the middle (beside the window's buttons), the
    /// rings as big as their area allows (the switch between kinds and biggest files in its corner), a divider, the list.
    fn side(&mut self, ui: &UiState, t: &Tree, center: u32) -> El {
        let chain: Vec<u32> = {
            let mut v: Vec<u32> = t.ancestors(center).collect();
            v.reverse();
            v
        };
        // the whole path: above a scan of one folder or drive, My Computer, its drive and the folders over it (each
        // scanned when clicked), then the scan's own folders down to the one in the middle (shown when clicked)
        let (above, own) = self.path_above();
        let mut parts: Vec<(u32, String, String)> = above
            .iter()
            .enumerate()
            .map(|(i, (name, path))| {
                let tip = match path {
                    None => "Scans My Computer".to_string(),
                    Some(p) => format!("Scans {p}"),
                };
                (PRE + i as u32, name.clone(), tip)
            })
            .collect();
        for (k, &d) in chain.iter().enumerate() {
            let name = match (&own, k) {
                (Some(o), 0) => o.clone(),
                _ => String::from_utf16_lossy(t.name(t.dirs[d as usize].name)),
            };
            let tip = if k + 1 == chain.len() { "The folder in the middle of the rings" } else { "Shows this folder in the middle" };
            parts.push((CRUMB + k as u32, name, tip.to_string()));
        }
        // as much of it as fits beside the buttons, its end first (each part's width guessed from its letters); a name
        // is cut only when it is longer than a part may be
        let side_w = if self.win_size.0 > 0.0 { self.side_share() * (self.win_size.0 - 2.0 - SPLIT) } else { 480.0 };
        let room = (side_w - (5.0 * 46.0 + 9.0) - 30.0).max(70.0);
        const PART_MAX: f64 = 260.0;
        let mut first = parts.len();
        let mut used = 0.0;
        for k in (0..parts.len()).rev() {
            let w = (parts[k].1.chars().count() as f64 * 7.6 + 12.0).min(PART_MAX) + 16.0;
            if first < parts.len() && used + w > room {
                break;
            }
            used += w;
            first = k;
        }
        self.crumbs_hidden = parts[..first].iter().map(|(id, name, _)| (*id, name.clone())).collect();
        let mut crumbs = hstack().vcenter().m(12.0, 0.0, 4.0, 0.0);
        if first > 0 {
            // the parts left out, a click away
            let hot = ui.is_hot(CRUMB_MORE);
            crumbs.push(
                border(hot.then_some(Fill::Solid(0xFF262B32)), None, 0.0, 5.0, Th::hv(6.0, 3.0))
                    .id(CRUMB_MORE)
                    .hand()
                    .vcenter()
                    .tip("The rest of the path")
                    .child(text("...", sf(13.0, SEMI), if hot { LINK } else { DIM })),
            );
            crumbs.push(text("\u{E76C}", icons(8.0), FAINT).vcenter().m(2.0, 1.0, 2.0, 0.0));
        }
        let n = parts.len();
        for (k, (id, name, tip)) in parts.into_iter().enumerate().skip(first) {
            let last = k + 1 == n;
            let fg = if last { TEXT } else if ui.is_hot(id) { LINK } else { DIM };
            crumbs.push(
                border(ui.is_hot(id).then_some(Fill::Solid(0xFF262B32)), None, 0.0, 5.0, Th::hv(5.0, 3.0))
                    .id(id)
                    .hand()
                    .vcenter()
                    .tip(tip)
                    .child(text(name, sf(13.0, if last { SEMI } else { NORMAL }), fg).trimmed().max_w(PART_MAX)),
            );
            if !last {
                crumbs.push(text("\u{E76C}", icons(8.0), FAINT).vcenter().m(2.0, 1.0, 2.0, 0.0));
            }
        }
        let band = grid(&[Len::Star(1.0), Len::Auto], &[]).child(panel().clip().child(crumbs)).child(self.caption_buttons(ui).col(1));

        // the rings; in the middle what is under the mouse (or the folder itself); the names of the pieces they fit in
        let segs = self.segs.clone();
        let hot = self.seg_hot;
        let labels: Vec<String> = segs
            .iter()
            .map(|s| match s.item {
                Item::Dir(d) if s.ring < 2 && t.dirs[d as usize].flags & tree::LINK == 0 => {
                    let n = String::from_utf16_lossy(t.name(t.dirs[d as usize].name));
                    if n.chars().count() > 22 { n.chars().take(20).collect::<String>() + "…" } else { n }
                }
                _ => String::new(),
            })
            .collect();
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
        let mid = Middle { label, big, sub };
        let rings = draw((0.0, 0.0), move |cv, r| draw_rings(cv, r, &segs, &labels, hot, &mid));
        let tabs = border(Some(Fill::Solid(0xFF1E2228)), Some(0xFF333A43), 1.0, 8.0, Th::all(3.0))
            .size(TABS_W, TABS_H)
            .left()
            .bottom()
            .m(TABS_M, 0.0, 0.0, TABS_M)
            .child(
                vstack()
                    .child(Self::vtab(ui, KINDS_TAB, !self.tab_big, "File Type", "What types of files fill this folder"))
                    .child(Self::vtab(ui, BIG_TAB, self.tab_big, "File Size", "The biggest files anywhere in this folder").m(0.0, 2.0, 0.0, 0.0)),
            );
        let ring_area = panel().id(RINGS).named("Rings").child(rings).child(tabs);
        let list = self.side_list(ui, t, center);
        let rf = self.rings_share();
        grid(&[], &[Len::Px(CAPTION), Len::Star(rf), Len::Px(SPLIT), Len::Star(1.0 - rf)])
            .child(band)
            .child(ring_area.row(1))
            .child(divider(ui, SPLIT_RINGS, false).row(2))
            .child(panel().row(3).clip().child(list))
    }

    /// One of the switch's two choices, stacked: kinds of files / biggest files.
    fn vtab(ui: &UiState, id: u32, on: bool, label: &str, tip: &str) -> El {
        let hot = ui.is_hot(id);
        let (bg, fg) = if on { (Some(Fill::Solid(0xFF333A44)), TEXT) } else { (hot.then_some(Fill::Solid(0xFF262B32)), if hot { TEXT2 } else { DIM }) };
        border(bg, None, 0.0, 6.0, Th::hv(10.0, 0.0)).h(TAB_H).id(id).hand().tip(tip).child(text(label, sf(13.0, if on { SEMI } else { NORMAL }), fg).vcenter())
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
        let picked = self.marked.contains(&Item::File(fi));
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
        if let Some(r) = self.rows.get(i).copied() {
            self.select_only(r.item);
            self.reveal = true;
        }
    }

    /// The paths of these items (those that have one).
    fn paths_of(&self, items: &[Item]) -> Vec<WString> {
        items.iter().filter_map(|&it| self.item_path(it)).collect()
    }

    /// Where the links just shown lead, read on a thread (each opens the link on its drive, which can be slow to
    /// answer while a scan or a copy keeps it busy; not on network drives): the rows say it at the next paint.
    fn read_links(&mut self, h: &Host) {
        if self.links_ask.is_empty() {
            return;
        }
        let ask = std::mem::take(&mut self.links_ask);
        let (found, w) = (self.links_read.clone(), h.win.raw());
        let _ = std::thread::Builder::new().name("Links".into()).spawn(move || {
            for p in ask {
                let l = if force::is_network(&p) { None } else { std::panic::catch_unwind(|| link_info(&p)).ok().flatten() };
                lock(&found).push((p, l));
            }
            win::invalidate_raw(w);
        });
    }

    /// The right-click menu for these items (one, or several picked).
    fn menu(&mut self, h: &mut Host, items: Vec<Item>) {
        let items: Vec<Item> = items
            .into_iter()
            .map(|it| match it {
                Item::Files(d) => Item::Dir(d),
                x => x,
            })
            .collect();
        let Some(&it) = items.first() else { return };
        if items.len() > 1 {
            self.menu_many(h, items);
            return;
        }
        let has_path = self.item_path(it).is_some();
        let file = matches!(it, Item::File(_));
        let can_delete = has_path && self.can_delete(it);
        let dir_here = has_path && !file && self.deleting.is_none() && self.scan.as_ref().is_some_and(|s| s.done());
        // a paste goes into a folder (a file's: its folder), once files are on the clipboard
        let can_paste = has_path && !file && crate::sys::clipboard_has_files();
        let can_copy = has_path && self.item_path(it).and_then(|p| crate::engine::paths::parent(&p)).is_some();
        let items = vec![
            MenuItem::new(M_OPEN, if file { "\u{E8E5}" } else { "\u{E8A7}" }, if file { "Open" } else { "Open in Explorer" }, "Enter").enabled(has_path),
            MenuItem::new(M_SHOW, "\u{ED25}", "Show in Explorer", "").enabled(has_path),
            MenuItem::new(M_PROPS, "\u{E946}", "Properties", "").enabled(has_path),
            MenuItem::sep(),
            MenuItem::new(M_COPY_FILES, "\u{E8C8}", "Copy", "Ctrl+C").enabled(can_copy),
            MenuItem::new(M_PASTE, "\u{E77F}", "Paste with Choppy", "Ctrl+V").enabled(can_paste),
            MenuItem::new(M_COPY, "\u{E71B}", "Copy path", "Ctrl+Shift+C").enabled(has_path),
            MenuItem::sep(),
            MenuItem::new(M_DELETE, "\u{E74D}", "Delete", "Del").enabled(can_delete),
            MenuItem::new(M_PURGE, "\u{E711}", "Delete permanently...", "Shift+Del").enabled(can_delete),
            MenuItem::new(M_FORCE, "\u{E7BA}", "Force delete...", "").danger().enabled(can_delete),
            MenuItem::sep(),
            MenuItem::new(M_RESCAN_HERE, G_REFRESH, "Rescan this folder", "").enabled(dir_here),
            MenuItem::new(M_RESCAN, G_REFRESH, "Rescan", "F5").enabled(self.deleting.is_none()),
        ];
        let w = h.win;
        popup_menu::show(w, items, move |id| crate::app::with_sizeup(move |c, h| c.menu_pick(h, vec![it], id)));
    }

    /// The menu of several items picked: what can be done to all of them together.
    fn menu_many(&mut self, h: &mut Host, items: Vec<Item>) {
        let n = items.len();
        let all_paths = self.paths_of(&items).len() == n;
        let can_delete = all_paths && items.iter().all(|&it| self.can_delete(it));
        let list = vec![
            MenuItem::new(M_OPEN, "\u{E8E5}", format!("Open all {n}"), "Enter").enabled(all_paths && n <= OPEN_MAX),
            MenuItem::new(M_SHOW, "\u{ED25}", "Show in Explorer", "").enabled(all_paths),
            MenuItem::new(M_PROPS, "\u{E946}", "Properties", "").enabled(all_paths),
            MenuItem::sep(),
            MenuItem::new(M_COPY_FILES, "\u{E8C8}", format!("Copy {n} items"), "Ctrl+C").enabled(all_paths),
            MenuItem::new(M_COPY, "\u{E71B}", "Copy paths", "Ctrl+Shift+C").enabled(all_paths),
            MenuItem::sep(),
            MenuItem::new(M_DELETE, "\u{E74D}", format!("Delete {n} items"), "Del").enabled(can_delete),
            MenuItem::new(M_PURGE, "\u{E711}", "Delete permanently...", "Shift+Del").enabled(can_delete),
            MenuItem::new(M_FORCE, "\u{E7BA}", "Force delete...", "").danger().enabled(can_delete),
            MenuItem::sep(),
            MenuItem::new(M_RESCAN, G_REFRESH, "Rescan", "F5").enabled(self.deleting.is_none()),
        ];
        let w = h.win;
        popup_menu::show(w, list, move |id| crate::app::with_sizeup(move |c, h| c.menu_pick(h, items, id)));
    }

    /// Opens these items (files in their programs, folders in Explorer): a few at a time at most.
    fn open_items(&mut self, items: &[Item]) {
        if items.len() <= OPEN_MAX {
            for &it in items {
                self.open_item(it);
            }
        }
    }

    fn copy_paths(&self, items: &[Item]) {
        let paths: Vec<String> = self.paths_of(items).iter().map(|p| p.to_string_lossy()).collect();
        if !paths.is_empty() {
            win::set_clipboard_text(&paths.join("\r\n"));
        }
    }

    /// The files and folders these items are, on the clipboard as Explorer's Copy puts them: a folder's own-files
    /// row gives each of its files; an item inside a folder also picked goes with it; My Computer and whole drives
    /// can't be copied.
    fn copy_files(&mut self, items: &[Item]) {
        let files = self
            .with_tree(|t| {
                let dirs: HashSet<u32> = items.iter().filter_map(|it| if let Item::Dir(d) = it { Some(*d) } else { None }).collect();
                let mut out: Vec<WString> = Vec::new();
                let mut seen = HashSet::new();
                for &it in items {
                    if !view::alive(t, it) || !seen.insert(it) {
                        continue;
                    }
                    let p = view::parent_of(t, it);
                    if p != tree::NONE && t.ancestors(p).any(|a| dirs.contains(&a)) {
                        continue;
                    }
                    match it {
                        Item::Files(d) => {
                            if dirs.contains(&d) {
                                continue; // the folder itself is copied
                            }
                            let (s, n) = t.dirs[d as usize].files;
                            out.extend((s..s + n).map(|i| t.file_path(&t.files[i as usize])));
                        }
                        Item::Dir(d) if t.dirs[d as usize].flags & tree::VIRTUAL != 0 => {}
                        Item::Dir(d) => out.push(t.path(d)),
                        Item::File(f) => out.push(t.file_path(&t.files[f as usize])),
                    }
                }
                out
            })
            .unwrap_or_default();
        let files: Vec<WString> = files.into_iter().filter(|p| crate::engine::paths::parent(p).is_some()).collect();
        if files.is_empty() {
            return;
        }
        // on a thread: another program can hold the clipboard for a moment (tried for half a second); the latest
        // Ctrl+C wins
        static LATEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let me = LATEST.fetch_add(1, Relaxed) + 1;
        let _ = std::thread::Builder::new().name("Clipboard".into()).spawn(move || {
            let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
            if LATEST.load(Relaxed) != me {
                return;
            }
            let ok = win::set_clipboard_files(&files);
            let n = files.len();
            win::post(Box::new(move || {
                crate::app::with_sizeup(move |c, h| {
                    c.note = Some(if ok {
                        match n {
                            1 => "Copied - Ctrl+V on a folder pastes it".to_string(),
                            n => format!("{} items copied - Ctrl+V on a folder pastes them", format::count(n as i64)),
                        }
                    } else {
                        "Couldn't copy - another program has the clipboard open".to_string()
                    });
                    c.undo_offer = false;
                    h.invalidate();
                })
            }));
        });
    }

    /// The folder a paste goes into: the folder picked, or the folder of the file picked.
    fn paste_folder(&self) -> Option<WString> {
        let it = self.sel?;
        self.with_tree(|t| {
            if !view::alive(t, it) {
                return None;
            }
            let d = match it {
                Item::Dir(d) | Item::Files(d) => d,
                Item::File(f) => t.files[f as usize].dir,
            };
            (t.dirs[d as usize].flags & tree::VIRTUAL == 0).then(|| t.path(d))
        })
        .flatten()
    }

    /// Ctrl+V: the files on the clipboard (copied here or in Explorer, or cut there) go into the folder picked, by
    /// Choppy as any paste.
    fn paste_here(&mut self) {
        let Some(dest) = self.paste_folder() else { return };
        if !crate::sys::clipboard_has_files() {
            self.note = Some("Nothing to paste - copy some files first".into());
            self.undo_offer = false;
            return;
        }
        crate::app::paste_into(Some(&dest), "Chopping Trees");
    }

    fn menu_pick(&mut self, h: &mut Host, items: Vec<Item>, id: u32) {
        let Some(&it) = items.first() else { return };
        match id {
            M_OPEN => self.open_items(&items),
            M_SHOW => {
                let paths = self.paths_of(&items);
                if paths.len() == 1 {
                    crate::sys::show_in_explorer(&paths[0]);
                } else if !paths.is_empty() {
                    crate::sys::show_many_in_explorer(&paths);
                }
            }
            M_PROPS => {
                let paths = self.paths_of(&items);
                if paths.len() == 1 {
                    crate::sys::properties(&paths[0]);
                } else if !paths.is_empty() {
                    crate::sys::properties_of_many(&paths);
                }
            }
            M_COPY => self.copy_paths(&items),
            M_COPY_FILES => self.copy_files(&items),
            M_PASTE => {
                self.sel = Some(it);
                self.paste_here();
            }
            M_RESCAN => self.rescan(h),
            M_DELETE => self.ask_delete(h, items, Way::Recycle),
            M_PURGE => self.ask_delete(h, items, Way::Permanent),
            M_FORCE => self.ask_delete(h, items, Way::Force),
            M_RESCAN_HERE => self.begin(h, vec![it], Way::Rescan),
            _ => {}
        }
        h.invalidate();
    }

    // ================= deleting =================

    /// A folder or file of a finished scan (not the place scanned itself), while no other delete runs.
    fn can_delete(&self, it: Item) -> bool {
        if self.deleting.is_some() || self.restoring || !self.scan.as_ref().is_some_and(|s| s.done()) {
            return false;
        }
        match it {
            Item::Files(_) | Item::Dir(0) => false,
            _ => self.with_tree(|t| view::alive(t, it)).unwrap_or(false),
        }
    }

    /// What a delete of these items takes: folders' own files, links' own folders; an item inside another one picked
    /// goes with it (left out); the same item once.
    fn to_delete(&self, items: Vec<Item>) -> Vec<Item> {
        let items: Vec<Item> = items
            .into_iter()
            .map(|it| match it {
                Item::Files(d) => Item::Dir(d),
                x => x,
            })
            .collect();
        let dirs: HashSet<u32> = items.iter().filter_map(|it| if let Item::Dir(d) = it { Some(*d) } else { None }).collect();
        self.with_tree(|t| {
            let mut seen = HashSet::new();
            items
                .into_iter()
                .filter(|&it| view::alive(t, it))
                .filter(|&it| {
                    let p = view::parent_of(t, it);
                    p == tree::NONE || !t.ancestors(p).any(|a| dirs.contains(&a))
                })
                .filter(|&it| seen.insert(it))
                .collect()
        })
        .unwrap_or_default()
    }

    /// Asks first (what it is, how big, what the way of deleting means), then deletes. Several items: asked once. The
    /// question comes once the items have been looked at on a thread (whether each may go, where a link leads): that
    /// opens each one, and a slow drive or thousands of items picked must not hold the window up.
    fn ask_delete(&mut self, h: &mut Host, items: Vec<Item>, way: Way) {
        if self.asking {
            return;
        }
        let items = self.to_delete(items);
        if items.is_empty() || !items.iter().all(|&it| self.can_delete(it)) {
            return;
        }
        let paths: Vec<String> = self.paths_of(&items).iter().map(|p| p.to_string_lossy()).collect();
        let Some(s) = self.scan.clone() else { return };
        if paths.len() != items.len() {
            return;
        }
        let generation = lock(&s.tree).generation;
        let one_link = items.len() == 1 && matches!(items[0], Item::Dir(d) if self.with_tree(|t| t.dirs[d as usize].flags & tree::LINK != 0).unwrap_or(false));
        self.asking = true;
        let w = h.win.raw();
        let looking = std::thread::Builder::new().name("Delete check".into()).spawn(move || {
            let looked = std::panic::catch_unwind(|| Looked {
                blocked: paths.iter().map(|p| force::blocked(p)).collect(),
                led_to: if one_link { link_info(&paths[0]).and_then(|l| l.target) } else { None },
            })
            // it couldn't be looked at: nothing goes
            .unwrap_or_else(|_| Looked { blocked: vec![Some("something Choppy couldn't check".into()); paths.len()], led_to: None });
            win::post(Box::new(move || {
                crate::app::with_sizeup(move |c, h| {
                    c.asking = false;
                    // the same scan, as it was, the items still there (the window may have moved on meanwhile)
                    let same = h.win.raw() == w
                        && c.scan.as_ref().is_some_and(|x| Arc::ptr_eq(x, &s))
                        && lock(&s.tree).generation == generation
                        && items.iter().all(|&it| c.can_delete(it));
                    if same {
                        c.ask_now(h, items, way, looked);
                    }
                })
            }));
        });
        if looking.is_err() {
            self.asking = false;
        }
    }

    /// The question itself, once the items have been looked at (see ask_delete).
    fn ask_now(&mut self, h: &mut Host, items: Vec<Item>, way: Way, looked: Looked) {
        if items.len() > 1 {
            self.ask_delete_many(h, items, way, looked);
            return;
        }
        let Some(&it) = items.first() else { return };
        let Some(path) = self.item_path(it) else { return };
        let path = path.to_string_lossy();
        // a link: only the link goes, never what it leads to - said so, with where it leads
        let link = matches!(it, Item::Dir(d) if self.with_tree(|t| t.dirs[d as usize].flags & tree::LINK != 0).unwrap_or(false));
        let led_to = looked.led_to;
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
        if let Some(why) = looked.blocked.first().cloned().flatten() {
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
                crate::app::with_sizeup(move |c, h| c.begin(h, vec![it], way));
            }
        });
    }

    /// Asks once for several items (the first few by name with their sizes, all of them together), then deletes them.
    fn ask_delete_many(&mut self, h: &mut Host, items: Vec<Item>, way: Way, looked: Looked) {
        if !items.iter().all(|&it| self.can_delete(it)) {
            return;
        }
        let paths: Vec<String> = self.paths_of(&items).iter().map(|p| p.to_string_lossy()).collect();
        if paths.len() != items.len() {
            return;
        }
        let Some((names, lines, total, files, dirs, links)) = self.with_tree(|t| {
            let (mut total, mut files, mut dirs, mut links) = (0u64, 0u64, 0u64, 0usize);
            let mut names = Vec::new();
            let mut lines = Vec::new();
            for (k, &it) in items.iter().enumerate() {
                let name = String::from_utf16_lossy(view::name_of(t, it));
                let size = match it {
                    Item::Dir(d) if t.dirs[d as usize].flags & tree::LINK != 0 => {
                        links += 1;
                        dirs += 1;
                        None
                    }
                    Item::Dir(d) => {
                        let s = &t.dirs[d as usize].total;
                        files += s.files;
                        dirs += s.dirs + 1;
                        total += s.bytes;
                        Some(s.bytes)
                    }
                    Item::File(f) => {
                        let v = t.files[f as usize].size;
                        files += 1;
                        total += v;
                        Some(v)
                    }
                    Item::Files(_) => None,
                };
                if k < 6 {
                    lines.push(match size {
                        Some(v) => format!("{name}  ·  {}", format::size(v as i64)),
                        None => format!("{name}  ·  link"),
                    });
                }
                names.push(name);
            }
            (names, lines, total, files, dirs, links)
        }) else {
            return;
        };
        let n = items.len();
        let blocked: Vec<String> = looked.blocked.iter().zip(&names).filter_map(|(why, name)| why.as_ref().map(|why| format!("{name} is {why}."))).collect();
        if !blocked.is_empty() {
            dialogs::show(Some(h.win), "Chopping Trees won't delete these", &blocked.join("\n"), "OK", None, |_| {});
            return;
        }
        let mut warns: Vec<String> = Vec::new();
        for w in paths.iter().filter_map(|p| force::warning(p)) {
            let w = w.to_string();
            if !warns.contains(&w) {
                warns.push(w);
            }
        }
        let warn: String = warns.iter().map(|w| format!("\n\n{w}")).collect();
        let count = |v: u64, one: &str, many: &str| format!("{} {}", format::count(v as i64), if v == 1 { one } else { many });
        let mut head = lines.join("\n");
        if n > lines.len() {
            head += &format!("\n...and {} more", n - lines.len());
        }
        head += &format!("\n\nTogether: {}  ·  {}  ·  {}", format::size(total as i64), count(files, "file", "files"), count(dirs, "folder", "folders"));
        if links > 0 {
            head += &format!("\n\n{} among them: only {} goes, never the folder it leads to.", if links == 1 { "A link is" } else { "Links are" }, if links == 1 { "the link" } else { "each link" });
        }
        let (title, text, yes) = match way {
            Way::Recycle => (format!("Move these {n} items to the Recycle Bin?"), format!("{head}{warn}"), "Delete"),
            Way::Permanent => (
                format!("Delete these {n} items for good?"),
                format!("{head}\n\nThey won't go to the Recycle Bin, and this can't be undone. Delete (Del) moves them to the Recycle Bin instead, where Undo can bring them back.{warn}"),
                "Delete for good",
            ),
            _ => (
                format!("Force delete these {n} items?"),
                format!(
                    "{head}\n\nChoppy closes programs running from inside them, takes them over and closes other programs' hold on them. What Windows still holds goes at the next restart. This can't be undone.{}{warn}",
                    if crate::sys::is_admin() { "" } else { "\n\nWindows asks for an administrator's OK first." }
                ),
                "Force delete",
            ),
        };
        dialogs::ask(Some(h.win), &title, &text, yes, "Cancel", move |ok| {
            if ok {
                crate::app::with_sizeup(move |c, h| c.begin(h, items, way));
            }
        });
    }

    /// Starts a delete of these items (asked already) or the rescan of one folder.
    fn begin(&mut self, h: &mut Host, items: Vec<Item>, way: Way) {
        let items = self.to_delete(items);
        if items.is_empty() {
            return;
        }
        let ok = if way == Way::Rescan {
            self.deleting.is_none() && self.scan.as_ref().is_some_and(|s| s.done()) && items.len() == 1 && matches!(items[0], Item::Dir(_))
        } else {
            items.iter().all(|&it| self.can_delete(it))
        };
        let Some(s) = self.scan.clone() else { return };
        let paths = self.paths_of(&items);
        if !ok || paths.len() != items.len() {
            return;
        }
        let targets = items.iter().zip(&paths).map(|(&it, p)| delete::Target { path: p.to_string_lossy(), dir: matches!(it, Item::Dir(_)) }).collect();
        let run = delete::Run::start(way, targets, h.win.raw());
        self.deleting = Some(Deleting { run, scan: s, items });
        self.note = None;
        h.win.set_timer(T_TICK, 100);
        h.invalidate();
    }

    /// Undo (Ctrl+Z): what the last delete moved to the Recycle Bin (one item or several) goes back where it was, and
    /// into the tree as it was.
    fn undo(&mut self, h: &mut Host) {
        if self.deleting.is_some() || self.restoring || !self.scan.as_ref().is_some_and(|s| s.done()) {
            return;
        }
        let Some(batch) = self.undo.pop() else { return };
        self.restoring = true;
        h.invalidate();
        // the items go back on a thread (many of them, a drive slow to answer); the last taken out first
        crate::app::off_thread(
            "Undo",
            move || {
                batch
                    .into_iter()
                    .rev()
                    .map(|u| {
                        let r = std::panic::catch_unwind(|| bin::restore(&u.binned)).unwrap_or_else(|_| Err(format!("{} couldn't be brought back.", u.name)));
                        (u, r)
                    })
                    .collect::<Vec<_>>()
            },
            |tried| crate::app::with_sizeup(move |c, h| c.undone(h, tried)),
        );
    }

    /// The items of an Undo are back (or not): what came back is shown and picked, what didn't stays for Undo.
    fn undone(&mut self, h: &mut Host, tried: Vec<(Undo, Result<(), String>)>) {
        self.restoring = false;
        let mut back_items = Vec::new();
        let mut came: Vec<String> = Vec::new();
        let mut not_shown = 0;
        let mut failed: Vec<Undo> = Vec::new();
        let mut why = Vec::new();
        for (u, r) in tried {
            match r {
                Ok(()) => {
                    came.push(u.name.clone());
                    let back = self.scan.as_ref().filter(|s| Arc::ptr_eq(s, &u.scan)).is_some_and(|s| lock(&s.tree).put_back(&u.removed));
                    if back {
                        back_items.push(u.item);
                    } else {
                        not_shown += 1;
                    }
                }
                Err(e) => {
                    why.push(format!("{}: {e}", u.name));
                    failed.push(u);
                }
            }
        }
        // what came back is picked, the first of it focused
        if let Some(&first) = back_items.last() {
            self.select_only(first);
            self.marked.extend(back_items.iter().copied());
            self.reveal = true;
        }
        let came_n = came.len();
        if came_n > 0 {
            let what = if came_n == 1 { came[0].clone() } else { format!("{} items", format::count(came_n as i64)) };
            let came = came_n;
            let verb = if came == 1 { "is" } else { "are" };
            self.note = Some(if not_shown > 0 { format!("{what} {verb} back - rescan to see {} here", if came == 1 { "it" } else { "them" }) } else { format!("{what} {verb} back") });
            self.undo_offer = true;
            self.ver += 1;
            self.tick += 1;
        } else {
            self.note = None;
        }
        if !failed.is_empty() {
            // still in the Recycle Bin: Undo can try them again
            failed.reverse();
            self.undo.push(failed);
            dialogs::show(Some(h.win), if came_n == 0 { "Couldn't bring it back" } else { "Couldn't bring all of it back" }, &why.join("\n"), "OK", None, |_| {});
        }
        h.invalidate();
    }

    /// What Undo brings back, for its tip: the item's name, or how many.
    fn undo_what(&self) -> Option<String> {
        let b = self.undo.last()?;
        Some(match b.as_slice() {
            [one] => one.name.clone(),
            many => format!("these {} items", many.len()),
        })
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
            self.marked.retain(|&it| view::alive(&t, it));
            if self.sel.is_none_or(|it| !view::alive(&t, it))
                && let Some(&p) = parents.first()
                && p != tree::NONE
            {
                self.select_only(Item::Dir(p));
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
                    // one Undo brings back all a delete took
                    self.undo_offer = !undone.is_empty();
                    if !undone.is_empty() {
                        self.undo.push(undone);
                    }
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
        let ring = (0..DEPTH).find(|&k| {
            let (a, b) = ring_span(k, r_in, rw);
            dist >= a && dist < b
        })?;
        let angle = dx.atan2(-dy).to_degrees();
        view::seg_at(&self.segs, ring, angle).map(Some)
    }

    fn bar_press(&mut self, h: &mut Host, pane: Pane, y: f64) {
        let Some(e) = h.last.as_ref().and_then(|t| t.find(pane.name())) else { return };
        let Some(t) = e.scroll_thumb() else { return };
        let grab = if y < t.y {
            let to = (e.scroll_offset() - e.extent.1).max(0.0);
            self.set_top(pane, to);
            None
        } else if y > t.b() {
            let to = (e.scroll_offset() + e.extent.1).min(e.scroll_max());
            self.set_top(pane, to);
            None
        } else {
            Some(y - t.y)
        };
        *self.grab_of(pane) = grab;
        h.invalidate();
    }

    fn set_top(&mut self, pane: Pane, v: f64) {
        match pane {
            Pane::List => self.top = v,
            Pane::Side => self.side_top = v,
            Pane::Places => self.places_top = v,
            Pane::Page => self.page_top = v,
        }
    }

    fn grab_of(&mut self, pane: Pane) -> &mut Option<f64> {
        match pane {
            Pane::List => &mut self.grab,
            Pane::Side => &mut self.side_grab,
            Pane::Places => &mut self.places_grab,
            Pane::Page => &mut self.page_grab,
        }
    }

    // ================= the layout =================

    /// Where the window is while it is neither maximized nor minimized (kept for the next time it opens).
    fn track_normal(&mut self, h: &Host) {
        if crate::testhook::park() || !h.win.exists() || h.win.is_minimized() || h.win.is_maximized() {
            return;
        }
        let r = h.win.rect();
        if r.2 - r.0 > 100 && r.3 - r.1 > 100 {
            self.normal = Some((r.0, r.1, r.2 - r.0, r.3 - r.1));
        }
    }

    /// The layout is saved in a moment (a divider dragged, the window moved).
    fn save_soon(&self, h: &Host) {
        h.win.set_timer(T_SAVE, 1200);
    }

    /// The layout into the settings: the window opens as it was left.
    fn save_layout(&mut self, h: &Host) {
        self.track_normal(h);
        let (rect, max) = if crate::testhook::park() {
            let l = Layout::saved();
            (l.rect, l.max)
        } else {
            (self.normal, if h.win.exists() && !h.win.is_minimized() { h.win.is_maximized() } else { self.is_max })
        };
        let l = Layout { rect, max, side: self.side_frac, rings: self.rings_frac, places: self.places_w, big: self.tab_big };
        let text = l.text();
        let mut s = Settings::current();
        if s.trees_window.as_deref() != Some(text.as_str()) {
            s.trees_window = Some(text);
            s.save();
        }
    }

    /// A divider dragged to (x, y): the panes beside it take their new sizes.
    fn split_to(&mut self, h: &Host, id: u32, x: f64, y: f64) {
        let (w, hh) = h.size;
        match id {
            SPLIT_SIDE => {
                let inner = w - 2.0 - SPLIT;
                if inner > 0.0 {
                    let side = (w - 1.0) - (x - self.split_grab) - SPLIT;
                    let (lo, hi) = (SIDE_MIN / inner, (1.0 - TREE_MIN / inner).max(SIDE_MIN / inner));
                    self.side_frac = (side / inner).clamp(lo, hi);
                }
            }
            SPLIT_RINGS => {
                let body = hh - 2.0 - CAPTION - SPLIT;
                if body > 0.0 {
                    let top = h.last.as_ref().and_then(|t| t.find("Rings")).map(|e| e.rect.y).unwrap_or(1.0 + CAPTION);
                    let rings = (y - self.split_grab) - top;
                    let (lo, hi) = (RINGS_MIN / body, (1.0 - LIST_MIN / body).max(RINGS_MIN / body));
                    self.rings_frac = (rings / body).clamp(lo, hi);
                }
            }
            SPLIT_PLACES => {
                self.places_w = ((x - self.split_grab) - 1.0).clamp(PLACES_MIN, PLACES_MAX);
            }
            _ => {}
        }
    }

    /// Up / Down / Page Up / Page Down / Home / End: the pick moves along the rows. With Shift the rows from the
    /// anchor are picked; with Ctrl only the focus moves (Ctrl+Space picks it), as in Explorer.
    fn move_sel(&mut self, by: isize, ctrl: bool, shift: bool) {
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        let at = self.sel_index().unwrap_or(0) as isize;
        let to = (at + by).clamp(0, n as isize - 1) as usize;
        if shift {
            self.select_range(to, ctrl);
            self.reveal = true;
        } else if ctrl {
            self.sel = Some(self.rows[to].item);
            self.reveal = true;
        } else {
            self.pick_row(to);
        }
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
            "layout" => {
                // the panes and the window as they are now (and as the settings keep them)
                format!(
                    "side={:.3} rings={:.3} places={:.0} big={} size={:.0}x{:.0} max={} normal={:?} title={} saved={}",
                    self.side_share(),
                    self.rings_share(),
                    self.places_width(),
                    self.tab_big as i32,
                    self.win_size.0,
                    self.win_size.1,
                    self.is_max as i32,
                    self.normal,
                    self.title,
                    Settings::current().trees_window.clone().unwrap_or_default()
                )
            }
            "size" => {
                // "size w h": the window's size in DIPs (a parked test window has no frame to drag)
                let v: Vec<f64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                if v.len() != 2 {
                    return "size w h".into();
                }
                let s = h.scale();
                h.win.resize((v[0] * s).round() as i32, (v[1] * s).round() as i32);
                h.invalidate();
                "ok".into()
            }
            "split" => {
                // "split side|rings <share>", "split places <DIPs>": as a divider dragged there
                let (which, v) = rest.split_once(' ').unwrap_or((rest, ""));
                let Ok(v) = v.trim().parse::<f64>() else { return "bad value".into() };
                match which {
                    "side" => self.side_frac = v,
                    "rings" => self.rings_frac = v,
                    "places" => self.places_w = v.clamp(PLACES_MIN, PLACES_MAX),
                    _ => return "unknown divider".into(),
                }
                self.save_layout(h);
                h.invalidate();
                "ok".into()
            }
            "places" => self
                .place_rows()
                .iter()
                .map(|r| match *r {
                    PlaceRow::At(i) => {
                        let p = &self.places[i];
                        format!("{}{}{}", "  ".repeat(p.depth as usize), p.label, if p.open { "/" } else { "" })
                    }
                    PlaceRow::Looking(d) => format!("{}...", "  ".repeat(d as usize)),
                })
                .collect::<Vec<_>>()
                .join("|"),
            "place" | "placeopen" => {
                // "place n": the n-th line of the places pane clicked (scanned); "placeopen n": its arrow
                let n: usize = rest.trim().parse().unwrap_or(usize::MAX);
                let Some(PlaceRow::At(i)) = self.place_rows().get(n).copied() else { return "no such place".into() };
                if cmd == "place" {
                    self.scan_place(h, i);
                } else {
                    self.toggle_place(h, i);
                }
                h.invalidate();
                "ok".into()
            }
            "state" => {
                let Some(s) = &self.scan else {
                    let mine: Vec<String> = self.computer_drives().iter().map(|d| d.root.to_string_lossy()).collect();
                    return format!("home drives={} computer={} all={} free={}", self.drives.as_ref().map(|d| d.len() as i64).unwrap_or(-1), mine.join(","), self.all_drives as i32, self.free_pct as i32);
                };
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
                    "max" => MAX,
                    "alldrives" => ALL_DRIVES,
                    "pctused" => PCT_USED,
                    "pctfree" => PCT_FREE,
                    r if r.starts_with("crumb ") => CRUMB + r[6..].parse::<u32>().unwrap_or(0),
                    r if r.starts_with("pre ") => PRE + r[4..].parse::<u32>().unwrap_or(0),
                    "more" => CRUMB_MORE,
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
                // "del recycle|permanent|force|rescan <row>[,<row>...]": starts it without asking; "ask ...": asks
                // first; "picked" for the rows: what is picked now
                let (w, row) = rest.split_once(' ').unwrap_or((rest, "0"));
                let way = match w {
                    "recycle" => Way::Recycle,
                    "permanent" => Way::Permanent,
                    "force" => Way::Force,
                    "rescan" => Way::Rescan,
                    _ => return "unknown way".into(),
                };
                let items: Vec<Item> = if row.trim() == "picked" {
                    self.picked()
                } else {
                    let v: Option<Vec<Item>> = row.split(',').map(|x| x.trim().parse::<usize>().ok().and_then(|i| self.rows.get(i)).map(|r| r.item)).collect();
                    let Some(v) = v else { return "no such row".into() };
                    if let Some(&first) = v.first() {
                        self.select_only(first);
                        self.marked.extend(v.iter().copied());
                    }
                    v
                };
                if cmd == "ask" {
                    self.ask_delete(h, items, way);
                } else {
                    self.begin(h, items, way);
                }
                h.invalidate();
                if cmd == "del" && self.deleting.is_none() { "refused".into() } else { "ok".into() }
            }
            "pick" => {
                // "pick <row> [ctrl|shift|ctrlshift]": a click on the row's name with those keys held
                let mut a = rest.split_whitespace();
                let Some(i) = a.next().and_then(|x| x.parse::<usize>().ok()).filter(|&i| i < self.rows.len()) else { return "no such row".into() };
                let keys = a.next().unwrap_or("");
                self.row_click(i, keys.contains("ctrl"), keys.contains("shift"), false);
                h.invalidate();
                "ok".into()
            }
            "selectall" => {
                self.select_all();
                h.invalidate();
                "ok".into()
            }
            "picked" => {
                // what is picked (in the tree's order) and the focused row
                let Some(s) = &self.scan else { return "no scan".into() };
                let t = lock(&s.tree);
                let names: Vec<String> = self.picked().iter().map(|&it| String::from_utf16_lossy(view::name_of(&t, it))).collect();
                let focus = self.sel.map(|it| String::from_utf16_lossy(view::name_of(&t, it))).unwrap_or_default();
                format!("{} [{}] focus={focus}", names.len(), names.join("|"))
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
                // the right-click menu of what is picked
                let items = self.acted_on();
                if items.is_empty() {
                    return "nothing picked".into();
                }
                self.menu(h, items);
                "ok".into()
            }
            _ => "unknown sizeup command".into(),
        }
    }
}

/// How full a drive is, as a color: a clear green while it has room (good), then yellow, orange and red as it
/// fills up.
fn fill_color(f: f64) -> u32 {
    const STOPS: [(f64, u32); 6] = [(0.0, 0xFF1FA34F), (0.55, 0xFF2BB35A), (0.72, 0xFFE2C93C), (0.85, 0xFFF29A3A), (0.93, 0xFFF25A50), (1.0, 0xFFF25A50)];
    let f = f.clamp(0.0, 1.0);
    let k = STOPS.iter().position(|s| s.0 >= f).unwrap_or(STOPS.len() - 1).max(1);
    let ((f0, c0), (f1, c1)) = (STOPS[k - 1], STOPS[k]);
    let t = if f1 > f0 { (f - f0) / (f1 - f0) } else { 1.0 };
    let ch = |shift: u32| {
        let (a, b) = (((c0 >> shift) & 0xFF) as f64, ((c1 >> shift) & 0xFF) as f64);
        ((a + (b - a) * t).round() as u32) << shift
    };
    0xFF00_0000 | ch(16) | ch(8) | ch(0)
}

/// A drive's card (and My Computer's): its icon; its name (and `extra`, dimmer) with the percent on the right (used or
/// free, as the start page's setting says, in the bar's color either way); a bar colored by how full it is; then
/// "used of total · free", each in its own color: the used part in the bar's color, the total dark purple, what is
/// free blue.
#[allow(clippy::too_many_arguments)]
fn drive_card(ui: &UiState, id: u32, glyph: &str, title: String, extra: String, used: u64, total: u64, free_pct: bool, w: f64) -> El {
    let hot = ui.is_hot(id);
    let ready = total > 0;
    let f = if ready { (used as f64 / total as f64).clamp(0.0, 1.0) } else { 0.0 };
    let state = fill_color(f);
    let free = total.saturating_sub(used);
    let mut name = vec![run(title, 14.5, SEMI, TEXT)];
    if !extra.is_empty() {
        name.push(run(format!("    {extra}"), 12.5, NORMAL, FAINT));
    }
    let mut top = grid(&[Len::Star(1.0), Len::Auto], &[]).child(runs(name).trimmed().vcenter());
    if ready {
        // the percent says how full the drive is, as used or as free: either way in the bar's color
        let (p, word) = if free_pct { (1.0 - f, "free") } else { (f, "used") };
        top.push(runs(vec![run(SizeupContent::pct_text(p * 100.0), 14.0, SEMI, state), run(format!(" {word}"), 11.5, NORMAL, FAINT)]).vcenter().m(10.0, 0.0, 0.0, 0.0).col(1));
    }
    // the bar fills from the empty end's color to its own: a fuller drive runs through yellow and orange to red
    let stops: Vec<(f64, u32)> = (0..=4).map(|k| (k as f64 / 4.0, fill_color(f * k as f64 / 4.0))).collect();
    let bar = draw((0.0, 0.0), move |cv, r| {
        cv.fill_round(r, 3.0, FREE_TRACK);
        if f > 0.0 {
            let w = (r.w * f).max(6.0);
            cv.fill_gradient(Rect::new(r.x, r.y, w, r.h), 3.0, &stops, (0.0, 0.0), (1.0, 0.0));
        }
    })
    .h(6.0)
    .cell(1, 1)
    .m(0.0, 9.0, 0.0, 8.0);
    let sub = if ready {
        runs(vec![
            run(format::size(used as i64), 12.5, SEMI, state),
            run("  of  ", 12.5, NORMAL, FAINT),
            run(format::size(total as i64), 12.5, SEMI, TOTAL_C),
            run("     ", 12.5, NORMAL, FAINT),
            run(format::size(free as i64), 12.5, SEMI, FREE_C),
            run(" free", 12.5, NORMAL, DIM),
        ])
    } else {
        text("Not ready", sf(12.5, NORMAL), DIM)
    };
    let g = grid(&[Len::Px(40.0), Len::Star(1.0)], &[Len::Auto, Len::Auto, Len::Auto])
        .child(text(glyph, icons(22.0), if hot { ACCENT_TEXT } else { 0xFFAEB6C2 }).top().m(0.0, 2.0, 0.0, 0.0))
        .child(top.col(1))
        .child(bar)
        .child(sub.trimmed().cell(2, 1));
    border(Some(Fill::Solid(if hot { 0xFF1D2229 } else { CARD })), Some(if hot { 0xFF3D4652 } else { CARD_BORDER }), 1.0, 10.0, Th::new(14.0, 14.0, 16.0, 14.0))
        .w(w)
        .m(0.0, 0.0, 14.0, 14.0)
        .id(id)
        .hand()
        .child(g)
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

/// What a delete's items were found to be on a thread (see ask_delete): for each, what it is when it must never go;
/// where the one link asked about leads.
struct Looked {
    blocked: Vec<Option<String>>,
    led_to: Option<String>,
}

/// What the middle of the rings says: the folder (or the piece under the mouse), its size, a line under it.
struct Middle {
    label: String,
    big: String,
    sub: String,
}

/// The rings' middle and size in their area: as big as the area allows, clear of the switch in its bottom left
/// corner (moved right and up when the area is too narrow to keep it in the middle): (center x, y, inner radius,
/// ring width).
fn ring_geo(r: Rect) -> (f64, f64, f64, f64) {
    let m = 8.0;
    // the switch, with a little room around it
    let tabs = Rect::new(r.x + TABS_M - 6.0, r.b() - TABS_M - TABS_H - 6.0, TABS_W + 12.0, TABS_H + 12.0);
    let geo = |cx: f64, cy: f64, outer: f64| {
        let r_in = outer * 0.34;
        (cx, cy, r_in, (outer - r_in) / (DEPTH as f64 - 1.0 + INNER))
    };
    let (cx0, cy0) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let mut outer = ((r.w.min(r.h) - 2.0 * m) / 2.0).max(10.0);
    while outer > 40.0 {
        let (lo_x, hi_x) = (r.x + m + outer, r.r() - m - outer);
        let (lo_y, hi_y) = (r.y + m + outer, r.b() - m - outer);
        if lo_x <= hi_x && lo_y <= hi_y {
            let (sx, sy) = (cx0.clamp(lo_x, hi_x), cy0.clamp(lo_y, hi_y));
            for k in 0..=24 {
                let f = k as f64 / 24.0;
                let (cx, cy) = (sx + (hi_x - sx) * f, sy - (sy - lo_y) * f);
                let (nx, ny) = (cx.clamp(tabs.x, tabs.r()), cy.clamp(tabs.y, tabs.b()));
                if (nx - cx).hypot(ny - cy) >= outer {
                    return geo(cx, cy, outer);
                }
            }
        }
        outer -= 2.0;
    }
    geo(cx0, cy0, outer.max(10.0))
}

/// The inner ring (the folder's own folders, what matters most) is this much wider than the rings around it.
const INNER: f64 = 1.4;

/// Ring `k`'s inner and outer radius (`rw`: an outer ring's width).
fn ring_span(k: u8, r_in: f64, rw: f64) -> (f64, f64) {
    if k == 0 {
        (r_in, r_in + rw * INNER)
    } else {
        let a = r_in + rw * (INNER + (k - 1) as f64);
        (a, a + rw)
    }
}

/// How light a color is (0 dark .. 1 light).
fn luma(c: u32) -> f64 {
    let ch = |s: u32| ((c >> s) & 0xFF) as f64;
    (ch(16) * 0.299 + ch(8) * 0.587 + ch(0) * 0.114) / 255.0
}

/// A name `w` x `h` written along a ring piece (radii `ri`..`ro`, `sweep` degrees), its middle on the piece's middle
/// at radius `rm`, stays inside the piece.
fn fits_along(ri: f64, ro: f64, rm: f64, sweep: f64, w: f64, h: f64) -> bool {
    if rm - h / 2.0 < ri || (rm + h / 2.0).hypot(w / 2.0) > ro {
        return false;
    }
    // the corners nearest the middle reach furthest round
    let half = (w / 2.0).atan2(rm - h / 2.0).to_degrees();
    sweep >= 359.99 || sweep / 2.0 - half >= 0.8
}

fn draw_rings(cv: &mut Canvas, r: Rect, segs: &[Seg], labels: &[String], hot: Option<usize>, mid: &Middle) {
    let (cx, cy, r_in, rw) = ring_geo(r);
    cv.ellipse(cx, cy, r_in - 3.0, r_in - 3.0, 0xFF1E232A);
    if segs.is_empty() {
        let (a, b) = ring_span(0, r_in, rw);
        cv.stroke_ellipse(cx, cy, (a + b) / 2.0, TRACK, b - a - 2.0);
    }
    let color_of = |i: usize, s: &Seg| if hot == Some(i) { view::mix(s.color, 0xFFFFFFFF, 0.35) } else { s.color };
    for (i, s) in segs.iter().enumerate() {
        let (a, b) = ring_span(s.ring, r_in, rw);
        let mid_r = (a + b) / 2.0;
        let thick = b - a - 2.0;
        let color = color_of(i, s);
        let sweep = s.a1 - s.a0;
        if sweep >= 359.99 {
            cv.stroke_ellipse(cx, cy, mid_r, color, thick);
            continue;
        }
        // a gap of about a pixel and a half between pieces
        let gap = (1.2 / mid_r).to_degrees().min(sweep * 0.25);
        let a0 = (s.a0 + gap / 2.0 - 90.0).to_radians();
        let a1 = (s.a1 - gap / 2.0 - 90.0).to_radians();
        if a1 <= a0 {
            continue;
        }
        if let Some(g) = cv.path(|pb| {
            pb.begin(cx + mid_r * a0.cos(), cy + mid_r * a0.sin(), false);
            pb.arc(cx + mid_r * a1.cos(), cy + mid_r * a1.sin(), mid_r, (a1 - a0) > std::f64::consts::PI);
            pb.end(false);
        }) {
            cv.stroke_path(&g, color, thick, Cap::Flat);
        }
    }
    // the names along the pieces they fit in (the two inner rings), never upside down, dark on the light pieces; a
    // name too long for its piece is shortened ("Windo…")
    let wide = TextOpts { max_w: 10_000.0, ..Default::default() };
    for (i, s) in segs.iter().enumerate() {
        let Some(name) = labels.get(i).filter(|n| !n.is_empty()) else { continue };
        let sweep = s.a1 - s.a0;
        if sweep < 4.0 {
            continue;
        }
        let (a, b) = ring_span(s.ring, r_in, rw);
        let font: Font = sf(if b - a >= 34.0 { 12.0 } else { 11.0 }, SEMI);
        let h = font.size + 2.0;
        let rm = (a + b) / 2.0;
        if b - a - 3.0 < h {
            continue;
        }
        let ink = if luma(color_of(i, s)) > 0.55 { 0xFF14181D } else { 0xFFF5F7FA };
        let chars: Vec<char> = name.chars().collect();
        let n = chars.len();
        let mut tries: Vec<String> = vec![name.clone()];
        if n > 5 {
            let step = ((n - 4) / 6).max(1);
            let mut k = n - 1;
            while k >= 4 {
                tries.push(chars[..k].iter().collect::<String>().trim_end().to_string() + "…");
                if k < 4 + step {
                    break;
                }
                k -= step;
            }
        }
        let mid = if sweep >= 359.99 { 0.0 } else { (s.a0 + s.a1) / 2.0 };
        for name in tries {
            let t = cv.g.text(&[(name.as_str(), font, ink)], &wide, cv.scale);
            if fits_along(a + 1.0, b - 1.0, rm, sweep, t.w + 6.0, h) {
                let turn = if mid > 90.0 && mid < 270.0 { mid - 180.0 } else { mid };
                let rad = mid.to_radians();
                cv.text_turned(&t, cx + rm * rad.sin(), cy - rm * rad.cos(), turn);
                break;
            }
        }
    }
    // the middle
    let max_w = (r_in * 2.0 - 18.0).max(40.0);
    let opts = TextOpts { max_w, trim: true, ..Default::default() };
    // the size as big as the hole allows, smaller rather than cut short in small rings
    let wide = TextOpts { max_w: 10_000.0, ..Default::default() };
    let mut size = (r_in * 0.25).clamp(19.0, 30.0);
    let big = loop {
        let t = cv.g.text(&[(mid.big.as_str(), display(size, SEMI), TEXT)], &wide, cv.scale);
        if t.w <= max_w || size <= 13.0 {
            break if t.w <= max_w { t } else { cv.g.text(&[(mid.big.as_str(), display(size, SEMI), TEXT)], &opts, cv.scale) };
        }
        size -= 1.0;
    };
    let lines = [
        cv.g.text(&[(mid.label.as_str(), sf(12.5, SEMI), TEXT2)], &opts, cv.scale),
        big,
        cv.g.text(&[(mid.sub.as_str(), sf(11.5, NORMAL), DIM)], &opts, cv.scale),
    ];
    let total: f64 = lines.iter().map(|t| t.h).sum::<f64>() + 2.0;
    let mut y = cy - total / 2.0;
    for (k, t) in lines.iter().enumerate() {
        cv.text(t, cx - t.w.min(max_w) / 2.0, y);
        y += t.h + if k == 0 { 1.0 } else { 0.0 };
    }
}

/// A divider between two panes: a line, with a grip while the mouse is on it. Dragged, it sizes them; a double click
/// puts them back as they were at first.
fn divider(ui: &UiState, id: u32, upright: bool) -> El {
    let on = ui.is_hot(id) || ui.pressed == id;
    draw((0.0, 0.0), move |cv, r| {
        let c = if on { 0xFF4A5462 } else { SEP };
        if upright {
            let x = (r.x + r.w / 2.0 - 0.5).round();
            cv.fill(Rect::new(x, r.y, 1.0, r.h), c);
            if on {
                cv.fill_round(Rect::new(x - 1.5, r.y + r.h / 2.0 - 18.0, 4.0, 36.0), 2.0, ACCENT_TEXT);
            }
        } else {
            let y = (r.y + r.h / 2.0 - 0.5).round();
            cv.fill(Rect::new(r.x, y, r.w, 1.0), c);
            if on {
                cv.fill_round(Rect::new(r.x + r.w / 2.0 - 18.0, y - 1.5, 36.0, 4.0), 2.0, ACCENT_TEXT);
            }
        }
    })
    .id(id)
    .cursor(if upright { Cursor::SizeWE } else { Cursor::SizeNS })
    .tip("Drag to size the panes. Double-click: back as they were at first.")
}

/// A place's folders for the places pane (name, path, hidden), A to Z: what Explorer shows (folders Windows keeps
/// hidden as its own, hidden and system both, left out).
fn folders_in(path: &WString) -> Vec<(String, WString, bool)> {
    const DIRECTORY: u32 = 0x10;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    let Ok(list) = crate::sys::find_first(&crate::engine::paths::combine(path, &WString::from("*"))) else { return Vec::new() };
    let mut out: Vec<(String, WString, bool)> = Vec::new();
    for e in list {
        if e.attributes & DIRECTORY == 0 || e.attributes & (HIDDEN | SYSTEM) == HIDDEN | SYSTEM {
            continue;
        }
        let name = e.name.to_string_lossy();
        if name == "." || name == ".." {
            continue;
        }
        let full = crate::engine::paths::combine(path, &e.name);
        out.push((name, full, e.attributes & HIDDEN != 0));
    }
    out.sort_by(|a, b| view::cmp_names(&a.0.encode_utf16().collect::<Vec<u16>>(), &b.0.encode_utf16().collect::<Vec<u16>>()));
    out
}

/// The user's own folders the places pane offers, as Explorer names them (those that are missing left out).
fn known_now() -> Vec<Known> {
    use crate::sys::Folder;
    let list: [(Folder, &str, &'static str, u32, bool); 8] = [
        (Folder::Desktop, "Desktop", "\u{E7F4}", 0xFF5AC8FA, true),
        (Folder::Downloads, "Downloads", "\u{E896}", 0xFF4CC38A, false),
        (Folder::Documents, "Documents", "\u{E8A5}", 0xFFAEB6C2, false),
        (Folder::Pictures, "Pictures", "\u{E91B}", 0xFF6FD6C6, false),
        (Folder::Music, "Music", "\u{E8D6}", 0xFFF29A5A, false),
        (Folder::Videos, "Videos", "\u{E714}", 0xFFC4A7FF, false),
        (Folder::Profile, "", "\u{E77B}", 0xFFAEB6C2, true),
        (Folder::Users, "Users", "\u{E716}", 0xFFAEB6C2, false),
    ];
    let mut out = Vec::new();
    for (f, label, glyph, color, gap) in list {
        let path = crate::sys::known_folder(f);
        if path.is_empty() || !std::path::Path::new(&path.to_os()).is_dir() {
            continue;
        }
        // the user's own folder: its own name
        let label = if label.is_empty() { path.to_string_lossy().trim_end_matches('\\').rsplit('\\').next().unwrap_or("").to_string() } else { label.to_string() };
        out.push(Known { label, path, glyph, color, gap });
    }
    // a gap goes on the first of a group that is there
    if let Some(k) = out.first_mut() {
        k.gap = true;
    }
    out
}

/// How long the start page waits for all its drives before it shows the ones that answered (a network drive asleep or
/// gone can take many seconds: it comes in later).
const DRIVES_WAIT: std::time::Duration = std::time::Duration::from_millis(700);

/// What one of the start page's lookups found (see look_around).
enum Found {
    Drive(Option<DriveCard>),
    Known(Vec<Known>),
}

/// The drives the start page offers (every drive with something in it, the fixed ones first) and the user's own
/// folders, each looked at on a thread of its own so that one slow to answer holds up nothing: `each(drives, folders)`
/// gets what answered within a moment, then everything again each time one more answers (folders: None until known).
fn look_around(mut each: impl FnMut(Vec<DriveCard>, Option<Vec<Known>>)) {
    let (tx, rx) = std::sync::mpsc::channel::<Found>();
    let mask = crate::sys::get_logical_drives();
    let mut left = 0;
    for i in (0..26u32).filter(|i| mask & (1 << i) != 0) {
        let tx = tx.clone();
        let looking = std::thread::Builder::new().name("Drive look".into()).spawn(move || {
            let _ = tx.send(Found::Drive(std::panic::catch_unwind(|| drive_now(i)).ok().flatten()));
        });
        left += looking.is_ok() as usize;
    }
    let t = tx.clone();
    left += std::thread::Builder::new()
        .name("Folders look".into())
        .spawn(move || {
            let _ = t.send(Found::Known(std::panic::catch_unwind(known_now).unwrap_or_default()));
        })
        .is_ok() as usize;
    drop(tx);
    let (mut cards, mut known) = (Vec::new(), None);
    fn take(m: Found, cards: &mut Vec<DriveCard>, known: &mut Option<Vec<Known>>) {
        match m {
            Found::Drive(c) => {
                cards.extend(c);
                cards.sort_by_key(|d| (d.group, !d.fixed, d.root.to_string_lossy()));
            }
            Found::Known(k) => *known = Some(k),
        }
    }
    let until = Instant::now() + DRIVES_WAIT;
    while left > 0 {
        let Ok(m) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) else { break };
        left -= 1;
        take(m, &mut cards, &mut known);
    }
    each(cards.clone(), known.clone());
    // the rest, each as it answers
    while left > 0 {
        let Ok(m) = rx.recv() else { break };
        left -= 1;
        take(m, &mut cards, &mut known);
        each(cards.clone(), known.clone());
    }
}

/// Drive `i` (0 = A:) as the start page shows it; None for a drive with nothing in it (or not answering).
fn drive_now(i: u32) -> Option<DriveCard> {
    let letter = (b'A' + i as u8) as char;
    let root = WString::from(format!("{letter}:\\").as_str());
    // 2 removable, 3 fixed, 4 network, 5 CD / DVD, 6 RAM disk
    let kind = crate::sys::get_drive_type(&root);
    if !matches!(kind, 2..=4 | 6) {
        return None;
    }
    let (spc, bps, free, total) = crate::sys::get_disk_free_space(&root)?;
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
    // a disk of this PC's has a disk number; a drive a cloud storage app makes (Google Drive's G:) only looks like one
    let group = match kind {
        4 => DriveGroup::Network,
        6 => DriveGroup::Local,
        _ if has_disk(&root) => DriveGroup::Local,
        _ => DriveGroup::Cloud,
    };
    // "My Computer" = the fixed drives that are disks of this PC
    let fixed = kind == 3 && group == DriveGroup::Local;
    Some(DriveCard { root, title: format!("{label} ({letter}:)"), total: total as u64 * cluster, free: free as u64 * cluster, fixed, group })
}

/// A drive with a disk under it (inside this PC, on USB, or a disk made of a file): Windows gives it a disk number.
fn has_disk(root: &WString) -> bool {
    use crate::engine::volume_probe::{StorageDeviceNumber, disk_number};
    let dev = WString::from(format!(r"\\.\{}", root.to_string_lossy().trim_end_matches('\\')).as_str());
    let Ok(h) = crate::sys::create_file(&dev, 0, crate::sys::FILE_SHARE_READ | crate::sys::FILE_SHARE_WRITE, crate::sys::OPEN_EXISTING, 0) else {
        return false;
    };
    StorageDeviceNumber::query(&h).map(disk_number).is_some_and(|n| n >= 0)
}

impl Content for SizeupContent {
    fn build(&mut self, ui: &UiState) -> El {
        // each page has its title bar in its panes (the places pane and the rings' side run top to bottom)
        let body = match self.scan.clone() {
            None => self.start_page(ui),
            Some(s) => self.results(ui, &s),
        };
        border(Some(window_bg()), Some(WIN_BORDER), 1.0, 0.0, Th::default()).child(body)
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
                self.save_soon(h);
            }
            CRUMB_MORE => {
                // the parts of the path left out for room, first to last
                let items: Vec<MenuItem> = self
                    .crumbs_hidden
                    .iter()
                    .map(|(id, name)| {
                        let glyph = if *id == PRE && name == "My Computer" {
                            "\u{E977}"
                        } else if name.ends_with(":\\") || name.starts_with("\\\\") {
                            "\u{EDA2}"
                        } else {
                            "\u{ED25}"
                        };
                        MenuItem::new(*id, glyph, name.clone(), "")
                    })
                    .collect();
                if !items.is_empty() {
                    popup_menu::show(h.win, items, move |id| crate::app::with_sizeup(move |c, h| c.crumb_click(h, id)));
                }
            }
            _ if (CRUMB..PRE + 50).contains(&id) => self.crumb_click(h, id),
            _ if (PLACE..ROW).contains(&id) => {
                // a place: scanned (unless the press opened or closed it)
                if !std::mem::take(&mut self.place_arrow) {
                    self.scan_place(h, (id - PLACE) as usize);
                    self.started = Some(Instant::now());
                }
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
            WHOLE => self.start_computer(h),
            ALL_DRIVES => {
                self.all_drives = !self.all_drives;
                let mut s = Settings::current();
                s.trees_all_drives = self.all_drives;
                s.save();
            }
            PCT_USED | PCT_FREE => {
                self.free_pct = id == PCT_FREE;
                let mut s = Settings::current();
                if s.trees_free_pct != self.free_pct {
                    s.trees_free_pct = self.free_pct;
                    s.save();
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
        // the second press of a double click on a place lands on the scan it started: left alone
        if self.started.take().is_some_and(|t| t.elapsed().as_millis() < 600) && self.scan.is_some() {
            return;
        }
        match id {
            BAR => self.bar_press(h, Pane::List, y),
            SIDE_BAR => self.bar_press(h, Pane::Side, y),
            PLACES_BAR => self.bar_press(h, Pane::Places, y),
            PAGE_BAR => self.bar_press(h, Pane::Page, y),
            SPLIT_SIDE | SPLIT_PLACES => self.split_grab = h.rect_of(id).map(|r| x - r.x).unwrap_or(0.0),
            SPLIT_RINGS => self.split_grab = h.rect_of(id).map(|r| y - r.y).unwrap_or(0.0),
            _ if (PLACE..ROW).contains(&id) => {
                let i = (id - PLACE) as usize;
                let on_arrow = match (self.places.get(i), h.rect_of(id)) {
                    (Some(p), Some(rc)) => {
                        let x0 = rc.x + 4.0 + p.depth as f64 * PLACE_INDENT;
                        Self::can_open(p) && x >= x0 - 3.0 && x < x0 + 19.0
                    }
                    _ => false,
                };
                self.place_arrow = on_arrow;
                if on_arrow {
                    self.toggle_place(h, i);
                }
            }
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
                self.row_click(i, win::key_down(0x11), win::key_down(0x10), r.kids && chevron == Some(true));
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
        if matches!(id, SPLIT_SIDE | SPLIT_RINGS | SPLIT_PLACES) {
            // a divider: back as at first
            match id {
                SPLIT_SIDE => self.side_frac = Layout::DEFAULT.side,
                SPLIT_RINGS => self.rings_frac = Layout::DEFAULT.rings,
                _ => self.places_w = Layout::DEFAULT.places,
            }
            self.save_soon(h);
        } else if id >= ROW {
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

    fn drag(&mut self, h: &mut Host, id: u32, x: f64, y: f64) {
        if matches!(id, SPLIT_SIDE | SPLIT_RINGS | SPLIT_PLACES) {
            self.split_to(h, id, x, y);
            self.save_soon(h);
            h.invalidate();
            return;
        }
        let pane = match id {
            BAR => Pane::List,
            SIDE_BAR => Pane::Side,
            PLACES_BAR => Pane::Places,
            PAGE_BAR => Pane::Page,
            _ => return,
        };
        let Some(g) = *self.grab_of(pane) else { return };
        let Some(e) = h.last.as_ref().and_then(|t| t.find(pane.name())) else { return };
        let to = e.scroll_for_thumb(y - g);
        if (to - e.scroll_offset()).abs() > 0.01 {
            self.set_top(pane, to);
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
        let over = |p: Pane| h.last.as_ref().and_then(|t| t.find(p.name())).is_some_and(|e| e.rect.contains(x, y));
        let pane = [Pane::Side, Pane::Places, Pane::Page].into_iter().find(|&p| over(p)).unwrap_or(Pane::List);
        let Some(e) = h.last.as_ref().and_then(|t| t.find(pane.name())) else { return };
        let to = (e.scroll_offset() - delta as f64 / 120.0 * 3.0 * RH).clamp(0.0, e.scroll_max());
        self.set_top(pane, to);
        h.invalidate();
    }

    fn right_up(&mut self, h: &mut Host, x: f64, y: f64) {
        if self.scan.is_none() {
            return;
        }
        let id = h.hit_at(x, y).map(|h| h.id).unwrap_or(0);
        if id >= ROW {
            if let Some(r) = self.rows.get((id - ROW) as usize).copied() {
                // on one of several picked: the menu is for all of them; elsewhere only that row is picked
                if self.marked.contains(&r.item) && self.marked.len() > 1 {
                    self.sel = Some(r.item);
                } else {
                    self.select_only(r.item);
                }
                h.invalidate();
                let items = self.picked();
                self.menu(h, items);
            }
        } else if id == RINGS {
            if let Some(Some(i)) = self.ring_at(h, x, y)
                && let Some(seg) = self.segs.get(i).copied()
            {
                self.menu(h, vec![seg.item]);
            }
        } else if (BIG..BIG + view::BIGGEST as u32).contains(&id)
            && let Some(f) = self.sum.as_ref().and_then(|s| s.biggest.get((id - BIG) as usize).copied())
        {
            self.menu(h, vec![Item::File(f)]);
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
        const VK_V: u16 = 0x56;
        const VK_Z: u16 = 0x5A;
        const VK_A: u16 = 0x41;
        const VK_SPACE: u16 = 0x20;
        const VK_DELETE: u16 = 0x2E;
        if self.scan.is_none() {
            return false;
        }
        let page = ((self.list_h / RH).floor() as isize - 1).max(1);
        let ctrl = win::key_down(0x11);
        let shift = win::key_down(0x10);
        let all = self.rows.len() as isize;
        match vk {
            VK_UP => self.move_sel(-1, ctrl, shift),
            VK_DOWN => self.move_sel(1, ctrl, shift),
            VK_PRIOR => self.move_sel(-page, ctrl, shift),
            VK_NEXT => self.move_sel(page, ctrl, shift),
            VK_HOME => self.move_sel(-all, ctrl, shift),
            VK_END => self.move_sel(all, ctrl, shift),
            VK_SPACE if ctrl => {
                if let Some(it) = self.sel {
                    self.toggle_mark(it);
                }
            }
            VK_A if ctrl => self.select_all(),
            VK_RIGHT => {
                if let Some(i) = self.sel_index() {
                    let r = self.rows[i];
                    if let Item::Dir(d) = r.item
                        && r.kids
                    {
                        if r.open {
                            self.move_sel(1, false, false);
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
                        self.select_only(Item::Dir(p));
                        self.reveal = true;
                    }
                }
            }
            VK_RETURN => {
                let picked = self.picked();
                if picked.len() > 1 {
                    // several picked: each opens, as Explorer's Enter
                    self.open_items(&picked);
                } else if let Some(i) = self.sel_index() {
                    let r = self.rows[i];
                    match r.item {
                        Item::Dir(d) if r.kids => self.toggle(d),
                        Item::File(_) => self.open_item(r.item),
                        _ => {}
                    }
                }
            }
            VK_APPS => {
                let items = self.acted_on();
                if !items.is_empty() {
                    self.menu(h, items);
                }
            }
            VK_F5 => self.rescan(h),
            VK_DELETE => {
                // only what is picked (never a focused row that isn't)
                let items = self.picked();
                if !items.is_empty() {
                    let way = if shift { Way::Permanent } else { Way::Recycle };
                    self.ask_delete(h, items, way);
                }
            }
            // Ctrl+C: the files themselves, as Explorer's Copy (a paste anywhere copies them); Ctrl+Shift+C: the paths
            VK_C if ctrl && shift => {
                let items = self.acted_on();
                self.copy_paths(&items);
            }
            VK_C if ctrl => {
                let items = self.acted_on();
                self.copy_files(&items);
            }
            // Ctrl+V: the files copied (here or in Explorer) go into the folder picked, copied by Choppy
            VK_V if ctrl => self.paste_here(),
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
                self.sync_title(h);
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
            T_SAVE => {
                h.win.kill_timer(T_SAVE);
                self.save_layout(h);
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
        const SIZE_RESTORED: u32 = 0;
        const SIZE_MINIMIZED: u32 = 1;
        const SIZE_MAXIMIZED: u32 = 2;
        if st != SIZE_MINIMIZED {
            self.is_max = st == SIZE_MAXIMIZED;
        }
        if st == SIZE_RESTORED {
            self.track_normal(h);
        }
        h.invalidate();
    }

    fn moved(&mut self, h: &mut Host) {
        self.track_normal(h);
    }

    fn size_move(&mut self, h: &mut Host, ev: win::Ev) {
        if matches!(ev, win::Ev::ExitSizeMove) {
            self.track_normal(h);
            self.save_soon(h);
        }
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
        // a new size: the panes' shares are kept inside it
        if (h.size.0 - self.win_size.0).abs() > 0.5 || (h.size.1 - self.win_size.1).abs() > 0.5 {
            self.win_size = h.size;
            again = true;
        }
        self.sync_title(h);
        self.read_links(h);
        // the window grew: rows that weren't built show at the next paint
        if again {
            h.invalidate();
        }
    }

    fn closed(&mut self, h: &mut Host) {
        self.save_layout(h);
        if let Some(s) = self.scan.take() {
            s.cancel();
        }
        crate::sizeup::table::cool_down();
        crate::app::sizeup_closed();
    }
}

/// Makes the Size up window (on the start page, scanning `roots`, or scanning My Computer once its drives are known)
/// and shows it.
pub fn create(roots: Option<Vec<WString>>, computer: bool) -> Option<Rc<RefCell<SizeupWindow>>> {
    let g = crate::app::gfx();
    // the administrator Choppy a drive's reading uses gets going while the window opens
    crate::sizeup::table::warm_up();
    let park = crate::testhook::park();
    let spec = Spec { title: "Choppy".into(), resizable: true, minimize: true, maximize: true, taskbar: !park, ..Default::default() };
    let w = Window::create(&g, &spec, Sizing::Free(false), CAPTION, SizeupContent::new())?;
    {
        let mut m = w.borrow_mut();
        let Window { host, c } = &mut *m;
        host.resize = 6.0;
        c.icon = host.g.icon_image(crate::ui::ICO, (20.0 * crate::ui::icon_scale()).round() as u32);
        // where it was left (kept on a screen that is there now), else in the middle of the screen with the mouse
        let saved = Layout::saved();
        let (x, y, pw, ph, s) = match saved.rect.filter(|_| !park) {
            Some((rx, ry, rw, rh)) => {
                let (wa, dpi) = win::work_area_at(rx + rw / 2, ry + rh / 2);
                host.dpi = dpi;
                let (pw, ph) = (rw.min(wa.2 - wa.0), rh.min(wa.3 - wa.1));
                (rx.clamp(wa.0, wa.2 - pw), ry.clamp(wa.1, wa.3 - ph), pw, ph, dpi as f64 / 96.0)
            }
            None => {
                let (cx, cy) = if park { (0, 0) } else { win::cursor_screen() };
                let (wa, dpi) = win::work_area_at(cx, cy);
                host.dpi = dpi;
                let s = dpi as f64 / 96.0;
                let (aw, ah) = (wa.2 - wa.0, wa.3 - wa.1);
                let pw = ((1280.0 * s) as i32).min(aw * 94 / 100);
                let ph = ((800.0 * s) as i32).min(ah * 92 / 100);
                let (x, y) = if park { (-32000, 0) } else { (wa.0 + (aw - pw) / 2, wa.1 + (ah - ph) / 2) };
                (x, y, pw, ph, s)
            }
        };
        host.win.set_pos(x, y, pw, ph);
        if !park {
            c.normal = Some((x, y, pw, ph));
        }
        let d = host.win.dpi();
        if d != host.dpi && !park {
            host.dpi = d;
            host.win.set_icons();
        }
        host.win.set_min_track((900.0 * s) as i32, (560.0 * s) as i32);
        let (cw, ch) = host.win.client_size();
        c.win_size = (cw as f64 / host.scale(), ch as f64 / host.scale());
        match roots {
            Some(r) if !r.is_empty() => c.start(host, r),
            _ => {
                c.pending_computer = computer;
                c.look_at_drives(host);
            }
        }
        host.paint(c);
        if saved.max && !park {
            c.is_max = true;
            host.win.show_drawn_max();
        } else {
            host.win.show_drawn(!park);
        }
    }
    Some(w)
}
