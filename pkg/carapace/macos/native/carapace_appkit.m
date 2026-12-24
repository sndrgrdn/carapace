#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreText/CoreText.h>
#import <QuartzCore/QuartzCore.h>
#import <ServiceManagement/ServiceManagement.h>
#import <dlfcn.h>
#import <os/lock.h>
#import <stdatomic.h>
#import <stdlib.h>
#import "carapace_native.h"

uint8_t carapace_mac_app_set_activation_policy(uint32_t policy) {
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

void carapace_mac_wake_main_runloop(void) {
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

void carapace_mac_schedule_next_wake(double delay_secs) {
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

uint8_t carapace_mac_wait_runloop_once(double timeout_secs) {
    ensure_main_wake_source_installed();
    double wait_s = (isfinite(timeout_secs) && timeout_secs > 0.0) ? timeout_secs : 0.0;
    if (atomic_exchange_explicit(&g_wake_pending, false, memory_order_acq_rel)) {
        drain_appkit_events_nonblocking();
        return 1u;
    }
    if (wait_s <= 0.0) {
        (void)CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.0, false);
        drain_appkit_events_nonblocking();
        return atomic_exchange_explicit(&g_wake_pending, false, memory_order_acq_rel) ? 1u : 0u;
    }
    CFRunLoopRunResult res = CFRunLoopRunInMode(kCFRunLoopDefaultMode, wait_s, true);
    bool woke = atomic_exchange_explicit(&g_wake_pending, false, memory_order_acq_rel);
    drain_appkit_events_nonblocking();
    return (woke || res == kCFRunLoopRunHandledSource || res == kCFRunLoopRunStopped) ? 1u : 0u;
}

void carapace_mac_app_finish_launching(void) {
    ensure_main_wake_source_installed();
    @autoreleasepool {
        [[NSApplication sharedApplication] finishLaunching];
    }
}

void carapace_mac_app_run(void) {
    ensure_main_wake_source_installed();
    @autoreleasepool {
        [[NSApplication sharedApplication] run];
    }
}

void carapace_mac_app_pump_events_once(double timeout_secs) {
    (void)carapace_mac_wait_runloop_once(timeout_secs);
}

void carapace_mac_app_reply_should_terminate(uint8_t should_terminate) {
    @autoreleasepool {
        [[NSApplication sharedApplication] replyToApplicationShouldTerminate:should_terminate != 0u];
    }
}

void carapace_mac_app_beep(void) {
    NSBeep();
}

void carapace_mac_app_open_url_or_path(const uint8_t *ptr, uint64_t len) {
    if (ptr == NULL || len == 0u) return;
    @autoreleasepool {
        NSString *s = carapace_nsstring_from_slice(ptr, len);
        NSURL *url = [s hasPrefix:@"/"] ? [NSURL fileURLWithPath:s] : [NSURL URLWithString:s];
        if (url != nil) {
            [[NSWorkspace sharedWorkspace] openURL:url];
        }
    }
}

uint8_t carapace_mac_app_set_login_item(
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
                *out_err_len = carapace_copy_nsstring_utf8(err.localizedDescription, err_buf, err_cap);
            }
            return 0u;
        }
        return 1u;
    }
}

void carapace_mac_bundle_info(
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
            *out_id_len = carapace_copy_nsstring_utf8(bid, id_buf, id_cap);
        }
        NSDictionary *info = [main infoDictionary];
        id v = info[@"CFBundleShortVersionString"];
        if ([v isKindOfClass:[NSString class]] && has_ver && out_ver_len) {
            *has_ver = 1u;
            *out_ver_len = carapace_copy_nsstring_utf8((NSString *)v, ver_buf, ver_cap);
        }
        id b = info[@"CFBundleVersion"];
        if ([b isKindOfClass:[NSString class]] && has_bld && out_bld_len) {
            *has_bld = 1u;
            *out_bld_len = carapace_copy_nsstring_utf8((NSString *)b, bld_buf, bld_cap);
        }
    }
}

uint64_t carapace_mac_home_directory(uint8_t *out_buf, uint64_t out_cap) {
    @autoreleasepool {
        return carapace_copy_nsstring_utf8(NSHomeDirectory(), out_buf, out_cap);
    }
}

uint64_t carapace_mac_temp_directory(uint8_t *out_buf, uint64_t out_cap) {
    @autoreleasepool {
        return carapace_copy_nsstring_utf8(NSTemporaryDirectory(), out_buf, out_cap);
    }
}

int32_t carapace_mac_frontmost_pid(void) {
    @autoreleasepool {
        NSRunningApplication *app = [[NSWorkspace sharedWorkspace] frontmostApplication];
        return app != nil ? (int32_t)app.processIdentifier : 0;
    }
}

uint8_t carapace_mac_activate_app(int32_t pid) {
    if (pid <= 0) return 0u;
    @autoreleasepool {
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:(pid_t)pid];
        if (app == nil) return 0u;
        return [app activateWithOptions:0] ? 1u : 0u;
    }
}

uint8_t carapace_mac_running_app_info(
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
            *out_bid_len = carapace_copy_nsstring_utf8(app.bundleIdentifier, bid_buf, bid_cap);
        }
        if (app.localizedName != nil && has_name && out_name_len) {
            *has_name = 1u;
            *out_name_len = carapace_copy_nsstring_utf8(app.localizedName, name_buf, name_cap);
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

uint32_t carapace_mac_running_apps_by_bundle(
    const uint8_t *bid_ptr, uint64_t bid_len,
    int32_t *out_pids, uint64_t out_cap
) {
    if (bid_ptr == NULL || bid_len == 0u || out_pids == NULL || out_cap == 0u) return 0u;
    @autoreleasepool {
        NSString *bid = carapace_nsstring_from_slice(bid_ptr, bid_len);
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

uint8_t carapace_mac_process_bundle_and_launch(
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
            *out_bid_len = carapace_copy_nsstring_utf8(app.bundleIdentifier, bid_buf, bid_cap);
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

int32_t carapace_mac_stage_manager_enabled(void) {
    @autoreleasepool {
        return suite_bool_default(@"com.apple.WindowManager", @"GloballyEnabled");
    }
}

int32_t carapace_mac_expose_group_apps(void) {
    @autoreleasepool {
        return suite_bool_default(@"com.apple.dock", @"expose-group-apps");
    }
}

int32_t carapace_mac_native_horiz_swipe_enabled(uint8_t fingers) {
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

uint8_t carapace_mac_secure_event_input(int32_t *out_pid) {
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

void carapace_mac_assistive_technology(uint8_t *out_voiceover, uint8_t *out_switch_ctrl) {
    @autoreleasepool {
        NSWorkspace *ws = [NSWorkspace sharedWorkspace];
        if (out_voiceover) *out_voiceover = ws.isVoiceOverEnabled ? 1u : 0u;
        if (out_switch_ctrl) *out_switch_ctrl = ws.isSwitchControlEnabled ? 1u : 0u;
    }
}

uint8_t carapace_mac_reduce_motion(void) {
    @autoreleasepool {
        return [[NSWorkspace sharedWorkspace] accessibilityDisplayShouldReduceMotion] ? 1u : 0u;
    }
}

uint8_t carapace_mac_increase_contrast(void) {
    @autoreleasepool {
        return [[NSWorkspace sharedWorkspace] accessibilityDisplayShouldIncreaseContrast] ? 1u : 0u;
    }
}

uint32_t carapace_mac_screens_count(void) {
    @autoreleasepool {
        return (uint32_t)[[NSScreen screens] count];
    }
}

uint8_t carapace_mac_screen_info(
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
        *out_name_len = carapace_copy_nsstring_utf8(s.localizedName, name_buf, name_cap);
        return 1u;
    }
}

static double g_cached_primary_height = -1.0;

double carapace_mac_primary_screen_height(void) {
    if (g_cached_primary_height >= 0.0) {
        return g_cached_primary_height;
    }
    @autoreleasepool {
        static dispatch_once_t once;
        dispatch_once(&once, ^{
            [[NSNotificationCenter defaultCenter]
                addObserverForName:NSApplicationDidChangeScreenParametersNotification
                            object:nil
                             queue:nil
                        usingBlock:^(__unused NSNotification *note) {
                            g_cached_primary_height = -1.0;
                        }];
        });
        NSScreen *first = [[NSScreen screens] firstObject];
        g_cached_primary_height = first != nil ? first.frame.size.height : 0.0;
        return g_cached_primary_height;
    }
}

uint8_t carapace_mac_screen_refresh_interval_ns(uint64_t *out_ns) {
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

uint8_t carapace_mac_screens_have_separate_spaces(void) {
    @autoreleasepool {
        return [NSScreen screensHaveSeparateSpaces] ? 1u : 0u;
    }
}

uint8_t carapace_mac_is_loginwindow_frontmost(void) {
    @autoreleasepool {
        NSRunningApplication *app = [[NSWorkspace sharedWorkspace] frontmostApplication];
        return app != nil && [app.bundleIdentifier isEqualToString:@"com.apple.loginwindow"] ? 1u : 0u;
    }
}

uint8_t carapace_mac_is_screen_locked(void) {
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
    return carapace_mac_is_loginwindow_frontmost();
}

void carapace_mac_read_appearance(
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
} CarapaceObsEvent;

@interface CarapaceObsQueue : NSObject {
@public
    os_unfair_lock lock;
    CarapaceObsEvent ring[OBS_RING_CAP];
    uint32_t head;
    uint32_t tail;
    uint32_t len;
    bool stopped;
}
@end

@implementation CarapaceObsQueue
@end

static CarapaceObsQueue *obs_queue_new(void) {
    CarapaceObsQueue *q = [[CarapaceObsQueue alloc] init];
    if (q != nil) q->lock = OS_UNFAIR_LOCK_INIT;
    return q;
}

static void obs_queue_push(CarapaceObsQueue *q, uint32_t kind, uint32_t aux_u32, int32_t aux_i32) {
    if (q == nil) return;
    bool pushed = false;
    os_unfair_lock_lock(&q->lock);
    if (!q->stopped) {
        if (q->len < OBS_RING_CAP) {
            q->ring[q->tail] = (CarapaceObsEvent){ kind, aux_u32, aux_i32 };
            q->tail = (q->tail + 1u) & OBS_RING_MASK;
            q->len++;
        }
        pushed = true;
    }
    os_unfair_lock_unlock(&q->lock);
    if (pushed) carapace_mac_wake_main_runloop();
}

static uint8_t obs_queue_pop(CarapaceObsQueue *q, uint32_t *out_kind, uint32_t *out_u32, int32_t *out_i32) {
    if (q == nil || out_kind == NULL || out_u32 == NULL || out_i32 == NULL) return 0u;
    os_unfair_lock_lock(&q->lock);
    if (q->len == 0u) {
        os_unfair_lock_unlock(&q->lock);
        return 0u;
    }
    CarapaceObsEvent ev = q->ring[q->head];
    q->head = (q->head + 1u) & OBS_RING_MASK;
    q->len--;
    os_unfair_lock_unlock(&q->lock);
    *out_kind = ev.kind;
    *out_u32 = ev.aux_u32;
    *out_i32 = ev.aux_i32;
    return 1u;
}

static void obs_queue_stop(CarapaceObsQueue *q) {
    if (q == nil) return;
    os_unfair_lock_lock(&q->lock);
    q->stopped = true;
    os_unfair_lock_unlock(&q->lock);
}

typedef struct CarapaceObsBase CarapaceObsBase;
typedef void (*CarapaceObsCleanupFn)(CarapaceObsBase *base);

struct CarapaceObsBase {
    void *queue_retained;
    CarapaceObsCleanupFn cleanup;
};

static CarapaceObsBase *obs_alloc(size_t size, CarapaceObsCleanupFn cleanup, CarapaceObsQueue **out_q) {
    CarapaceObsQueue *q = obs_queue_new();
    if (q == nil) return NULL;
    CarapaceObsBase *b = (CarapaceObsBase *)calloc(1u, size);
    if (b == NULL) return NULL;
    b->queue_retained = (__bridge_retained void *)q;
    b->cleanup = cleanup;
    *out_q = q;
    return b;
}

uint8_t carapace_mac_obs_pop(uint64_t handle, uint32_t *out_kind, uint32_t *out_u32, int32_t *out_i32) {
    if (handle == 0u) return 0u;
    CarapaceObsBase *b = (CarapaceObsBase *)(uintptr_t)handle;
    return obs_queue_pop((__bridge CarapaceObsQueue *)b->queue_retained, out_kind, out_u32, out_i32);
}

void carapace_mac_obs_destroy(uint64_t handle) {
    if (handle == 0u) return;
    CarapaceObsBase *b = (CarapaceObsBase *)(uintptr_t)handle;
    @autoreleasepool {
        CarapaceObsQueue *q = (__bridge CarapaceObsQueue *)b->queue_retained;
        obs_queue_stop(q);
        if (b->cleanup != NULL) b->cleanup(b);
        CarapaceObsQueue *drop_q = (__bridge_transfer CarapaceObsQueue *)b->queue_retained;
        b->queue_retained = NULL;
        (void)drop_q;
    }
    free(b);
}

@interface CarapaceAppDelegate : NSObject <NSApplicationDelegate> {
@public
    CarapaceObsQueue *_queue;
    uint8_t _terminate_later;
}
@end

@implementation CarapaceAppDelegate
- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    (void)notification;
    obs_queue_push(_queue, 1u, 0u, 0);
}

- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)sender {
    (void)sender;
    obs_queue_push(_queue, 2u, 0u, 0);
    return _terminate_later != 0u ? NSTerminateLater : NSTerminateNow;
}
@end

typedef struct {
    CarapaceObsBase base;
    void *delegate_retained;
} AppDelegateHandle;

static void app_delegate_cleanup(CarapaceObsBase *base) {
    AppDelegateHandle *h = (AppDelegateHandle *)base;
    [[NSApplication sharedApplication] setDelegate:nil];
    CarapaceAppDelegate *del = (__bridge_transfer CarapaceAppDelegate *)h->delegate_retained;
    (void)del;
}

uint64_t carapace_mac_app_delegate_install(uint8_t terminate_later) {
    @autoreleasepool {
        CarapaceObsQueue *q = nil;
        AppDelegateHandle *h = (AppDelegateHandle *)obs_alloc(sizeof(AppDelegateHandle), app_delegate_cleanup, &q);
        if (h == NULL) return 0u;
        CarapaceAppDelegate *del = [[CarapaceAppDelegate alloc] init];
        del->_queue = q;
        del->_terminate_later = terminate_later;
        [[NSApplication sharedApplication] setDelegate:del];
        h->delegate_retained = (__bridge_retained void *)del;
        return (uint64_t)(uintptr_t)h;
    }
}

static void cg_reconfig_cb(CGDirectDisplayID display, CGDisplayChangeSummaryFlags flags, void *user_info) {
    if ((flags & kCGDisplayBeginConfigurationFlag) != 0u) return;
    CarapaceObsBase *b = (CarapaceObsBase *)user_info;
    if (b != NULL && b->queue_retained != NULL) {
        obs_queue_push((__bridge CarapaceObsQueue *)b->queue_retained, (uint32_t)display, (uint32_t)flags, 0);
    }
}

static void display_reconfig_cleanup(CarapaceObsBase *base) {
    CGDisplayRemoveReconfigurationCallback(cg_reconfig_cb, base);
}

uint64_t carapace_mac_display_reconfig_create(int32_t *out_err) {
    if (out_err) *out_err = 0;
    @autoreleasepool {
        CarapaceObsQueue *q = nil;
        CarapaceObsBase *b = obs_alloc(sizeof(CarapaceObsBase), display_reconfig_cleanup, &q);
        if (b == NULL) {
            if (out_err) *out_err = -1;
            return 0u;
        }
        CGError err = CGDisplayRegisterReconfigurationCallback(cg_reconfig_cb, b);
        if (err != kCGErrorSuccess) {
            b->cleanup = NULL;
            carapace_mac_obs_destroy((uint64_t)(uintptr_t)b);
            if (out_err) *out_err = (int32_t)err;
            return 0u;
        }
        return (uint64_t)(uintptr_t)b;
    }
}

typedef struct {
    CarapaceObsBase base;
    void *tokens_retained;
    void *centers_retained;
} NotifObsHandle;

static void notif_obs_cleanup(CarapaceObsBase *base) {
    NotifObsHandle *h = (NotifObsHandle *)base;
    NSArray *tokens = (__bridge_transfer NSArray *)h->tokens_retained;
    NSArray *centers = (__bridge_transfer NSArray *)h->centers_retained;
    for (NSUInteger i = 0; i < tokens.count && i < centers.count; i++) {
        [(NSNotificationCenter *)centers[i] removeObserver:tokens[i]];
    }
}

static void notif_add(
    NSMutableArray *tokens,
    NSMutableArray *centers,
    NSNotificationCenter *center,
    NSNotificationName name,
    void (^block)(NSNotification *note)
) {
    id tok = [center addObserverForName:name object:nil queue:[NSOperationQueue mainQueue] usingBlock:block];
    [tokens addObject:tok];
    [centers addObject:center];
}

uint64_t carapace_mac_power_observer_create(void) {
    @autoreleasepool {
        CarapaceObsQueue *q = nil;
        NotifObsHandle *h = (NotifObsHandle *)obs_alloc(sizeof(NotifObsHandle), notif_obs_cleanup, &q);
        if (h == NULL) return 0u;
        NSNotificationCenter *ws_c = [[NSWorkspace sharedWorkspace] notificationCenter];
        NSNotificationCenter *dist_c = [NSDistributedNotificationCenter defaultCenter];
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
            notif_add(tokens, centers, ws_c, ws_names[i], ^(NSNotification *note) {
                (void)note;
                obs_queue_push(q, ev_kind, 0u, 0);
            });
        }
        NSArray<NSNotificationName> *dist_names = @[
            @"com.apple.screenIsLocked",
            @"com.apple.screenIsUnlocked",
        ];
        for (NSUInteger i = 0; i < dist_names.count; i++) {
            uint32_t ev_kind = (uint32_t)(6u + i);
            notif_add(tokens, centers, dist_c, dist_names[i], ^(NSNotification *note) {
                (void)note;
                obs_queue_push(q, ev_kind, 0u, 0);
            });
        }
        h->tokens_retained = (__bridge_retained void *)tokens;
        h->centers_retained = (__bridge_retained void *)centers;
        return (uint64_t)(uintptr_t)h;
    }
}

uint64_t carapace_mac_workspace_observer_create(void) {
    @autoreleasepool {
        CarapaceObsQueue *q = nil;
        NotifObsHandle *h = (NotifObsHandle *)obs_alloc(sizeof(NotifObsHandle), notif_obs_cleanup, &q);
        if (h == NULL) return 0u;
        NSNotificationCenter *ws_c = [[NSWorkspace sharedWorkspace] notificationCenter];
        NSNotificationCenter *def_c = [NSNotificationCenter defaultCenter];
        NSNotificationCenter *dist_c = [NSDistributedNotificationCenter defaultCenter];
        NSMutableArray *tokens = [NSMutableArray arrayWithCapacity:8];
        NSMutableArray *centers = [NSMutableArray arrayWithCapacity:8];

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
            notif_add(tokens, centers, ws_c, ws_names[i], ^(NSNotification *note) {
                int32_t pid = 0;
                id app = note.userInfo[NSWorkspaceApplicationKey];
                if ([app isKindOfClass:[NSRunningApplication class]]) {
                    pid = (int32_t)[(NSRunningApplication *)app processIdentifier];
                }
                obs_queue_push(q, ev_kind, 0u, pid);
            });
        }
        notif_add(tokens, centers, def_c, NSApplicationDidChangeScreenParametersNotification, ^(NSNotification *note) {
            (void)note;
            obs_queue_push(q, 6u, 0u, 0);
        });
        notif_add(tokens, centers, dist_c, @"com.apple.desktop", ^(NSNotification *note) {
            (void)note;
            obs_queue_push(q, 7u, 0u, 0);
        });
        h->tokens_retained = (__bridge_retained void *)tokens;
        h->centers_retained = (__bridge_retained void *)centers;
        return (uint64_t)(uintptr_t)h;
    }
}

static uint8_t g_kvo_ctx = 0u;

@interface CarapaceAppearanceObserver : NSObject {
@public
    CarapaceObsQueue *_queue;
}
@end

@implementation CarapaceAppearanceObserver
- (void)observeValueForKeyPath:(NSString *)keyPath
                      ofObject:(id)object
                        change:(NSDictionary<NSKeyValueChangeKey, id> *)change
                       context:(void *)context {
    if (context != &g_kvo_ctx) {
        [super observeValueForKeyPath:keyPath ofObject:object change:change context:context];
        return;
    }
    if ([NSThread isMainThread]) {
        obs_queue_push(_queue, 1u, 0u, 0);
    } else {
        [self performSelectorOnMainThread:@selector(carapaceAppearanceChanged) withObject:nil waitUntilDone:NO];
    }
}

- (void)carapaceAppearanceChanged {
    obs_queue_push(_queue, 1u, 0u, 0);
}
@end

typedef struct {
    NotifObsHandle notif;
    void *kvo_retained;
} AppearanceObsHandle;

static void appearance_obs_cleanup(CarapaceObsBase *base) {
    AppearanceObsHandle *h = (AppearanceObsHandle *)base;
    CarapaceAppearanceObserver *kvo = (__bridge_transfer CarapaceAppearanceObserver *)h->kvo_retained;
    [[NSApplication sharedApplication] removeObserver:kvo forKeyPath:@"effectiveAppearance" context:&g_kvo_ctx];
    notif_obs_cleanup(base);
}

uint64_t carapace_mac_appearance_observer_create(void) {
    @autoreleasepool {
        CarapaceObsQueue *q = nil;
        AppearanceObsHandle *h = (AppearanceObsHandle *)obs_alloc(sizeof(AppearanceObsHandle), appearance_obs_cleanup, &q);
        if (h == NULL) return 0u;
        CarapaceAppearanceObserver *kvo = [[CarapaceAppearanceObserver alloc] init];
        kvo->_queue = q;
        [[NSApplication sharedApplication] addObserver:kvo forKeyPath:@"effectiveAppearance" options:0 context:&g_kvo_ctx];

        NSMutableArray *tokens = [NSMutableArray arrayWithCapacity:2];
        NSMutableArray *centers = [NSMutableArray arrayWithCapacity:2];
        notif_add(tokens, centers, [NSNotificationCenter defaultCenter], NSSystemColorsDidChangeNotification, ^(NSNotification *n) {
            (void)n;
            obs_queue_push(q, 1u, 0u, 0);
        });
        notif_add(tokens, centers, [[NSWorkspace sharedWorkspace] notificationCenter], NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification, ^(NSNotification *n) {
            (void)n;
            obs_queue_push(q, 1u, 0u, 0);
        });
        h->notif.tokens_retained = (__bridge_retained void *)tokens;
        h->notif.centers_retained = (__bridge_retained void *)centers;
        h->kvo_retained = (__bridge_retained void *)kvo;
        return (uint64_t)(uintptr_t)h;
    }
}

@interface CarapaceUiMenuDelegate : NSObject <NSMenuDelegate> {
@public
    CarapaceObsQueue *_queue;
    bool _pending_popup;
    bool _suppressing_needs_update;
}
- (void)statusButtonClicked:(id)sender;
- (void)chosen:(NSMenuItem *)item;
@end

@implementation CarapaceUiMenuDelegate
- (void)statusButtonClicked:(id)sender {
    (void)sender;
    _pending_popup = true;
    obs_queue_push(_queue, 1u, 0u, 0);
}

- (void)menuNeedsUpdate:(NSMenu *)menu {
    (void)menu;
    if (!_suppressing_needs_update) {
        obs_queue_push(_queue, 1u, 0u, 0);
    }
}

- (void)chosen:(NSMenuItem *)item {
    if (item != nil) {
        int64_t tag = (int64_t)item.tag;
        obs_queue_push(_queue, 2u, (uint32_t)(tag & 0xFFFFFFFFLL), (int32_t)(tag >> 32));
    }
}
@end

typedef struct {
    CarapaceObsBase base;
    void *item_retained;
    void *menu_retained;
    void *delegate_retained;
    void *stack_retained;
} StatusBarHandle;

static void status_bar_cleanup(CarapaceObsBase *base) {
    StatusBarHandle *h = (StatusBarHandle *)base;
    NSMenu *menu = (__bridge_transfer NSMenu *)h->menu_retained;
    NSStatusItem *item = (__bridge_transfer NSStatusItem *)h->item_retained;
    CarapaceUiMenuDelegate *del = (__bridge_transfer CarapaceUiMenuDelegate *)h->delegate_retained;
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

uint64_t carapace_mac_status_bar_create(void) {
    @autoreleasepool {
        CarapaceObsQueue *q = nil;
        StatusBarHandle *h = (StatusBarHandle *)obs_alloc(sizeof(StatusBarHandle), status_bar_cleanup, &q);
        if (h == NULL) return 0u;
        NSStatusItem *item = [[NSStatusBar systemStatusBar] statusItemWithLength:NSVariableStatusItemLength];
        NSMenu *menu = [[NSMenu alloc] init];
        menu.autoenablesItems = NO;
        CarapaceUiMenuDelegate *del = [[CarapaceUiMenuDelegate alloc] init];
        del->_queue = q;
        menu.delegate = del;
        if (item.button != nil) {
            item.button.font = [NSFont monospacedDigitSystemFontOfSize:13.0 weight:NSFontWeightBold];
            item.button.target = del;
            item.button.action = @selector(statusButtonClicked:);
            [item.button sendActionOn:(NSEventMaskLeftMouseDown | NSEventMaskRightMouseDown)];
        }
        NSMutableArray<NSMenu *> *stack = [NSMutableArray arrayWithObject:menu];
        h->item_retained = (__bridge_retained void *)item;
        h->menu_retained = (__bridge_retained void *)menu;
        h->delegate_retained = (__bridge_retained void *)del;
        h->stack_retained = (__bridge_retained void *)stack;
        return (uint64_t)(uintptr_t)h;
    }
}

void carapace_mac_status_bar_finish_menu_update(uint64_t handle) {
    if (handle == 0u) return;
    StatusBarHandle *h = (StatusBarHandle *)(uintptr_t)handle;
    @autoreleasepool {
        CarapaceUiMenuDelegate *del = (__bridge CarapaceUiMenuDelegate *)h->delegate_retained;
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

void carapace_mac_status_bar_set_appearance(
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
            item.button.title = carapace_nsstring_from_slice(title_ptr, title_len);
            item.button.appearsDisabled = appears_disabled != 0u;
        }
    }
}

void carapace_mac_status_bar_clear_menu(uint64_t handle) {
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

void carapace_mac_status_bar_add_separator(uint64_t handle) {
    if (handle == 0u) return;
    StatusBarHandle *h = (StatusBarHandle *)(uintptr_t)handle;
    @autoreleasepool {
        NSMutableArray<NSMenu *> *stack = (__bridge NSMutableArray<NSMenu *> *)h->stack_retained;
        NSMenu *cur = [stack lastObject];
        if (cur != nil) [cur addItem:[NSMenuItem separatorItem]];
    }
}

void carapace_mac_status_bar_begin_submenu(uint64_t handle, const uint8_t *title_ptr, uint64_t title_len) {
    if (handle == 0u) return;
    StatusBarHandle *h = (StatusBarHandle *)(uintptr_t)handle;
    @autoreleasepool {
        NSMutableArray<NSMenu *> *stack = (__bridge NSMutableArray<NSMenu *> *)h->stack_retained;
        NSMenu *cur = [stack lastObject];
        if (cur == nil) return;
        NSString *title = carapace_nsstring_from_slice(title_ptr, title_len);
        NSMenuItem *parent = [[NSMenuItem alloc] initWithTitle:title action:NULL keyEquivalent:@""];
        parent.enabled = YES;
        NSMenu *sub = [[NSMenu alloc] init];
        sub.autoenablesItems = NO;
        parent.submenu = sub;
        [cur addItem:parent];
        [stack addObject:sub];
    }
}

void carapace_mac_status_bar_end_submenu(uint64_t handle) {
    if (handle == 0u) return;
    StatusBarHandle *h = (StatusBarHandle *)(uintptr_t)handle;
    @autoreleasepool {
        NSMutableArray<NSMenu *> *stack = (__bridge NSMutableArray<NSMenu *> *)h->stack_retained;
        if (stack.count > 1u) [stack removeLastObject];
    }
}

void carapace_mac_status_bar_add_item(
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
        CarapaceUiMenuDelegate *del = (__bridge CarapaceUiMenuDelegate *)h->delegate_retained;
        NSString *title = carapace_nsstring_from_slice(title_ptr, title_len);
        SEL act = actionable != 0u ? @selector(chosen:) : NULL;
        NSString *key_eq = (key_equiv_ptr != NULL && key_equiv_len > 0u) ? carapace_nsstring_from_slice(key_equiv_ptr, key_equiv_len) : @"";
        NSMenuItem *mi = [[NSMenuItem alloc] initWithTitle:title action:act keyEquivalent:key_eq];
        if (actionable != 0u) {
            mi.target = del;
            mi.tag = (NSInteger)tag;
        }
        mi.enabled = enabled != 0u;
        mi.state = checked != 0u ? NSControlStateValueOn : NSControlStateValueOff;
        if (tip_ptr != NULL && tip_len > 0u) {
            mi.toolTip = carapace_nsstring_from_slice(tip_ptr, tip_len);
        }
        if (key_equiv_len > 0u || mod_mask != 0u) {
            mi.keyEquivalentModifierMask = (NSEventModifierFlags)mod_mask;
        }
        [cur addItem:mi];
    }
}

@interface CarapaceUiOnboardingHandler : NSObject <NSWindowDelegate> {
@public
    CarapaceObsQueue *_queue;
}
- (void)pressed:(NSControl *)sender;
@end

@implementation CarapaceUiOnboardingHandler
- (void)windowWillClose:(NSNotification *)notification {
    (void)notification;
    obs_queue_push(_queue, 2u, 0u, 0);
}

- (void)pressed:(NSControl *)sender {
    if (sender != nil) obs_queue_push(_queue, 1u, 0u, (int32_t)sender.tag);
}
@end

typedef struct {
    CarapaceObsBase base;
    void *window_retained;
    void *handler_retained;
} OnboardingHandle;

void carapace_mac_onboarding_close(uint64_t handle) {
    if (handle == 0u) return;
    OnboardingHandle *h = (OnboardingHandle *)(uintptr_t)handle;
    if (h->window_retained != NULL) {
        @autoreleasepool {
            NSWindow *win = (__bridge_transfer NSWindow *)h->window_retained;
            CarapaceUiOnboardingHandler *handler = (__bridge_transfer CarapaceUiOnboardingHandler *)h->handler_retained;
            h->window_retained = NULL;
            h->handler_retained = NULL;
            win.delegate = nil;
            (void)handler;
            [win close];
        }
    }
}

static void onboarding_cleanup(CarapaceObsBase *base) {
    carapace_mac_onboarding_close((uint64_t)(uintptr_t)base);
}

uint64_t carapace_mac_onboarding_create(void) {
    @autoreleasepool {
        CarapaceObsQueue *q = nil;
        OnboardingHandle *h = (OnboardingHandle *)obs_alloc(sizeof(OnboardingHandle), onboarding_cleanup, &q);
        return (uint64_t)(uintptr_t)h;
    }
}

static void carapace_register_bundled_fonts_once(void) {
    static dispatch_once_t once_tok;
    dispatch_once(&once_tok, ^{
        NSURL *res_url = [[NSBundle mainBundle] resourceURL];
        if (res_url == nil) return;
        NSURL *fonts_dir = [res_url URLByAppendingPathComponent:@"Fonts" isDirectory:YES];
        NSArray<NSString *> *names = @[@"anton.ttf", @"openmono-brand-700.ttf", @"openmono-kinky-400.ttf"];
        for (NSString *fname in names) {
            NSURL *furl = [fonts_dir URLByAppendingPathComponent:fname];
            if ([[NSFileManager defaultManager] fileExistsAtPath:furl.path]) {
                CTFontManagerRegisterFontsForURL((__bridge CFURLRef)furl, kCTFontManagerScopeProcess, NULL);
            }
        }
    });
}

static NSFont *carapace_font_or_fallback(NSString *ps_name, CGFloat size, NSFont *fallback) {
    NSFont *f = [NSFont fontWithName:ps_name size:size];
    return f != nil ? f : fallback;
}

static CGImageRef carapace_make_film_grain_tile(void) {
    const size_t dim = 128u;
    uint8_t *buf = (uint8_t *)calloc(dim * dim * 4u, 1u);
    if (buf == NULL) return NULL;
    uint32_t state = 0x5E7E1995u;
    for (size_t i = 0u; i < dim * dim; i++) {
        state ^= state << 13u;
        state ^= state >> 17u;
        state ^= state << 5u;
        uint8_t v = (uint8_t)(state & 0xFFu);
        size_t off = i * 4u;
        buf[off + 0u] = v;
        buf[off + 1u] = v;
        buf[off + 2u] = v;
        buf[off + 3u] = 11u;
    }
    CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
    CGContextRef ctx = CGBitmapContextCreate(buf, dim, dim, 8u, dim * 4u, cs, (CGBitmapInfo)kCGImageAlphaPremultipliedLast);
    CGImageRef img = ctx != NULL ? CGBitmapContextCreateImage(ctx) : NULL;
    if (ctx != NULL) CGContextRelease(ctx);
    if (cs != NULL) CGColorSpaceRelease(cs);
    free(buf);
    return img;
}

@interface CarapaceSplashWindow : NSWindow {
@public
    __weak CarapaceUiOnboardingHandler *_splash_handler;
    int32_t _primary_tag;
}
@end

@implementation CarapaceSplashWindow
- (BOOL)canBecomeKeyWindow {
    return YES;
}

- (BOOL)canBecomeMainWindow {
    return YES;
}

- (void)keyDown:(NSEvent *)event {
    if (event.keyCode == 53u) { // Escape
        [self close];
        return;
    }
    if ((event.keyCode == 36u || event.keyCode == 76u) && _primary_tag != 0 && _splash_handler != nil) { // Return / Enter
        obs_queue_push(_splash_handler->_queue, 1u, 0u, _primary_tag);
        return;
    }
    [super keyDown:event];
}
@end

@interface CarapaceSplashButton : NSView {
@public
    NSString *_label;
    __weak CarapaceUiOnboardingHandler *_handler;
    int32_t _tag;
    BOOL _primary;
    BOOL _hovered;
    BOOL _pressed;
    NSTrackingArea *_tracking;
}
@end

@implementation CarapaceSplashButton
- (BOOL)isFlipped {
    return YES;
}

- (BOOL)acceptsFirstMouse:(NSEvent *)event {
    (void)event;
    return YES;
}

- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    if (_tracking != nil) [self removeTrackingArea:_tracking];
    _tracking = [[NSTrackingArea alloc] initWithRect:self.bounds
                                             options:(NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways | NSTrackingInVisibleRect)
                                               owner:self
                                            userInfo:nil];
    [self addTrackingArea:_tracking];
}

- (void)mouseEntered:(NSEvent *)event {
    (void)event;
    _hovered = YES;
    [[NSCursor pointingHandCursor] set];
    [self setNeedsDisplay:YES];
}

- (void)mouseExited:(NSEvent *)event {
    (void)event;
    _hovered = NO;
    _pressed = NO;
    [[NSCursor arrowCursor] set];
    [self setNeedsDisplay:YES];
}

- (void)mouseDown:(NSEvent *)event {
    (void)event;
    _pressed = YES;
    [self setNeedsDisplay:YES];
}

- (void)mouseUp:(NSEvent *)event {
    NSPoint p = [self convertPoint:event.locationInWindow fromView:nil];
    BOOL inside = NSPointInRect(p, self.bounds);
    _pressed = NO;
    [self setNeedsDisplay:YES];
    if (inside && _handler != nil) {
        obs_queue_push(_handler->_queue, 1u, 0u, _tag);
    }
}

- (void)drawRect:(NSRect)dirtyRect {
    (void)dirtyRect;
    NSRect b = self.bounds;
    NSColor *bg = nil;
    NSColor *fg = nil;
    NSColor *border = nil;
    if (_primary) {
        if (_pressed) {
            bg = [NSColor colorWithSRGBRed:0.65 green:0.07 blue:0.15 alpha:1.0];
        } else if (_hovered) {
            bg = [NSColor colorWithSRGBRed:0.94 green:0.16 blue:0.27 alpha:1.0];
        } else {
            bg = [NSColor colorWithSRGBRed:0.863 green:0.122 blue:0.227 alpha:1.0];
        }
        fg = [NSColor colorWithSRGBRed:0.0353 green:0.0353 blue:0.0353 alpha:1.0];
        border = _hovered ? [NSColor colorWithSRGBRed:0.91 green:0.89 blue:0.86 alpha:0.6] : nil;
    } else {
        bg = _hovered
            ? [NSColor colorWithSRGBRed:0.14 green:0.13 blue:0.13 alpha:1.0]
            : [NSColor colorWithSRGBRed:0.08 green:0.08 blue:0.08 alpha:1.0];
        fg = [NSColor colorWithSRGBRed:0.91 green:0.89 blue:0.86 alpha:1.0];
        border = [NSColor colorWithSRGBRed:0.55 green:0.04 blue:0.09 alpha:0.65];
    }

    NSRect fill_rect = _pressed ? NSOffsetRect(b, 0.0, 1.0) : b;
    [bg setFill];
    NSRectFill(fill_rect);
    if (border != nil) {
        [border setStroke];
        NSBezierPath *bp = [NSBezierPath bezierPathWithRect:NSInsetRect(fill_rect, 0.5, 0.5)];
        bp.lineWidth = 1.0;
        [bp stroke];
    }

    NSFont *font = carapace_font_or_fallback(
        @"OpenMono-Bold", 11.5, [NSFont monospacedSystemFontOfSize:11.5 weight:NSFontWeightBold]
    );
    NSDictionary *attrs = @{
        NSFontAttributeName: font,
        NSForegroundColorAttributeName: fg,
        NSKernAttributeName: @0.6,
    };
    NSSize sz = [_label sizeWithAttributes:attrs];
    CGFloat tx = floor((fill_rect.size.width - sz.width) * 0.5);
    CGFloat ty = floor((fill_rect.size.height - sz.height) * 0.5) + (_pressed ? 1.0 : 0.0);
    [_label drawAtPoint:NSMakePoint(tx, ty) withAttributes:attrs];
}
@end

@interface CarapaceSplashCloseButton : NSView {
@public
    __weak NSWindow *_target_win;
    BOOL _hovered;
    NSTrackingArea *_tracking;
}
@end

@implementation CarapaceSplashCloseButton
- (BOOL)isFlipped {
    return YES;
}

- (BOOL)acceptsFirstMouse:(NSEvent *)event {
    (void)event;
    return YES;
}

- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    if (_tracking != nil) [self removeTrackingArea:_tracking];
    _tracking = [[NSTrackingArea alloc] initWithRect:self.bounds
                                             options:(NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways | NSTrackingInVisibleRect)
                                               owner:self
                                            userInfo:nil];
    [self addTrackingArea:_tracking];
}

- (void)mouseEntered:(NSEvent *)event {
    (void)event;
    _hovered = YES;
    [[NSCursor pointingHandCursor] set];
    [self setNeedsDisplay:YES];
}

- (void)mouseExited:(NSEvent *)event {
    (void)event;
    _hovered = NO;
    [[NSCursor arrowCursor] set];
    [self setNeedsDisplay:YES];
}

- (void)mouseUp:(NSEvent *)event {
    NSPoint p = [self convertPoint:event.locationInWindow fromView:nil];
    if (NSPointInRect(p, self.bounds) && _target_win != nil) {
        [_target_win close];
    }
}

- (void)drawRect:(NSRect)dirtyRect {
    (void)dirtyRect;
    NSColor *col = _hovered
        ? [NSColor colorWithSRGBRed:0.863 green:0.122 blue:0.227 alpha:1.0]
        : [NSColor colorWithSRGBRed:0.45 green:0.43 blue:0.41 alpha:0.65];
    NSFont *font = carapace_font_or_fallback(
        @"OpenMonoKinky-Regular", 11.0, [NSFont monospacedSystemFontOfSize:11.0 weight:NSFontWeightRegular]
    );
    NSDictionary *attrs = @{NSFontAttributeName: font, NSForegroundColorAttributeName: col};
    NSString *s = @"ESC ×";
    NSSize sz = [s sizeWithAttributes:attrs];
    [s drawAtPoint:NSMakePoint(floor((self.bounds.size.width - sz.width) * 0.5),
                               floor((self.bounds.size.height - sz.height) * 0.5))
    withAttributes:attrs];
}
@end

static NSImage *carapace_load_splash_bg(void) {
    static NSImage *s_bg = nil;
    static dispatch_once_t bg_once;
    dispatch_once(&bg_once, ^{
        NSURL *res_url = [[NSBundle mainBundle] resourceURL];
        if (res_url != nil) {
            NSURL *bg_url = [res_url URLByAppendingPathComponent:@"carapace-splash-bg.jpg"];
            s_bg = [[NSImage alloc] initWithContentsOfURL:bg_url];
        }
    });
    return s_bg;
}

@interface CarapaceSplashBackdropView : NSView
@end

@implementation CarapaceSplashBackdropView
- (BOOL)isFlipped {
    return YES;
}

- (void)drawRect:(NSRect)dirtyRect {
    (void)dirtyRect;
    NSRect b = self.bounds;

    // Dead-matte obsidian ground (#090909).
    [[NSColor colorWithSRGBRed:0.0353 green:0.0353 blue:0.0353 alpha:1.0] setFill];
    NSRectFill(b);

    // Real Cycles 3D blood-in-chitin BSP trench plate (aspect-fill).
    NSImage *bg = carapace_load_splash_bg();
    if (bg != nil && bg.size.width > 0.0 && bg.size.height > 0.0) {
        CGFloat sx = b.size.width / bg.size.width;
        CGFloat sy = b.size.height / bg.size.height;
        CGFloat sc = sx > sy ? sx : sy;
        CGFloat dw = bg.size.width * sc;
        CGFloat dh = bg.size.height * sc;
        NSRect dst = NSMakeRect((b.size.width - dw) * 0.5, (b.size.height - dh) * 0.5, dw, dh);
        [bg drawInRect:dst fromRect:NSZeroRect operation:NSCompositingOperationSourceOver fraction:1.0 respectFlipped:YES hints:nil];
    }

    // Subtle 35mm monochrome film grain.
    static CGImageRef s_grain = NULL;
    static dispatch_once_t grain_once;
    dispatch_once(&grain_once, ^{
        s_grain = carapace_make_film_grain_tile();
    });
    if (s_grain != NULL) {
        CGContextRef cg = [[NSGraphicsContext currentContext] CGContext];
        CGContextSaveGState(cg);
        CGContextDrawTiledImage(cg, CGRectMake(0.0, 0.0, 128.0, 128.0), s_grain);
        CGContextRestoreGState(cg);
    }

    // Venous hairline perimeter (#8c0a17 @ 0.55) + rectilinear BSP corner crop ticks on all 4 corners.
    NSColor *venous = [NSColor colorWithSRGBRed:0.55 green:0.04 blue:0.09 alpha:0.65];
    [venous setStroke];
    NSBezierPath *rim = [NSBezierPath bezierPathWithRect:NSInsetRect(b, 0.5, 0.5)];
    rim.lineWidth = 1.0;
    [rim stroke];

    NSColor *arterial = [NSColor colorWithSRGBRed:0.863 green:0.122 blue:0.227 alpha:0.9];
    [arterial setFill];
    const CGFloat t = 14.0;
    const CGFloat w = 1.5;
    const CGFloat m = 10.0;
    NSRectFill(NSMakeRect(m, m, t, w));
    NSRectFill(NSMakeRect(m, m, w, t));
    NSRectFill(NSMakeRect(b.size.width - m - t, m, t, w));
    NSRectFill(NSMakeRect(b.size.width - m - w, m, w, t));
    NSRectFill(NSMakeRect(m, b.size.height - m - w, t, w));
    NSRectFill(NSMakeRect(m, b.size.height - m - t, w, t));
    NSRectFill(NSMakeRect(b.size.width - m - t, b.size.height - m - w, t, w));
    NSRectFill(NSMakeRect(b.size.width - m - w, b.size.height - m - t, w, t));
}
@end

static NSView *carapace_make_stamp_pill(NSString *label, CGFloat tilt_rad) {
    NSColor *arterial = [NSColor colorWithSRGBRed:0.863 green:0.122 blue:0.227 alpha:1.0];
    NSColor *obsidian = [NSColor colorWithSRGBRed:0.0353 green:0.0353 blue:0.0353 alpha:1.0];
    NSFont *font = carapace_font_or_fallback(
        @"OpenMono-Bold", 11.5, [NSFont monospacedSystemFontOfSize:11.5 weight:NSFontWeightBold]
    );
    NSTextField *tf = [NSTextField labelWithString:label];
    tf.font = font;
    tf.textColor = obsidian;
    tf.translatesAutoresizingMaskIntoConstraints = NO;

    NSView *wrap = [[NSView alloc] initWithFrame:NSZeroRect];
    wrap.wantsLayer = YES;
    wrap.layer.backgroundColor = arterial.CGColor;
    wrap.layer.cornerRadius = 1.0;
    if (tilt_rad != 0.0) {
        wrap.layer.transform = CATransform3DMakeRotation(tilt_rad, 0.0, 0.0, 1.0);
    }
    [wrap addSubview:tf];
    [NSLayoutConstraint activateConstraints:@[
        [tf.topAnchor constraintEqualToAnchor:wrap.topAnchor constant:2.0],
        [tf.bottomAnchor constraintEqualToAnchor:wrap.bottomAnchor constant:-2.0],
        [tf.leadingAnchor constraintEqualToAnchor:wrap.leadingAnchor constant:6.0],
        [tf.trailingAnchor constraintEqualToAnchor:wrap.trailingAnchor constant:-6.0],
    ]];
    return wrap;
}

static NSView *carapace_make_wordmark(void) {
    NSFont *anton = carapace_font_or_fallback(
        @"Anton-Regular", 54.0, [NSFont systemFontOfSize:48.0 weight:NSFontWeightBlack]
    );
    NSColor *arterial = [NSColor colorWithSRGBRed:0.863 green:0.122 blue:0.227 alpha:1.0];
    NSColor *ghost_col = [NSColor colorWithSRGBRed:0.45 green:0.02 blue:0.05 alpha:0.35];

    NSTextField *ghost = [NSTextField labelWithString:@"CARAPACE"];
    ghost.font = anton;
    ghost.textColor = ghost_col;
    ghost.translatesAutoresizingMaskIntoConstraints = NO;

    NSTextField *front = [NSTextField labelWithString:@"CARAPACE"];
    front.font = anton;
    front.textColor = arterial;
    front.translatesAutoresizingMaskIntoConstraints = NO;

    NSView *box = [[NSView alloc] initWithFrame:NSZeroRect];
    box.translatesAutoresizingMaskIntoConstraints = NO;
    [box addSubview:ghost];
    [box addSubview:front];
    [NSLayoutConstraint activateConstraints:@[
        [front.topAnchor constraintEqualToAnchor:box.topAnchor],
        [front.leadingAnchor constraintEqualToAnchor:box.leadingAnchor],
        [front.trailingAnchor constraintEqualToAnchor:box.trailingAnchor constant:-2.0],
        [front.bottomAnchor constraintEqualToAnchor:box.bottomAnchor constant:-2.0],
        [ghost.topAnchor constraintEqualToAnchor:front.topAnchor constant:2.0],
        [ghost.leadingAnchor constraintEqualToAnchor:front.leadingAnchor constant:2.0],
    ]];
    return box;
}

static NSView *carapace_make_blood_button(
    NSString *title,
    CarapaceUiOnboardingHandler *handler,
    int32_t tag,
    BOOL primary
) {
    CarapaceSplashButton *btn = [[CarapaceSplashButton alloc] initWithFrame:NSZeroRect];
    btn.translatesAutoresizingMaskIntoConstraints = NO;
    btn->_label = primary ? [[title uppercaseString] stringByAppendingString:@"  →"] : [title uppercaseString];
    btn->_handler = handler;
    btn->_tag = tag;
    btn->_primary = primary;
    NSFont *font = carapace_font_or_fallback(
        @"OpenMono-Bold", 11.5, [NSFont monospacedSystemFontOfSize:11.5 weight:NSFontWeightBold]
    );
    NSDictionary *attrs = @{NSFontAttributeName: font, NSKernAttributeName: @0.6};
    NSSize sz = [btn->_label sizeWithAttributes:attrs];
    [btn.heightAnchor constraintEqualToConstant:38.0].active = YES;
    [btn.widthAnchor constraintEqualToConstant:ceil(sz.width) + 36.0].active = YES;
    return btn;
}

static NSImage *carapace_load_relic_image(void) {
    NSURL *res_url = [[NSBundle mainBundle] resourceURL];
    if (res_url != nil) {
        NSURL *relic_url = [res_url URLByAppendingPathComponent:@"carapace-relic.png"];
        NSImage *img = [[NSImage alloc] initWithContentsOfURL:relic_url];
        if (img != nil) return img;
    }
    return [[NSApplication sharedApplication] applicationIconImage];
}

void carapace_mac_onboarding_show(
    uint64_t handle,
    const uint8_t *title_ptr, uint64_t title_len,
    const uint8_t *body_ptr, uint64_t body_len,
    const uint8_t *btn1_ptr, uint64_t btn1_len, int32_t tag1,
    const uint8_t *btn2_ptr, uint64_t btn2_len, int32_t tag2
) {
    if (handle == 0u) return;
    OnboardingHandle *h = (OnboardingHandle *)(uintptr_t)handle;
    @autoreleasepool {
        carapace_register_bundled_fonts_once();

        CarapaceSplashWindow *win = nil;
        CarapaceUiOnboardingHandler *handler = nil;
        NSColor *obsidian = [NSColor colorWithSRGBRed:0.0353 green:0.0353 blue:0.0353 alpha:1.0];
        NSColor *arterial = [NSColor colorWithSRGBRed:0.863 green:0.122 blue:0.227 alpha:1.0];
        NSColor *venous = [NSColor colorWithSRGBRed:0.55 green:0.04 blue:0.09 alpha:0.55];
        NSColor *bone = [NSColor colorWithSRGBRed:0.91 green:0.89 blue:0.86 alpha:1.0];

        if (h->window_retained == NULL) {
            handler = [[CarapaceUiOnboardingHandler alloc] init];
            handler->_queue = (__bridge CarapaceObsQueue *)h->base.queue_retained;
            win = [[CarapaceSplashWindow alloc] initWithContentRect:NSZeroRect
                                                          styleMask:NSWindowStyleMaskBorderless
                                                            backing:NSBackingStoreBuffered
                                                              defer:NO];
            win.title = @"Carapace";
            win.opaque = YES;
            win.hasShadow = YES;
            win.movableByWindowBackground = YES;
            win.appearance = [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua];
            win.backgroundColor = obsidian;
            win.releasedWhenClosed = NO;
            win.delegate = handler;
            win->_splash_handler = handler;
            win->_primary_tag = tag1;
            h->window_retained = (__bridge_retained void *)win;
            h->handler_retained = (__bridge_retained void *)handler;
        } else {
            win = (__bridge CarapaceSplashWindow *)h->window_retained;
            handler = (__bridge CarapaceUiOnboardingHandler *)h->handler_retained;
            win->_primary_tag = tag1;
        }

        const CGFloat content_w = 720.0;
        const CGFloat right_w = 404.0;
        CarapaceSplashBackdropView *root = [[CarapaceSplashBackdropView alloc] initWithFrame:NSZeroRect];
        root.wantsLayer = YES;

        NSFont *kinky_body = carapace_font_or_fallback(
            @"OpenMonoKinky-Regular", 11.5, [NSFont monospacedSystemFontOfSize:11.5 weight:NSFontWeightRegular]
        );
        NSFont *kinky_manifesto = carapace_font_or_fallback(
            @"OpenMonoKinky-Regular", 12.5, [NSFont monospacedSystemFontOfSize:12.5 weight:NSFontWeightRegular]
        );
        NSFont *brand_small = carapace_font_or_fallback(
            @"OpenMono-Bold", 10.5, [NSFont monospacedSystemFontOfSize:10.5 weight:NSFontWeightBold]
        );

        // Minimal borderless top-right close control ("ESC ×").
        CarapaceSplashCloseButton *close_btn = [[CarapaceSplashCloseButton alloc] initWithFrame:NSZeroRect];
        close_btn.translatesAutoresizingMaskIntoConstraints = NO;
        close_btn->_target_win = win;
        [root addSubview:close_btn];

        // Left stage: Concept A relic emerging directly from #090909 with subtle breathing venous glow.
        NSView *left_stage = [[NSView alloc] initWithFrame:NSZeroRect];
        left_stage.translatesAutoresizingMaskIntoConstraints = NO;
        left_stage.wantsLayer = YES;

        NSView *glow = [[NSView alloc] initWithFrame:NSZeroRect];
        glow.translatesAutoresizingMaskIntoConstraints = NO;
        glow.wantsLayer = YES;
        CAGradientLayer *rad = [CAGradientLayer layer];
        rad.type = kCAGradientLayerRadial;
        rad.colors = @[
            (id)[NSColor colorWithSRGBRed:0.55 green:0.04 blue:0.09 alpha:0.30].CGColor,
            (id)[NSColor colorWithSRGBRed:0.55 green:0.04 blue:0.09 alpha:0.0].CGColor,
        ];
        rad.startPoint = CGPointMake(0.5, 0.5);
        rad.endPoint = CGPointMake(1.0, 1.0);
        rad.frame = CGRectMake(0.0, 0.0, 240.0, 240.0);
        glow.layer = rad;
        if (![[NSWorkspace sharedWorkspace] accessibilityDisplayShouldReduceMotion]) {
            CABasicAnimation *breathe = [CABasicAnimation animationWithKeyPath:@"opacity"];
            breathe.fromValue = @0.55;
            breathe.toValue = @1.0;
            breathe.duration = 2.6;
            breathe.autoreverses = YES;
            breathe.repeatCount = HUGE_VALF;
            breathe.removedOnCompletion = NO;
            [rad addAnimation:breathe forKey:@"carapace_breathe"];
        }
        [left_stage addSubview:glow];

        NSImageView *relic_view = [[NSImageView alloc] initWithFrame:NSZeroRect];
        relic_view.translatesAutoresizingMaskIntoConstraints = NO;
        relic_view.wantsLayer = YES;
        relic_view.image = carapace_load_relic_image();
        relic_view.imageScaling = NSImageScaleProportionallyUpOrDown;
        CAGradientLayer *relic_mask = [CAGradientLayer layer];
        relic_mask.type = kCAGradientLayerRadial;
        relic_mask.colors = @[
            (id)[NSColor colorWithSRGBRed:0.0 green:0.0 blue:0.0 alpha:1.0].CGColor,
            (id)[NSColor colorWithSRGBRed:0.0 green:0.0 blue:0.0 alpha:1.0].CGColor,
            (id)[NSColor colorWithSRGBRed:0.0 green:0.0 blue:0.0 alpha:0.0].CGColor,
        ];
        relic_mask.locations = @[@0.0, @0.72, @1.0];
        relic_mask.startPoint = CGPointMake(0.5, 0.5);
        relic_mask.endPoint = CGPointMake(1.0, 1.0);
        relic_mask.frame = CGRectMake(0.0, 0.0, 222.0, 222.0);
        relic_view.layer.mask = relic_mask;
        [left_stage addSubview:relic_view];

        [NSLayoutConstraint activateConstraints:@[
            [left_stage.widthAnchor constraintEqualToConstant:236.0],
            [left_stage.heightAnchor constraintEqualToConstant:236.0],
            [glow.centerXAnchor constraintEqualToAnchor:left_stage.centerXAnchor],
            [glow.centerYAnchor constraintEqualToAnchor:left_stage.centerYAnchor],
            [glow.widthAnchor constraintEqualToConstant:240.0],
            [glow.heightAnchor constraintEqualToConstant:240.0],
            [relic_view.centerXAnchor constraintEqualToAnchor:left_stage.centerXAnchor],
            [relic_view.centerYAnchor constraintEqualToAnchor:left_stage.centerYAnchor],
            [relic_view.widthAnchor constraintEqualToConstant:222.0],
            [relic_view.heightAnchor constraintEqualToConstant:222.0],
        ]];

        // Right stage: exact carapace-logo-still.png lockup + permission plate + custom CTA.
        NSView *wordmark = carapace_make_wordmark();

        NSView *rule = [[NSView alloc] initWithFrame:NSZeroRect];
        rule.wantsLayer = YES;
        rule.layer.backgroundColor = venous.CGColor;
        [rule.heightAnchor constraintEqualToConstant:1.0].active = YES;
        [rule.widthAnchor constraintEqualToConstant:right_w].active = YES;

        // Manifesto strip: "forged in [BLOOD]. native macOS. SIP stays on."
        NSTextField *m1 = [NSTextField labelWithString:@"forged in"];
        m1.font = kinky_manifesto;
        m1.textColor = bone;
        NSView *blood_pill = carapace_make_stamp_pill(@"BLOOD", -0.008);
        NSTextField *m2 = [NSTextField labelWithString:@". native macOS. SIP stays on."];
        m2.font = kinky_manifesto;
        m2.textColor = bone;
        NSStackView *manifesto_row = [NSStackView stackViewWithViews:@[m1, blood_pill, m2]];
        manifesto_row.orientation = NSUserInterfaceLayoutOrientationHorizontal;
        manifesto_row.alignment = NSLayoutAttributeCenterY;
        manifesto_row.spacing = 6.0;
        [manifesto_row setCustomSpacing:2.0 afterView:blood_pill];

        // Recessed semi-translucent obsidian permission plate with 3pt arterial left accent bar.
        NSView *plate = [[NSView alloc] initWithFrame:NSZeroRect];
        plate.translatesAutoresizingMaskIntoConstraints = NO;
        plate.wantsLayer = YES;
        plate.layer.backgroundColor = [NSColor colorWithSRGBRed:0.035 green:0.035 blue:0.035 alpha:0.82].CGColor;
        plate.layer.borderColor = [NSColor colorWithSRGBRed:0.55 green:0.04 blue:0.09 alpha:0.45].CGColor;
        plate.layer.borderWidth = 1.0;

        NSView *accent_bar = [[NSView alloc] initWithFrame:NSZeroRect];
        accent_bar.translatesAutoresizingMaskIntoConstraints = NO;
        accent_bar.wantsLayer = YES;
        accent_bar.layer.backgroundColor = arterial.CGColor;
        [plate addSubview:accent_bar];

        NSString *title_upper = [carapace_nsstring_from_slice(title_ptr, title_len) uppercaseString];
        NSTextField *plate_head = [NSTextField labelWithString:title_upper];
        plate_head.font = brand_small;
        plate_head.textColor = arterial;

        // Format body with crisp line spacing and arterial crimson step numbers (01, 02).
        NSString *raw_body = carapace_nsstring_from_slice(body_ptr, body_len);
        NSMutableParagraphStyle *pstyle = [[NSMutableParagraphStyle alloc] init];
        pstyle.lineSpacing = 3.5;
        NSMutableAttributedString *attr_body = [[NSMutableAttributedString alloc]
            initWithString:raw_body
                attributes:@{
                    NSFontAttributeName: kinky_body,
                    NSForegroundColorAttributeName: bone,
                    NSParagraphStyleAttributeName: pstyle,
                }];
        NSColor *sub_col = [NSColor colorWithSRGBRed:0.62 green:0.59 blue:0.56 alpha:1.0];
        NSArray<NSString *> *lines = [raw_body componentsSeparatedByString:@"\n"];
        NSUInteger pos = 0u;
        for (NSString *ln in lines) {
            NSUInteger len = ln.length;
            if ([ln hasPrefix:@"01  "] || [ln hasPrefix:@"02  "]) {
                [attr_body addAttributes:@{
                    NSFontAttributeName: brand_small,
                    NSForegroundColorAttributeName: arterial,
                } range:NSMakeRange(pos, 2u)];
            } else if ([ln hasPrefix:@"    "] || [ln hasPrefix:@"Dismisses"]) {
                [attr_body addAttribute:NSForegroundColorAttributeName value:sub_col range:NSMakeRange(pos, len)];
            }
            pos += len + 1u;
        }
        NSTextField *body = [NSTextField wrappingLabelWithString:@""];
        body.attributedStringValue = attr_body;
        body.preferredMaxLayoutWidth = right_w - 30.0;
        [body.widthAnchor constraintEqualToConstant:right_w - 30.0].active = YES;

        NSStackView *plate_stack = [NSStackView stackViewWithViews:@[plate_head, body]];
        plate_stack.translatesAutoresizingMaskIntoConstraints = NO;
        plate_stack.orientation = NSUserInterfaceLayoutOrientationVertical;
        plate_stack.alignment = NSLayoutAttributeLeading;
        plate_stack.spacing = 6.0;
        [plate addSubview:plate_stack];
        [NSLayoutConstraint activateConstraints:@[
            [plate.widthAnchor constraintEqualToConstant:right_w],
            [accent_bar.topAnchor constraintEqualToAnchor:plate.topAnchor],
            [accent_bar.bottomAnchor constraintEqualToAnchor:plate.bottomAnchor],
            [accent_bar.leadingAnchor constraintEqualToAnchor:plate.leadingAnchor],
            [accent_bar.widthAnchor constraintEqualToConstant:3.0],
            [plate_stack.topAnchor constraintEqualToAnchor:plate.topAnchor constant:12.0],
            [plate_stack.bottomAnchor constraintEqualToAnchor:plate.bottomAnchor constant:-12.0],
            [plate_stack.leadingAnchor constraintEqualToAnchor:plate.leadingAnchor constant:15.0],
            [plate_stack.trailingAnchor constraintEqualToAnchor:plate.trailingAnchor constant:-14.0],
        ]];

        NSMutableArray<NSView *> *btns = [NSMutableArray array];
        if (btn1_ptr != NULL && btn1_len > 0u) {
            [btns addObject:carapace_make_blood_button(carapace_nsstring_from_slice(btn1_ptr, btn1_len), handler, tag1, YES)];
        }
        if (btn2_ptr != NULL && btn2_len > 0u) {
            [btns addObject:carapace_make_blood_button(carapace_nsstring_from_slice(btn2_ptr, btn2_len), handler, tag2, NO)];
        }
        NSStackView *btn_row = [NSStackView stackViewWithViews:btns];
        btn_row.orientation = NSUserInterfaceLayoutOrientationHorizontal;
        btn_row.spacing = 10.0;

        // Live arterial scanline.
        NSView *scan_track = [[NSView alloc] initWithFrame:NSZeroRect];
        scan_track.wantsLayer = YES;
        scan_track.layer.backgroundColor = [NSColor colorWithSRGBRed:0.14 green:0.06 blue:0.07 alpha:1.0].CGColor;
        scan_track.layer.masksToBounds = YES;
        [scan_track.widthAnchor constraintEqualToConstant:right_w].active = YES;
        [scan_track.heightAnchor constraintEqualToConstant:2.0].active = YES;

        CALayer *scanner = [CALayer layer];
        scanner.backgroundColor = arterial.CGColor;
        scanner.frame = CGRectMake(0.0, 0.0, 72.0, 2.0);
        [scan_track.layer addSublayer:scanner];
        if (![[NSWorkspace sharedWorkspace] accessibilityDisplayShouldReduceMotion]) {
            CABasicAnimation *sweep = [CABasicAnimation animationWithKeyPath:@"position.x"];
            sweep.fromValue = @(-36.0);
            sweep.toValue = @(right_w + 36.0);
            sweep.duration = 2.4;
            sweep.timingFunction = [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionEaseInEaseOut];
            sweep.repeatCount = HUGE_VALF;
            sweep.removedOnCompletion = NO;
            [scanner addAnimation:sweep forKey:@"carapace_scan"];
        }

        NSStackView *right_col = [NSStackView stackViewWithViews:@[
            wordmark, rule, manifesto_row, plate, btn_row, scan_track
        ]];
        right_col.orientation = NSUserInterfaceLayoutOrientationVertical;
        right_col.alignment = NSLayoutAttributeLeading;
        right_col.spacing = 12.0;
        [right_col setCustomSpacing:10.0 afterView:wordmark];
        [right_col setCustomSpacing:14.0 afterView:manifesto_row];
        [right_col setCustomSpacing:16.0 afterView:plate];
        [right_col setCustomSpacing:16.0 afterView:btn_row];

        NSStackView *split = [NSStackView stackViewWithViews:@[left_stage, right_col]];
        split.translatesAutoresizingMaskIntoConstraints = NO;
        split.orientation = NSUserInterfaceLayoutOrientationHorizontal;
        split.alignment = NSLayoutAttributeCenterY;
        split.spacing = 28.0;
        split.edgeInsets = NSEdgeInsetsMake(34.0, 26.0, 32.0, 28.0);
        [root addSubview:split];

        [NSLayoutConstraint activateConstraints:@[
            [close_btn.topAnchor constraintEqualToAnchor:root.topAnchor constant:12.0],
            [close_btn.trailingAnchor constraintEqualToAnchor:root.trailingAnchor constant:-22.0],
            [close_btn.widthAnchor constraintEqualToConstant:48.0],
            [close_btn.heightAnchor constraintEqualToConstant:22.0],
            [split.topAnchor constraintEqualToAnchor:root.topAnchor],
            [split.leadingAnchor constraintEqualToAnchor:root.leadingAnchor],
            [split.trailingAnchor constraintEqualToAnchor:root.trailingAnchor],
            [split.bottomAnchor constraintEqualToAnchor:root.bottomAnchor],
        ]];

        win.contentView = root;
        [root layoutSubtreeIfNeeded];
        [win setContentSize:NSMakeSize(content_w, split.fittingSize.height)];
        [win center];
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        [[NSApplication sharedApplication] activateIgnoringOtherApps:YES];
#pragma clang diagnostic pop
        [win makeKeyAndOrderFront:nil];
    }
}
