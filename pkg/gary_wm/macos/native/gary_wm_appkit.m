#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#import <ServiceManagement/ServiceManagement.h>
#import <dlfcn.h>
#import <fcntl.h>
#import <math.h>
#import <os/lock.h>
#import <stdatomic.h>
#import <stdbool.h>
#import <stdint.h>
#import <stdlib.h>
#import <string.h>
#import <unistd.h>

static void appkit_set_nonblock_cloexec(int fd) {
    int fl = fcntl(fd, F_GETFL, 0);
    if (fl >= 0) (void)fcntl(fd, F_SETFL, fl | O_NONBLOCK);
    int fd_fl = fcntl(fd, F_GETFD, 0);
    if (fd_fl >= 0) (void)fcntl(fd, F_SETFD, fd_fl | FD_CLOEXEC);
}

static uint64_t copy_nsstring_utf8(NSString *s, uint8_t *buf, uint64_t cap) {
    if (s == nil || buf == NULL || cap == 0u) return 0u;
    NSData *data = [s dataUsingEncoding:NSUTF8StringEncoding];
    if (data == nil) return 0u;
    const uint8_t *bytes = (const uint8_t *)data.bytes;
    uint64_t len = (uint64_t)data.length;
    if (len > cap) {
        len = cap;
        uint64_t i = len;
        while (i > 0u && (bytes[i - 1u] & 0xC0u) == 0x80u) i--;
        if (i > 0u) {
            uint8_t lead = bytes[i - 1u];
            uint64_t need = (lead & 0x80u) == 0u ? 1u
                : (lead & 0xE0u) == 0xC0u ? 2u
                : (lead & 0xF0u) == 0xE0u ? 3u
                : (lead & 0xF8u) == 0xF0u ? 4u : 0u;
            if (need == 0u || (len - (i - 1u)) < need) len = i - 1u;
        } else {
            len = 0u;
        }
    }
    if (len > 0u) memcpy(buf, bytes, (size_t)len);
    return len;
}

static NSString *nsstring_from_slice(const uint8_t *ptr, uint64_t len) {
    if (ptr == NULL || len == 0u) return @"";
    NSString *s = [[NSString alloc] initWithBytes:ptr length:(NSUInteger)len encoding:NSUTF8StringEncoding];
    return s != nil ? s : @"";
}

uint8_t gary_wm_mac_app_set_activation_policy(uint32_t policy) {
    @autoreleasepool {
        NSApplicationActivationPolicy p = NSApplicationActivationPolicyRegular;
        if (policy == 1u) p = NSApplicationActivationPolicyAccessory;
        else if (policy == 2u) p = NSApplicationActivationPolicyProhibited;
        return [[NSApplication sharedApplication] setActivationPolicy:p] ? 1u : 0u;
    }
}

static os_unfair_lock g_wake_lock = OS_UNFAIR_LOCK_INIT;
static CFRunLoopSourceRef g_wake_source = NULL;
static CFRunLoopTimerRef g_wake_timer = NULL;
static _Atomic bool g_wake_pending = false;

static void wm_wake_perform(void *info) {
    (void)info;
}

static void wm_timer_fire(CFRunLoopTimerRef timer, void *info) {
    (void)timer;
    (void)info;
    atomic_store_explicit(&g_wake_pending, true, memory_order_release);
}

static void ensure_main_wake_source_installed(void) {
    os_unfair_lock_lock(&g_wake_lock);
    bool already = (g_wake_source != NULL && g_wake_timer != NULL);
    os_unfair_lock_unlock(&g_wake_lock);
    if (already) return;

    CFRunLoopRef main_rl = CFRunLoopGetMain();
    if (main_rl == NULL) return;

    CFRunLoopSourceContext sctx;
    memset(&sctx, 0, sizeof(sctx));
    sctx.version = 0;
    sctx.perform = wm_wake_perform;
    CFRunLoopSourceRef src = CFRunLoopSourceCreate(kCFAllocatorDefault, 0, &sctx);

    CFAbsoluteTime distant = CFAbsoluteTimeGetCurrent() + 86400.0 * 365.0;
    CFRunLoopTimerRef tmr = CFRunLoopTimerCreate(
        kCFAllocatorDefault,
        distant,
        86400.0 * 365.0,
        0,
        0,
        wm_timer_fire,
        NULL
    );

    os_unfair_lock_lock(&g_wake_lock);
    if (g_wake_source == NULL && src != NULL) {
        g_wake_source = src;
        CFRunLoopAddSource(main_rl, g_wake_source, kCFRunLoopCommonModes);
        src = NULL;
    }
    if (g_wake_timer == NULL && tmr != NULL) {
        g_wake_timer = tmr;
        CFRunLoopAddTimer(main_rl, g_wake_timer, kCFRunLoopCommonModes);
        tmr = NULL;
    }
    os_unfair_lock_unlock(&g_wake_lock);

    if (src != NULL) CFRelease(src);
    if (tmr != NULL) CFRelease(tmr);
}

void gary_wm_mac_wake_main_runloop(void) {
    atomic_store_explicit(&g_wake_pending, true, memory_order_release);
    os_unfair_lock_lock(&g_wake_lock);
    CFRunLoopSourceRef src = g_wake_source;
    if (src != NULL) CFRetain(src);
    os_unfair_lock_unlock(&g_wake_lock);
    if (src != NULL) {
        CFRunLoopSourceSignal(src);
        CFRelease(src);
    }
    CFRunLoopRef main_rl = CFRunLoopGetMain();
    if (main_rl != NULL) {
        CFRunLoopWakeUp(main_rl);
    }
}

void gary_wm_mac_schedule_next_wake(double delay_secs) {
    ensure_main_wake_source_installed();
    os_unfair_lock_lock(&g_wake_lock);
    CFRunLoopTimerRef tmr = g_wake_timer;
    if (tmr != NULL) CFRetain(tmr);
    os_unfair_lock_unlock(&g_wake_lock);
    if (tmr != NULL) {
        CFAbsoluteTime now = CFAbsoluteTimeGetCurrent();
        CFAbsoluteTime fire_at = (!isfinite(delay_secs) || delay_secs < 0.0)
            ? (now + 86400.0 * 365.0)
            : (now + delay_secs);
        CFRunLoopTimerSetNextFireDate(tmr, fire_at);
        CFRelease(tmr);
    }
}

static void drain_appkit_events_nonblocking(void) {
    @autoreleasepool {
        NSApplication *app = [NSApplication sharedApplication];
        if (app == nil) return;
        NSDate *past = [NSDate distantPast];
        bool dispatched = false;
        for (;;) {
            NSEvent *ev = [app nextEventMatchingMask:NSEventMaskAny
                                           untilDate:past
                                              inMode:NSDefaultRunLoopMode
                                             dequeue:YES];
            if (ev == nil) break;
            [app sendEvent:ev];
            dispatched = true;
        }
        if (dispatched) {
            [app updateWindows];
        }
    }
}

uint8_t gary_wm_mac_wait_runloop_once(double timeout_secs) {
    ensure_main_wake_source_installed();
    drain_appkit_events_nonblocking();
    (void)CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.0, false);
    drain_appkit_events_nonblocking();
    if (atomic_exchange_explicit(&g_wake_pending, false, memory_order_acq_rel)) {
        return 1u;
    }
    double wait_s = (isfinite(timeout_secs) && timeout_secs > 0.0) ? timeout_secs : 0.0;
    if (wait_s <= 0.0) {
        return 0u;
    }
    CFRunLoopRunResult res = CFRunLoopRunInMode(kCFRunLoopDefaultMode, wait_s, true);
    (void)CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.0, false);
    bool woke = atomic_exchange_explicit(&g_wake_pending, false, memory_order_acq_rel);
    drain_appkit_events_nonblocking();
    return (woke || res == kCFRunLoopRunHandledSource || res == kCFRunLoopRunStopped) ? 1u : 0u;
}

void gary_wm_mac_app_finish_launching(void) {
    ensure_main_wake_source_installed();
    @autoreleasepool {
        [[NSApplication sharedApplication] finishLaunching];
    }
}

void gary_wm_mac_app_run(void) {
    ensure_main_wake_source_installed();
    @autoreleasepool {
        [[NSApplication sharedApplication] run];
    }
}

void gary_wm_mac_app_pump_events_once(double timeout_secs) {
    (void)gary_wm_mac_wait_runloop_once(timeout_secs);
}

void gary_wm_mac_app_reply_should_terminate(uint8_t should_terminate) {
    @autoreleasepool {
        [[NSApplication sharedApplication] replyToApplicationShouldTerminate:should_terminate != 0u];
    }
}

void gary_wm_mac_app_terminate(void) {
    @autoreleasepool {
        [[NSApplication sharedApplication] terminate:nil];
    }
}

void gary_wm_mac_app_beep(void) {
    NSBeep();
}

void gary_wm_mac_app_open_url_or_path(const uint8_t *ptr, uint64_t len) {
    if (ptr == NULL || len == 0u) return;
    @autoreleasepool {
        NSString *s = nsstring_from_slice(ptr, len);
        NSURL *url = [s hasPrefix:@"/"] ? [NSURL fileURLWithPath:s] : [NSURL URLWithString:s];
        if (url != nil) {
            [[NSWorkspace sharedWorkspace] openURL:url];
        }
    }
}

uint8_t gary_wm_mac_app_default_bool(const uint8_t *key_ptr, uint64_t key_len) {
    @autoreleasepool {
        NSString *k = nsstring_from_slice(key_ptr, key_len);
        return [[NSUserDefaults standardUserDefaults] boolForKey:k] ? 1u : 0u;
    }
}

void gary_wm_mac_app_set_default_bool(const uint8_t *key_ptr, uint64_t key_len, uint8_t value) {
    @autoreleasepool {
        NSString *k = nsstring_from_slice(key_ptr, key_len);
        [[NSUserDefaults standardUserDefaults] setBool:(value != 0u) forKey:k];
    }
}

uint8_t gary_wm_mac_app_set_login_item(
    uint8_t wanted,
    uint8_t *err_buf,
    uint64_t err_cap,
    uint64_t *out_err_len
) {
    if (out_err_len != NULL) *out_err_len = 0u;
    @autoreleasepool {
        if ([[NSBundle mainBundle] bundleIdentifier] == nil) {
            return 1u;
        }
        SMAppService *svc = [SMAppService mainAppService];
        if (svc == nil) {
            return 1u;
        }
        bool is_enabled = svc.status == SMAppServiceStatusEnabled;
        if ((wanted != 0u) == is_enabled) {
            return 1u;
        }
        NSError *err = nil;
        BOOL ok = wanted != 0u ? [svc registerAndReturnError:&err] : [svc unregisterAndReturnError:&err];
        if (!ok) {
            if (err != nil && err_buf != NULL && out_err_len != NULL) {
                *out_err_len = copy_nsstring_utf8(err.localizedDescription, err_buf, err_cap);
            }
            return 0u;
        }
        return 1u;
    }
}

void gary_wm_mac_bundle_info(
    uint8_t *id_buf, uint64_t id_cap, uint64_t *out_id_len, uint8_t *has_id,
    uint8_t *ver_buf, uint64_t ver_cap, uint64_t *out_ver_len, uint8_t *has_ver,
    uint8_t *bld_buf, uint64_t bld_cap, uint64_t *out_bld_len, uint8_t *has_bld
) {
    if (out_id_len) *out_id_len = 0u;
    if (has_id) *has_id = 0u;
    if (out_ver_len) *out_ver_len = 0u;
    if (has_ver) *has_ver = 0u;
    if (out_bld_len) *out_bld_len = 0u;
    if (has_bld) *has_bld = 0u;
    @autoreleasepool {
        NSBundle *main = [NSBundle mainBundle];
        NSString *bid = [main bundleIdentifier];
        if (bid != nil && has_id && out_id_len) {
            *has_id = 1u;
            *out_id_len = copy_nsstring_utf8(bid, id_buf, id_cap);
        }
        NSDictionary *info = [main infoDictionary];
        id v = info[@"CFBundleShortVersionString"];
        if ([v isKindOfClass:[NSString class]] && has_ver && out_ver_len) {
            *has_ver = 1u;
            *out_ver_len = copy_nsstring_utf8((NSString *)v, ver_buf, ver_cap);
        }
        id b = info[@"CFBundleVersion"];
        if ([b isKindOfClass:[NSString class]] && has_bld && out_bld_len) {
            *has_bld = 1u;
            *out_bld_len = copy_nsstring_utf8((NSString *)b, bld_buf, bld_cap);
        }
    }
}

uint64_t gary_wm_mac_home_directory(uint8_t *out_buf, uint64_t out_cap) {
    @autoreleasepool {
        return copy_nsstring_utf8(NSHomeDirectory(), out_buf, out_cap);
    }
}

uint64_t gary_wm_mac_temp_directory(uint8_t *out_buf, uint64_t out_cap) {
    @autoreleasepool {
        return copy_nsstring_utf8(NSTemporaryDirectory(), out_buf, out_cap);
    }
}

int32_t gary_wm_mac_frontmost_pid(void) {
    @autoreleasepool {
        NSRunningApplication *app = [[NSWorkspace sharedWorkspace] frontmostApplication];
        return app != nil ? (int32_t)app.processIdentifier : 0;
    }
}

uint8_t gary_wm_mac_activate_app(int32_t pid) {
    if (pid <= 0) return 0u;
    @autoreleasepool {
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:(pid_t)pid];
        if (app == nil) return 0u;
        return [app activateWithOptions:0] ? 1u : 0u;
    }
}

uint8_t gary_wm_mac_running_app_info(
    int32_t pid,
    uint8_t *bid_buf, uint64_t bid_cap, uint64_t *out_bid_len, uint8_t *has_bid,
    uint8_t *name_buf, uint64_t name_cap, uint64_t *out_name_len, uint8_t *has_name,
    uint8_t *out_hidden,
    uint8_t *out_terminated,
    int64_t *out_launch_micros,
    uint8_t *has_launch,
    uint32_t *out_policy
) {
    if (pid <= 0) return 0u;
    @autoreleasepool {
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:(pid_t)pid];
        if (app == nil) return 0u;
        if (out_bid_len) *out_bid_len = 0u;
        if (has_bid) *has_bid = 0u;
        if (out_name_len) *out_name_len = 0u;
        if (has_name) *has_name = 0u;
        if (app.bundleIdentifier != nil && has_bid && out_bid_len) {
            *has_bid = 1u;
            *out_bid_len = copy_nsstring_utf8(app.bundleIdentifier, bid_buf, bid_cap);
        }
        if (app.localizedName != nil && has_name && out_name_len) {
            *has_name = 1u;
            *out_name_len = copy_nsstring_utf8(app.localizedName, name_buf, name_cap);
        }
        if (out_hidden) *out_hidden = app.hidden ? 1u : 0u;
        if (out_terminated) *out_terminated = app.terminated ? 1u : 0u;
        if (has_launch) *has_launch = 0u;
        if (out_launch_micros) *out_launch_micros = 0;
        NSDate *ld = app.launchDate;
        if (ld != nil && has_launch && out_launch_micros) {
            double m = round([ld timeIntervalSince1970] * 1000000.0);
            *has_launch = 1u;
            *out_launch_micros = isnan(m) ? 0 : (int64_t)m;
        }
        if (out_policy) {
            NSApplicationActivationPolicy pol = app.activationPolicy;
            if (pol == NSApplicationActivationPolicyRegular) *out_policy = 0u;
            else if (pol == NSApplicationActivationPolicyAccessory) *out_policy = 1u;
            else *out_policy = 2u;
        }
        return 1u;
    }
}

uint32_t gary_wm_mac_running_apps_by_bundle(
    const uint8_t *bid_ptr, uint64_t bid_len,
    int32_t *out_pids, uint64_t out_cap
) {
    if (bid_ptr == NULL || bid_len == 0u || out_pids == NULL || out_cap == 0u) return 0u;
    @autoreleasepool {
        NSString *bid = nsstring_from_slice(bid_ptr, bid_len);
        NSArray<NSRunningApplication *> *apps = [NSRunningApplication runningApplicationsWithBundleIdentifier:bid];
        uint32_t count = 0u;
        for (NSRunningApplication *app in apps) {
            if ((uint64_t)count >= out_cap) break;
            pid_t p = app.processIdentifier;
            if (p > 0) out_pids[count++] = (int32_t)p;
        }
        return count;
    }
}

uint8_t gary_wm_mac_process_bundle_and_launch(
    int32_t pid,
    uint8_t *bid_buf, uint64_t bid_cap, uint64_t *out_bid_len, uint8_t *has_bid,
    double *out_launch_secs, uint8_t *has_launch
) {
    if (pid <= 0) return 0u;
    @autoreleasepool {
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:(pid_t)pid];
        if (app == nil) return 0u;
        if (out_bid_len) *out_bid_len = 0u;
        if (has_bid) *has_bid = 0u;
        if (has_launch) *has_launch = 0u;
        if (out_launch_secs) *out_launch_secs = 0.0;
        if (app.bundleIdentifier != nil && has_bid && out_bid_len) {
            *has_bid = 1u;
            *out_bid_len = copy_nsstring_utf8(app.bundleIdentifier, bid_buf, bid_cap);
        }
        NSDate *ld = app.launchDate;
        if (ld != nil && has_launch && out_launch_secs) {
            double t = [ld timeIntervalSince1970];
            if (isfinite(t)) {
                *has_launch = 1u;
                *out_launch_secs = t;
            }
        }
        return 1u;
    }
}

static int32_t suite_bool_default(NSString *suite, NSString *key) {
    NSUserDefaults *defaults = [[NSUserDefaults alloc] initWithSuiteName:suite];
    if (defaults == nil) return -1;
    id obj = [defaults objectForKey:key];
    if (![obj isKindOfClass:[NSNumber class]]) return -1;
    return [(NSNumber *)obj boolValue] ? 1 : 0;
}

static bool suite_int_default(NSString *suite, NSString *key, int64_t *out_val) {
    NSUserDefaults *defaults = [[NSUserDefaults alloc] initWithSuiteName:suite];
    if (defaults == nil) return false;
    id obj = [defaults objectForKey:key];
    if (![obj isKindOfClass:[NSNumber class]]) return false;
    *out_val = (int64_t)[(NSNumber *)obj integerValue];
    return true;
}

int32_t gary_wm_mac_stage_manager_enabled(void) {
    @autoreleasepool {
        return suite_bool_default(@"com.apple.WindowManager", @"GloballyEnabled");
    }
}

int32_t gary_wm_mac_expose_group_apps(void) {
    @autoreleasepool {
        return suite_bool_default(@"com.apple.dock", @"expose-group-apps");
    }
}

int32_t gary_wm_mac_native_horiz_swipe_enabled(uint8_t fingers) {
    @autoreleasepool {
        NSString *key = nil;
        if (fingers == 3u) key = @"TrackpadThreeFingerHorizSwipeGesture";
        else if (fingers == 4u) key = @"TrackpadFourFingerHorizSwipeGesture";
        else return -1;
        NSArray<NSString *> *domains = @[
            @"com.apple.AppleMultitouchTrackpad",
            @"com.apple.driver.AppleBluetoothMultitouch.trackpad",
        ];
        bool seen = false;
        for (NSString *dom in domains) {
            int64_t val = 0;
            if (suite_int_default(dom, key, &val)) {
                seen = true;
                if (val > 0) return 1;
            }
        }
        return seen ? 0 : -1;
    }
}

typedef uint8_t (*FnIsSecureEventInputEnabled)(void);
typedef uint32_t (*FnIORegistryGetRootEntry)(uint32_t main_port);
typedef CFTypeRef (*FnIORegistryEntryCreateCFProperty)(uint32_t entry, CFStringRef key, CFAllocatorRef alloc, uint32_t opts);
typedef int32_t (*FnIOObjectRelease)(uint32_t obj);

static int32_t secure_input_pid_from_iokit(void) {
    static dispatch_once_t once;
    static FnIORegistryGetRootEntry s_root = NULL;
    static FnIORegistryEntryCreateCFProperty s_prop = NULL;
    static FnIOObjectRelease s_rel = NULL;
    dispatch_once(&once, ^{
        void *h = dlopen("/System/Library/Frameworks/IOKit.framework/IOKit", RTLD_LAZY);
        if (h != NULL) {
            s_root = (FnIORegistryGetRootEntry)dlsym(h, "IORegistryGetRootEntry");
            s_prop = (FnIORegistryEntryCreateCFProperty)dlsym(h, "IORegistryEntryCreateCFProperty");
            s_rel = (FnIOObjectRelease)dlsym(h, "IOObjectRelease");
        }
    });
    if (s_root == NULL || s_prop == NULL || s_rel == NULL) return 0;
    uint32_t root = s_root(0u);
    if (root == 0u) return 0;
    CFTypeRef prop = s_prop(root, CFSTR("IOConsoleUsers"), NULL, 0u);
    (void)s_rel(root);
    if (prop == NULL) return 0;
    int32_t pid = 0;
    if (CFGetTypeID(prop) == CFArrayGetTypeID()) {
        CFArrayRef arr = (CFArrayRef)prop;
        CFIndex n = CFArrayGetCount(arr);
        for (CFIndex i = 0; i < n && pid == 0; i++) {
            CFTypeRef item = CFArrayGetValueAtIndex(arr, i);
            if (item == NULL || CFGetTypeID(item) != CFDictionaryGetTypeID()) continue;
            CFTypeRef v = CFDictionaryGetValue((CFDictionaryRef)item, CFSTR("kCGSSessionSecureInputPID"));
            if (v != NULL && CFGetTypeID(v) == CFNumberGetTypeID()) {
                int32_t p = 0;
                if (CFNumberGetValue((CFNumberRef)v, kCFNumberSInt32Type, &p) && p > 0) {
                    pid = p;
                }
            }
        }
    }
    CFRelease(prop);
    return pid;
}

uint8_t gary_wm_mac_secure_event_input(int32_t *out_pid) {
    if (out_pid != NULL) *out_pid = 0;
    static dispatch_once_t once;
    static FnIsSecureEventInputEnabled s_fn = NULL;
    dispatch_once(&once, ^{
        void *p = dlsym(RTLD_DEFAULT, "IsSecureEventInputEnabled");
        if (p == NULL) {
            void *h = dlopen("/System/Library/Frameworks/Carbon.framework/Versions/A/Frameworks/HIToolbox.framework/HIToolbox", RTLD_LAZY);
            if (h != NULL) p = dlsym(h, "IsSecureEventInputEnabled");
        }
        s_fn = (FnIsSecureEventInputEnabled)p;
    });
    if (s_fn == NULL || s_fn() == 0u) {
        return 0u;
    }
    int32_t pid = 0;
    CFDictionaryRef sess = CGSessionCopyCurrentDictionary();
    if (sess != NULL) {
        CFTypeRef v = CFDictionaryGetValue(sess, CFSTR("kCGSSessionSecureInputPID"));
        if (v != NULL && CFGetTypeID(v) == CFNumberGetTypeID()) {
            int32_t p = 0;
            if (CFNumberGetValue((CFNumberRef)v, kCFNumberSInt32Type, &p) && p > 0) {
                pid = p;
            }
        }
        CFRelease(sess);
    }
    if (pid == 0) {
        pid = secure_input_pid_from_iokit();
    }
    if (out_pid != NULL) *out_pid = pid;
    return 1u;
}

void gary_wm_mac_assistive_technology(uint8_t *out_voiceover, uint8_t *out_switch_ctrl) {
    @autoreleasepool {
        NSWorkspace *ws = [NSWorkspace sharedWorkspace];
        if (out_voiceover) *out_voiceover = ws.isVoiceOverEnabled ? 1u : 0u;
        if (out_switch_ctrl) *out_switch_ctrl = ws.isSwitchControlEnabled ? 1u : 0u;
    }
}

uint8_t gary_wm_mac_reduce_motion(void) {
    @autoreleasepool {
        return [[NSWorkspace sharedWorkspace] accessibilityDisplayShouldReduceMotion] ? 1u : 0u;
    }
}

uint8_t gary_wm_mac_increase_contrast(void) {
    @autoreleasepool {
        return [[NSWorkspace sharedWorkspace] accessibilityDisplayShouldIncreaseContrast] ? 1u : 0u;
    }
}

uint32_t gary_wm_mac_screens_count(void) {
    @autoreleasepool {
        return (uint32_t)[[NSScreen screens] count];
    }
}

uint8_t gary_wm_mac_screen_info(
    uint32_t index,
    uint32_t *out_display_number,
    uint8_t *has_display_number,
    double *out_nums,
    uint64_t out_nums_len,
    uint8_t *name_buf,
    uint64_t name_cap,
    uint64_t *out_name_len
) {
    if (out_nums == NULL || out_nums_len < 9u || out_name_len == NULL ||
        out_display_number == NULL || has_display_number == NULL) {
        return 0u;
    }
    @autoreleasepool {
        NSArray<NSScreen *> *screens = [NSScreen screens];
        if ((NSUInteger)index >= screens.count) return 0u;
        NSScreen *s = screens[(NSUInteger)index];
        id num = s.deviceDescription[@"NSScreenNumber"];
        if ([num isKindOfClass:[NSNumber class]]) {
            *has_display_number = 1u;
            *out_display_number = [(NSNumber *)num unsignedIntValue];
        } else {
            *has_display_number = 0u;
            *out_display_number = 0u;
        }
        NSRect f = s.frame;
        NSRect vf = s.visibleFrame;
        out_nums[0] = f.origin.x;
        out_nums[1] = f.origin.y;
        out_nums[2] = f.size.width;
        out_nums[3] = f.size.height;
        out_nums[4] = vf.origin.x;
        out_nums[5] = vf.origin.y;
        out_nums[6] = vf.size.width;
        out_nums[7] = vf.size.height;
        out_nums[8] = s.backingScaleFactor;
        *out_name_len = copy_nsstring_utf8(s.localizedName, name_buf, name_cap);
        return 1u;
    }
}

double gary_wm_mac_primary_screen_height(void) {
    @autoreleasepool {
        NSScreen *first = [[NSScreen screens] firstObject];
        return first != nil ? first.frame.size.height : 0.0;
    }
}

uint8_t gary_wm_mac_screen_refresh_interval_ns(uint64_t *out_ns) {
    if (out_ns == NULL) return 0u;
    @autoreleasepool {
        NSTimeInterval best_secs = 0.0;
        for (NSScreen *s in [NSScreen screens]) {
            NSTimeInterval secs = s.minimumRefreshInterval;
            if (isfinite(secs) && secs > 0.0 && (best_secs == 0.0 || secs < best_secs)) {
                best_secs = secs;
            }
        }
        if (best_secs <= 0.0) {
            NSScreen *screen = [NSScreen mainScreen];
            if (screen != nil) {
                NSTimeInterval secs = screen.minimumRefreshInterval;
                if (isfinite(secs) && secs > 0.0) best_secs = secs;
            }
        }
        if (best_secs <= 0.0) return 0u;
        *out_ns = (uint64_t)llround(best_secs * 1000000000.0);
        return 1u;
    }
}

uint8_t gary_wm_mac_screens_have_separate_spaces(void) {
    @autoreleasepool {
        return [NSScreen screensHaveSeparateSpaces] ? 1u : 0u;
    }
}

uint8_t gary_wm_mac_is_loginwindow_frontmost(void) {
    @autoreleasepool {
        NSRunningApplication *app = [[NSWorkspace sharedWorkspace] frontmostApplication];
        return app != nil && [app.bundleIdentifier isEqualToString:@"com.apple.loginwindow"] ? 1u : 0u;
    }
}

uint8_t gary_wm_mac_is_screen_locked(void) {
    CFDictionaryRef sess = CGSessionCopyCurrentDictionary();
    if (sess != NULL) {
        CFTypeRef val = CFDictionaryGetValue(sess, CFSTR("CGSSessionScreenIsLocked"));
        if (val != NULL) {
            if (CFGetTypeID(val) == CFBooleanGetTypeID()) {
                uint8_t locked = CFBooleanGetValue((CFBooleanRef)val) ? 1u : 0u;
                CFRelease(sess);
                return locked;
            }
            if (CFGetTypeID(val) == CFNumberGetTypeID()) {
                int64_t n = 0;
                if (CFNumberGetValue((CFNumberRef)val, kCFNumberSInt64Type, &n)) {
                    CFRelease(sess);
                    return n != 0 ? 1u : 0u;
                }
            }
        }
        CFRelease(sess);
    }
    return gary_wm_mac_is_loginwindow_frontmost();
}

void gary_wm_mac_read_appearance(
    uint8_t *out_dark,
    double *out_rgba,
    uint64_t out_rgba_len,
    uint8_t *out_increase_contrast
) {
    if (out_dark) *out_dark = 0u;
    if (out_rgba && out_rgba_len >= 4u) {
        out_rgba[0] = 0.0;
        out_rgba[1] = 0.478;
        out_rgba[2] = 1.0;
        out_rgba[3] = 1.0;
    }
    if (out_increase_contrast) *out_increase_contrast = 0u;
    @autoreleasepool {
        NSAppearance *app = [[NSApplication sharedApplication] effectiveAppearance];
        NSAppearanceName match = [app bestMatchFromAppearancesWithNames:@[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]];
        if (out_dark) *out_dark = [match isEqualToString:NSAppearanceNameDarkAqua] ? 1u : 0u;
        __block double rr = 0.0;
        __block double gg = 0.478;
        __block double bb = 1.0;
        __block double aa = 1.0;
        [app performAsCurrentDrawingAppearance:^{
            NSColor *c = [[NSColor controlAccentColor] colorUsingColorSpace:[NSColorSpace sRGBColorSpace]];
            if (c != nil) {
                double r = c.redComponent;
                double g = c.greenComponent;
                double b = c.blueComponent;
                double a = c.alphaComponent;
                if (!isnan(r) && !isnan(g) && !isnan(b) && !isnan(a)) {
                    rr = fmin(fmax(r, 0.0), 1.0);
                    gg = fmin(fmax(g, 0.0), 1.0);
                    bb = fmin(fmax(b, 0.0), 1.0);
                    aa = fmin(fmax(a, 0.0), 1.0);
                }
            }
        }];
        if (out_rgba && out_rgba_len >= 4u) {
            out_rgba[0] = rr;
            out_rgba[1] = gg;
            out_rgba[2] = bb;
            out_rgba[3] = aa;
        }
        if (out_increase_contrast) {
            *out_increase_contrast = [[NSWorkspace sharedWorkspace] accessibilityDisplayShouldIncreaseContrast] ? 1u : 0u;
        }
    }
}

enum {
    OBS_RING_CAP = 128u,
    OBS_RING_MASK = OBS_RING_CAP - 1u,
};

typedef struct {
    uint32_t kind;
    uint32_t aux_u32;
    int32_t aux_i32;
} ObsEvent;

@interface GaryWmObsQueue : NSObject {
@public
    os_unfair_lock _lock;
    ObsEvent _ring[OBS_RING_CAP];
    uint32_t _head;
    uint32_t _tail;
    uint32_t _len;
    int _wake_read_fd;
    int _wake_write_fd;
    bool _stopped;
}
- (void)pushKind:(uint32_t)kind auxU32:(uint32_t)auxU32 auxI32:(int32_t)auxI32;
- (uint8_t)popKind:(uint32_t *)outKind auxU32:(uint32_t *)outU32 auxI32:(int32_t *)outI32;
- (int32_t)wakeReadFd;
- (void)stop;
@end

@implementation GaryWmObsQueue
- (instancetype)init {
    self = [super init];
    if (self != nil) {
        _lock = OS_UNFAIR_LOCK_INIT;
        _wake_read_fd = -1;
        _wake_write_fd = -1;
        _stopped = false;
        int fds[2] = { -1, -1 };
        if (pipe(fds) == 0) {
            appkit_set_nonblock_cloexec(fds[0]);
            appkit_set_nonblock_cloexec(fds[1]);
            _wake_read_fd = fds[0];
            _wake_write_fd = fds[1];
        }
    }
    return self;
}

- (void)pushKind:(uint32_t)kind auxU32:(uint32_t)auxU32 auxI32:(int32_t)auxI32 {
    int wfd = -1;
    bool pushed = false;
    os_unfair_lock_lock(&_lock);
    if (!_stopped) {
        if (_len < OBS_RING_CAP) {
            _ring[_tail] = (ObsEvent){ kind, auxU32, auxI32 };
            _tail = (_tail + 1u) & OBS_RING_MASK;
            _len++;
        }
        wfd = _wake_write_fd;
        pushed = true;
    }
    os_unfair_lock_unlock(&_lock);
    if (wfd >= 0) {
        uint8_t b = 1u;
        ssize_t w = write(wfd, &b, 1u);
        (void)w;
    }
    if (pushed) {
        gary_wm_mac_wake_main_runloop();
    }
}

- (uint8_t)popKind:(uint32_t *)outKind auxU32:(uint32_t *)outU32 auxI32:(int32_t *)outI32 {
    if (outKind == NULL || outU32 == NULL || outI32 == NULL) return 0u;
    os_unfair_lock_lock(&_lock);
    if (_len == 0u) {
        os_unfair_lock_unlock(&_lock);
        return 0u;
    }
    ObsEvent ev = _ring[_head];
    _head = (_head + 1u) & OBS_RING_MASK;
    _len--;
    os_unfair_lock_unlock(&_lock);
    *outKind = ev.kind;
    *outU32 = ev.aux_u32;
    *outI32 = ev.aux_i32;
    return 1u;
}

- (int32_t)wakeReadFd {
    return _wake_read_fd;
}

- (void)stop {
    os_unfair_lock_lock(&_lock);
    _stopped = true;
    os_unfair_lock_unlock(&_lock);
}

- (void)dealloc {
    if (_wake_read_fd >= 0) close(_wake_read_fd);
    if (_wake_write_fd >= 0) close(_wake_write_fd);
}
@end

@interface GaryWmAppDelegate : NSObject <NSApplicationDelegate> {
@public
    GaryWmObsQueue *_queue;
    uint8_t _terminate_later;
}
@end

@implementation GaryWmAppDelegate
- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    (void)notification;
    GaryWmAppDelegate *keep = self;
    (void)keep;
    [_queue pushKind:1u auxU32:0u auxI32:0];
}

- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)sender {
    (void)sender;
    GaryWmAppDelegate *keep = self;
    (void)keep;
    [_queue pushKind:2u auxU32:0u auxI32:0];
    return _terminate_later != 0u ? NSTerminateLater : NSTerminateNow;
}
@end

typedef struct {
    void *queue_retained;
    void *delegate_retained;
} AppDelegateHandle;

uint64_t gary_wm_mac_app_delegate_install(uint8_t terminate_later) {
    @autoreleasepool {
        GaryWmObsQueue *q = [[GaryWmObsQueue alloc] init];
        if (q == nil) return 0u;
        AppDelegateHandle *h = (AppDelegateHandle *)calloc(1u, sizeof(AppDelegateHandle));
        if (h == NULL) return 0u;
        GaryWmAppDelegate *del = [[GaryWmAppDelegate alloc] init];
        del->_queue = q;
        del->_terminate_later = terminate_later;
        [[NSApplication sharedApplication] setDelegate:del];
        h->queue_retained = (__bridge_retained void *)q;
        h->delegate_retained = (__bridge_retained void *)del;
        return (uint64_t)(uintptr_t)h;
    }
}

int32_t gary_wm_mac_app_delegate_wake_fd(uint64_t handle) {
    if (handle == 0u) return -1;
    AppDelegateHandle *h = (AppDelegateHandle *)(uintptr_t)handle;
    return [(__bridge GaryWmObsQueue *)h->queue_retained wakeReadFd];
}

uint8_t gary_wm_mac_app_delegate_pop(uint64_t handle, uint32_t *out_event) {
    if (handle == 0u || out_event == NULL) return 0u;
    AppDelegateHandle *h = (AppDelegateHandle *)(uintptr_t)handle;
    uint32_t u = 0u;
    int32_t i = 0;
    return [(__bridge GaryWmObsQueue *)h->queue_retained popKind:out_event auxU32:&u auxI32:&i];
}

void gary_wm_mac_app_delegate_destroy(uint64_t handle) {
    if (handle == 0u) return;
    AppDelegateHandle *h = (AppDelegateHandle *)(uintptr_t)handle;
    @autoreleasepool {
        [[NSApplication sharedApplication] setDelegate:nil];
        GaryWmObsQueue *q = (__bridge_transfer GaryWmObsQueue *)h->queue_retained;
        GaryWmAppDelegate *del = (__bridge_transfer GaryWmAppDelegate *)h->delegate_retained;
        (void)del;
        [q stop];
    }
    free(h);
}

typedef struct {
    void *queue_retained;
} ReconfigObsHandle;

static void cg_reconfig_cb(CGDirectDisplayID display, CGDisplayChangeSummaryFlags flags, void *user_info) {
    if ((flags & kCGDisplayBeginConfigurationFlag) != 0u) return;
    ReconfigObsHandle *h = (ReconfigObsHandle *)user_info;
    if (h != NULL && h->queue_retained != NULL) {
        [(__bridge GaryWmObsQueue *)h->queue_retained pushKind:(uint32_t)display auxU32:(uint32_t)flags auxI32:0];
    }
}

uint64_t gary_wm_mac_display_reconfig_create(int32_t *out_err) {
    if (out_err) *out_err = 0;
    @autoreleasepool {
        GaryWmObsQueue *q = [[GaryWmObsQueue alloc] init];
        if (q == nil) {
            if (out_err) *out_err = -1;
            return 0u;
        }
        ReconfigObsHandle *h = (ReconfigObsHandle *)calloc(1u, sizeof(ReconfigObsHandle));
        if (h == NULL) {
            if (out_err) *out_err = -1;
            return 0u;
        }
        h->queue_retained = (__bridge_retained void *)q;
        CGError err = CGDisplayRegisterReconfigurationCallback(cg_reconfig_cb, h);
        if (err != kCGErrorSuccess) {
            GaryWmObsQueue *drop_q = (__bridge_transfer GaryWmObsQueue *)h->queue_retained;
            [drop_q stop];
            free(h);
            if (out_err) *out_err = (int32_t)err;
            return 0u;
        }
        return (uint64_t)(uintptr_t)h;
    }
}

int32_t gary_wm_mac_display_reconfig_wake_fd(uint64_t handle) {
    if (handle == 0u) return -1;
    ReconfigObsHandle *h = (ReconfigObsHandle *)(uintptr_t)handle;
    return [(__bridge GaryWmObsQueue *)h->queue_retained wakeReadFd];
}

uint8_t gary_wm_mac_display_reconfig_pop(uint64_t handle, uint32_t *out_display, uint32_t *out_flags) {
    if (handle == 0u || out_display == NULL || out_flags == NULL) return 0u;
    ReconfigObsHandle *h = (ReconfigObsHandle *)(uintptr_t)handle;
    int32_t unused = 0;
    return [(__bridge GaryWmObsQueue *)h->queue_retained popKind:out_display auxU32:out_flags auxI32:&unused];
}

void gary_wm_mac_display_reconfig_destroy(uint64_t handle) {
    if (handle == 0u) return;
    ReconfigObsHandle *h = (ReconfigObsHandle *)(uintptr_t)handle;
    CGDisplayRemoveReconfigurationCallback(cg_reconfig_cb, h);
    @autoreleasepool {
        GaryWmObsQueue *q = (__bridge_transfer GaryWmObsQueue *)h->queue_retained;
        [q stop];
    }
    free(h);
}

typedef struct {
    void *queue_retained;
    void *tokens_retained;
    void *centers_retained;
} PowerObsHandle;

uint64_t gary_wm_mac_power_observer_create(void) {
    @autoreleasepool {
        GaryWmObsQueue *q = [[GaryWmObsQueue alloc] init];
        if (q == nil) return 0u;
        PowerObsHandle *h = (PowerObsHandle *)calloc(1u, sizeof(PowerObsHandle));
        if (h == NULL) return 0u;
        NSNotificationCenter *ws_c = [[NSWorkspace sharedWorkspace] notificationCenter];
        NSNotificationCenter *dist_c = [NSDistributedNotificationCenter defaultCenter];
        NSOperationQueue *mq = [NSOperationQueue mainQueue];
        NSMutableArray *tokens = [NSMutableArray arrayWithCapacity:8];
        NSMutableArray *centers = [NSMutableArray arrayWithCapacity:8];

        NSArray<NSNotificationName> *ws_names = @[
            NSWorkspaceWillSleepNotification,
            NSWorkspaceDidWakeNotification,
            NSWorkspaceScreensDidSleepNotification,
            NSWorkspaceScreensDidWakeNotification,
            NSWorkspaceSessionDidResignActiveNotification,
            NSWorkspaceSessionDidBecomeActiveNotification,
        ];
        for (NSUInteger i = 0; i < ws_names.count; i++) {
            uint32_t ev_kind = (uint32_t)i;
            id tok = [ws_c addObserverForName:ws_names[i] object:nil queue:mq usingBlock:^(NSNotification *note) {
                (void)note;
                [q pushKind:ev_kind auxU32:0u auxI32:0];
            }];
            [tokens addObject:tok];
            [centers addObject:ws_c];
        }
        NSArray<NSNotificationName> *dist_names = @[
            @"com.apple.screenIsLocked",
            @"com.apple.screenIsUnlocked",
        ];
        for (NSUInteger i = 0; i < dist_names.count; i++) {
            uint32_t ev_kind = (uint32_t)(6u + i);
            id tok = [dist_c addObserverForName:dist_names[i] object:nil queue:mq usingBlock:^(NSNotification *note) {
                (void)note;
                [q pushKind:ev_kind auxU32:0u auxI32:0];
            }];
            [tokens addObject:tok];
            [centers addObject:dist_c];
        }
        h->queue_retained = (__bridge_retained void *)q;
        h->tokens_retained = (__bridge_retained void *)tokens;
        h->centers_retained = (__bridge_retained void *)centers;
        return (uint64_t)(uintptr_t)h;
    }
}

int32_t gary_wm_mac_power_observer_wake_fd(uint64_t handle) {
    if (handle == 0u) return -1;
    PowerObsHandle *h = (PowerObsHandle *)(uintptr_t)handle;
    return [(__bridge GaryWmObsQueue *)h->queue_retained wakeReadFd];
}

uint8_t gary_wm_mac_power_observer_pop(uint64_t handle, uint32_t *out_event) {
    if (handle == 0u || out_event == NULL) return 0u;
    PowerObsHandle *h = (PowerObsHandle *)(uintptr_t)handle;
    uint32_t u = 0u;
    int32_t i = 0;
    return [(__bridge GaryWmObsQueue *)h->queue_retained popKind:out_event auxU32:&u auxI32:&i];
}

void gary_wm_mac_power_observer_destroy(uint64_t handle) {
    if (handle == 0u) return;
    PowerObsHandle *h = (PowerObsHandle *)(uintptr_t)handle;
    @autoreleasepool {
        GaryWmObsQueue *q = (__bridge_transfer GaryWmObsQueue *)h->queue_retained;
        [q stop];
        NSArray *tokens = (__bridge_transfer NSArray *)h->tokens_retained;
        NSArray *centers = (__bridge_transfer NSArray *)h->centers_retained;
        for (NSUInteger i = 0; i < tokens.count && i < centers.count; i++) {
            [(NSNotificationCenter *)centers[i] removeObserver:tokens[i]];
        }
    }
    free(h);
}

uint64_t gary_wm_mac_workspace_observer_create(void) {
    @autoreleasepool {
        GaryWmObsQueue *q = [[GaryWmObsQueue alloc] init];
        if (q == nil) return 0u;
        PowerObsHandle *h = (PowerObsHandle *)calloc(1u, sizeof(PowerObsHandle));
        if (h == NULL) return 0u;
        NSNotificationCenter *ws_c = [[NSWorkspace sharedWorkspace] notificationCenter];
        NSNotificationCenter *def_c = [NSNotificationCenter defaultCenter];
        NSOperationQueue *mq = [NSOperationQueue mainQueue];
        NSMutableArray *tokens = [NSMutableArray arrayWithCapacity:7];
        NSMutableArray *centers = [NSMutableArray arrayWithCapacity:7];

        NSArray<NSNotificationName> *ws_names = @[
            NSWorkspaceDidActivateApplicationNotification,
            NSWorkspaceDidHideApplicationNotification,
            NSWorkspaceDidUnhideApplicationNotification,
            NSWorkspaceDidLaunchApplicationNotification,
            NSWorkspaceDidTerminateApplicationNotification,
            NSWorkspaceActiveSpaceDidChangeNotification,
        ];
        for (NSUInteger i = 0; i < ws_names.count; i++) {
            uint32_t ev_kind = (uint32_t)i;
            id tok = [ws_c addObserverForName:ws_names[i] object:nil queue:mq usingBlock:^(NSNotification *note) {
                int32_t pid = 0;
                id app = note.userInfo[NSWorkspaceApplicationKey];
                if ([app isKindOfClass:[NSRunningApplication class]]) {
                    pid = (int32_t)[(NSRunningApplication *)app processIdentifier];
                }
                [q pushKind:ev_kind auxU32:0u auxI32:pid];
            }];
            [tokens addObject:tok];
            [centers addObject:ws_c];
        }
        id screen_tok = [def_c addObserverForName:NSApplicationDidChangeScreenParametersNotification
                                           object:nil
                                            queue:mq
                                       usingBlock:^(NSNotification *note) {
            (void)note;
            [q pushKind:6u auxU32:0u auxI32:0];
        }];
        [tokens addObject:screen_tok];
        [centers addObject:def_c];

        h->queue_retained = (__bridge_retained void *)q;
        h->tokens_retained = (__bridge_retained void *)tokens;
        h->centers_retained = (__bridge_retained void *)centers;
        return (uint64_t)(uintptr_t)h;
    }
}

int32_t gary_wm_mac_workspace_observer_wake_fd(uint64_t handle) {
    if (handle == 0u) return -1;
    PowerObsHandle *h = (PowerObsHandle *)(uintptr_t)handle;
    return [(__bridge GaryWmObsQueue *)h->queue_retained wakeReadFd];
}

uint8_t gary_wm_mac_workspace_observer_pop(uint64_t handle, uint32_t *out_kind, int32_t *out_pid) {
    if (handle == 0u || out_kind == NULL || out_pid == NULL) return 0u;
    PowerObsHandle *h = (PowerObsHandle *)(uintptr_t)handle;
    uint32_t u = 0u;
    return [(__bridge GaryWmObsQueue *)h->queue_retained popKind:out_kind auxU32:&u auxI32:out_pid];
}

void gary_wm_mac_workspace_observer_destroy(uint64_t handle) {
    gary_wm_mac_power_observer_destroy(handle);
}

static uint8_t g_kvo_ctx = 0u;

@interface GaryWmAppearanceObserver : NSObject {
@public
    GaryWmObsQueue *_queue;
}
@end

@implementation GaryWmAppearanceObserver
- (void)observeValueForKeyPath:(NSString *)keyPath
                      ofObject:(id)object
                        change:(NSDictionary<NSKeyValueChangeKey, id> *)change
                       context:(void *)context {
    if (context != &g_kvo_ctx) {
        [super observeValueForKeyPath:keyPath ofObject:object change:change context:context];
        return;
    }
    if ([NSThread isMainThread]) {
        GaryWmAppearanceObserver *keep = self;
        (void)keep;
        [_queue pushKind:1u auxU32:0u auxI32:0];
    } else {
        [self performSelectorOnMainThread:@selector(garyWmAppearanceChanged) withObject:nil waitUntilDone:NO];
    }
}

- (void)garyWmAppearanceChanged {
    GaryWmAppearanceObserver *keep = self;
    (void)keep;
    [_queue pushKind:1u auxU32:0u auxI32:0];
}
@end

typedef struct {
    void *queue_retained;
    void *kvo_retained;
    void *tok1_retained;
    void *tok2_retained;
    bool active;
} AppearanceObsHandle;

uint64_t gary_wm_mac_appearance_observer_create(void) {
    @autoreleasepool {
        GaryWmObsQueue *q = [[GaryWmObsQueue alloc] init];
        if (q == nil) return 0u;
        AppearanceObsHandle *h = (AppearanceObsHandle *)calloc(1u, sizeof(AppearanceObsHandle));
        if (h == NULL) return 0u;
        NSApplication *app = [NSApplication sharedApplication];
        GaryWmAppearanceObserver *kvo = [[GaryWmAppearanceObserver alloc] init];
        kvo->_queue = q;
        [app addObserver:kvo forKeyPath:@"effectiveAppearance" options:0 context:&g_kvo_ctx];

        NSOperationQueue *mq = [NSOperationQueue mainQueue];
        id t1 = [[NSNotificationCenter defaultCenter] addObserverForName:NSSystemColorsDidChangeNotification
                                                                  object:nil
                                                                   queue:mq
                                                              usingBlock:^(NSNotification *n) {
            (void)n;
            [q pushKind:1u auxU32:0u auxI32:0];
        }];
        id t2 = [[[NSWorkspace sharedWorkspace] notificationCenter] addObserverForName:NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification
                                                                                object:nil
                                                                                 queue:mq
                                                                            usingBlock:^(NSNotification *n) {
            (void)n;
            [q pushKind:1u auxU32:0u auxI32:0];
        }];
        h->queue_retained = (__bridge_retained void *)q;
        h->kvo_retained = (__bridge_retained void *)kvo;
        h->tok1_retained = (__bridge_retained void *)t1;
        h->tok2_retained = (__bridge_retained void *)t2;
        h->active = true;
        return (uint64_t)(uintptr_t)h;
    }
}

int32_t gary_wm_mac_appearance_observer_wake_fd(uint64_t handle) {
    if (handle == 0u) return -1;
    AppearanceObsHandle *h = (AppearanceObsHandle *)(uintptr_t)handle;
    return [(__bridge GaryWmObsQueue *)h->queue_retained wakeReadFd];
}

uint8_t gary_wm_mac_appearance_observer_pop(uint64_t handle) {
    if (handle == 0u) return 0u;
    AppearanceObsHandle *h = (AppearanceObsHandle *)(uintptr_t)handle;
    uint32_t k = 0u;
    uint32_t u = 0u;
    int32_t i = 0;
    return [(__bridge GaryWmObsQueue *)h->queue_retained popKind:&k auxU32:&u auxI32:&i];
}

void gary_wm_mac_appearance_observer_destroy(uint64_t handle) {
    if (handle == 0u) return;
    AppearanceObsHandle *h = (AppearanceObsHandle *)(uintptr_t)handle;
    if (h->active) {
        h->active = false;
        @autoreleasepool {
            GaryWmObsQueue *q = (__bridge_transfer GaryWmObsQueue *)h->queue_retained;
            [q stop];
            GaryWmAppearanceObserver *kvo = (__bridge_transfer GaryWmAppearanceObserver *)h->kvo_retained;
            [[NSApplication sharedApplication] removeObserver:kvo forKeyPath:@"effectiveAppearance" context:&g_kvo_ctx];
            id t1 = (__bridge_transfer id)h->tok1_retained;
            id t2 = (__bridge_transfer id)h->tok2_retained;
            [[NSNotificationCenter defaultCenter] removeObserver:t1];
            [[[NSWorkspace sharedWorkspace] notificationCenter] removeObserver:t2];
        }
    }
    free(h);
}

@interface GaryWmUiMenuDelegate : NSObject <NSMenuDelegate> {
@public
    GaryWmObsQueue *_queue;
    bool _pending_popup;
    bool _suppressing_needs_update;
}
- (void)statusButtonClicked:(id)sender;
- (void)chosen:(NSMenuItem *)item;
@end

@implementation GaryWmUiMenuDelegate
- (void)statusButtonClicked:(id)sender {
    (void)sender;
    GaryWmUiMenuDelegate *keepSelf = self;
    (void)keepSelf;
    _pending_popup = true;
    [_queue pushKind:1u auxU32:0u auxI32:0];
}

- (void)menuNeedsUpdate:(NSMenu *)menu {
    GaryWmUiMenuDelegate *keepSelf = self;
    NSMenu *keepMenu = menu;
    (void)keepSelf;
    (void)keepMenu;
    if (!_suppressing_needs_update) {
        [_queue pushKind:1u auxU32:0u auxI32:0];
    }
}

- (void)chosen:(NSMenuItem *)item {
    GaryWmUiMenuDelegate *keepSelf = self;
    (void)keepSelf;
    if (item != nil) {
        int64_t tag = (int64_t)item.tag;
        [_queue pushKind:2u auxU32:(uint32_t)(tag & 0xFFFFFFFFLL) auxI32:(int32_t)(tag >> 32)];
    }
}
@end

typedef struct {
    void *queue_retained;
    void *item_retained;
    void *menu_retained;
    void *delegate_retained;
    void *stack_retained;
} StatusBarHandle;

uint64_t gary_wm_mac_status_bar_create(void) {
    @autoreleasepool {
        GaryWmObsQueue *q = [[GaryWmObsQueue alloc] init];
        if (q == nil) return 0u;
        StatusBarHandle *h = (StatusBarHandle *)calloc(1u, sizeof(StatusBarHandle));
        if (h == NULL) return 0u;
        NSStatusItem *item = [[NSStatusBar systemStatusBar] statusItemWithLength:NSVariableStatusItemLength];
        NSMenu *menu = [[NSMenu alloc] init];
        menu.autoenablesItems = NO;
        GaryWmUiMenuDelegate *del = [[GaryWmUiMenuDelegate alloc] init];
        del->_queue = q;
        del->_pending_popup = false;
        del->_suppressing_needs_update = false;
        menu.delegate = del;
        if (item.button != nil) {
            item.button.font = [NSFont monospacedDigitSystemFontOfSize:13.0 weight:NSFontWeightBold];
            item.button.target = del;
            item.button.action = @selector(statusButtonClicked:);
            [item.button sendActionOn:(NSEventMaskLeftMouseDown | NSEventMaskRightMouseDown)];
        }
        NSMutableArray<NSMenu *> *stack = [NSMutableArray arrayWithObject:menu];
        h->queue_retained = (__bridge_retained void *)q;
        h->item_retained = (__bridge_retained void *)item;
        h->menu_retained = (__bridge_retained void *)menu;
        h->delegate_retained = (__bridge_retained void *)del;
        h->stack_retained = (__bridge_retained void *)stack;
        return (uint64_t)(uintptr_t)h;
    }
}

void gary_wm_mac_status_bar_finish_menu_update(uint64_t handle) {
    if (handle == 0u) return;
    StatusBarHandle *h = (StatusBarHandle *)(uintptr_t)handle;
    @autoreleasepool {
        GaryWmUiMenuDelegate *del = (__bridge GaryWmUiMenuDelegate *)h->delegate_retained;
        if (!del->_pending_popup) return;
        del->_pending_popup = false;
        NSStatusItem *item = (__bridge NSStatusItem *)h->item_retained;
        NSMenu *menu = (__bridge NSMenu *)h->menu_retained;
        del->_suppressing_needs_update = true;
        item.menu = menu;
        if (item.button != nil) {
            [item.button performClick:nil];
        }
        item.menu = nil;
        del->_suppressing_needs_update = false;
    }
}

void gary_wm_mac_status_bar_set_appearance(
    uint64_t handle,
    const uint8_t *title_ptr,
    uint64_t title_len,
    uint8_t appears_disabled
) {
    if (handle == 0u) return;
    StatusBarHandle *h = (StatusBarHandle *)(uintptr_t)handle;
    @autoreleasepool {
        NSStatusItem *item = (__bridge NSStatusItem *)h->item_retained;
        if (item.button != nil) {
            item.button.title = nsstring_from_slice(title_ptr, title_len);
            item.button.appearsDisabled = appears_disabled != 0u;
        }
    }
}

void gary_wm_mac_status_bar_clear_menu(uint64_t handle) {
    if (handle == 0u) return;
    StatusBarHandle *h = (StatusBarHandle *)(uintptr_t)handle;
    @autoreleasepool {
        NSMenu *menu = (__bridge NSMenu *)h->menu_retained;
        NSMutableArray<NSMenu *> *stack = (__bridge NSMutableArray<NSMenu *> *)h->stack_retained;
        [menu removeAllItems];
        menu.autoenablesItems = NO;
        [stack removeAllObjects];
        [stack addObject:menu];
    }
}

void gary_wm_mac_status_bar_add_separator(uint64_t handle) {
    if (handle == 0u) return;
    StatusBarHandle *h = (StatusBarHandle *)(uintptr_t)handle;
    @autoreleasepool {
        NSMutableArray<NSMenu *> *stack = (__bridge NSMutableArray<NSMenu *> *)h->stack_retained;
        NSMenu *cur = [stack lastObject];
        if (cur != nil) [cur addItem:[NSMenuItem separatorItem]];
    }
}

void gary_wm_mac_status_bar_begin_submenu(uint64_t handle, const uint8_t *title_ptr, uint64_t title_len) {
    if (handle == 0u) return;
    StatusBarHandle *h = (StatusBarHandle *)(uintptr_t)handle;
    @autoreleasepool {
        NSMutableArray<NSMenu *> *stack = (__bridge NSMutableArray<NSMenu *> *)h->stack_retained;
        NSMenu *cur = [stack lastObject];
        if (cur == nil) return;
        NSString *title = nsstring_from_slice(title_ptr, title_len);
        NSMenuItem *parent = [[NSMenuItem alloc] initWithTitle:title action:NULL keyEquivalent:@""];
        parent.enabled = YES;
        NSMenu *sub = [[NSMenu alloc] init];
        sub.autoenablesItems = NO;
        parent.submenu = sub;
        [cur addItem:parent];
        [stack addObject:sub];
    }
}

void gary_wm_mac_status_bar_end_submenu(uint64_t handle) {
    if (handle == 0u) return;
    StatusBarHandle *h = (StatusBarHandle *)(uintptr_t)handle;
    @autoreleasepool {
        NSMutableArray<NSMenu *> *stack = (__bridge NSMutableArray<NSMenu *> *)h->stack_retained;
        if (stack.count > 1u) {
            [stack removeLastObject];
        }
    }
}

void gary_wm_mac_status_bar_add_item(
    uint64_t handle,
    const uint8_t *title_ptr,
    uint64_t title_len,
    int64_t tag,
    uint8_t actionable,
    uint8_t enabled,
    uint8_t checked,
    const uint8_t *tip_ptr,
    uint64_t tip_len,
    const uint8_t *key_equiv_ptr,
    uint64_t key_equiv_len,
    uint64_t mod_mask
) {
    if (handle == 0u) return;
    StatusBarHandle *h = (StatusBarHandle *)(uintptr_t)handle;
    @autoreleasepool {
        NSMutableArray<NSMenu *> *stack = (__bridge NSMutableArray<NSMenu *> *)h->stack_retained;
        NSMenu *cur = [stack lastObject];
        if (cur == nil) return;
        GaryWmUiMenuDelegate *del = (__bridge GaryWmUiMenuDelegate *)h->delegate_retained;
        NSString *title = nsstring_from_slice(title_ptr, title_len);
        SEL act = actionable != 0u ? @selector(chosen:) : NULL;
        NSString *key_eq = (key_equiv_ptr != NULL && key_equiv_len > 0u) ? nsstring_from_slice(key_equiv_ptr, key_equiv_len) : @"";
        NSMenuItem *mi = [[NSMenuItem alloc] initWithTitle:title action:act keyEquivalent:key_eq];
        if (actionable != 0u) {
            mi.target = del;
            mi.tag = (NSInteger)tag;
        }
        mi.enabled = enabled != 0u;
        mi.state = checked != 0u ? NSControlStateValueOn : NSControlStateValueOff;
        if (tip_ptr != NULL && tip_len > 0u) {
            mi.toolTip = nsstring_from_slice(tip_ptr, tip_len);
        }
        if (key_equiv_len > 0u || mod_mask != 0u) {
            mi.keyEquivalentModifierMask = (NSEventModifierFlags)mod_mask;
        }
        [cur addItem:mi];
    }
}

int32_t gary_wm_mac_status_bar_wake_fd(uint64_t handle) {
    if (handle == 0u) return -1;
    StatusBarHandle *h = (StatusBarHandle *)(uintptr_t)handle;
    return [(__bridge GaryWmObsQueue *)h->queue_retained wakeReadFd];
}

uint8_t gary_wm_mac_status_bar_pop(uint64_t handle, uint32_t *out_kind, uint32_t *out_id, int32_t *out_opening) {
    if (handle == 0u) return 0u;
    StatusBarHandle *h = (StatusBarHandle *)(uintptr_t)handle;
    return [(__bridge GaryWmObsQueue *)h->queue_retained popKind:out_kind auxU32:out_id auxI32:out_opening];
}

void gary_wm_mac_status_bar_destroy(uint64_t handle) {
    if (handle == 0u) return;
    StatusBarHandle *h = (StatusBarHandle *)(uintptr_t)handle;
    @autoreleasepool {
        GaryWmObsQueue *q = (__bridge_transfer GaryWmObsQueue *)h->queue_retained;
        [q stop];
        NSMenu *menu = (__bridge_transfer NSMenu *)h->menu_retained;
        NSStatusItem *item = (__bridge_transfer NSStatusItem *)h->item_retained;
        GaryWmUiMenuDelegate *del = (__bridge_transfer GaryWmUiMenuDelegate *)h->delegate_retained;
        NSMutableArray *stack = (__bridge_transfer NSMutableArray *)h->stack_retained;
        (void)del;
        (void)stack;
        menu.delegate = nil;
        if (item.button != nil) {
            item.button.target = nil;
            item.button.action = NULL;
        }
        [[NSStatusBar systemStatusBar] removeStatusItem:item];
    }
    free(h);
}

@interface GaryWmUiOnboardingHandler : NSObject <NSWindowDelegate> {
@public
    GaryWmObsQueue *_queue;
}
- (void)pressed:(NSControl *)sender;
@end

@implementation GaryWmUiOnboardingHandler
- (void)windowWillClose:(NSNotification *)notification {
    (void)notification;
    GaryWmUiOnboardingHandler *keep = self;
    (void)keep;
    [_queue pushKind:2u auxU32:0u auxI32:0];
}

- (void)pressed:(NSControl *)sender {
    GaryWmUiOnboardingHandler *keep = self;
    (void)keep;
    if (sender != nil) {
        [_queue pushKind:1u auxU32:0u auxI32:(int32_t)sender.tag];
    }
}
@end

typedef struct {
    void *queue_retained;
    void *window_retained;
    void *handler_retained;
} OnboardingHandle;

uint64_t gary_wm_mac_onboarding_create(void) {
    @autoreleasepool {
        GaryWmObsQueue *q = [[GaryWmObsQueue alloc] init];
        if (q == nil) return 0u;
        OnboardingHandle *h = (OnboardingHandle *)calloc(1u, sizeof(OnboardingHandle));
        if (h == NULL) return 0u;
        h->queue_retained = (__bridge_retained void *)q;
        return (uint64_t)(uintptr_t)h;
    }
}

void gary_wm_mac_onboarding_show(
    uint64_t handle,
    const uint8_t *title_ptr, uint64_t title_len,
    const uint8_t *body_ptr, uint64_t body_len,
    const uint8_t *btn1_ptr, uint64_t btn1_len, int32_t tag1,
    const uint8_t *btn2_ptr, uint64_t btn2_len, int32_t tag2
) {
    if (handle == 0u) return;
    OnboardingHandle *h = (OnboardingHandle *)(uintptr_t)handle;
    @autoreleasepool {
        NSWindow *win = nil;
        GaryWmUiOnboardingHandler *handler = nil;
        if (h->window_retained == NULL) {
            handler = [[GaryWmUiOnboardingHandler alloc] init];
            handler->_queue = (__bridge GaryWmObsQueue *)h->queue_retained;
            win = [[NSWindow alloc] initWithContentRect:NSZeroRect
                                              styleMask:(NSWindowStyleMaskTitled | NSWindowStyleMaskClosable)
                                                backing:NSBackingStoreBuffered
                                                  defer:NO];
            win.title = @"Gary WM";
            win.releasedWhenClosed = NO;
            win.delegate = handler;
            h->window_retained = (__bridge_retained void *)win;
            h->handler_retained = (__bridge_retained void *)handler;
        } else {
            win = (__bridge NSWindow *)h->window_retained;
            handler = (__bridge GaryWmUiOnboardingHandler *)h->handler_retained;
        }
        NSTextField *heading = [NSTextField labelWithString:nsstring_from_slice(title_ptr, title_len)];
        heading.font = [NSFont boldSystemFontOfSize:15.0];
        NSTextField *body = [NSTextField wrappingLabelWithString:nsstring_from_slice(body_ptr, body_len)];
        body.preferredMaxLayoutWidth = 380.0;
        [body.widthAnchor constraintEqualToConstant:380.0].active = YES;

        NSMutableArray<NSView *> *btns = [NSMutableArray array];
        if (btn1_ptr != NULL && btn1_len > 0u) {
            NSButton *b1 = [NSButton buttonWithTitle:nsstring_from_slice(btn1_ptr, btn1_len)
                                              target:handler
                                              action:@selector(pressed:)];
            b1.tag = (NSInteger)tag1;
            b1.keyEquivalent = @"\r";
            [btns addObject:b1];
        }
        if (btn2_ptr != NULL && btn2_len > 0u) {
            NSButton *b2 = [NSButton buttonWithTitle:nsstring_from_slice(btn2_ptr, btn2_len)
                                              target:handler
                                              action:@selector(pressed:)];
            b2.tag = (NSInteger)tag2;
            [btns addObject:b2];
        }
        NSStackView *row = [NSStackView stackViewWithViews:btns];
        NSStackView *stack = [NSStackView stackViewWithViews:@[heading, body, row]];
        stack.orientation = NSUserInterfaceLayoutOrientationVertical;
        stack.alignment = NSLayoutAttributeLeading;
        stack.spacing = 12.0;
        stack.edgeInsets = NSEdgeInsetsMake(20.0, 20.0, 20.0, 20.0);
        win.contentView = stack;
        [win setContentSize:NSMakeSize(420.0, stack.fittingSize.height)];
        [win center];
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        [[NSApplication sharedApplication] activateIgnoringOtherApps:YES];
#pragma clang diagnostic pop
        [win makeKeyAndOrderFront:nil];
    }
}

void gary_wm_mac_onboarding_close(uint64_t handle) {
    if (handle == 0u) return;
    OnboardingHandle *h = (OnboardingHandle *)(uintptr_t)handle;
    if (h->window_retained != NULL) {
        @autoreleasepool {
            NSWindow *win = (__bridge_transfer NSWindow *)h->window_retained;
            GaryWmUiOnboardingHandler *handler = (__bridge_transfer GaryWmUiOnboardingHandler *)h->handler_retained;
            h->window_retained = NULL;
            h->handler_retained = NULL;
            win.delegate = nil;
            (void)handler;
            [win close];
        }
    }
}

int32_t gary_wm_mac_onboarding_wake_fd(uint64_t handle) {
    if (handle == 0u) return -1;
    OnboardingHandle *h = (OnboardingHandle *)(uintptr_t)handle;
    return [(__bridge GaryWmObsQueue *)h->queue_retained wakeReadFd];
}

uint8_t gary_wm_mac_onboarding_pop(uint64_t handle, uint32_t *out_kind, int32_t *out_tag) {
    if (handle == 0u || out_kind == NULL || out_tag == NULL) return 0u;
    OnboardingHandle *h = (OnboardingHandle *)(uintptr_t)handle;
    uint32_t u = 0u;
    return [(__bridge GaryWmObsQueue *)h->queue_retained popKind:out_kind auxU32:&u auxI32:out_tag];
}

void gary_wm_mac_onboarding_destroy(uint64_t handle) {
    if (handle == 0u) return;
    gary_wm_mac_onboarding_close(handle);
    OnboardingHandle *h = (OnboardingHandle *)(uintptr_t)handle;
    @autoreleasepool {
        GaryWmObsQueue *q = (__bridge_transfer GaryWmObsQueue *)h->queue_retained;
        [q stop];
    }
    free(h);
}
