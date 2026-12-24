#import <ApplicationServices/ApplicationServices.h>
#import <CoreFoundation/CoreFoundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#import <dispatch/dispatch.h>
#import <dlfcn.h>
#import <fcntl.h>
#import <os/lock.h>
#import <pthread.h>
#import <stdatomic.h>
#import <stdbool.h>
#import <stdint.h>
#import <stdlib.h>
#import <string.h>
#import <unistd.h>

extern void gary_wm_mac_wake_main_runloop(void);

typedef struct {
    uint32_t high;
    uint32_t low;
} GaryPsn;

typedef void (*SlsNotifyProc)(uint32_t kind, void *data, size_t len, void *ctx);

typedef int32_t (*FnSLSMainConnectionID)(void);
typedef int32_t (*FnSLSNewConnection)(int32_t attr, int32_t *cid);
typedef int32_t (*FnSLSReleaseConnection)(int32_t cid);
typedef CFArrayRef (*FnSLSCopyManagedDisplaySpaces)(int32_t cid);
typedef uint64_t (*FnSLSManagedDisplayGetCurrentSpace)(int32_t cid, CFStringRef uuid);
typedef int32_t (*FnSLSSpaceGetType)(int32_t cid, uint64_t space_id);
typedef CFArrayRef (*FnSLSCopySpacesForWindows)(int32_t cid, int32_t sel, CFArrayRef windows);
typedef CFArrayRef (*FnSLSCopyWindowsWithOptionsAndTags)(int32_t cid, uint32_t owner, CFArrayRef spaces, uint32_t opts, uint64_t *set_tags, uint64_t *clear_tags);
typedef CFTypeRef (*FnSLSWindowQueryWindows)(int32_t cid, CFArrayRef windows, int32_t count);
typedef int32_t (*FnSLSGetWindowList)(int32_t cid, int32_t target, int32_t max_count, uint32_t *list, int32_t *out_count);
typedef CFTypeRef (*FnSLSWindowQueryResultCopyWindows)(CFTypeRef query);
typedef int32_t (*FnSLSWindowIteratorGetCount)(CFTypeRef it);
typedef uint8_t (*FnSLSWindowIteratorAdvance)(CFTypeRef it);
typedef uint32_t (*FnSLSWindowIteratorGetParentID)(CFTypeRef it);
typedef uint32_t (*FnSLSWindowIteratorGetWindowID)(CFTypeRef it);
typedef pid_t (*FnSLSWindowIteratorGetPID)(CFTypeRef it);
typedef CGRect (*FnSLSWindowIteratorGetBounds)(CFTypeRef it);
typedef uint64_t (*FnSLSWindowIteratorGetTags)(CFTypeRef it);
typedef uint64_t (*FnSLSWindowIteratorGetAttributes)(CFTypeRef it);
typedef int32_t (*FnSLSWindowIteratorGetLevel)(CFTypeRef it);
typedef CFArrayRef (*FnSLSWindowIteratorGetCornerRadii)(CFTypeRef it);
typedef int32_t (*FnSLSGetWindowOwner)(int32_t cid, uint32_t wid, int32_t *out_conn);
typedef int32_t (*FnSLSConnectionGetPID)(int32_t conn, pid_t *out_pid);
typedef int32_t (*FnSLSGetConnectionIDForPSN)(int32_t cid, GaryPsn *psn, int32_t *out_conn);
typedef int32_t (*FnSLPSGetFrontProcess)(GaryPsn *psn);
typedef int32_t (*FnSLSFindWindowAndOwner)(int32_t cid, int32_t a, int32_t b, int32_t d, CGPoint *p, CGPoint *wp, uint32_t *w, int32_t *o);
typedef int32_t (*FnSLSGetWindowLevel)(int32_t cid, uint32_t wid, int32_t *out_level);
typedef int32_t (*FnSLSRegisterNotifyProc)(SlsNotifyProc proc, uint32_t kind, void *ctx);
typedef int32_t (*FnSLSRemoveNotifyProc)(SlsNotifyProc proc, uint32_t kind, void *ctx);
typedef int32_t (*FnSLSRequestNotificationsForWindows)(int32_t cid, const uint32_t *wids, int32_t count);
typedef int32_t (*FnSLSGetWindowBounds)(int32_t cid, uint32_t wid, CGRect *out_rect);
typedef int32_t (*FnSLSGetWindowAlpha)(int32_t cid, uint32_t wid, float *out_alpha);
typedef int32_t (*FnSLSWindowIsOrderedIn)(int32_t cid, uint32_t wid, uint8_t *out_ordered);
typedef int32_t (*FnSLSGetWindowTags)(int32_t cid, uint32_t wid, uint64_t *out_tags, int32_t max_tag_size);
typedef CFTypeRef (*FnSLSTransactionCreate)(int32_t cid);
typedef int32_t (*FnSLSTransactionMoveWindowWithGroup)(CFTypeRef tx, uint32_t wid, CGPoint pt);
typedef int32_t (*FnSLSTransactionCommit)(CFTypeRef tx, int32_t sync);
typedef CFArrayRef (*FnSLSManagedDisplaysCopyRoleWindows)(int32_t cid, CFArrayRef display_uuids, int32_t role);
typedef int32_t (*FnGetProcessForPID)(pid_t pid, GaryPsn *psn);
typedef int32_t (*FnSLPSSetFrontProcessWithOptions)(GaryPsn *psn, uint32_t wid, uint32_t mode);
typedef int32_t (*FnSLPSPostEventRecordTo)(GaryPsn *psn, uint8_t *record);
typedef int32_t (*FnSLPSGetKeyFocusProcess)(GaryPsn *psn, uint8_t *flags);

typedef struct {
    FnSLSMainConnectionID main_connection_id;
    FnSLSNewConnection new_connection;
    FnSLSReleaseConnection release_connection;
    FnSLSCopyManagedDisplaySpaces copy_managed_display_spaces;
    FnSLSManagedDisplayGetCurrentSpace managed_display_get_current_space;
    FnSLSSpaceGetType space_get_type;
    FnSLSCopySpacesForWindows copy_spaces_for_windows;
    FnSLSCopyWindowsWithOptionsAndTags copy_windows_with_options_and_tags;
    FnSLSWindowQueryWindows window_query_windows;
    FnSLSGetWindowList get_window_list;
    FnSLSWindowQueryResultCopyWindows window_query_result_copy_windows;
    FnSLSWindowIteratorGetCount iter_get_count;
    FnSLSWindowIteratorAdvance iter_advance;
    FnSLSWindowIteratorGetParentID iter_get_parent_id;
    FnSLSWindowIteratorGetWindowID iter_get_window_id;
    FnSLSWindowIteratorGetPID iter_get_pid;
    FnSLSWindowIteratorGetBounds iter_get_bounds;
    FnSLSWindowIteratorGetTags iter_get_tags;
    FnSLSWindowIteratorGetAttributes iter_get_attributes;
    FnSLSWindowIteratorGetLevel iter_get_level;
    FnSLSWindowIteratorGetCornerRadii iter_get_corner_radii;
    FnSLSGetWindowOwner get_window_owner;
    FnSLSConnectionGetPID connection_get_pid;
    FnSLSGetConnectionIDForPSN get_connection_id_for_psn;
    FnSLPSGetFrontProcess slps_get_front_process;
    FnSLSFindWindowAndOwner find_window_and_owner;
    FnSLSGetWindowLevel get_window_level;
    FnSLSRegisterNotifyProc register_notify_proc;
    FnSLSRemoveNotifyProc remove_notify_proc;
    FnSLSRequestNotificationsForWindows request_notifications_for_windows;
    FnSLSGetWindowBounds get_window_bounds;
    FnSLSGetWindowAlpha get_window_alpha;
    FnSLSWindowIsOrderedIn window_is_ordered_in;
    FnSLSGetWindowTags get_window_tags;
    FnSLSTransactionCreate transaction_create;
    FnSLSTransactionMoveWindowWithGroup transaction_move_window_with_group;
    FnSLSTransactionCommit transaction_commit;
    FnSLSManagedDisplaysCopyRoleWindows managed_displays_copy_role_windows;
    FnGetProcessForPID get_process_for_pid;
    FnSLPSSetFrontProcessWithOptions slps_set_front_process_with_options;
    FnSLPSPostEventRecordTo slps_post_event_record_to;
    FnSLPSGetKeyFocusProcess slps_get_key_focus_process;
} SpiTable;

static SpiTable g_spi;

static void *sym_skylight_or_default(void *handle, const char *name) {
    void *p = handle != NULL ? dlsym(handle, name) : NULL;
    if (p == NULL) {
        p = dlsym(RTLD_DEFAULT, name);
    }
    return p;
}

static const SpiTable *spi_table(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        void *h = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/Versions/A/SkyLight", RTLD_LAZY | RTLD_NOLOAD);
        g_spi.main_connection_id = (FnSLSMainConnectionID)sym_skylight_or_default(h, "SLSMainConnectionID");
        g_spi.new_connection = (FnSLSNewConnection)sym_skylight_or_default(h, "SLSNewConnection");
        g_spi.release_connection = (FnSLSReleaseConnection)sym_skylight_or_default(h, "SLSReleaseConnection");
        g_spi.copy_managed_display_spaces = (FnSLSCopyManagedDisplaySpaces)sym_skylight_or_default(h, "SLSCopyManagedDisplaySpaces");
        g_spi.managed_display_get_current_space = (FnSLSManagedDisplayGetCurrentSpace)sym_skylight_or_default(h, "SLSManagedDisplayGetCurrentSpace");
        g_spi.space_get_type = (FnSLSSpaceGetType)sym_skylight_or_default(h, "SLSSpaceGetType");
        g_spi.copy_spaces_for_windows = (FnSLSCopySpacesForWindows)sym_skylight_or_default(h, "SLSCopySpacesForWindows");
        g_spi.copy_windows_with_options_and_tags = (FnSLSCopyWindowsWithOptionsAndTags)sym_skylight_or_default(h, "SLSCopyWindowsWithOptionsAndTags");
        g_spi.window_query_windows = (FnSLSWindowQueryWindows)sym_skylight_or_default(h, "SLSWindowQueryWindows");
        g_spi.get_window_list = (FnSLSGetWindowList)sym_skylight_or_default(h, "SLSGetWindowList");
        g_spi.window_query_result_copy_windows = (FnSLSWindowQueryResultCopyWindows)sym_skylight_or_default(h, "SLSWindowQueryResultCopyWindows");
        g_spi.iter_get_count = (FnSLSWindowIteratorGetCount)sym_skylight_or_default(h, "SLSWindowIteratorGetCount");
        g_spi.iter_advance = (FnSLSWindowIteratorAdvance)sym_skylight_or_default(h, "SLSWindowIteratorAdvance");
        g_spi.iter_get_parent_id = (FnSLSWindowIteratorGetParentID)sym_skylight_or_default(h, "SLSWindowIteratorGetParentID");
        g_spi.iter_get_window_id = (FnSLSWindowIteratorGetWindowID)sym_skylight_or_default(h, "SLSWindowIteratorGetWindowID");
        g_spi.iter_get_pid = (FnSLSWindowIteratorGetPID)sym_skylight_or_default(h, "SLSWindowIteratorGetPID");
        g_spi.iter_get_bounds = (FnSLSWindowIteratorGetBounds)sym_skylight_or_default(h, "SLSWindowIteratorGetBounds");
        g_spi.iter_get_tags = (FnSLSWindowIteratorGetTags)sym_skylight_or_default(h, "SLSWindowIteratorGetTags");
        g_spi.iter_get_attributes = (FnSLSWindowIteratorGetAttributes)sym_skylight_or_default(h, "SLSWindowIteratorGetAttributes");
        g_spi.iter_get_level = (FnSLSWindowIteratorGetLevel)sym_skylight_or_default(h, "SLSWindowIteratorGetLevel");
        g_spi.iter_get_corner_radii = (FnSLSWindowIteratorGetCornerRadii)(h != NULL ? dlsym(h, "SLSWindowIteratorGetCornerRadii") : NULL);
        g_spi.get_window_owner = (FnSLSGetWindowOwner)sym_skylight_or_default(h, "SLSGetWindowOwner");
        g_spi.connection_get_pid = (FnSLSConnectionGetPID)sym_skylight_or_default(h, "SLSConnectionGetPID");
        g_spi.get_connection_id_for_psn = (FnSLSGetConnectionIDForPSN)sym_skylight_or_default(h, "SLSGetConnectionIDForPSN");
        g_spi.slps_get_front_process = (FnSLPSGetFrontProcess)sym_skylight_or_default(h, "_SLPSGetFrontProcess");
        g_spi.find_window_and_owner = (FnSLSFindWindowAndOwner)sym_skylight_or_default(h, "SLSFindWindowAndOwner");
        g_spi.get_window_level = (FnSLSGetWindowLevel)sym_skylight_or_default(h, "SLSGetWindowLevel");
        g_spi.register_notify_proc = (FnSLSRegisterNotifyProc)sym_skylight_or_default(h, "SLSRegisterNotifyProc");
        g_spi.remove_notify_proc = (FnSLSRemoveNotifyProc)sym_skylight_or_default(h, "SLSRemoveNotifyProc");
        g_spi.request_notifications_for_windows = (FnSLSRequestNotificationsForWindows)sym_skylight_or_default(h, "SLSRequestNotificationsForWindows");
        g_spi.get_window_bounds = (FnSLSGetWindowBounds)sym_skylight_or_default(h, "SLSGetWindowBounds");
        g_spi.get_window_alpha = (FnSLSGetWindowAlpha)sym_skylight_or_default(h, "SLSGetWindowAlpha");
        g_spi.window_is_ordered_in = (FnSLSWindowIsOrderedIn)sym_skylight_or_default(h, "SLSWindowIsOrderedIn");
        g_spi.get_window_tags = (FnSLSGetWindowTags)sym_skylight_or_default(h, "SLSGetWindowTags");
        g_spi.transaction_create = (FnSLSTransactionCreate)sym_skylight_or_default(h, "SLSTransactionCreate");
        g_spi.transaction_move_window_with_group = (FnSLSTransactionMoveWindowWithGroup)sym_skylight_or_default(h, "SLSTransactionMoveWindowWithGroup");
        g_spi.transaction_commit = (FnSLSTransactionCommit)sym_skylight_or_default(h, "SLSTransactionCommit");
        g_spi.managed_displays_copy_role_windows = (FnSLSManagedDisplaysCopyRoleWindows)sym_skylight_or_default(h, "SLSManagedDisplaysCopyRoleWindows");
        g_spi.get_process_for_pid = (FnGetProcessForPID)dlsym(RTLD_DEFAULT, "GetProcessForPID");
        g_spi.slps_set_front_process_with_options = (FnSLPSSetFrontProcessWithOptions)sym_skylight_or_default(h, "_SLPSSetFrontProcessWithOptions");
        g_spi.slps_post_event_record_to = (FnSLPSPostEventRecordTo)sym_skylight_or_default(h, "SLPSPostEventRecordTo");
        void *kf = sym_skylight_or_default(h, "_SLPSGetKeyFocusProcess");
        if (kf == NULL) {
            kf = sym_skylight_or_default(h, "SLPSGetKeyFocusProcess");
        }
        g_spi.slps_get_key_focus_process = (FnSLPSGetKeyFocusProcess)kf;
    });
    return &g_spi;
}

uint32_t gary_wm_mac_spi_probe_symbols(void) {
    const SpiTable *t = spi_table();
    uint32_t mask = 0u;
    if (t->slps_set_front_process_with_options != NULL) mask |= 1u << 0;
    if (t->slps_post_event_record_to != NULL) mask |= 1u << 1;
    if (t->slps_get_key_focus_process != NULL) mask |= 1u << 2;
    if (t->get_process_for_pid != NULL) mask |= 1u << 3;
    if (t->copy_managed_display_spaces != NULL) mask |= 1u << 4;
    if (t->managed_displays_copy_role_windows != NULL) mask |= 1u << 5;
    return mask;
}

int32_t gary_wm_mac_spi_main_connection(void) {
    static dispatch_once_t once;
    static int32_t main_cid = 0;
    dispatch_once(&once, ^{
        const SpiTable *t = spi_table();
        if (t->main_connection_id != NULL) {
            main_cid = t->main_connection_id();
        }
    });
    return main_cid;
}

typedef struct {
    int32_t cid;
    bool owned;
} ThreadConn;

static pthread_key_t g_query_conn_key;

static void destroy_thread_conn(void *ptr) {
    ThreadConn *tc = (ThreadConn *)ptr;
    if (tc == NULL) return;
    if (tc->owned) {
        const SpiTable *t = spi_table();
        if (t->release_connection != NULL) {
            (void)t->release_connection(tc->cid);
        }
    }
    free(tc);
}

static void init_query_conn_key(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        (void)pthread_key_create(&g_query_conn_key, destroy_thread_conn);
    });
}

int32_t gary_wm_mac_spi_query_connection(void) {
    init_query_conn_key();
    ThreadConn *tc = (ThreadConn *)pthread_getspecific(g_query_conn_key);
    if (tc != NULL) {
        return tc->cid;
    }
    int32_t main_cid = gary_wm_mac_spi_main_connection();
    const SpiTable *t = spi_table();
    int32_t cid = 0;
    bool owned = false;
    if (t->new_connection != NULL && t->new_connection(0, &cid) == 0 && cid != 0 && cid != main_cid) {
        owned = true;
    } else {
        cid = main_cid;
    }
    tc = (ThreadConn *)calloc(1u, sizeof(ThreadConn));
    if (tc != NULL) {
        tc->cid = cid;
        tc->owned = owned;
        if (pthread_setspecific(g_query_conn_key, tc) != 0) {
            destroy_thread_conn(tc);
            return main_cid;
        }
    } else if (owned && t->release_connection != NULL) {
        (void)t->release_connection(cid);
        return main_cid;
    }
    return cid;
}

static bool cf_i64_val(CFTypeRef obj, int64_t *out) {
    if (obj == NULL) return false;
    if (CFGetTypeID(obj) == CFNumberGetTypeID()) {
        CFNumberRef n = (CFNumberRef)obj;
        if (CFNumberIsFloatType(n)) {
            double d = 0.0;
            if (CFNumberGetValue(n, kCFNumberDoubleType, &d)) {
                *out = (int64_t)d;
                return true;
            }
            return false;
        }
        return CFNumberGetValue(n, kCFNumberSInt64Type, out) != false;
    }
    if (CFGetTypeID(obj) == CFBooleanGetTypeID()) {
        *out = CFBooleanGetValue((CFBooleanRef)obj) ? 1 : 0;
        return true;
    }
    return false;
}

static CFArrayRef make_i64_cf_array(const int64_t *vals, size_t len) {
    CFMutableArrayRef arr = CFArrayCreateMutable(kCFAllocatorDefault, (CFIndex)len, &kCFTypeArrayCallBacks);
    if (arr == NULL) return NULL;
    for (size_t i = 0; i < len; i++) {
        CFNumberRef num = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt64Type, &vals[i]);
        if (num != NULL) {
            CFArrayAppendValue(arr, num);
            CFRelease(num);
        }
    }
    return arr;
}

uint8_t gary_wm_mac_spi_window_level(int32_t cid, uint32_t wid, int32_t *out_level) {
    const SpiTable *t = spi_table();
    if (t->get_window_level == NULL || out_level == NULL) return 0u;
    return t->get_window_level(cid, wid, out_level) == 0 ? 1u : 0u;
}

uint8_t gary_wm_mac_spi_window_tags(int32_t cid, uint32_t wid, uint64_t *out_tags) {
    const SpiTable *t = spi_table();
    if (t->get_window_tags == NULL || out_tags == NULL) return 0u;
    uint64_t tags[2] = { 0u, 0u };
    if (t->get_window_tags(cid, wid, tags, 64) != 0) return 0u;
    *out_tags = tags[0];
    return 1u;
}

uint8_t gary_wm_mac_spi_window_frame(int32_t cid, uint32_t wid, double *out_rect, uint64_t out_len) {
    const SpiTable *t = spi_table();
    if (t->get_window_bounds == NULL || out_rect == NULL || out_len < 4u) return 0u;
    CGRect r = CGRectZero;
    if (t->get_window_bounds(cid, wid, &r) != 0) return 0u;
    out_rect[0] = r.origin.x;
    out_rect[1] = r.origin.y;
    out_rect[2] = r.size.width;
    out_rect[3] = r.size.height;
    return 1u;
}

uint8_t gary_wm_mac_spi_window_alpha(int32_t cid, uint32_t wid, double *out_alpha) {
    const SpiTable *t = spi_table();
    if (t->get_window_alpha == NULL || out_alpha == NULL) return 0u;
    float a = 0.0f;
    if (t->get_window_alpha(cid, wid, &a) != 0) return 0u;
    if (!isfinite(a)) return 0u;
    *out_alpha = (double)a;
    return 1u;
}

uint8_t gary_wm_mac_spi_window_pid(int32_t cid, uint32_t wid, int32_t *out_pid) {
    const SpiTable *t = spi_table();
    if (t->get_window_owner == NULL || t->connection_get_pid == NULL || out_pid == NULL) return 0u;
    int32_t owner = 0;
    if (t->get_window_owner(cid, wid, &owner) != 0 || owner == 0) return 0u;
    pid_t pid = 0;
    if (t->connection_get_pid(owner, &pid) != 0 || pid <= 0) return 0u;
    *out_pid = (int32_t)pid;
    return 1u;
}

int32_t gary_wm_mac_spi_window_corner_radius(int32_t cid, uint32_t wid, int32_t *out_radius) {
    if (out_radius != NULL) *out_radius = 0;
    const SpiTable *t = spi_table();
    if (t->iter_get_corner_radii == NULL) return -1;
    if (t->window_query_windows == NULL || t->window_query_result_copy_windows == NULL || t->iter_advance == NULL) {
        return 0;
    }
    int64_t val = (int64_t)wid;
    CFArrayRef arr = make_i64_cf_array(&val, 1u);
    if (arr == NULL) return 0;
    CFTypeRef q = t->window_query_windows(cid, arr, 1);
    CFRelease(arr);
    if (q == NULL) return 0;
    CFTypeRef it = t->window_query_result_copy_windows(q);
    CFRelease(q);
    if (it == NULL) return 0;
    int32_t radius = 0;
    if (t->iter_advance(it) != 0u) {
        CFArrayRef radii = t->iter_get_corner_radii(it);
        if (radii != NULL) {
            if (CFGetTypeID(radii) == CFArrayGetTypeID() && CFArrayGetCount(radii) > 0) {
                int64_t r64 = 0;
                if (cf_i64_val(CFArrayGetValueAtIndex(radii, 0), &r64)) {
                    radius = (int32_t)r64;
                }
            }
            CFRelease(radii);
        }
    }
    CFRelease(it);
    if (out_radius != NULL) *out_radius = radius;
    return 0;
}

uint32_t gary_wm_mac_spi_window_spaces(int32_t cid, uint32_t wid, uint64_t *out_spaces, uint64_t out_cap) {
    const SpiTable *t = spi_table();
    if (t->copy_spaces_for_windows == NULL || out_spaces == NULL || out_cap == 0u) return 0u;
    int64_t val = (int64_t)wid;
    CFArrayRef arr = make_i64_cf_array(&val, 1u);
    if (arr == NULL) return 0u;
    CFArrayRef res = t->copy_spaces_for_windows(cid, 0x7, arr);
    CFRelease(arr);
    if (res == NULL) return 0u;
    uint32_t count = 0u;
    if (CFGetTypeID(res) == CFArrayGetTypeID()) {
        CFIndex n = CFArrayGetCount(res);
        for (CFIndex i = 0; i < n && (uint64_t)count < out_cap; i++) {
            int64_t s64 = 0;
            if (!cf_i64_val(CFArrayGetValueAtIndex(res, i), &s64) || s64 <= 0) continue;
            uint64_t sid = (uint64_t)s64;
            bool seen = false;
            for (uint32_t j = 0u; j < count; j++) {
                if (out_spaces[j] == sid) { seen = true; break; }
            }
            if (!seen) out_spaces[count++] = sid;
        }
    }
    CFRelease(res);
    return count;
}

uint32_t gary_wm_mac_spi_on_screen_window_ids(uint32_t *out_ids, uint64_t out_cap) {
    if (out_ids == NULL || out_cap == 0u) return 0u;
    CFArrayRef arr = CGWindowListCreate(kCGWindowListOptionOnScreenOnly, kCGNullWindowID);
    if (arr == NULL) return 0u;
    CFIndex n = CFArrayGetCount(arr);
    uint32_t count = 0u;
    for (CFIndex i = 0; i < n && (uint64_t)count < out_cap; i++) {
        uintptr_t raw = (uintptr_t)CFArrayGetValueAtIndex(arr, i);
        uint32_t wid = (uint32_t)raw;
        if (wid > 0u) out_ids[count++] = wid;
    }
    CFRelease(arr);
    return count;
}

uint32_t gary_wm_mac_spi_desktop_role_windows(
    int32_t cid,
    const uint8_t *uuid_ptr,
    uint64_t uuid_len,
    uint32_t *out_ids,
    uint64_t out_cap
) {
    const SpiTable *t = spi_table();
    if (t->managed_displays_copy_role_windows == NULL || out_ids == NULL || out_cap == 0u) return 0u;
    CFArrayRef uuids_arr = NULL;
    if (uuid_len > 0u && uuid_ptr != NULL) {
        CFStringRef s = CFStringCreateWithBytes(kCFAllocatorDefault, uuid_ptr, (CFIndex)uuid_len, kCFStringEncodingUTF8, false);
        if (s == NULL) return 0u;
        const void *items[1] = { s };
        uuids_arr = CFArrayCreate(kCFAllocatorDefault, items, 1, &kCFTypeArrayCallBacks);
        CFRelease(s);
        if (uuids_arr == NULL) return 0u;
    }
    CFArrayRef res = t->managed_displays_copy_role_windows(cid, uuids_arr, 1);
    if (uuids_arr != NULL) CFRelease(uuids_arr);
    if (res == NULL) return 0u;
    uint32_t count = 0u;
    if (CFGetTypeID(res) == CFArrayGetTypeID()) {
        CFIndex n = CFArrayGetCount(res);
        for (CFIndex i = 0; i < n && (uint64_t)count < out_cap; i++) {
            int64_t v = 0;
            if (!cf_i64_val(CFArrayGetValueAtIndex(res, i), &v) || v <= 0 || v > UINT32_MAX) continue;
            uint32_t wid = (uint32_t)v;
            bool seen = false;
            for (uint32_t j = 0u; j < count; j++) {
                if (out_ids[j] == wid) { seen = true; break; }
            }
            if (!seen) out_ids[count++] = wid;
        }
    }
    CFRelease(res);
    return count;
}

uint64_t gary_wm_mac_spi_current_space_for_uuid(int32_t cid, const uint8_t *uuid_ptr, uint64_t uuid_len) {
    const SpiTable *t = spi_table();
    if (t->managed_display_get_current_space == NULL || uuid_ptr == NULL || uuid_len == 0u) return 0u;
    CFStringRef s = CFStringCreateWithBytes(kCFAllocatorDefault, uuid_ptr, (CFIndex)uuid_len, kCFStringEncodingUTF8, false);
    if (s == NULL) return 0u;
    uint64_t sid = t->managed_display_get_current_space(cid, s);
    CFRelease(s);
    return sid;
}

typedef struct {
    char uuid[128];
    uint32_t display_id;
    uint64_t current_space;
    uint64_t space_ids[64];
    int32_t space_types[64];
    uint32_t space_count;
} CachedSpiDisplay;

typedef struct {
    CachedSpiDisplay displays[32];
    uint32_t count;
} SpiDisplaysSnap;

static uint32_t display_id_from_uuid_str(CFStringRef uuid_str) {
    CFUUIDRef u = CFUUIDCreateFromString(kCFAllocatorDefault, uuid_str);
    if (u == NULL) return 0u;
    uint32_t did = CGDisplayGetDisplayIDFromUUID(u);
    CFRelease(u);
    return did;
}

static bool uuid_str_from_display_id(uint32_t did, char *out_buf, size_t cap) {
    CFUUIDRef u = CGDisplayCreateUUIDFromDisplayID(did);
    if (u == NULL) return false;
    CFStringRef s = CFUUIDCreateString(kCFAllocatorDefault, u);
    CFRelease(u);
    if (s == NULL) return false;
    bool ok = CFStringGetCString(s, out_buf, (CFIndex)cap, kCFStringEncodingUTF8) != false;
    CFRelease(s);
    return ok;
}

uint64_t gary_wm_mac_spi_displays_snapshot(int32_t cid) {
    const SpiTable *t = spi_table();
    if (t->copy_managed_display_spaces == NULL) return 0u;
    CFArrayRef arr = t->copy_managed_display_spaces(cid);
    if (arr == NULL) return 0u;
    SpiDisplaysSnap *snap = (SpiDisplaysSnap *)calloc(1u, sizeof(SpiDisplaysSnap));
    if (snap == NULL) {
        CFRelease(arr);
        return 0u;
    }
    CFIndex n = CFArrayGetCount(arr);
    for (CFIndex i = 0; i < n && snap->count < 32u; i++) {
        CFTypeRef elem = CFArrayGetValueAtIndex(arr, i);
        if (elem == NULL || CFGetTypeID(elem) != CFDictionaryGetTypeID()) continue;
        CFDictionaryRef d = (CFDictionaryRef)elem;
        CachedSpiDisplay *row = &snap->displays[snap->count];
        CFTypeRef id_val = CFDictionaryGetValue(d, CFSTR("Display Identifier"));
        if (id_val != NULL && CFGetTypeID(id_val) == CFStringGetTypeID()) {
            CFStringRef id_str = (CFStringRef)id_val;
            if (CFStringCompare(id_str, CFSTR("Main"), 0) == kCFCompareEqualTo) {
                uint32_t m = CGMainDisplayID();
                if (uuid_str_from_display_id(m, row->uuid, sizeof(row->uuid))) {
                    row->display_id = m;
                } else {
                    strlcpy(row->uuid, "Main", sizeof(row->uuid));
                }
            } else {
                (void)CFStringGetCString(id_str, row->uuid, sizeof(row->uuid), kCFStringEncodingUTF8);
                row->display_id = display_id_from_uuid_str(id_str);
            }
            if (t->managed_display_get_current_space != NULL) {
                row->current_space = t->managed_display_get_current_space(cid, id_str);
            }
        }
        CFTypeRef spaces_val = CFDictionaryGetValue(d, CFSTR("Spaces"));
        if (spaces_val != NULL && CFGetTypeID(spaces_val) == CFArrayGetTypeID()) {
            CFArrayRef sarr = (CFArrayRef)spaces_val;
            CFIndex sn = CFArrayGetCount(sarr);
            for (CFIndex j = 0; j < sn && row->space_count < 64u; j++) {
                CFTypeRef se = CFArrayGetValueAtIndex(sarr, j);
                if (se == NULL || CFGetTypeID(se) != CFDictionaryGetTypeID()) continue;
                CFDictionaryRef sd = (CFDictionaryRef)se;
                int64_t sid64 = 0;
                uint64_t sid = 0u;
                if (cf_i64_val(CFDictionaryGetValue(sd, CFSTR("id64")), &sid64) && sid64 > 0) {
                    sid = (uint64_t)sid64;
                }
                int64_t stype64 = 0;
                int32_t stype = 0;
                if (cf_i64_val(CFDictionaryGetValue(sd, CFSTR("type")), &stype64)) {
                    stype = (int32_t)stype64;
                } else if (t->space_get_type != NULL) {
                    stype = t->space_get_type(cid, sid);
                }
                row->space_ids[row->space_count] = sid;
                row->space_types[row->space_count] = stype;
                row->space_count++;
            }
        }
        snap->count++;
    }
    CFRelease(arr);
    return (uint64_t)(uintptr_t)snap;
}

uint32_t gary_wm_mac_spi_displays_len(uint64_t handle) {
    if (handle == 0u) return 0u;
    return ((SpiDisplaysSnap *)(uintptr_t)handle)->count;
}

uint8_t gary_wm_mac_spi_displays_get(
    uint64_t handle,
    uint32_t index,
    uint8_t *uuid_buf,
    uint64_t uuid_cap,
    uint64_t *out_uuid_len,
    uint32_t *out_display_id,
    uint64_t *out_current_space,
    uint32_t *out_space_count
) {
    if (handle == 0u || out_uuid_len == NULL || out_display_id == NULL || out_current_space == NULL || out_space_count == NULL) {
        return 0u;
    }
    SpiDisplaysSnap *snap = (SpiDisplaysSnap *)(uintptr_t)handle;
    if (index >= snap->count) return 0u;
    const CachedSpiDisplay *d = &snap->displays[index];
    size_t ulen = strlen(d->uuid);
    if (uuid_buf != NULL && ulen <= uuid_cap) {
        memcpy(uuid_buf, d->uuid, ulen);
        *out_uuid_len = (uint64_t)ulen;
    } else {
        *out_uuid_len = 0u;
    }
    *out_display_id = d->display_id;
    *out_current_space = d->current_space;
    *out_space_count = d->space_count;
    return 1u;
}

uint8_t gary_wm_mac_spi_displays_get_space(
    uint64_t handle,
    uint32_t display_idx,
    uint32_t space_idx,
    uint64_t *out_space_id,
    int32_t *out_space_type
) {
    if (handle == 0u || out_space_id == NULL || out_space_type == NULL) return 0u;
    SpiDisplaysSnap *snap = (SpiDisplaysSnap *)(uintptr_t)handle;
    if (display_idx >= snap->count) return 0u;
    const CachedSpiDisplay *d = &snap->displays[display_idx];
    if (space_idx >= d->space_count) return 0u;
    *out_space_id = d->space_ids[space_idx];
    *out_space_type = d->space_types[space_idx];
    return 1u;
}

void gary_wm_mac_spi_displays_free(uint64_t handle) {
    if (handle == 0u) return;
    free((SpiDisplaysSnap *)(uintptr_t)handle);
}

static bool has_doc_tags(uint64_t tags) {
    return (tags & 1ULL) != 0ULL || ((tags & 2ULL) != 0ULL && (tags & (1ULL << 31)) != 0ULL);
}

static bool is_doc_tags(uint32_t parent, uint64_t tags) {
    return parent == 0u && has_doc_tags(tags) && (tags & (1ULL << 7)) == 0ULL && (tags & (1ULL << 18)) == 0ULL;
}

static bool is_visible_row(uint64_t attrs, uint64_t tags, bool ordered_in) {
    return ordered_in || (attrs & 0x2ULL) != 0ULL || (tags & 0x0400000000000000ULL) != 0ULL;
}

static bool is_minimized_row(uint64_t attrs, uint64_t tags, bool ordered_in) {
    return !ordered_in && (attrs == 0ULL || attrs == 1ULL) &&
           ((tags & 0x1000000000000000ULL) != 0ULL || (tags & 0x0300000000000000ULL) != 0ULL);
}

static bool spi_front_connection(int32_t cid, int32_t *out_conn) {
    const SpiTable *t = spi_table();
    if (t->slps_get_front_process == NULL || t->get_connection_id_for_psn == NULL) return false;
    GaryPsn psn = { 0u, 0u };
    int32_t conn = 0;
    if (t->slps_get_front_process(&psn) == 0 && t->get_connection_id_for_psn(cid, &psn, &conn) == 0 && conn != 0) {
        *out_conn = conn;
        return true;
    }
    return false;
}

typedef struct {
    uint32_t wid;
    uint32_t parent;
    uint64_t tags;
    uint64_t attrs;
    int32_t level;
    bool ordered_in;
} SpiIterRow;

static void spi_read_iter_row(int32_t cid, CFTypeRef it, SpiIterRow *out) {
    const SpiTable *t = spi_table();
    out->wid = t->iter_get_window_id(it);
    out->parent = t->iter_get_parent_id(it);
    out->tags = t->iter_get_tags(it);
    out->attrs = t->iter_get_attributes(it);
    out->level = t->iter_get_level(it);
    out->ordered_in = false;
    if (out->attrs == 0ULL && out->parent == 0u &&
        (out->level == 0 || out->level == 3 || out->level == 8) &&
        has_doc_tags(out->tags) && out->wid > 0u && t->window_is_ordered_in != NULL) {
        uint8_t ord = 0u;
        if (t->window_is_ordered_in(cid, out->wid, &ord) == 0 && ord != 0u) {
            out->ordered_in = true;
        }
    }
}

static bool spi_row_is_focusable(const SpiIterRow *r) {
    return r->wid > 0u && r->level == 0 && is_doc_tags(r->parent, r->tags) &&
           is_visible_row(r->attrs, r->tags, r->ordered_in);
}

static uint32_t pick_focused_from_iter(int32_t cid, CFTypeRef it) {
    const SpiTable *t = spi_table();
    while (t->iter_advance(it) != 0u) {
        SpiIterRow r;
        spi_read_iter_row(cid, it, &r);
        if (spi_row_is_focusable(&r)) {
            return r.wid;
        }
    }
    return 0u;
}

uint32_t gary_wm_mac_spi_focused_window_in_spaces(int32_t cid, const uint64_t *spaces, uint64_t spaces_len) {
    const SpiTable *t = spi_table();
    if (spaces == NULL || spaces_len == 0u ||
        t->copy_windows_with_options_and_tags == NULL ||
        t->window_query_windows == NULL ||
        t->window_query_result_copy_windows == NULL ||
        t->iter_advance == NULL) {
        return 0u;
    }
    int32_t owner = 0;
    if (!spi_front_connection(cid, &owner)) return 0u;
    int64_t sids[64];
    size_t n = spaces_len > 64u ? 64u : (size_t)spaces_len;
    for (size_t i = 0; i < n; i++) sids[i] = (int64_t)spaces[i];
    CFArrayRef sp = make_i64_cf_array(sids, n);
    if (sp == NULL) return 0u;
    uint64_t set_tags = 0u;
    uint64_t clr_tags = 0u;
    CFArrayRef ws = t->copy_windows_with_options_and_tags(cid, (uint32_t)owner, sp, 0x2u, &set_tags, &clr_tags);
    CFRelease(sp);
    if (ws == NULL) return 0u;
    CFIndex wcount = CFArrayGetCount(ws);
    uint32_t result = 0u;
    if (wcount > 0) {
        CFTypeRef q = t->window_query_windows(cid, ws, (int32_t)wcount);
        if (q != NULL) {
            CFTypeRef it = t->window_query_result_copy_windows(q);
            CFRelease(q);
            if (it != NULL) {
                result = pick_focused_from_iter(cid, it);
                CFRelease(it);
            }
        }
    }
    CFRelease(ws);
    return result;
}

uint32_t gary_wm_mac_spi_focused_window_single_space(int32_t cid, uint64_t space_id) {
    const SpiTable *t = spi_table();
    int32_t owner = 0;
    if (!spi_front_connection(cid, &owner)) return 0u;
    if (t->get_window_list != NULL && t->window_query_windows != NULL && t->window_query_result_copy_windows != NULL && t->iter_advance != NULL) {
        uint32_t buf[64];
        int32_t count = 0;
        if (t->get_window_list(cid, owner, 64, buf, &count) == 0 && count >= 0 && count < 64) {
            int64_t w64[64];
            for (int32_t i = 0; i < count; i++) w64[i] = (int64_t)buf[i];
            CFArrayRef arr = make_i64_cf_array(w64, (size_t)count);
            if (arr != NULL) {
                uint32_t found = 0u;
                bool ambiguous = false;
                if (count > 0) {
                    CFTypeRef q = t->window_query_windows(cid, arr, count);
                    if (q != NULL) {
                        CFTypeRef it = t->window_query_result_copy_windows(q);
                        CFRelease(q);
                        if (it != NULL) {
                            while (t->iter_advance(it) != 0u) {
                                SpiIterRow r;
                                spi_read_iter_row(cid, it, &r);
                                if (spi_row_is_focusable(&r)) {
                                    if (found == 0u) found = r.wid;
                                    else if (found != r.wid) { ambiguous = true; break; }
                                }
                            }
                            CFRelease(it);
                        }
                    }
                }
                CFRelease(arr);
                if (!ambiguous) return found;
            }
        }
    }
    return gary_wm_mac_spi_focused_window_in_spaces(cid, &space_id, 1u);
}

uint32_t gary_wm_mac_spi_space_window_ids(
    int32_t cid,
    const uint64_t *spaces,
    uint64_t spaces_len,
    uint8_t include_minimized,
    uint32_t *out_ids,
    uint64_t out_cap
) {
    const SpiTable *t = spi_table();
    if (spaces == NULL || spaces_len == 0u || out_ids == NULL || out_cap == 0u ||
        t->copy_windows_with_options_and_tags == NULL ||
        t->window_query_windows == NULL ||
        t->window_query_result_copy_windows == NULL ||
        t->iter_advance == NULL) {
        return 0u;
    }
    int64_t sids[64];
    size_t n = spaces_len > 64u ? 64u : (size_t)spaces_len;
    for (size_t i = 0; i < n; i++) sids[i] = (int64_t)spaces[i];
    CFArrayRef sp = make_i64_cf_array(sids, n);
    if (sp == NULL) return 0u;
    uint32_t opts = include_minimized != 0u ? 0x7u : 0x2u;
    uint64_t set_tags = 0u;
    uint64_t clr_tags = 0u;
    CFArrayRef ws = t->copy_windows_with_options_and_tags(cid, 0u, sp, opts, &set_tags, &clr_tags);
    CFRelease(sp);
    if (ws == NULL) return 0u;
    CFIndex wcount = CFArrayGetCount(ws);
    uint32_t count = 0u;
    if (wcount > 0) {
        CFTypeRef q = t->window_query_windows(cid, ws, (int32_t)wcount);
        if (q != NULL) {
            CFTypeRef it = t->window_query_result_copy_windows(q);
            CFRelease(q);
            if (it != NULL) {
                while (t->iter_advance(it) != 0u && (uint64_t)count < out_cap) {
                    SpiIterRow r;
                    spi_read_iter_row(cid, it, &r);
                    bool ok = r.wid > 0u && r.parent == 0u && (r.level == 0 || r.level == 3 || r.level == 8) &&
                              has_doc_tags(r.tags) &&
                              (is_visible_row(r.attrs, r.tags, r.ordered_in) || (include_minimized != 0u && is_minimized_row(r.attrs, r.tags, r.ordered_in)));
                    if (!ok) continue;
                    bool seen = false;
                    for (uint32_t j = 0u; j < count; j++) {
                        if (out_ids[j] == r.wid) { seen = true; break; }
                    }
                    if (!seen) out_ids[count++] = r.wid;
                }
                CFRelease(it);
            }
        }
    }
    CFRelease(ws);
    return count;
}

uint8_t gary_wm_mac_spi_window_info(
    int32_t cid,
    uint32_t wid,
    int32_t *out_pid,
    double *out_rect,
    uint64_t out_rect_len,
    int32_t *out_level,
    uint32_t *out_parent,
    uint64_t *out_tags,
    uint64_t *out_attrs,
    uint8_t *out_flags
) {
    const SpiTable *t = spi_table();
    if (out_pid == NULL || out_rect == NULL || out_rect_len < 4u || out_level == NULL ||
        out_parent == NULL || out_tags == NULL || out_attrs == NULL || out_flags == NULL ||
        t->window_query_windows == NULL || t->window_query_result_copy_windows == NULL ||
        t->iter_get_count == NULL || t->iter_advance == NULL) {
        return 0u;
    }
    int64_t w64 = (int64_t)wid;
    CFArrayRef arr = make_i64_cf_array(&w64, 1u);
    if (arr == NULL) return 0u;
    CFTypeRef q = t->window_query_windows(cid, arr, 1);
    CFRelease(arr);
    if (q == NULL) return 0u;
    CFTypeRef it = t->window_query_result_copy_windows(q);
    CFRelease(q);
    if (it == NULL) return 0u;
    if (t->iter_get_count(it) <= 0 || t->iter_advance(it) == 0u) {
        CFRelease(it);
        return 0u;
    }
    uint32_t parent = t->iter_get_parent_id(it);
    uint64_t tags = t->iter_get_tags(it);
    uint64_t attrs = t->iter_get_attributes(it);
    int32_t level = t->iter_get_level(it);
    int32_t raw_pid = (int32_t)t->iter_get_pid(it);
    CGRect f = t->iter_get_bounds(it);
    CFRelease(it);

    bool ordered_in = false;
    if (attrs == 0ULL) {
        uint8_t ord = 0u;
        if (t->window_is_ordered_in != NULL && t->window_is_ordered_in(cid, wid, &ord) == 0 && ord != 0u) {
            ordered_in = true;
        }
    } else {
        ordered_in = (attrs & 0x2ULL) != 0ULL;
    }
    if (raw_pid <= 0) {
        int32_t fallback_pid = 0;
        if (gary_wm_mac_spi_window_pid(cid, wid, &fallback_pid) != 0u) {
            raw_pid = fallback_pid;
        }
    }
    *out_pid = raw_pid;
    out_rect[0] = f.origin.x;
    out_rect[1] = f.origin.y;
    out_rect[2] = f.size.width;
    out_rect[3] = f.size.height;
    *out_level = level;
    *out_parent = parent;
    *out_tags = tags;
    *out_attrs = attrs;
    uint8_t flags = 0u;
    if (ordered_in) flags |= 1u;
    if (is_doc_tags(parent, tags)) flags |= 2u;
    if (is_visible_row(attrs, tags, ordered_in)) flags |= 4u;
    if (is_minimized_row(attrs, tags, ordered_in)) flags |= 8u;
    *out_flags = flags;
    return 1u;
}

typedef struct {
    uint32_t wid;
    int32_t pid;
    double x;
    double y;
    double w;
    double h;
    int32_t level;
    uint32_t parent;
    uint64_t tags;
    uint64_t attrs;
    int32_t corner_radius;
    uint8_t flags;
    uint8_t _pad[3];
} NativeSpiWindowInfoRow;

uint32_t gary_wm_mac_spi_window_infos_batch(
    int32_t cid,
    const uint32_t *wids,
    uint64_t wids_len,
    NativeSpiWindowInfoRow *out_rows,
    uint64_t out_cap
) {
    const SpiTable *t = spi_table();
    if (wids == NULL || wids_len == 0u || out_rows == NULL || out_cap == 0u ||
        t->window_query_windows == NULL || t->window_query_result_copy_windows == NULL ||
        t->iter_get_count == NULL || t->iter_advance == NULL || t->iter_get_window_id == NULL) {
        return 0u;
    }
    uint64_t n = wids_len < out_cap ? wids_len : out_cap;
    int64_t stack_ids[128];
    int64_t *id_buf = stack_ids;
    if (n > 128u) {
        id_buf = (int64_t *)calloc((size_t)n, sizeof(int64_t));
        if (id_buf == NULL) return 0u;
    }
    for (uint64_t i = 0u; i < n; i++) {
        id_buf[i] = (int64_t)wids[i];
    }
    CFArrayRef arr = make_i64_cf_array(id_buf, n);
    if (id_buf != stack_ids) free(id_buf);
    if (arr == NULL) return 0u;
    CFTypeRef q = t->window_query_windows(cid, arr, (int)n);
    CFRelease(arr);
    if (q == NULL) return 0u;
    CFTypeRef it = t->window_query_result_copy_windows(q);
    CFRelease(q);
    if (it == NULL) return 0u;

    uint32_t count = 0u;
    while (count < out_cap && t->iter_advance(it) != 0u) {
        uint32_t wid = t->iter_get_window_id(it);
        if (wid == 0u) continue;
        uint32_t parent = t->iter_get_parent_id(it);
        uint64_t tags = t->iter_get_tags(it);
        uint64_t attrs = t->iter_get_attributes(it);
        int32_t level = t->iter_get_level(it);
        int32_t raw_pid = (int32_t)t->iter_get_pid(it);
        CGRect f = t->iter_get_bounds(it);
        bool is_doc = is_doc_tags(parent, tags);
        int32_t radius = 0;
        if (is_doc && t->iter_get_corner_radii != NULL) {
            CFArrayRef radii = t->iter_get_corner_radii(it);
            if (radii != NULL) {
                if (CFGetTypeID(radii) == CFArrayGetTypeID() && CFArrayGetCount(radii) > 0) {
                    int64_t r64 = 0;
                    if (cf_i64_val(CFArrayGetValueAtIndex(radii, 0), &r64)) {
                        radius = (int32_t)r64;
                    }
                }
                CFRelease(radii);
            }
        }
        bool ordered_in = false;
        if (attrs == 0ULL) {
            uint8_t ord = 0u;
            if (t->window_is_ordered_in != NULL && t->window_is_ordered_in(cid, wid, &ord) == 0 && ord != 0u) {
                ordered_in = true;
            }
        } else {
            ordered_in = (attrs & 0x2ULL) != 0ULL;
        }
        if (raw_pid <= 0) {
            int32_t fallback_pid = 0;
            if (gary_wm_mac_spi_window_pid(cid, wid, &fallback_pid) != 0u) {
                raw_pid = fallback_pid;
            }
        }
        uint8_t flags = 0u;
        if (ordered_in) flags |= 1u;
        if (is_doc) flags |= 2u;
        if (is_visible_row(attrs, tags, ordered_in)) flags |= 4u;
        if (is_minimized_row(attrs, tags, ordered_in)) flags |= 8u;
        out_rows[count++] = (NativeSpiWindowInfoRow){
            .wid = wid,
            .pid = raw_pid,
            .x = f.origin.x,
            .y = f.origin.y,
            .w = f.size.width,
            .h = f.size.height,
            .level = level,
            .parent = parent,
            .tags = tags,
            .attrs = attrs,
            .corner_radius = radius,
            .flags = flags,
            ._pad = { 0u, 0u, 0u },
        };
    }
    CFRelease(it);
    return count;
}

void gary_wm_mac_spi_watch_windows(int32_t cid, const uint32_t *wids, uint64_t len) {
    const SpiTable *t = spi_table();
    if (t->request_notifications_for_windows == NULL) return;
    if (wids == NULL || len == 0u) {
        (void)t->request_notifications_for_windows(cid, NULL, 0);
        return;
    }
    int32_t capped = len > 1024u ? 1024 : (int32_t)len;
    (void)t->request_notifications_for_windows(cid, wids, capped);
}

uint8_t gary_wm_mac_spi_point_hits_dock(int32_t cid, double x, double y, int32_t dock_pid) {
    const SpiTable *t = spi_table();
    if (t->find_window_and_owner == NULL || t->connection_get_pid == NULL || t->get_window_level == NULL) {
        return 0u;
    }
    CGPoint p = CGPointMake(x, y);
    CGPoint wp = CGPointZero;
    uint32_t w = 0u;
    int32_t owner = 0;
    pid_t pid = 0;
    int32_t lvl = 0;
    bool hit = t->find_window_and_owner(cid, 0, 1, 0, &p, &wp, &w, &owner) == 0 &&
               owner != 0 && w != 0u &&
               t->connection_get_pid(owner, &pid) == 0 && (int32_t)pid == dock_pid &&
               t->get_window_level(cid, w, &lvl) == 0 && lvl == 20;
    return hit ? 1u : 0u;
}

void gary_wm_mac_spi_move_overlay(int32_t cid, uint32_t wid, double x, double y) {
    const SpiTable *t = spi_table();
    if (t->transaction_create == NULL || t->transaction_move_window_with_group == NULL || t->transaction_commit == NULL) {
        return;
    }
    CFTypeRef tx = t->transaction_create(cid);
    if (tx == NULL) return;
    (void)t->transaction_move_window_with_group(tx, wid, CGPointMake(x, y));
    (void)t->transaction_commit(tx, 0);
    CFRelease(tx);
}

int32_t gary_wm_mac_spi_focus_post_records(
    int32_t pid,
    uint32_t wid,
    const uint8_t *records,
    uint64_t records_len,
    int32_t *out_os_err
) {
    if (out_os_err != NULL) *out_os_err = 0;
    const SpiTable *t = spi_table();
    if (t->get_process_for_pid == NULL) return 1;
    if (t->slps_set_front_process_with_options == NULL) return 2;
    if (t->slps_post_event_record_to == NULL) return 3;
    if (records == NULL || records_len == 0u || (records_len % 256u) != 0u) return 6;

    GaryPsn psn = { 0u, 0u };
    int32_t psn_err = t->get_process_for_pid((pid_t)pid, &psn);
    if (psn_err != 0) {
        if (out_os_err != NULL) *out_os_err = psn_err;
        return 4;
    }
    int32_t front_err = t->slps_set_front_process_with_options(&psn, wid, 0x200u);
    if (front_err != 0) {
        if (out_os_err != NULL) *out_os_err = front_err;
        return 5;
    }
    uint64_t count = records_len / 256u;
    for (uint64_t i = 0u; i < count; i++) {
        alignas(8) uint8_t rec[256];
        memcpy(rec, records + i * 256u, 256u);
        int32_t post_err = t->slps_post_event_record_to(&psn, rec);
        if (post_err != 0) {
            if (out_os_err != NULL) *out_os_err = post_err;
            return 6;
        }
    }
    return 0;
}

int32_t gary_wm_mac_spi_key_focus_pid(void) {
    const SpiTable *t = spi_table();
    if (t->slps_get_key_focus_process == NULL || t->get_connection_id_for_psn == NULL || t->connection_get_pid == NULL) {
        return 0;
    }
    GaryPsn psn = { 0u, 0u };
    alignas(8) uint64_t flags[2] = { 0u, 0u };
    int32_t status = t->slps_get_key_focus_process(&psn, (uint8_t *)flags);
    if (status != 0 || (psn.high == 0u && psn.low == 0u)) return 0;
    int32_t cid = gary_wm_mac_spi_main_connection();
    int32_t conn = 0;
    if (t->get_connection_id_for_psn(cid, &psn, &conn) != 0 || conn == 0) return 0;
    pid_t pid = 0;
    if (t->connection_get_pid(conn, &pid) != 0 || pid <= 0) return 0;
    return (int32_t)pid;
}

enum {
    SKY_EVENT_RING_CAP = 4096u,
    SKY_EVENT_RING_MASK = SKY_EVENT_RING_CAP - 1u,
};

typedef struct {
    uint32_t raw_kind;
    uint32_t wid;
    int32_t pid;
    uint64_t space_id;
} QueuedSkyEvent;

static os_unfair_lock g_sky_ev_lock = OS_UNFAIR_LOCK_INIT;
static bool g_sky_ev_active = false;
static int g_sky_wake_read_fd = -1;
static QueuedSkyEvent g_sky_ring[SKY_EVENT_RING_CAP];
static uint32_t g_sky_head = 0u;
static uint32_t g_sky_tail = 0u;
static uint32_t g_sky_len = 0u;
static uint64_t g_sky_dropped = 0u;
static uint32_t g_sky_first_dropped_kind = 0u;

static const uint32_t SKY_EVENT_KINDS[15] = {
    723u, 804u, 806u, 807u, 808u, 811u, 815u, 816u,
    1322u, 1325u, 1326u, 1327u, 1328u, 1401u, 1508u,
};

static void sky_notify_handler(uint32_t raw_kind, void *data, size_t length, void *ctx) {
    (void)ctx;
    uint8_t buf[12];
    memset(buf, 0, sizeof(buf));
    size_t copy_len = length > 12u ? 12u : length;
    if (data != NULL && copy_len > 0u) {
        memcpy(buf, data, copy_len);
    }
    uint32_t wid = 0u;
    uint64_t sid = 0u;
    if (raw_kind == 1325u || raw_kind == 1326u) {
        if (copy_len < 12u) return;
        memcpy(&sid, buf, 8u);
        memcpy(&wid, buf + 8u, 4u);
    } else if (raw_kind == 1327u || raw_kind == 1328u) {
        if (copy_len < 8u) return;
        memcpy(&sid, buf, 8u);
    } else if (raw_kind != 1401u && raw_kind != 1508u) {
        if (copy_len < 4u) return;
        memcpy(&wid, buf, 4u);
    }
    int32_t pid = 0;
    int32_t cid = gary_wm_mac_spi_query_connection();
    if (raw_kind == 1325u || raw_kind == 1326u || raw_kind == 804u || raw_kind == 723u || raw_kind == 815u) {
        if (wid > 0u) (void)gary_wm_mac_spi_window_pid(cid, wid, &pid);
    } else if (raw_kind == 1508u) {
        int32_t front = 0;
        const SpiTable *t = spi_table();
        if (spi_front_connection(cid, &front) && t->connection_get_pid != NULL) {
            pid_t p = 0;
            if (t->connection_get_pid(front, &p) == 0 && p > 0) pid = (int32_t)p;
        }
    }

    bool pushed = false;
    os_unfair_lock_lock(&g_sky_ev_lock);
    if (g_sky_ev_active) {
        if (g_sky_len < SKY_EVENT_RING_CAP) {
            g_sky_ring[g_sky_tail] = (QueuedSkyEvent){ raw_kind, wid, pid, sid };
            g_sky_tail = (g_sky_tail + 1u) & SKY_EVENT_RING_MASK;
            g_sky_len++;
            pushed = true;
        } else {
            if (g_sky_dropped == 0u) g_sky_first_dropped_kind = raw_kind;
            g_sky_dropped++;
        }
    }
    os_unfair_lock_unlock(&g_sky_ev_lock);
    if (pushed) {
        gary_wm_mac_wake_main_runloop();
    }
}

int32_t gary_wm_mac_spi_events_start(void) {
    const SpiTable *t = spi_table();
    if (t->register_notify_proc == NULL || t->remove_notify_proc == NULL) return -1;
    os_unfair_lock_lock(&g_sky_ev_lock);
    if (g_sky_ev_active) {
        os_unfair_lock_unlock(&g_sky_ev_lock);
        return -2;
    }
    g_sky_head = 0u;
    g_sky_tail = 0u;
    g_sky_len = 0u;
    g_sky_dropped = 0u;
    g_sky_first_dropped_kind = 0u;
    g_sky_ev_active = true;
    os_unfair_lock_unlock(&g_sky_ev_lock);

    for (size_t i = 0; i < 15u; i++) {
        if (t->register_notify_proc(sky_notify_handler, SKY_EVENT_KINDS[i], NULL) != 0) {
            for (size_t j = 0; j < i; j++) {
                (void)t->remove_notify_proc(sky_notify_handler, SKY_EVENT_KINDS[j], NULL);
            }
            os_unfair_lock_lock(&g_sky_ev_lock);
            g_sky_ev_active = false;
            os_unfair_lock_unlock(&g_sky_ev_lock);
            return (int32_t)SKY_EVENT_KINDS[i];
        }
    }
    return 0;
}

void gary_wm_mac_spi_events_stop(void) {
    const SpiTable *t = spi_table();
    os_unfair_lock_lock(&g_sky_ev_lock);
    bool was_active = g_sky_ev_active;
    g_sky_ev_active = false;
    os_unfair_lock_unlock(&g_sky_ev_lock);
    if (was_active && t->remove_notify_proc != NULL) {
        for (size_t i = 0; i < 15u; i++) {
            (void)t->remove_notify_proc(sky_notify_handler, SKY_EVENT_KINDS[i], NULL);
        }
    }
}

int32_t gary_wm_mac_spi_events_wake_fd(void) {
    os_unfair_lock_lock(&g_sky_ev_lock);
    int fd = g_sky_wake_read_fd;
    os_unfair_lock_unlock(&g_sky_ev_lock);
    return fd;
}

uint8_t gary_wm_mac_spi_events_pop(
    uint32_t *out_kind,
    uint32_t *out_wid,
    int32_t *out_pid,
    uint64_t *out_space,
    uint64_t *out_dropped,
    uint32_t *out_dropped_kind
) {
    if (out_kind == NULL || out_wid == NULL || out_pid == NULL || out_space == NULL ||
        out_dropped == NULL || out_dropped_kind == NULL) {
        return 0u;
    }
    os_unfair_lock_lock(&g_sky_ev_lock);
    if (g_sky_dropped > 0u) {
        *out_dropped = g_sky_dropped;
        *out_dropped_kind = g_sky_first_dropped_kind;
        g_sky_dropped = 0u;
        g_sky_first_dropped_kind = 0u;
        os_unfair_lock_unlock(&g_sky_ev_lock);
        return 2u;
    }
    if (g_sky_len == 0u) {
        os_unfair_lock_unlock(&g_sky_ev_lock);
        return 0u;
    }
    QueuedSkyEvent ev = g_sky_ring[g_sky_head];
    g_sky_head = (g_sky_head + 1u) & SKY_EVENT_RING_MASK;
    g_sky_len--;
    os_unfair_lock_unlock(&g_sky_ev_lock);
    *out_kind = ev.raw_kind;
    *out_wid = ev.wid;
    *out_pid = ev.pid;
    *out_space = ev.space_id;
    *out_dropped = 0u;
    *out_dropped_kind = 0u;
    return 1u;
}
