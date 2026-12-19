#![allow(non_snake_case, reason = "the names are SkyLight's")]
use objc2_core_foundation::{CGPoint, CGRect};
use std::ffi::{c_int as I, c_void as V};

pub type CgError = i32;
pub const SUCCESS: CgError = 0;
pub type CfRef = *const V;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessSerialNumber {
    pub high: u32,
    pub low: u32,
}
pub type NotifyProc = unsafe extern "C" fn(u32, *mut V, usize, *mut V);

// SAFETY: SkyLight symbols linked by build.rs; signatures match macOS SkyLight private API.
#[link(name = "SkyLight", kind = "framework")]
unsafe extern "C" {
    pub fn SLSMainConnectionID() -> I;
    pub fn SLSNewConnection(attr: I, cid: *mut I) -> CgError;
    pub fn SLSReleaseConnection(cid: I) -> CgError;
    pub fn SLSCopyManagedDisplaySpaces(c: I) -> CfRef;
    pub fn SLSManagedDisplayGetCurrentSpace(c: I, u: CfRef) -> u64;
    pub fn SLSSpaceGetType(c: I, s: u64) -> I;
    pub fn SLSCopySpacesForWindows(c: I, sel: I, w: CfRef) -> CfRef;
    pub fn SLSCopyWindowsWithOptionsAndTags(
        c: I,
        o: u32,
        sp: CfRef,
        opt: u32,
        s: *mut u64,
        cl: *mut u64,
    ) -> CfRef;
    pub fn SLSWindowQueryWindows(c: I, w: CfRef, n: I) -> CfRef;
    pub fn SLSGetWindowList(
        c: I,
        target: I,
        max_count: I,
        list: *mut u32,
        out_count: *mut I,
    ) -> CgError;
    pub fn SLSWindowQueryResultCopyWindows(q: CfRef) -> CfRef;
    pub fn SLSWindowIteratorGetCount(it: CfRef) -> I;
    pub fn SLSWindowIteratorAdvance(it: CfRef) -> u8;
    pub fn SLSWindowIteratorGetParentID(it: CfRef) -> u32;
    pub fn SLSWindowIteratorGetWindowID(it: CfRef) -> u32;
    pub fn SLSWindowIteratorGetPID(it: CfRef) -> libc::pid_t;
    pub fn SLSWindowIteratorGetBounds(it: CfRef) -> CGRect;
    pub fn SLSWindowIteratorGetTags(it: CfRef) -> u64;
    pub fn SLSWindowIteratorGetAttributes(it: CfRef) -> u64;
    pub fn SLSWindowIteratorGetLevel(it: CfRef) -> I;
    pub fn SLSGetWindowOwner(c: I, w: u32, out: *mut I) -> CgError;
    pub fn SLSConnectionGetPID(c: I, pid: *mut libc::pid_t) -> CgError;
    pub fn SLSGetConnectionIDForPSN(c: I, p: *mut ProcessSerialNumber, o: *mut I) -> CgError;
    pub fn _SLPSGetFrontProcess(psn: *mut ProcessSerialNumber) -> i32;
    pub fn SLSFindWindowAndOwner(
        c: I,
        a: I,
        b: I,
        d: I,
        p: *mut CGPoint,
        wp: *mut CGPoint,
        w: *mut u32,
        o: *mut I,
    ) -> CgError;
    pub fn SLSGetWindowLevel(c: I, w: u32, lvl: *mut i32) -> CgError;
    pub fn SLSRegisterNotifyProc(h: NotifyProc, k: u32, ctx: *mut V) -> CgError;
    pub fn SLSRemoveNotifyProc(h: NotifyProc, k: u32, ctx: *mut V) -> CgError;
    pub fn SLSRequestNotificationsForWindows(c: I, w: *const u32, n: I) -> CgError;
    pub fn SLSGetWindowBounds(c: I, w: u32, r: *mut CGRect) -> CgError;
    pub fn SLSGetWindowAlpha(c: I, w: u32, alpha: *mut f32) -> CgError;
    pub fn SLSWindowIsOrderedIn(c: I, w: u32, o: *mut u8) -> CgError;
    pub fn SLSGetWindowTags(c: I, w: u32, t: *mut u64, n: I) -> CgError;
    pub fn SLSTransactionCreate(c: I) -> CfRef;
    pub fn SLSTransactionMoveWindowWithGroup(tx: CfRef, w: u32, pt: CGPoint) -> CgError;
    pub fn SLSTransactionCommit(tx: CfRef, sync: I) -> CgError;
}

// SAFETY: ColorSyncDevice.h display UUID calls.
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    pub fn CGDisplayCreateUUIDFromDisplayID(display: u32) -> CfRef;
    pub fn CGDisplayGetDisplayIDFromUUID(uuid: CfRef) -> u32;
}
