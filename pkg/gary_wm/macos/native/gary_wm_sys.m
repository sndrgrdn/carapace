#import <CoreFoundation/CoreFoundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#import <crt_externs.h>
#import <errno.h>
#import <fcntl.h>
#import <libproc.h>
#import <os/lock.h>
#import <pthread.h>
#import <signal.h>
#import <spawn.h>
#import <stdatomic.h>
#import <stdbool.h>
#import <stdint.h>
#import <stdio.h>
#import <stdlib.h>
#import <string.h>
#import <sys/event.h>
#import <sys/stat.h>
#import <sys/sysctl.h>
#import <sys/wait.h>
#import <time.h>
#import <unistd.h>

extern void gary_wm_mac_wake_main_runloop(void);

static_assert(
    (POSIX_SPAWN_CLOEXEC_DEFAULT | POSIX_SPAWN_SETSIGMASK | POSIX_SPAWN_SETPGROUP) == 16394,
    "unexpected macOS posix_spawn flags"
);

enum {
    GARY_WM_SPAWN_FLAGS = POSIX_SPAWN_CLOEXEC_DEFAULT | POSIX_SPAWN_SETSIGMASK | POSIX_SPAWN_SETPGROUP,
    GARY_WM_MAX_SIGNALS = 32,
    GARY_WM_MAX_WATCHES = 256,
    GARY_WM_MAX_WINDOW_CACHE = 2048,
};

int32_t gary_wm_mac_abi_version(void) {
    return 1;
}

uint64_t gary_wm_mac_uptime_nanos(void) {
    struct timespec ts;
    memset(&ts, 0, sizeof(ts));
    if (clock_gettime(CLOCK_UPTIME_RAW, &ts) != 0) {
        return 0u;
    }
    if (ts.tv_sec < 0 || ts.tv_nsec < 0) {
        return 0u;
    }
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

uint8_t gary_wm_mac_local_time_stamp(uint8_t *out_buf, uint64_t out_cap, uint64_t *out_len) {
    if (out_len == NULL) {
        return 0u;
    }
    *out_len = 0u;
    if (out_buf == NULL || out_cap < 12u) {
        return 0u;
    }
    struct timespec now;
    struct tm local_tm;
    memset(&now, 0, sizeof(now));
    memset(&local_tm, 0, sizeof(local_tm));
    int h = 0;
    int m = 0;
    int s = 0;
    int ms = 0;
    if (clock_gettime(CLOCK_REALTIME, &now) == 0 && localtime_r(&now.tv_sec, &local_tm) != NULL) {
        h = local_tm.tm_hour;
        m = local_tm.tm_min;
        s = local_tm.tm_sec;
        ms = (int)(now.tv_nsec / 1000000L);
    }
    if (h < 0) h = 0;
    if (h > 99) h = 99;
    if (m < 0) m = 0;
    if (m > 99) m = 99;
    if (s < 0) s = 0;
    if (s > 99) s = 99;
    if (ms < 0) ms = 0;
    if (ms > 999) ms = 999;
    char tmp[16];
    int n = snprintf(tmp, sizeof(tmp), "%02d:%02d:%02d.%03d", h, m, s, ms);
    if (n != 12) {
        return 0u;
    }
    memcpy(out_buf, tmp, 12u);
    *out_len = 12u;
    return 1u;
}

uint8_t gary_wm_mac_cursor_location(double *out_x, double *out_y) {
    if (out_x == NULL || out_y == NULL) {
        return 0u;
    }
    CGEventRef ev = CGEventCreate(NULL);
    if (ev == NULL) {
        return 0u;
    }
    CGPoint pt = CGEventGetLocation(ev);
    CFRelease(ev);
    *out_x = pt.x;
    *out_y = pt.y;
    return 1u;
}

int32_t gary_wm_mac_online_displays(uint32_t *out_ids, uint64_t cap, uint32_t *out_count) {
    if (out_count == NULL) {
        return -1;
    }
    *out_count = 0u;
    if (out_ids == NULL || cap == 0u) {
        return -1;
    }
    uint32_t max_d = cap > 64u ? 64u : (uint32_t)cap;
    uint32_t count = 0u;
    CGError err = CGGetOnlineDisplayList(max_d, out_ids, &count);
    if (err != kCGErrorSuccess) {
        return (int32_t)err;
    }
    *out_count = count > max_d ? max_d : count;
    return 0;
}

void gary_wm_mac_display_bounds(uint32_t display_id, double *out_rect, uint64_t out_len) {
    if (out_rect == NULL || out_len < 4u) {
        return;
    }
    CGRect r = CGDisplayBounds(display_id);
    out_rect[0] = r.origin.x;
    out_rect[1] = r.origin.y;
    out_rect[2] = r.size.width;
    out_rect[3] = r.size.height;
}

uint8_t gary_wm_mac_display_is_online(uint32_t display_id) {
    return CGDisplayIsOnline(display_id) ? 1u : 0u;
}

uint8_t gary_wm_mac_display_is_main(uint32_t display_id) {
    return CGDisplayIsMain(display_id) ? 1u : 0u;
}

uint8_t gary_wm_mac_display_is_active(uint32_t display_id) {
    return CGDisplayIsActive(display_id) ? 1u : 0u;
}

uint8_t gary_wm_mac_display_is_asleep(uint32_t display_id) {
    return CGDisplayIsAsleep(display_id) ? 1u : 0u;
}

uint8_t gary_wm_mac_input_button_down(uint32_t button) {
    CGMouseButton cg_btn = kCGMouseButtonLeft;
    if (button == 1u) {
        cg_btn = kCGMouseButtonRight;
    } else if (button == 2u) {
        cg_btn = kCGMouseButtonCenter;
    }
    return CGEventSourceButtonState(kCGEventSourceStateCombinedSessionState, cg_btn) ? 1u : 0u;
}

double gary_wm_mac_input_seconds_since_last(uint32_t event_kind) {
    return CGEventSourceSecondsSinceLastEventType(
        kCGEventSourceStateCombinedSessionState,
        (CGEventType)event_kind
    );
}

uint32_t gary_wm_mac_input_counter(uint32_t event_kind) {
    return CGEventSourceCounterForEventType(
        kCGEventSourceStateCombinedSessionState,
        (CGEventType)event_kind
    );
}

typedef struct {
    uint32_t id;
    int32_t pid;
    int64_t layer;
    double alpha;
    double x;
    double y;
    double w;
    double h;
    uint8_t has_id;
    uint8_t has_pid;
    uint8_t has_layer;
    uint8_t has_alpha;
    uint8_t has_bounds;
    uint8_t has_owner;
    char owner_name[128];
} CachedCgWindow;

typedef struct {
    CachedCgWindow *items;
    uint32_t len;
} CgWindowSnapshot;

static bool cf_to_i64(CFTypeRef v, int64_t *out) {
    if (v == NULL || CFGetTypeID(v) != CFNumberGetTypeID()) {
        return false;
    }
    CFNumberRef num = (CFNumberRef)v;
    if (!CFNumberIsFloatType(num)) {
        int64_t val = 0;
        if (CFNumberGetValue(num, kCFNumberSInt64Type, &val)) {
            *out = val;
            return true;
        }
        return false;
    }
    double f = 0.0;
    if (!CFNumberGetValue(num, kCFNumberDoubleType, &f)) {
        return false;
    }
    if (f >= -9223372036854775808.0 && f < 9223372036854775808.0 && (double)(int64_t)f == f) {
        *out = (int64_t)f;
        return true;
    }
    return false;
}

uint64_t gary_wm_mac_window_list_snapshot(uint32_t options, uint32_t relative_window, uint8_t include_owner) {
    CFArrayRef arr = CGWindowListCopyWindowInfo((CGWindowListOption)options, (CGWindowID)relative_window);
    if (arr == NULL) {
        return 0u;
    }
    CFIndex count = CFArrayGetCount(arr);
    if (count <= 0) {
        CFRelease(arr);
        return 0u;
    }
    uint32_t capped = count > (CFIndex)GARY_WM_MAX_WINDOW_CACHE ? GARY_WM_MAX_WINDOW_CACHE : (uint32_t)count;
    CgWindowSnapshot *snap = (CgWindowSnapshot *)calloc(1u, sizeof(CgWindowSnapshot));
    if (snap == NULL) {
        CFRelease(arr);
        return 0u;
    }
    snap->items = (CachedCgWindow *)calloc(capped, sizeof(CachedCgWindow));
    if (snap->items == NULL) {
        free(snap);
        CFRelease(arr);
        return 0u;
    }
    uint32_t out_n = 0u;
    for (uint32_t i = 0u; i < capped; i++) {
        CFTypeRef elem = CFArrayGetValueAtIndex(arr, (CFIndex)i);
        if (elem == NULL || CFGetTypeID(elem) != CFDictionaryGetTypeID()) {
            continue;
        }
        CFDictionaryRef dict = (CFDictionaryRef)elem;
        CachedCgWindow *row = &snap->items[out_n];
        int64_t iv = 0;
        if (cf_to_i64(CFDictionaryGetValue(dict, kCGWindowNumber), &iv) && iv > 0 && iv <= UINT32_MAX) {
            row->id = (uint32_t)iv;
            row->has_id = 1u;
        }
        if (cf_to_i64(CFDictionaryGetValue(dict, kCGWindowOwnerPID), &iv) && iv > 0 && iv <= INT32_MAX) {
            row->pid = (int32_t)iv;
            row->has_pid = 1u;
        }
        if (cf_to_i64(CFDictionaryGetValue(dict, kCGWindowLayer), &iv)) {
            row->layer = iv;
            row->has_layer = 1u;
        }
        CFTypeRef alpha_ref = CFDictionaryGetValue(dict, kCGWindowAlpha);
        if (alpha_ref != NULL && CFGetTypeID(alpha_ref) == CFNumberGetTypeID()) {
            double a = 0.0;
            if (CFNumberGetValue((CFNumberRef)alpha_ref, kCFNumberDoubleType, &a)) {
                row->alpha = a;
                row->has_alpha = 1u;
            }
        }
        CFTypeRef bounds_ref = CFDictionaryGetValue(dict, kCGWindowBounds);
        if (bounds_ref != NULL && CFGetTypeID(bounds_ref) == CFDictionaryGetTypeID()) {
            CGRect r = CGRectZero;
            if (CGRectMakeWithDictionaryRepresentation((CFDictionaryRef)bounds_ref, &r)) {
                row->x = r.origin.x;
                row->y = r.origin.y;
                row->w = r.size.width;
                row->h = r.size.height;
                row->has_bounds = 1u;
            }
        }
        if (include_owner != 0u) {
            CFTypeRef owner_ref = CFDictionaryGetValue(dict, kCGWindowOwnerName);
            if (owner_ref != NULL && CFGetTypeID(owner_ref) == CFStringGetTypeID()) {
                if (CFStringGetCString((CFStringRef)owner_ref, row->owner_name, sizeof(row->owner_name), kCFStringEncodingUTF8)) {
                    row->has_owner = 1u;
                }
            }
        }
        out_n++;
    }
    CFRelease(arr);
    snap->len = out_n;
    return (uint64_t)(uintptr_t)snap;
}

uint32_t gary_wm_mac_window_list_len(uint64_t handle) {
    if (handle == 0u) {
        return 0u;
    }
    CgWindowSnapshot *snap = (CgWindowSnapshot *)(uintptr_t)handle;
    return snap->len;
}

uint8_t gary_wm_mac_window_list_get(
    uint64_t handle,
    uint32_t index,
    uint32_t *out_id,
    int32_t *out_pid,
    int64_t *out_layer,
    double *out_nums,
    uint64_t out_nums_len,
    uint8_t *out_flags,
    uint8_t *owner_buf,
    uint64_t owner_cap,
    uint64_t *out_owner_len
) {
    if (handle == 0u || out_id == NULL || out_pid == NULL || out_layer == NULL ||
        out_nums == NULL || out_nums_len < 5u || out_flags == NULL || out_owner_len == NULL) {
        return 0u;
    }
    *out_owner_len = 0u;
    CgWindowSnapshot *snap = (CgWindowSnapshot *)(uintptr_t)handle;
    if (index >= snap->len) {
        return 0u;
    }
    const CachedCgWindow *row = &snap->items[index];
    *out_id = row->id;
    *out_pid = row->pid;
    *out_layer = row->layer;
    out_nums[0] = row->alpha;
    out_nums[1] = row->x;
    out_nums[2] = row->y;
    out_nums[3] = row->w;
    out_nums[4] = row->h;
    uint8_t flags = 0u;
    if (row->has_id) flags |= 1u;
    if (row->has_pid) flags |= 2u;
    if (row->has_layer) flags |= 4u;
    if (row->has_alpha) flags |= 8u;
    if (row->has_bounds) flags |= 16u;
    if (row->has_owner) flags |= 32u;
    *out_flags = flags;
    if (row->has_owner && owner_buf != NULL && owner_cap > 0u) {
        size_t slen = strlen(row->owner_name);
        if (slen > owner_cap) slen = (size_t)owner_cap;
        memcpy(owner_buf, row->owner_name, slen);
        *out_owner_len = (uint64_t)slen;
    }
    return 1u;
}

void gary_wm_mac_window_list_free(uint64_t handle) {
    if (handle == 0u) {
        return;
    }
    CgWindowSnapshot *snap = (CgWindowSnapshot *)(uintptr_t)handle;
    free(snap->items);
    free(snap);
}

static char *dup_cstr_slice(const uint8_t *ptr, uint64_t len) {
    if (len == 0u || ptr == NULL || len > (uint64_t)(SIZE_MAX - 1u)) {
        return NULL;
    }
    if (memchr(ptr, '\0', (size_t)len) != NULL) {
        return NULL;
    }
    char *s = (char *)malloc((size_t)len + 1u);
    if (s == NULL) {
        return NULL;
    }
    memcpy(s, ptr, (size_t)len);
    s[len] = '\0';
    return s;
}

int32_t gary_wm_mac_own_pid(void) {
    return (int32_t)getpid();
}

uint8_t gary_wm_mac_process_is_alive(int32_t pid) {
    if (pid <= 0) {
        return 0u;
    }
    if (kill((pid_t)pid, 0) == 0) {
        return 1u;
    }
    return errno == EPERM ? 1u : 0u;
}

int32_t gary_wm_mac_all_pids(int32_t *out_pids, uint64_t cap, uint32_t *out_count) {
    if (out_count == NULL) {
        return -1;
    }
    *out_count = 0u;
    if (out_pids == NULL || cap == 0u) {
        return -1;
    }
    int n_bytes = proc_listallpids(NULL, 0);
    if (n_bytes < 0) {
        return errno;
    }
    size_t want = (size_t)n_bytes + 64u;
    if (want > cap) {
        want = (size_t)cap;
    }
    if (want > (size_t)(INT32_MAX / (int)sizeof(pid_t))) {
        return ENOMEM;
    }
    int filled = proc_listallpids(out_pids, (int)(want * sizeof(pid_t)));
    if (filled < 0) {
        return errno;
    }
    uint32_t n = (uint32_t)filled;
    if (n > (uint32_t)want) {
        n = (uint32_t)want;
    }
    *out_count = n;
    return 0;
}

uint8_t gary_wm_mac_process_name(int32_t pid, uint8_t *out_buf, uint64_t out_cap, uint64_t *out_len) {
    if (out_len == NULL) {
        return 0u;
    }
    *out_len = 0u;
    if (pid <= 0 || out_buf == NULL || out_cap == 0u) {
        return 0u;
    }
    char buf[64];
    memset(buf, 0, sizeof(buf));
    int n = proc_name((int)pid, buf, (uint32_t)sizeof(buf));
    if (n <= 0) {
        return 0u;
    }
    size_t slen = strnlen(buf, (size_t)(n > 64 ? 64 : n));
    if (slen > out_cap) {
        slen = (size_t)out_cap;
    }
    memcpy(out_buf, buf, slen);
    *out_len = (uint64_t)slen;
    return 1u;
}

uint8_t gary_wm_mac_boot_session_uuid(uint8_t *out_buf, uint64_t out_cap, uint64_t *out_len) {
    if (out_len == NULL) {
        return 0u;
    }
    *out_len = 0u;
    if (out_buf == NULL || out_cap == 0u) {
        return 0u;
    }
    char buf[128];
    size_t len = sizeof(buf);
    if (sysctlbyname("kern.bootsessionuuid", buf, &len, NULL, 0) != 0 || len == 0u) {
        return 0u;
    }
    if (len > sizeof(buf)) {
        len = sizeof(buf);
    }
    size_t slen = strnlen(buf, len);
    while (slen > 0u && (buf[slen - 1u] == '\n' || buf[slen - 1u] == '\r' || buf[slen - 1u] == ' ' || buf[slen - 1u] == '\t')) {
        slen--;
    }
    if (slen == 0u || slen > out_cap) {
        return 0u;
    }
    memcpy(out_buf, buf, slen);
    *out_len = (uint64_t)slen;
    return 1u;
}

uint8_t gary_wm_mac_is_fd_discarded(int32_t fd) {
    struct stat out_st;
    struct stat nul_st;
    memset(&out_st, 0, sizeof(out_st));
    memset(&nul_st, 0, sizeof(nul_st));
    if (fstat(fd, &out_st) != 0) {
        return 1u;
    }
    if (stat("/dev/null", &nul_st) != 0) {
        return 0u;
    }
    return ((out_st.st_mode & S_IFMT) == S_IFCHR && out_st.st_rdev == nul_st.st_rdev) ? 1u : 0u;
}

int32_t gary_wm_mac_append_stream_to(uint8_t stream_kind, const uint8_t *path_ptr, uint64_t path_len) {
    char *path = dup_cstr_slice(path_ptr, path_len);
    if (path == NULL) {
        return EINVAL;
    }
    int fd = open(path, O_WRONLY | O_APPEND | O_CREAT | O_CLOEXEC, 0644);
    free(path);
    if (fd < 0) {
        return errno;
    }
    int tgt = stream_kind == 0u ? STDOUT_FILENO : STDERR_FILENO;
    int rc = dup2(fd, tgt);
    int saved = errno;
    close(fd);
    return rc < 0 ? saved : 0;
}

int32_t gary_wm_mac_app_bool_preference(
    const uint8_t *key_ptr,
    uint64_t key_len,
    const uint8_t *app_ptr,
    uint64_t app_len
) {
    char *key_c = dup_cstr_slice(key_ptr, key_len);
    char *app_c = dup_cstr_slice(app_ptr, app_len);
    if (key_c == NULL || app_c == NULL) {
        free(key_c);
        free(app_c);
        return -1;
    }
    CFStringRef cf_key = CFStringCreateWithCString(kCFAllocatorDefault, key_c, kCFStringEncodingUTF8);
    CFStringRef cf_app = CFStringCreateWithCString(kCFAllocatorDefault, app_c, kCFStringEncodingUTF8);
    free(key_c);
    free(app_c);
    if (cf_key == NULL || cf_app == NULL) {
        if (cf_key != NULL) CFRelease(cf_key);
        if (cf_app != NULL) CFRelease(cf_app);
        return -1;
    }
    CFPropertyListRef val = CFPreferencesCopyAppValue(cf_key, cf_app);
    CFRelease(cf_key);
    CFRelease(cf_app);
    if (val == NULL) {
        return -1;
    }
    int32_t res = -1;
    if (CFGetTypeID(val) == CFBooleanGetTypeID()) {
        res = CFBooleanGetValue((CFBooleanRef)val) ? 1 : 0;
    } else if (CFGetTypeID(val) == CFNumberGetTypeID()) {
        double d = 0.0;
        if (CFNumberGetValue((CFNumberRef)val, kCFNumberDoubleType, &d)) {
            if (d == 0.0) res = 0;
            else if (d == 1.0) res = 1;
        }
    }
    CFRelease(val);
    return res;
}

uint8_t gary_wm_mac_set_qos_user_interactive(void) {
    return pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) == 0 ? 1u : 0u;
}

uint8_t gary_wm_mac_set_qos_utility(void) {
    return pthread_set_qos_class_self_np(QOS_CLASS_UTILITY, 0) == 0 ? 1u : 0u;
}

void gary_wm_mac_ignore_recovery_signals(void) {
    const int sigs[4] = { SIGTERM, SIGINT, SIGHUP, SIGPIPE };
    for (size_t i = 0; i < 4; i++) {
        (void)signal(sigs[i], SIG_IGN);
    }
}

static _Atomic uint64_t g_atomic_seq = 0u;

int32_t gary_wm_mac_write_atomic_0600(
    const uint8_t *path_ptr,
    uint64_t path_len,
    const uint8_t *data_ptr,
    uint64_t data_len
) {
    if (data_len > 0u && data_ptr == NULL) {
        return EINVAL;
    }
    char *path = dup_cstr_slice(path_ptr, path_len);
    if (path == NULL) {
        return EINVAL;
    }
    const char *slash = strrchr(path, '/');
    size_t dir_len = slash != NULL ? (size_t)(slash - path) : 0u;
    char *dir = NULL;
    if (slash == NULL) {
        dir = strdup(".");
    } else if (dir_len == 0u) {
        dir = strdup("/");
    } else {
        dir = (char *)malloc(dir_len + 1u);
        if (dir != NULL) {
            memcpy(dir, path, dir_len);
            dir[dir_len] = '\0';
        }
    }
    if (dir == NULL) {
        free(path);
        return ENOMEM;
    }
    pid_t pid = getpid();
    int fd = -1;
    char tmp_path[PATH_MAX];
    for (;;) {
        uint64_t seq = atomic_fetch_add_explicit(&g_atomic_seq, 1u, memory_order_relaxed);
        int n = snprintf(tmp_path, sizeof(tmp_path), "%s/.gary-wm-atomic-%d-%llu.tmp", dir, (int)pid, (unsigned long long)seq);
        if (n <= 0 || (size_t)n >= sizeof(tmp_path)) {
            free(dir);
            free(path);
            return ENAMETOOLONG;
        }
        fd = open(tmp_path, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
        if (fd >= 0) {
            break;
        }
        if (errno == EEXIST) {
            continue;
        }
        int err = errno;
        free(dir);
        free(path);
        return err;
    }
    free(dir);

    int err = 0;
    if (fchmod(fd, 0600) != 0) {
        err = errno;
    }
    uint64_t written = 0u;
    while (err == 0 && written < data_len) {
        ssize_t w = write(fd, data_ptr + written, (size_t)(data_len - written));
        if (w < 0) {
            if (errno == EINTR) {
                continue;
            }
            err = errno;
            break;
        }
        written += (uint64_t)w;
    }
    if (err == 0) {
        if (fcntl(fd, F_FULLFSYNC) != 0) {
            if (errno == ENOTSUP || errno == EINVAL) {
                if (fsync(fd) != 0) {
                    err = errno;
                }
            } else {
                err = errno;
            }
        }
    }
    close(fd);
    if (err == 0 && rename(tmp_path, path) != 0) {
        err = errno;
    }
    if (err != 0) {
        (void)unlink(tmp_path);
    }
    free(path);
    return err;
}

typedef struct {
    pid_t child_pid;
    int write_fd;
    bool armed;
} WatchdogHandle;

uint64_t gary_wm_mac_watchdog_spawn(
    const uint8_t *exe_ptr,
    uint64_t exe_len,
    const uint8_t *journal_ptr,
    uint64_t journal_len,
    int32_t *out_pid,
    int32_t *out_err
) {
    if (out_pid != NULL) *out_pid = -1;
    if (out_err != NULL) *out_err = 0;
    char *exe_c = dup_cstr_slice(exe_ptr, exe_len);
    char *journal_c = dup_cstr_slice(journal_ptr, journal_len);
    if (exe_c == NULL || journal_c == NULL) {
        free(exe_c);
        free(journal_c);
        if (out_err != NULL) *out_err = EINVAL;
        return 0u;
    }
    int fds[2] = { -1, -1 };
    if (pipe(fds) != 0) {
        int err = errno;
        free(exe_c);
        free(journal_c);
        if (out_err != NULL) *out_err = err;
        return 0u;
    }
    (void)fcntl(fds[0], F_SETFD, FD_CLOEXEC);
    (void)fcntl(fds[1], F_SETFD, FD_CLOEXEC);

    posix_spawn_file_actions_t actions;
    posix_spawnattr_t attrs;
    if (posix_spawn_file_actions_init(&actions) != 0) {
        int err = errno;
        close(fds[0]);
        close(fds[1]);
        free(exe_c);
        free(journal_c);
        if (out_err != NULL) *out_err = err;
        return 0u;
    }
    if (posix_spawnattr_init(&attrs) != 0) {
        int err = errno;
        (void)posix_spawn_file_actions_destroy(&actions);
        close(fds[0]);
        close(fds[1]);
        free(exe_c);
        free(journal_c);
        if (out_err != NULL) *out_err = err;
        return 0u;
    }

    sigset_t empty_mask;
    sigemptyset(&empty_mask);
    char flag_arg[] = "--recover-parked";
    char *argv[4] = { exe_c, flag_arg, journal_c, NULL };
    char ***envp_ptr = _NSGetEnviron();
    char **envp = envp_ptr != NULL ? *envp_ptr : NULL;

    pid_t child = -1;
    int rc = 0;
    if (posix_spawn_file_actions_adddup2(&actions, fds[0], STDIN_FILENO) == 0 &&
        posix_spawn_file_actions_addopen(&actions, STDOUT_FILENO, "/dev/null", O_WRONLY, 0) == 0 &&
        posix_spawn_file_actions_addopen(&actions, STDERR_FILENO, "/dev/null", O_WRONLY, 0) == 0 &&
        posix_spawnattr_setsigmask(&attrs, &empty_mask) == 0 &&
        posix_spawnattr_setflags(&attrs, (short)GARY_WM_SPAWN_FLAGS) == 0 &&
        posix_spawnattr_setpgroup(&attrs, 0) == 0) {
        rc = posix_spawn(&child, exe_c, &actions, &attrs, argv, envp);
    } else {
        rc = EINVAL;
    }

    (void)posix_spawnattr_destroy(&attrs);
    (void)posix_spawn_file_actions_destroy(&actions);
    close(fds[0]);
    free(exe_c);
    free(journal_c);

    if (rc != 0 || child <= 0) {
        close(fds[1]);
        if (out_err != NULL) *out_err = rc != 0 ? rc : EIO;
        return 0u;
    }

    WatchdogHandle *h = (WatchdogHandle *)calloc(1u, sizeof(WatchdogHandle));
    if (h == NULL) {
        close(fds[1]);
        (void)kill(child, SIGKILL);
        (void)waitpid(child, NULL, 0);
        if (out_err != NULL) *out_err = ENOMEM;
        return 0u;
    }
    h->child_pid = child;
    h->write_fd = fds[1];
    h->armed = true;
    if (out_pid != NULL) *out_pid = (int32_t)child;
    return (uint64_t)(uintptr_t)h;
}

static void watchdog_write_clean(int fd) {
    if (fd < 0) {
        return;
    }
    static const char clean_msg[] = "clean\n";
    size_t sent = 0u;
    while (sent < 6u) {
        ssize_t w = write(fd, clean_msg + sent, 6u - sent);
        if (w < 0) {
            if (errno == EINTR) continue;
            break;
        }
        sent += (size_t)w;
    }
    close(fd);
}

int32_t gary_wm_mac_watchdog_shutdown_wait(uint64_t handle, int32_t *out_exit_code) {
    if (out_exit_code != NULL) *out_exit_code = -1;
    if (handle == 0u) {
        return EINVAL;
    }
    WatchdogHandle *h = (WatchdogHandle *)(uintptr_t)handle;
    int err = 0;
    if (h->armed) {
        h->armed = false;
        watchdog_write_clean(h->write_fd);
        h->write_fd = -1;
        int status = 0;
        pid_t r = -1;
        do {
            r = waitpid(h->child_pid, &status, 0);
        } while (r < 0 && errno == EINTR);
        if (r < 0) {
            err = errno;
        } else if (out_exit_code != NULL) {
            *out_exit_code = WIFEXITED(status) ? WEXITSTATUS(status) : -1;
        }
    }
    free(h);
    return err;
}

void gary_wm_mac_watchdog_drop(uint64_t handle) {
    if (handle == 0u) {
        return;
    }
    WatchdogHandle *h = (WatchdogHandle *)(uintptr_t)handle;
    if (h->armed) {
        h->armed = false;
        watchdog_write_clean(h->write_fd);
        h->write_fd = -1;
        int status = 0;
        (void)waitpid(h->child_pid, &status, WNOHANG);
    }
    free(h);
}

uint8_t gary_wm_mac_spawn_shell_command(
    const uint8_t *cmd_ptr,
    uint64_t cmd_len,
    int32_t *out_pid
) {
    if (out_pid != NULL) *out_pid = -1;
    char *cmd_c = dup_cstr_slice(cmd_ptr, cmd_len);
    if (cmd_c == NULL) {
        return 0u;
    }
    posix_spawn_file_actions_t actions;
    posix_spawnattr_t attrs;
    if (posix_spawn_file_actions_init(&actions) != 0) {
        free(cmd_c);
        return 0u;
    }
    if (posix_spawnattr_init(&attrs) != 0) {
        (void)posix_spawn_file_actions_destroy(&actions);
        free(cmd_c);
        return 0u;
    }
    sigset_t empty_mask;
    sigemptyset(&empty_mask);
    char sh_path[] = "/bin/sh";
    char flag_c[] = "-c";
    char *argv[4] = { sh_path, flag_c, cmd_c, NULL };
    char ***envp_ptr = _NSGetEnviron();
    char **envp = envp_ptr != NULL ? *envp_ptr : NULL;
    pid_t child = -1;
    bool ok = false;
    if (posix_spawn_file_actions_addopen(&actions, STDIN_FILENO, "/dev/null", O_RDONLY, 0) == 0 &&
        posix_spawn_file_actions_addopen(&actions, STDOUT_FILENO, "/dev/null", O_WRONLY, 0) == 0 &&
        posix_spawn_file_actions_addopen(&actions, STDERR_FILENO, "/dev/null", O_WRONLY, 0) == 0 &&
        posix_spawnattr_setsigmask(&attrs, &empty_mask) == 0 &&
        posix_spawnattr_setflags(&attrs, (short)GARY_WM_SPAWN_FLAGS) == 0 &&
        posix_spawnattr_setpgroup(&attrs, 0) == 0) {
        if (posix_spawn(&child, sh_path, &actions, &attrs, argv, envp) == 0 && child > 0) {
            if (out_pid != NULL) *out_pid = (int32_t)child;
            ok = true;
        }
    }
    (void)posix_spawnattr_destroy(&attrs);
    (void)posix_spawn_file_actions_destroy(&actions);
    free(cmd_c);
    return ok ? 1u : 0u;
}

typedef struct {
    int kq;
    int wake_fd;
} PipeWatchCtx;

static void *pipe_watch_thread(void *arg) {
    PipeWatchCtx *ctx = (PipeWatchCtx *)arg;
    struct kevent ev;
    memset(&ev, 0, sizeof(ev));
    for (;;) {
        int n = kevent(ctx->kq, NULL, 0, &ev, 1, NULL);
        if (n < 0) {
            if (errno == EINTR) continue;
            break;
        }
        if (n > 0 && (ev.flags & EV_EOF) != 0) {
            break;
        }
    }
    close(ctx->kq);
    uint8_t b = 1u;
    ssize_t w = write(ctx->wake_fd, &b, 1u);
    (void)w;
    gary_wm_mac_wake_main_runloop();
    free(ctx);
    return NULL;
}

uint8_t gary_wm_mac_watch_pipe_closed(int32_t fd, int32_t wake_write_fd) {
    struct stat st;
    memset(&st, 0, sizeof(st));
    if (fstat(fd, &st) != 0) {
        return 0u;
    }
    mode_t fmt = st.st_mode & S_IFMT;
    if (fmt != S_IFIFO && fmt != S_IFSOCK) {
        return 0u;
    }
    int kq = kqueue();
    if (kq < 0) {
        return 0u;
    }
    (void)fcntl(kq, F_SETFD, FD_CLOEXEC);
    struct kevent ch;
    EV_SET(&ch, (uintptr_t)fd, EVFILT_WRITE, EV_ADD | EV_CLEAR, 0, 0, NULL);
    if (kevent(kq, &ch, 1, NULL, 0, NULL) < 0) {
        close(kq);
        return 0u;
    }
    PipeWatchCtx *ctx = (PipeWatchCtx *)calloc(1u, sizeof(PipeWatchCtx));
    if (ctx == NULL) {
        close(kq);
        return 0u;
    }
    ctx->kq = kq;
    ctx->wake_fd = wake_write_fd;
    pthread_t th;
    if (pthread_create(&th, NULL, pipe_watch_thread, ctx) != 0) {
        close(kq);
        free(ctx);
        return 0u;
    }
    pthread_detach(th);
    return 1u;
}

static os_unfair_lock g_sig_claims_lock = OS_UNFAIR_LOCK_INIT;
typedef struct {
    int sig;
    uint32_t refcount;
    struct sigaction prev;
} SigClaim;
static SigClaim g_sig_claims[GARY_WM_MAX_SIGNALS];
static size_t g_sig_claims_len = 0u;

static int claim_signal(int sig) {
    os_unfair_lock_lock(&g_sig_claims_lock);
    for (size_t i = 0; i < g_sig_claims_len; i++) {
        if (g_sig_claims[i].sig == sig) {
            g_sig_claims[i].refcount++;
            os_unfair_lock_unlock(&g_sig_claims_lock);
            return 0;
        }
    }
    if (g_sig_claims_len >= GARY_WM_MAX_SIGNALS) {
        os_unfair_lock_unlock(&g_sig_claims_lock);
        return ENOMEM;
    }
    struct sigaction ign;
    struct sigaction prev;
    memset(&ign, 0, sizeof(ign));
    memset(&prev, 0, sizeof(prev));
    ign.sa_handler = SIG_IGN;
    if (sigaction(sig, &ign, &prev) != 0) {
        int err = errno;
        os_unfair_lock_unlock(&g_sig_claims_lock);
        return err;
    }
    g_sig_claims[g_sig_claims_len++] = (SigClaim){ sig, 1u, prev };
    os_unfair_lock_unlock(&g_sig_claims_lock);
    return 0;
}

static void release_signal(int sig) {
    os_unfair_lock_lock(&g_sig_claims_lock);
    for (size_t i = 0; i < g_sig_claims_len; i++) {
        if (g_sig_claims[i].sig == sig) {
            if (g_sig_claims[i].refcount > 1u) {
                g_sig_claims[i].refcount--;
            } else {
                struct sigaction prev = g_sig_claims[i].prev;
                g_sig_claims[i] = g_sig_claims[g_sig_claims_len - 1u];
                g_sig_claims_len--;
                (void)sigaction(sig, &prev, NULL);
            }
            break;
        }
    }
    os_unfair_lock_unlock(&g_sig_claims_lock);
}

typedef struct {
    CFFileDescriptorRef cffd;
    CFRunLoopSourceRef source;
    CFRunLoopRef runloop;
} KqRunLoopWake;

static void kq_cffd_callback(CFFileDescriptorRef f, CFOptionFlags callBackTypes, void *info) {
    (void)f;
    (void)callBackTypes;
    (void)info;
    gary_wm_mac_wake_main_runloop();
}

static void kq_wake_attach(KqRunLoopWake *w, int kq) {
    memset(w, 0, sizeof(*w));
    CFRunLoopRef rl = CFRunLoopGetMain();
    if (rl == NULL) return;
    CFFileDescriptorRef cffd = CFFileDescriptorCreate(kCFAllocatorDefault, kq, false, kq_cffd_callback, NULL);
    if (cffd == NULL) return;
    CFRunLoopSourceRef src = CFFileDescriptorCreateRunLoopSource(kCFAllocatorDefault, cffd, 0);
    if (src == NULL) {
        CFFileDescriptorInvalidate(cffd);
        CFRelease(cffd);
        return;
    }
    CFRetain(rl);
    CFRunLoopAddSource(rl, src, kCFRunLoopCommonModes);
    CFFileDescriptorEnableCallBacks(cffd, kCFFileDescriptorReadCallBack);
    w->cffd = cffd;
    w->source = src;
    w->runloop = rl;
}

static void kq_wake_rearm(KqRunLoopWake *w) {
    if (w->cffd != NULL && CFFileDescriptorIsValid(w->cffd)) {
        CFFileDescriptorEnableCallBacks(w->cffd, kCFFileDescriptorReadCallBack);
    }
}

static void kq_wake_detach(KqRunLoopWake *w) {
    if (w->runloop != NULL && w->source != NULL) {
        CFRunLoopRemoveSource(w->runloop, w->source, kCFRunLoopCommonModes);
    }
    if (w->source != NULL) {
        CFRunLoopSourceInvalidate(w->source);
        CFRelease(w->source);
        w->source = NULL;
    }
    if (w->cffd != NULL) {
        CFFileDescriptorInvalidate(w->cffd);
        CFRelease(w->cffd);
        w->cffd = NULL;
    }
    if (w->runloop != NULL) {
        CFRelease(w->runloop);
        w->runloop = NULL;
    }
}

typedef struct {
    int kq;
    int signals[GARY_WM_MAX_SIGNALS];
    uint32_t sig_count;
    KqRunLoopWake rl_wake;
} SigWatcherHandle;

static int kq_change_checked(int kq, uintptr_t ident, int16_t filter, uint16_t flags, uint32_t fflags, void *udata) {
    struct kevent ch;
    struct kevent out;
    EV_SET(&ch, ident, filter, flags | EV_RECEIPT, fflags, 0, udata);
    out = ch;
    int n = kevent(kq, &ch, 1, &out, 1, NULL);
    if (n < 0) {
        return errno;
    }
    if (n == 1 && (out.flags & EV_ERROR) != 0 && out.data != 0) {
        return (int)out.data;
    }
    return 0;
}

static int create_wakeable_kqueue(int32_t *out_err) {
    int kq = kqueue();
    if (kq < 0) {
        if (out_err != NULL) *out_err = errno;
        return -1;
    }
    (void)fcntl(kq, F_SETFD, FD_CLOEXEC);
    int err = kq_change_checked(kq, 0u, EVFILT_USER, EV_ADD | EV_CLEAR, 0u, NULL);
    if (err != 0) {
        close(kq);
        if (out_err != NULL) *out_err = err;
        return -1;
    }
    return kq;
}

static int kq_wait_events(int kq, int64_t timeout_ms, struct kevent *evs, int cap, int *out_n) {
    struct timespec ts;
    struct timespec *tsp = NULL;
    if (timeout_ms >= 0) {
        ts.tv_sec = (time_t)(timeout_ms / 1000);
        ts.tv_nsec = (long)((timeout_ms % 1000) * 1000000L);
        tsp = &ts;
    }
    for (;;) {
        int n = kevent(kq, NULL, 0, evs, cap, tsp);
        if (n >= 0) {
            *out_n = n;
            return 0;
        }
        if (errno != EINTR) return errno;
    }
}

uint64_t gary_wm_mac_signal_watcher_create(const int32_t *sigs, uint64_t sigs_len, int32_t *out_err) {
    if (out_err != NULL) *out_err = 0;
    int kq = create_wakeable_kqueue(out_err);
    if (kq < 0) return 0u;
    int err = 0;
    SigWatcherHandle *h = (SigWatcherHandle *)calloc(1u, sizeof(SigWatcherHandle));
    if (h == NULL) {
        close(kq);
        if (out_err != NULL) *out_err = ENOMEM;
        return 0u;
    }
    h->kq = kq;
    for (uint64_t i = 0u; i < sigs_len && h->sig_count < GARY_WM_MAX_SIGNALS; i++) {
        int s = sigs[i];
        bool dup = false;
        for (uint32_t j = 0u; j < h->sig_count; j++) {
            if (h->signals[j] == s) {
                dup = true;
                break;
            }
        }
        if (dup) continue;
        err = kq_change_checked(kq, (uintptr_t)s, EVFILT_SIGNAL, EV_ADD, 0u, NULL);
        if (err != 0) {
            for (uint32_t j = 0u; j < h->sig_count; j++) {
                (void)kq_change_checked(kq, (uintptr_t)h->signals[j], EVFILT_SIGNAL, EV_DELETE, 0u, NULL);
                release_signal(h->signals[j]);
            }
            close(kq);
            free(h);
            if (out_err != NULL) *out_err = err;
            return 0u;
        }
        err = claim_signal(s);
        if (err != 0) {
            (void)kq_change_checked(kq, (uintptr_t)s, EVFILT_SIGNAL, EV_DELETE, 0u, NULL);
            for (uint32_t j = 0u; j < h->sig_count; j++) {
                (void)kq_change_checked(kq, (uintptr_t)h->signals[j], EVFILT_SIGNAL, EV_DELETE, 0u, NULL);
                release_signal(h->signals[j]);
            }
            close(kq);
            free(h);
            if (out_err != NULL) *out_err = err;
            return 0u;
        }
        h->signals[h->sig_count++] = s;
    }
    kq_wake_attach(&h->rl_wake, kq);
    return (uint64_t)(uintptr_t)h;
}

int32_t gary_wm_mac_signal_watcher_wake(uint64_t handle) {
    if (handle == 0u) return EINVAL;
    SigWatcherHandle *h = (SigWatcherHandle *)(uintptr_t)handle;
    return kq_change_checked(h->kq, 0u, EVFILT_USER, 0u, NOTE_TRIGGER, NULL);
}

int32_t gary_wm_mac_signal_watcher_wait(
    uint64_t handle,
    int64_t timeout_ms,
    int32_t *out_sigs,
    uint64_t out_cap,
    uint32_t *out_count,
    uint8_t *out_woken
) {
    if (out_count != NULL) *out_count = 0u;
    if (out_woken != NULL) *out_woken = 0u;
    if (handle == 0u || out_count == NULL || out_woken == NULL) return EINVAL;
    SigWatcherHandle *h = (SigWatcherHandle *)(uintptr_t)handle;
    struct kevent evs[32];
    int n = 0;
    int wait_err = kq_wait_events(h->kq, timeout_ms, evs, 32, &n);
    if (wait_err != 0) return wait_err;
    uint32_t count = 0u;
    uint8_t woken = 0u;
    for (int i = 0; i < n; i++) {
        if (evs[i].filter == EVFILT_USER) {
            woken = 1u;
        } else if (evs[i].filter == EVFILT_SIGNAL && out_sigs != NULL && count < out_cap) {
            out_sigs[count++] = (int32_t)evs[i].ident;
        }
    }
    *out_count = count;
    *out_woken = woken;
    kq_wake_rearm(&h->rl_wake);
    return 0;
}

void gary_wm_mac_signal_watcher_destroy(uint64_t handle) {
    if (handle == 0u) return;
    SigWatcherHandle *h = (SigWatcherHandle *)(uintptr_t)handle;
    kq_wake_detach(&h->rl_wake);
    for (uint32_t i = 0u; i < h->sig_count; i++) {
        (void)kq_change_checked(h->kq, (uintptr_t)h->signals[i], EVFILT_SIGNAL, EV_DELETE, 0u, NULL);
        release_signal(h->signals[i]);
    }
    close(h->kq);
    free(h);
}

typedef struct {
    uint64_t token;
    int fd;
} FsWatchSlot;

typedef struct {
    int kq;
    os_unfair_lock lock;
    FsWatchSlot slots[GARY_WM_MAX_WATCHES];
    uint32_t slot_count;
    uint64_t next_token;
    bool closed;
    KqRunLoopWake rl_wake;
} FsWatcherHandle;

uint8_t gary_wm_mac_file_identity(
    const uint8_t *path_ptr,
    uint64_t path_len,
    uint8_t evtonly,
    uint64_t *out_dev,
    uint64_t *out_ino
) {
    if (out_dev == NULL || out_ino == NULL) return 0u;
    char *path = dup_cstr_slice(path_ptr, path_len);
    if (path == NULL) return 0u;
    struct stat st;
    memset(&st, 0, sizeof(st));
    if (evtonly != 0u) {
        if (stat(path, &st) != 0 || S_ISFIFO(st.st_mode)) {
            free(path);
            return 0u;
        }
        int fd = open(path, O_EVTONLY | O_CLOEXEC);
        free(path);
        if (fd < 0) return 0u;
        int rc = fstat(fd, &st);
        close(fd);
        if (rc != 0) return 0u;
    } else {
        int rc = stat(path, &st);
        free(path);
        if (rc != 0) return 0u;
    }
    *out_dev = (uint64_t)st.st_dev;
    *out_ino = (uint64_t)st.st_ino;
    return 1u;
}

uint64_t gary_wm_mac_fs_watcher_create(int32_t *out_err) {
    if (out_err != NULL) *out_err = 0;
    int kq = create_wakeable_kqueue(out_err);
    if (kq < 0) return 0u;
    FsWatcherHandle *h = (FsWatcherHandle *)calloc(1u, sizeof(FsWatcherHandle));
    if (h == NULL) {
        close(kq);
        if (out_err != NULL) *out_err = ENOMEM;
        return 0u;
    }
    h->kq = kq;
    h->lock = OS_UNFAIR_LOCK_INIT;
    h->next_token = 1u;
    kq_wake_attach(&h->rl_wake, kq);
    return (uint64_t)(uintptr_t)h;
}

int32_t gary_wm_mac_fs_watcher_watch(
    uint64_t handle,
    const uint8_t *path_ptr,
    uint64_t path_len,
    uint64_t *out_token,
    uint64_t *out_dev,
    uint64_t *out_ino
) {
    if (handle == 0u || out_token == NULL || out_dev == NULL || out_ino == NULL) return EINVAL;
    char *path = dup_cstr_slice(path_ptr, path_len);
    if (path == NULL) return EINVAL;
    int fd = open(path, O_EVTONLY | O_CLOEXEC);
    free(path);
    if (fd < 0) {
        return errno;
    }
    struct stat st;
    memset(&st, 0, sizeof(st));
    if (fstat(fd, &st) != 0) {
        int err = errno;
        close(fd);
        return err;
    }

    FsWatcherHandle *h = (FsWatcherHandle *)(uintptr_t)handle;
    os_unfair_lock_lock(&h->lock);
    if (h->closed) {
        os_unfair_lock_unlock(&h->lock);
        close(fd);
        return ESHUTDOWN;
    }
    if (h->slot_count >= GARY_WM_MAX_WATCHES) {
        os_unfair_lock_unlock(&h->lock);
        close(fd);
        return ENOMEM;
    }
    uint64_t tok = h->next_token++;
    uint32_t watched_notes = (uint32_t)(0x7Fu & ~(uint32_t)NOTE_LINK);
    int err = kq_change_checked(h->kq, (uintptr_t)fd, EVFILT_VNODE, EV_ADD | EV_CLEAR, watched_notes, (void *)(uintptr_t)tok);
    if (err != 0) {
        os_unfair_lock_unlock(&h->lock);
        close(fd);
        return err;
    }
    h->slots[h->slot_count++] = (FsWatchSlot){ tok, fd };
    os_unfair_lock_unlock(&h->lock);
    *out_token = tok;
    *out_dev = (uint64_t)st.st_dev;
    *out_ino = (uint64_t)st.st_ino;
    return 0;
}

void gary_wm_mac_fs_watcher_unwatch(uint64_t handle, uint64_t token) {
    if (handle == 0u) return;
    FsWatcherHandle *h = (FsWatcherHandle *)(uintptr_t)handle;
    int fd_to_close = -1;
    os_unfair_lock_lock(&h->lock);
    for (uint32_t i = 0u; i < h->slot_count; i++) {
        if (h->slots[i].token == token) {
            fd_to_close = h->slots[i].fd;
            h->slots[i] = h->slots[h->slot_count - 1u];
            h->slot_count--;
            break;
        }
    }
    os_unfair_lock_unlock(&h->lock);
    if (fd_to_close >= 0) {
        close(fd_to_close);
    }
}

int32_t gary_wm_mac_fs_watcher_wake(uint64_t handle) {
    if (handle == 0u) return EINVAL;
    FsWatcherHandle *h = (FsWatcherHandle *)(uintptr_t)handle;
    return kq_change_checked(h->kq, 0u, EVFILT_USER, 0u, NOTE_TRIGGER, NULL);
}

int32_t gary_wm_mac_fs_watcher_close(uint64_t handle) {
    if (handle == 0u) return EINVAL;
    FsWatcherHandle *h = (FsWatcherHandle *)(uintptr_t)handle;
    os_unfair_lock_lock(&h->lock);
    h->closed = true;
    os_unfair_lock_unlock(&h->lock);
    return kq_change_checked(h->kq, 0u, EVFILT_USER, 0u, NOTE_TRIGGER, NULL);
}

int32_t gary_wm_mac_fs_watcher_wait(
    uint64_t handle,
    int64_t timeout_ms,
    uint64_t *out_tokens,
    uint64_t out_tokens_cap,
    uint32_t *out_notes,
    uint64_t out_notes_cap,
    uint32_t *out_count,
    uint8_t *out_kind
) {
    if (out_count != NULL) *out_count = 0u;
    if (out_kind != NULL) *out_kind = 2u;
    if (handle == 0u || out_count == NULL || out_kind == NULL) return EINVAL;
    FsWatcherHandle *h = (FsWatcherHandle *)(uintptr_t)handle;
    os_unfair_lock_lock(&h->lock);
    bool already_closed = h->closed;
    os_unfair_lock_unlock(&h->lock);
    if (already_closed) {
        *out_kind = 3u;
        return 0;
    }

    struct kevent evs[32];
    int n = 0;
    int wait_err = kq_wait_events(h->kq, timeout_ms, evs, 32, &n);
    if (wait_err != 0) return wait_err;

    uint32_t watched_notes = (uint32_t)(0x7Fu & ~(uint32_t)NOTE_LINK);
    uint32_t count = 0u;
    bool woken = false;
    uint64_t cap = out_tokens_cap < out_notes_cap ? out_tokens_cap : out_notes_cap;

    os_unfair_lock_lock(&h->lock);
    bool closed_now = h->closed;
    for (int i = 0; i < n; i++) {
        if (evs[i].filter == EVFILT_USER) {
            woken = true;
        } else if (evs[i].filter == EVFILT_VNODE) {
            uint64_t tok = (uint64_t)(uintptr_t)evs[i].udata;
            bool active = false;
            for (uint32_t j = 0u; j < h->slot_count; j++) {
                if (h->slots[j].token == tok) {
                    active = true;
                    break;
                }
            }
            uint32_t masked = evs[i].fflags & watched_notes;
            if (active && (closed_now || masked != 0u) && out_tokens != NULL && out_notes != NULL && count < cap) {
                out_tokens[count] = tok;
                out_notes[count] = masked;
                count++;
            }
        }
    }
    os_unfair_lock_unlock(&h->lock);

    *out_count = count;
    if (closed_now) {
        *out_kind = 3u;
    } else if (woken) {
        *out_kind = 1u;
    } else if (n == 0) {
        *out_kind = 2u;
    } else {
        *out_kind = 0u;
    }
    if (!closed_now) {
        kq_wake_rearm(&h->rl_wake);
    }
    return 0;
}

void gary_wm_mac_fs_watcher_destroy(uint64_t handle) {
    if (handle == 0u) return;
    FsWatcherHandle *h = (FsWatcherHandle *)(uintptr_t)handle;
    kq_wake_detach(&h->rl_wake);
    os_unfair_lock_lock(&h->lock);
    for (uint32_t i = 0u; i < h->slot_count; i++) {
        close(h->slots[i].fd);
    }
    h->slot_count = 0u;
    os_unfair_lock_unlock(&h->lock);
    close(h->kq);
    free(h);
}

int32_t gary_wm_mac_run_loop_run_for(double seconds, uint8_t return_after_source) {
    CFRunLoopRunResult r = CFRunLoopRunInMode(kCFRunLoopDefaultMode, seconds, return_after_source != 0u);
    return (int32_t)r;
}

void gary_wm_mac_run_loop_wake_main(void) {
    CFRunLoopRef rl = CFRunLoopGetMain();
    if (rl != NULL) {
        CFRunLoopWakeUp(rl);
    }
}
