use super::ffi::{self, *};
use super::{Unavailable, symbols};
use gary_wm_types::{Pid, Point, Rect, SpaceId, WindowId};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFUUID, CGPoint,
    CGRect,
};
use objc2_core_graphics::{CGMainDisplayID, CGWindowListCreate, CGWindowListOption};
use std::collections::BTreeSet;
use std::ffi::{c_int, c_void};
use std::ptr::NonNull;
use std::sync::OnceLock;

pub const FLOATING_TAG: u64 = 1 << 1;
/// `kCGSOnAllWorkspacesTagBit` (`0x800`): marks a window as sticky across all Spaces.
pub const STICKY_WINDOW_TAG: u64 = 1 << 11;
/// Maximum window IDs passed per `SLSRequestNotificationsForWindows` call.
pub const MAX_NOTIFY_WINDOWS: usize = 1024;
/// Role passed to `SLSManagedDisplaysCopyRoleWindows` to query Finder desktop windows.
pub const DESKTOP_WINDOW_ROLE: i32 = 1;

pub use crate::display::DisplayId;
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SpaceType {
    User,
    System,
    Fullscreen,
    Other(i32),
}
impl SpaceType {
    pub const fn from_raw(r: i32) -> Self {
        match r {
            0 => Self::User,
            2 => Self::System,
            4 => Self::Fullscreen,
            o => Self::Other(o),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    pub id: Option<SpaceId>,
    pub space_type: SpaceType,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Display {
    pub uuid: String,
    pub display_id: Option<DisplayId>,
    pub spaces: Vec<Space>,
    pub current_space: Option<SpaceId>,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowInfo {
    pub id: WindowId,
    pub pid: Option<Pid>,
    pub frame: Rect,
    pub level: i32,
    pub parent: Option<WindowId>,
    pub tags: u64,
    pub attributes: u64,
    pub is_ordered_in: bool,
    pub is_document: bool,
    pub is_visible: bool,
    pub is_minimized: bool,
}

/// Summary fields extracted from a SkyLight window iterator row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRow {
    pub id: Option<WindowId>,
    pub parent: Option<WindowId>,
    pub tags: u64,
    pub attributes: u64,
    pub level: i32,
    pub ordered_in: bool,
    pub is_sticky: bool,
}

/// Returns whether a window is sticky (present on all Spaces) based on its SkyLight tags
/// (`STICKY_WINDOW_TAG = 1 << 11`) or its assigned Space count (`> 1`).
#[must_use]
pub const fn is_sticky_window(tags: u64, space_count: usize) -> bool {
    tags & STICKY_WINDOW_TAG != 0 || space_count > 1
}

/// Caps raw window IDs to at most [`MAX_NOTIFY_WINDOWS`] (`1024`) elements for
/// `SLSRequestNotificationsForWindows`, which replaces the connection's watched window list.
#[must_use]
pub fn cap_notify_windows(ids: &[u32]) -> &[u32] {
    ids.get(..ids.len().min(MAX_NOTIFY_WINDOWS)).unwrap_or(ids)
}

/// Determines window visibility from SkyLight attributes, tags, and `SLSWindowIsOrderedIn`.
///
/// Since macOS 26.3, `SLSWindowIteratorGetAttributes` returns 0, so an ordered-in window must be
/// treated as visible even when `attributes == 0`.
#[must_use]
pub const fn is_visible(attributes: u64, tags: u64, ordered_in: bool) -> bool {
    ordered_in || attributes & 0x2 != 0 || tags & 0x0400_0000_0000_0000 != 0
}

/// Determines whether a window is minimized from SkyLight attributes, tags, and `SLSWindowIsOrderedIn`.
///
/// An ordered-in window is never minimized even when `attributes == 0`.
#[must_use]
pub const fn is_minimized(attributes: u64, tags: u64, ordered_in: bool) -> bool {
    !ordered_in
        && (attributes == 0 || attributes == 1)
        && (tags & 0x1000_0000_0000_0000 != 0 || tags & 0x0300_0000_0000_0000 != 0)
}

/// Result of scanning an unordered per-app window list for a single visible document window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UniqueFocus {
    None,
    Unique(WindowId),
    Ambiguous,
}

const fn is_focusable_row(r: WindowRow) -> bool {
    r.level == 0 && is_doc(r.parent, r.tags) && is_visible(r.attributes, r.tags, r.ordered_in)
}

/// Picks the first visible, level-0, parentless document window from z-ordered SkyLight rows.
#[must_use]
pub fn pick_focused_window(rows: impl IntoIterator<Item = WindowRow>) -> Option<WindowId> {
    rows.into_iter()
        .find_map(|r| is_focusable_row(r).then_some(r.id).flatten())
}

/// Classifies an unordered per-app window list so single-window apps resolve without calling
/// `SLSCopyWindowsWithOptionsAndTags` (which synchronizes pending `SLSCATransaction`s).
#[must_use]
pub fn pick_unique_focused_window(rows: impl IntoIterator<Item = WindowRow>) -> UniqueFocus {
    let mut found = None;
    for r in rows {
        let Some(id) = is_focusable_row(r).then_some(r.id).flatten() else {
            continue;
        };
        match found {
            None => found = Some(id),
            Some(prev) if prev == id => {}
            Some(_) => return UniqueFocus::Ambiguous,
        }
    }
    found.map_or(UniqueFocus::None, UniqueFocus::Unique)
}

/// Filters SkyLight rows into deduplicated document window IDs for Spaces queries.
#[must_use]
pub fn filter_space_window_ids(
    rows: impl IntoIterator<Item = WindowRow>,
    include_minimized: bool,
) -> Vec<WindowId> {
    let mut seen = BTreeSet::new();
    rows.into_iter()
        .filter_map(|r| {
            let ok = r.parent.is_none()
                && [0, 3, 8].contains(&r.level)
                && has_doc(r.tags)
                && (is_visible(r.attributes, r.tags, r.ordered_in)
                    || (include_minimized && is_minimized(r.attributes, r.tags, r.ordered_in)));
            ok.then_some(r.id).flatten().filter(|&id| seen.insert(id))
        })
        .collect()
}

const fn has_doc(t: u64) -> bool {
    t & 1 != 0 || (t & FLOATING_TAG != 0 && t & (1 << 31) != 0)
}
const fn is_doc(p: Option<WindowId>, t: u64) -> bool {
    p.is_none() && has_doc(t) && t & (1 << 7) == 0 && t & (1 << 18) == 0
}

pub(crate) unsafe fn owned(raw: CfRef) -> Option<CFRetained<CFType>> {
    let p = NonNull::new(raw.cast_mut().cast::<CFType>())?;
    // SAFETY: caller transfers +1 CF reference.
    Some(unsafe { CFRetained::from_raw(p) })
}
pub(crate) fn as_ref<T: ?Sized + objc2_core_foundation::Type>(o: &T) -> CfRef {
    (o as *const T).cast::<c_void>()
}
pub(crate) fn num_array(vals: impl IntoIterator<Item = i64>) -> CFRetained<CFArray<CFNumber>> {
    CFArray::from_retained_objects(&vals.into_iter().map(CFNumber::new_i64).collect::<Vec<_>>())
}
unsafe fn arr_items(obj: &CFType) -> Vec<CFRetained<CFType>> {
    let Some(a) = obj.downcast_ref::<CFArray>() else {
        return Vec::new();
    };
    // SAFETY: caller guarantees CFArray holds CFType elements.
    unsafe { a.cast_unchecked::<CFType>() }.to_vec()
}
unsafe fn dict_get(d: &CFDictionary, k: &str) -> Option<CFRetained<CFType>> {
    // SAFETY: caller guarantees CFDictionary has CFString keys and CFType values.
    unsafe { d.cast_unchecked::<CFString, CFType>() }.get(&CFString::from_str(k))
}
fn cf_i64(obj: &CFType) -> Option<i64> {
    if let Some(n) = obj.downcast_ref::<CFNumber>() {
        return if n.is_float_type() {
            n.as_f64().map(|v| v as i64)
        } else {
            n.as_i64()
        };
    }
    obj.downcast_ref::<CFBoolean>()
        .map(|b| i64::from(b.as_bool()))
}

struct ThreadConnection {
    cid: c_int,
    owned: bool,
}

impl Drop for ThreadConnection {
    fn drop(&mut self) {
        if self.owned {
            // SAFETY: `self.cid` was created by `SLSNewConnection` and is distinct from main.
            unsafe {
                let _ = SLSReleaseConnection(self.cid);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Connection {
    cid: c_int,
}
impl Connection {
    pub fn main() -> Self {
        static CID: OnceLock<c_int> = OnceLock::new();
        let cid = *CID.get_or_init(|| {
            // SAFETY: SLSMainConnectionID takes no arguments.
            unsafe { SLSMainConnectionID() }
        });
        Self { cid }
    }
    /// Returns a per-thread dedicated SkyLight connection (`SLSNewConnection`) that owns no
    /// AppKit windows or `SLSCATransaction`s, so read-only queries on both the main thread and
    /// worker threads never stall in `SLSConnectionSynchronizeSLSCATransaction` or contend on
    /// `Connection::main()`'s shape-bounds mutex.
    pub fn query() -> Self {
        thread_local! {
            static CONN: ThreadConnection = {
                let main = Connection::main().id();
                let mut cid: c_int = 0;
                // SAFETY: local out-pointer; `SLSNewConnection` initializes `cid` on success.
                let rc = unsafe { SLSNewConnection(0, &raw mut cid) };
                if rc == SUCCESS && cid != 0 && cid != main {
                    ThreadConnection { cid, owned: true }
                } else {
                    ThreadConnection { cid: main, owned: false }
                }
            };
        }
        CONN.with(|c| Self { cid: c.cid })
    }
    pub const fn id(self) -> i32 {
        self.cid
    }
    fn managed_display_dicts(self) -> Vec<CFRetained<CFType>> {
        // SAFETY: SkyLight returns a +1 CFArray of display property-list CFDictionaries.
        unsafe {
            owned(SLSCopyManagedDisplaySpaces(self.cid)).map_or_else(Vec::new, |r| arr_items(&r))
        }
    }
    pub fn displays(self) -> Vec<Display> {
        let items = self.managed_display_dicts();
        let mut out = Vec::with_capacity(items.len());
        for e in &items {
            let Some(d) = e.downcast_ref::<CFDictionary>() else {
                continue;
            };
            // SAFETY: display dictionary has CFString keys and CF property-list values.
            let (ident, list) = unsafe {
                let id = dict_get(d, "Display Identifier")
                    .and_then(|v| Some(v.downcast_ref::<CFString>()?.to_string()));
                (
                    id,
                    dict_get(d, "Spaces").map_or_else(Vec::new, |a| arr_items(&a)),
                )
            };
            let (uuid, display_id) = match ident.as_deref() {
                Some("Main") => {
                    let m = CGMainDisplayID();
                    uuid_of(m).map_or(("Main".into(), None), |u| (u, DisplayId::new(m)))
                }
                Some(u) => (u.into(), display_of_uuid(u)),
                None => (String::new(), None),
            };
            let mut spaces = Vec::with_capacity(list.len());
            for s in &list {
                let sd = s.downcast_ref::<CFDictionary>();
                // SAFETY: space dictionary has CFString keys and CFNumber values; SLSSpaceGetType takes plain values.
                unsafe {
                    let g = |k| sd.and_then(|d| dict_get(d, k)).and_then(|v| cf_i64(&v));
                    let id = g("id64").and_then(|v| SpaceId::new(v.cast_unsigned()));
                    let st = g("type")
                        .map_or_else(|| SLSSpaceGetType(self.cid, SpaceId::raw(id)), |v| v as i32);
                    spaces.push(Space {
                        id,
                        space_type: SpaceType::from_raw(st),
                    });
                }
            }
            let current_space = ident.as_deref().and_then(|k| self.current_space(k));
            out.push(Display {
                uuid,
                display_id,
                spaces,
                current_space,
            });
        }
        out
    }
    /// Returns the active Space ID on each managed display without resolving
    /// display UUIDs or enumerating inactive Spaces.
    #[must_use]
    pub fn current_space_ids(self) -> Vec<SpaceId> {
        let items = self.managed_display_dicts();
        let mut out = Vec::with_capacity(items.len());
        for e in &items {
            let Some(d) = e.downcast_ref::<CFDictionary>() else {
                continue;
            };
            // SAFETY: display dictionary has CFString keys and CF property-list values;
            // `s` stays alive for the duration of `SLSManagedDisplayGetCurrentSpace`.
            let sid = unsafe {
                dict_get(d, "Display Identifier").and_then(|v| {
                    let s = v.downcast_ref::<CFString>()?;
                    SpaceId::new(SLSManagedDisplayGetCurrentSpace(self.cid, as_ref(s)))
                })
            };
            if let Some(sid) = sid {
                out.push(sid);
            }
        }
        out
    }
    /// Returns every Space ID across all managed displays without resolving
    /// display UUIDs, Space types, or current Spaces.
    #[must_use]
    pub fn all_space_ids(self) -> Vec<SpaceId> {
        let items = self.managed_display_dicts();
        let mut out = Vec::new();
        for e in &items {
            let Some(d) = e.downcast_ref::<CFDictionary>() else {
                continue;
            };
            // SAFETY: display dictionary has CFString keys; `"Spaces"` is a CFArray of space CFDictionaries.
            let list = unsafe { dict_get(d, "Spaces").map_or_else(Vec::new, |a| arr_items(&a)) };
            for s in &list {
                let Some(sd) = s.downcast_ref::<CFDictionary>() else {
                    continue;
                };
                // SAFETY: space dictionary has CFString keys and CFNumber values.
                let id = unsafe {
                    dict_get(sd, "id64")
                        .and_then(|v| cf_i64(&v))
                        .and_then(|v| SpaceId::new(v.cast_unsigned()))
                };
                if let Some(id) = id {
                    out.push(id);
                }
            }
        }
        out
    }
    pub fn current_space(self, display_uuid: &str) -> Option<SpaceId> {
        let s = CFString::from_str(display_uuid);
        // SAFETY: live CFString for the call.
        SpaceId::new(unsafe { SLSManagedDisplayGetCurrentSpace(self.cid, as_ref(&*s)) })
    }
    pub fn display_space_ids(self, display_uuid: &str) -> Vec<Option<SpaceId>> {
        self.displays()
            .into_iter()
            .find(|d| d.uuid == display_uuid)
            .map_or_else(Vec::new, |d| d.spaces.into_iter().map(|s| s.id).collect())
    }
    pub fn on_screen_window_ids(self) -> Vec<WindowId> {
        let Some(ws) = CGWindowListCreate(CGWindowListOption(1), 0) else {
            return Vec::new();
        };
        // SAFETY: index < count; slot stores a raw window ID integer, never dereferenced.
        unsafe {
            (0..ws.count())
                .filter_map(|i| WindowId::new(ws.value_at_index(i) as usize as u32))
                .collect()
        }
    }
    /// Returns all unique Space IDs that contain `window`, preserving SkyLight order.
    #[must_use]
    pub fn window_spaces(self, window: WindowId) -> Vec<SpaceId> {
        let arr = num_array([i64::from(window.get())]);
        // SAFETY: live array; Copy call returning +1 CFArray of CFNumbers.
        let Some(items) = (unsafe {
            owned(SLSCopySpacesForWindows(self.cid, 0x7, as_ref(&*arr))).map(|s| arr_items(&s))
        }) else {
            return Vec::new();
        };
        let mut seen = BTreeSet::new();
        items
            .iter()
            .filter_map(|v| cf_i64(v).and_then(|n| SpaceId::new(n.cast_unsigned())))
            .filter(|id| seen.insert(*id))
            .collect()
    }
    pub fn window_space(self, window: WindowId) -> Option<SpaceId> {
        self.window_spaces(window).into_iter().next()
    }
    /// Reads the SkyLight window level for `window` via `SLSGetWindowLevel`.
    #[must_use]
    pub fn window_level(self, window: WindowId) -> Option<i32> {
        let mut level = 0i32;
        // SAFETY: local out-pointer; returns `SUCCESS` on valid window ID.
        (unsafe { SLSGetWindowLevel(self.cid, window.get(), &raw mut level) } == SUCCESS)
            .then_some(level)
    }
    /// Reads the 64-bit SkyLight window tags for `window` via `SLSGetWindowTags`.
    #[must_use]
    pub fn window_tags(self, window: WindowId) -> Option<u64> {
        window_tags_raw(self.cid, window)
    }
    /// Returns whether `window` is sticky across Spaces by checking its SkyLight tags
    /// (`STICKY_WINDOW_TAG`) first and falling back to `window_spaces(window).len() > 1`.
    #[must_use]
    pub fn is_window_sticky(self, window: WindowId) -> bool {
        let tags = self.window_tags(window).unwrap_or(0);
        is_sticky_window(tags, 0) || is_sticky_window(tags, self.window_spaces(window).len())
    }
    /// Returns Finder desktop role windows (`role = 1`) for `display_uuid` via dynamically
    /// resolved `SLSManagedDisplaysCopyRoleWindows`, or an empty `Vec` if unavailable.
    #[must_use]
    pub fn desktop_role_windows(self, display_uuid: &str) -> Vec<WindowId> {
        let uuids = [CFString::from_str(display_uuid)];
        let arr = CFArray::from_retained_objects(&uuids);
        self.role_windows(as_ref(&*arr), DESKTOP_WINDOW_ROLE)
    }
    /// Returns Finder desktop role windows (`role = 1`) across all displays via dynamically
    /// resolved `SLSManagedDisplaysCopyRoleWindows`, or an empty `Vec` if unavailable.
    #[must_use]
    pub fn all_desktop_role_windows(self) -> Vec<WindowId> {
        self.role_windows(std::ptr::null(), DESKTOP_WINDOW_ROLE)
    }
    fn role_windows(self, display_uuids: CfRef, role: c_int) -> Vec<WindowId> {
        let Ok(copy_role_windows) = symbols::managed_displays_copy_role_windows() else {
            return Vec::new();
        };
        // SAFETY: `display_uuids` is either NULL or a live `CFArray<CFString>`; Copy call returns
        // a +1 `CFArray` of `CFNumber` window IDs or NULL.
        let Some(items) = (unsafe {
            owned(copy_role_windows(self.cid, display_uuids, role)).map(|a| arr_items(&a))
        }) else {
            return Vec::new();
        };
        let mut seen = BTreeSet::new();
        items
            .iter()
            .filter_map(|v| cf_i64(v).and_then(|n| u32::try_from(n).ok().and_then(WindowId::new)))
            .filter(|id| seen.insert(*id))
            .collect()
    }
    pub fn space_window_ids(self, space: SpaceId, include_minimized: bool) -> Vec<WindowId> {
        self.spaces_window_ids(&[space], include_minimized)
    }
    fn spaces_window_ids(self, spaces: &[SpaceId], inc_min: bool) -> Vec<WindowId> {
        if spaces.is_empty() {
            return Vec::new();
        }
        let sids: Vec<_> = spaces.iter().map(|s| s.get().cast_signed()).collect();
        let opts = if inc_min { 0x7 } else { 0x2 };
        filter_space_window_ids(self.listed_rows(0, &sids, opts, 0), inc_min)
    }
    fn query_iter(self, ws: CfRef, count: c_int) -> Option<CFRetained<CFType>> {
        // SAFETY: live window array; query and iterator are +1 owned CF objects.
        unsafe {
            let q = owned(SLSWindowQueryWindows(self.cid, ws, count))?;
            owned(SLSWindowQueryResultCopyWindows(as_ref(&*q)))
        }
    }
    fn listed_rows(self, owner: c_int, spaces: &[i64], opts: u32, mut set: u64) -> Vec<WindowRow> {
        let (c, sp, mut clr) = (self.cid, num_array(spaces.iter().copied()), 0u64);
        let (o, s) = (owner.cast_unsigned(), as_ref(&*sp));
        // SAFETY: live array and local tag pointers; Copy call returns +1 CFArray.
        let ws = unsafe {
            owned(SLSCopyWindowsWithOptionsAndTags(
                c,
                o,
                s,
                opts,
                &raw mut set,
                &raw mut clr,
            ))
        };
        let Some(ws) = ws else { return Vec::new() };
        let n = ws
            .downcast_ref::<CFArray>()
            .and_then(|a| c_int::try_from(a.count()).ok())
            .unwrap_or(0);
        self.rows_from_array(as_ref(&*ws), n)
    }
    fn rows_from_array(self, ws: CfRef, count: c_int) -> Vec<WindowRow> {
        let Some(iter) = (count > 0).then(|| self.query_iter(ws, count)).flatten() else {
            return Vec::new();
        };
        let (it, mut rows) = (as_ref(&*iter), Vec::new());
        // SAFETY: live iterator for the loop.
        unsafe {
            while SLSWindowIteratorAdvance(it) != 0 {
                rows.push(read_row(self.cid, it));
            }
        }
        rows
    }
    pub fn point_hits_dock(self, pt: Point, dock: Pid) -> bool {
        let (c, mut p, mut wp) = (self.cid, CGPoint::new(pt.x, pt.y), CGPoint::new(0.0, 0.0));
        let (mut w, mut o, mut pid, mut l) = (0u32, 0i32, 0 as libc::pid_t, 0i32);
        // SAFETY: all out-pointers point at locals.
        unsafe {
            SLSFindWindowAndOwner(c, 0, 1, 0, &raw mut p, &raw mut wp, &raw mut w, &raw mut o)
                == SUCCESS
                && o != 0
                && w != 0
                && SLSConnectionGetPID(o, &raw mut pid) == SUCCESS
                && pid == dock.get()
                && SLSGetWindowLevel(c, w, &raw mut l) == SUCCESS
                && l == 20
        }
    }
    /// Reads only the window bounds via `SLSGetWindowBounds`, avoiding full
    /// `SLSWindowQueryWindows` iterator setup.
    #[must_use]
    pub fn window_frame(self, window: WindowId) -> Option<Rect> {
        let mut f = CGRect::default();
        // SAFETY: `f` is a live local out-pointer for `SLSGetWindowBounds`.
        let ok = unsafe { SLSGetWindowBounds(self.cid, window.get(), &raw mut f) } == SUCCESS;
        ok.then(|| Rect::new(f.origin.x, f.origin.y, f.size.width, f.size.height))
    }
    /// Reads the SkyLight window alpha (`0.0..=1.0`) via `SLSGetWindowAlpha`.
    #[must_use]
    pub fn window_alpha(self, window: WindowId) -> Option<f64> {
        let mut alpha = 0.0f32;
        // SAFETY: `alpha` is a live local out-pointer for `SLSGetWindowAlpha`.
        let ok = unsafe { SLSGetWindowAlpha(self.cid, window.get(), &raw mut alpha) } == SUCCESS;
        (ok && alpha.is_finite()).then(|| f64::from(alpha))
    }
    pub fn window_info(self, window: WindowId) -> Option<WindowInfo> {
        let arr = num_array([i64::from(window.get())]);
        let iter = self.query_iter(as_ref(&*arr), 1)?;
        let it = as_ref(&*iter);
        // SAFETY: live iterator for the single requested window.
        let ok = unsafe { SLSWindowIteratorGetCount(it) > 0 && SLSWindowIteratorAdvance(it) != 0 };
        if !ok {
            return None;
        }
        // SAFETY: iterator has advanced to a valid row.
        Some(unsafe { self.read_window_info(it, window) })
    }
    /// Queries metadata for a batch of windows using a single
    /// `SLSWindowQueryWindows` iterator per chunk.
    #[must_use]
    pub fn window_infos(self, windows: &[WindowId]) -> Vec<WindowInfo> {
        if windows.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(windows.len());
        for chunk in windows.chunks(MAX_NOTIFY_WINDOWS) {
            let arr = num_array(chunk.iter().map(|w| i64::from(w.get())));
            let n = c_int::try_from(chunk.len()).unwrap_or(c_int::MAX);
            let Some(iter) = self.query_iter(as_ref(&*arr), n) else {
                continue;
            };
            let it = as_ref(&*iter);
            // SAFETY: live iterator for the chunk loop.
            unsafe {
                while SLSWindowIteratorAdvance(it) != 0 {
                    let Some(window) = WindowId::new(SLSWindowIteratorGetWindowID(it)) else {
                        continue;
                    };
                    out.push(self.read_window_info(it, window));
                }
            }
        }
        out
    }
    unsafe fn read_window_info(self, it: CfRef, window: WindowId) -> WindowInfo {
        // SAFETY: caller guarantees `it` is a live advanced iterator.
        let (parent, tags, attrs, level, raw_pid, f) = unsafe {
            (
                WindowId::new(SLSWindowIteratorGetParentID(it)),
                SLSWindowIteratorGetTags(it),
                SLSWindowIteratorGetAttributes(it),
                SLSWindowIteratorGetLevel(it),
                SLSWindowIteratorGetPID(it),
                SLSWindowIteratorGetBounds(it),
            )
        };
        let is_ordered_in = if attrs == 0 {
            let mut ord = 0u8;
            // SAFETY: local out-pointer; only queried when attributes == 0 (macOS 26.3 fallback).
            unsafe {
                SLSWindowIsOrderedIn(self.cid, window.get(), &raw mut ord) == SUCCESS && ord != 0
            }
        } else {
            attrs & 0x2 != 0
        };
        let frame = Rect::new(f.origin.x, f.origin.y, f.size.width, f.size.height);
        WindowInfo {
            id: window,
            pid: Pid::new(raw_pid).or_else(|| self.window_pid(window)),
            frame,
            level,
            parent,
            tags,
            attributes: attrs,
            is_ordered_in,
            is_document: is_doc(parent, tags),
            is_visible: is_visible(attrs, tags, is_ordered_in),
            is_minimized: is_minimized(attrs, tags, is_ordered_in),
        }
    }
    pub fn window_corner_radius(self, window: WindowId) -> Result<i32, Unavailable> {
        let radii = symbols::corner_radii()?;
        let arr = num_array([i64::from(window.get())]);
        let Some(iter) = self.query_iter(as_ref(&*arr), 1) else {
            return Ok(0);
        };
        let it = as_ref(&*iter);
        // SAFETY: live iterator; corner_radii returns +1 CFArray of CFNumbers.
        let r = unsafe {
            (SLSWindowIteratorAdvance(it) != 0)
                .then(|| owned(radii(it)).map(|a| arr_items(&a)))
                .flatten()
        };
        Ok(r.and_then(|a| a.first().and_then(|v| cf_i64(v)))
            .map_or(0, |v| v as i32))
    }
    pub fn all_window_ids(self) -> Vec<WindowId> {
        let ids = self.all_space_ids();
        self.spaces_window_ids(&ids, true)
    }
    pub fn watch_windows(self, windows: &[WindowId]) {
        if windows.is_empty() {
            // SAFETY: NULL pointer with count 0 clears watched window notifications.
            unsafe { SLSRequestNotificationsForWindows(self.cid, std::ptr::null(), 0) };
            return;
        }
        let sorted_unique = windows
            .iter()
            .zip(windows.iter().skip(1))
            .all(|(a, b)| a.get() < b.get());
        let ids: Vec<u32> = if sorted_unique {
            windows
                .iter()
                .take(MAX_NOTIFY_WINDOWS)
                .map(|w| w.get())
                .collect()
        } else {
            let mut seen = BTreeSet::new();
            windows
                .iter()
                .map(|w| w.get())
                .filter(|&id| seen.insert(id))
                .take(MAX_NOTIFY_WINDOWS)
                .collect()
        };
        let capped = cap_notify_windows(&ids);
        let n = c_int::try_from(capped.len()).unwrap_or(c_int::MAX);
        // SAFETY: `capped` holds `n <= MAX_NOTIFY_WINDOWS` unique window IDs for the call.
        unsafe { SLSRequestNotificationsForWindows(self.cid, capped.as_ptr(), n) };
    }
    /// Single-Space fast path: uses `SLSGetWindowList` (no `SLSCATransaction` sync) when the
    /// frontmost app has zero or one visible document window, falling back to z-ordered
    /// `SLSCopyWindowsWithOptionsAndTags` only on ties.
    #[must_use]
    pub fn focused_window_single_space(self, space: SpaceId) -> Option<WindowId> {
        let owner = self.front_connection()?;
        let mut buf = [0u32; 64];
        let mut count: c_int = 0;
        let cap = c_int::try_from(buf.len()).unwrap_or(64);
        // SAFETY: `buf` holds `cap` writable `u32` elements and `count` is a local out-pointer.
        let rc =
            unsafe { SLSGetWindowList(self.cid, owner, cap, buf.as_mut_ptr(), &raw mut count) };
        if rc == SUCCESS
            && let Ok(n) = usize::try_from(count)
            && n < buf.len()
        {
            let arr = num_array(buf.get(..n).unwrap_or(&[]).iter().map(|&id| i64::from(id)));
            match pick_unique_focused_window(self.rows_from_array(as_ref(&*arr), count)) {
                UniqueFocus::None => return None,
                UniqueFocus::Unique(wid) => return Some(wid),
                UniqueFocus::Ambiguous => {}
            }
        }
        pick_focused_window(self.listed_rows(owner, &[space.get().cast_signed()], 0x2, 0))
    }
    /// Returns the frontmost visible document window of the active app across `spaces`.
    #[must_use]
    pub fn focused_window_in_spaces(self, spaces: &[SpaceId]) -> Option<WindowId> {
        if spaces.is_empty() {
            return None;
        }
        let owner = self.front_connection()?;
        let sp: Vec<i64> = spaces.iter().map(|s| s.get().cast_signed()).collect();
        pick_focused_window(self.listed_rows(owner, &sp, 0x2, 0))
    }
    /// Returns the frontmost visible document window of the active app on the current spaces.
    #[must_use]
    pub fn focused_window(self) -> Option<WindowId> {
        let spaces = self.current_space_ids();
        self.focused_window_in_spaces(&spaces)
    }
    pub(crate) fn front_connection(self) -> Option<c_int> {
        let (mut psn, mut front) = (ffi::ProcessSerialNumber::default(), 0 as c_int);
        // SAFETY: local out-pointers.
        let ok = unsafe {
            _SLPSGetFrontProcess(&raw mut psn) == 0
                && SLSGetConnectionIDForPSN(self.cid, &raw mut psn, &raw mut front) == SUCCESS
        };
        (ok && front != 0).then_some(front)
    }
    pub(crate) fn connection_pid(conn: c_int) -> Option<Pid> {
        let mut pid: libc::pid_t = 0;
        if conn != 0 {
            // SAFETY: local out-pointer.
            unsafe { SLSConnectionGetPID(conn, &raw mut pid) };
        }
        Pid::new(pid)
    }
    /// Returns the owning PID of `window` via `SLSGetWindowOwner` and `SLSConnectionGetPID`.
    #[must_use]
    pub fn window_pid(self, window: WindowId) -> Option<Pid> {
        let mut owner: c_int = 0;
        // SAFETY: local out-pointer.
        let ok = unsafe { SLSGetWindowOwner(self.cid, window.get(), &raw mut owner) } == SUCCESS;
        ok.then(|| Self::connection_pid(owner)).flatten()
    }
}

fn window_tags_raw(cid: c_int, window: WindowId) -> Option<u64> {
    let mut tags = [0u64; 2];
    // SAFETY: `tags` holds 128 writable bits; `maxTagSize = 64` requests the first 64-bit tag word.
    let ok = unsafe { SLSGetWindowTags(cid, window.get(), tags.as_mut_ptr(), 64) } == SUCCESS;
    ok.then_some(tags[0])
}

unsafe fn read_row(cid: c_int, it: CfRef) -> WindowRow {
    // SAFETY: caller guarantees `it` is a live, advanced window iterator and `cid` is valid.
    unsafe {
        let id = WindowId::new(SLSWindowIteratorGetWindowID(it));
        let parent = WindowId::new(SLSWindowIteratorGetParentID(it));
        let tags = SLSWindowIteratorGetTags(it);
        let attributes = SLSWindowIteratorGetAttributes(it);
        let level = SLSWindowIteratorGetLevel(it);
        let mut ordered_in = false;
        if attributes == 0
            && parent.is_none()
            && [0, 3, 8].contains(&level)
            && has_doc(tags)
            && let Some(wid) = id
        {
            let mut ord = 0u8;
            if SLSWindowIsOrderedIn(cid, wid.get(), &raw mut ord) == SUCCESS && ord != 0 {
                ordered_in = true;
            }
        }
        let is_sticky = is_sticky_window(tags, 0);
        WindowRow {
            id,
            parent,
            tags,
            attributes,
            level,
            ordered_in,
            is_sticky,
        }
    }
}
fn uuid_of(display: u32) -> Option<String> {
    // SAFETY: Create call returning +1 CFUUID.
    let u = unsafe { owned(CGDisplayCreateUUIDFromDisplayID(display)) }?;
    CFUUID::new_string(None, Some(u.downcast_ref::<CFUUID>()?)).map(|s| s.to_string())
}
pub(crate) fn display_of_uuid(uuid: &str) -> Option<DisplayId> {
    let u = CFUUID::from_string(None, Some(&CFString::from_str(uuid)))?;
    // SAFETY: live CFUUID.
    DisplayId::new(unsafe { CGDisplayGetDisplayIDFromUUID(as_ref(&*u)) })
}
