#import <AppKit/AppKit.h>
#import <CoreFoundation/CoreFoundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#import <QuartzCore/QuartzCore.h>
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

enum {
    TAP_RING_CAP = 512u,
    TAP_RING_MASK = TAP_RING_CAP - 1u,
    TAP_MAX_TOUCHES = 12u,
    TAP_MAX_FILTERS = 128u,
    DL_RING_CAP = 64u,
    DL_RING_MASK = DL_RING_CAP - 1u,
};

typedef struct {
    uint32_t keycode;
    uint64_t mod_mask;
    uint64_t mod_value;
} TapHotkeyFilter;

typedef struct {
    uint64_t device_id;
    uint64_t touch_id;
    double x;
    double y;
    uint8_t phase;
    uint8_t resting;
    uint8_t pad[6];
} NativeGestureTouch;

typedef struct {
    uint32_t notice_kind;
    uint32_t event_code;
    uint64_t flags;
    double x;
    double y;
    uint64_t timestamp;
    int64_t keycode;
    uint8_t autorepeat;
    uint32_t touch_count;
    NativeGestureTouch touches[TAP_MAX_TOUCHES];
} NativeTapEvent;

typedef struct {
    pthread_mutex_t mu;
    pthread_cond_t cv;
    bool ready;
    bool started_ok;
    _Atomic bool stop_requested;
    _Atomic bool enabled;
    os_unfair_lock port_lock;
    CFMachPortRef port;
    CFRunLoopRef runloop;
    CFRunLoopSourceRef main_source;
    pthread_t thread;
    bool thread_spawned;
    bool main_thread_mode;
    uint32_t location;
    uint32_t placement;
    uint32_t mode;
    uint64_t mask;
    uint8_t auto_reenable;
    int wake_read_fd;
    int wake_write_fd;
    os_unfair_lock ring_lock;
    NativeTapEvent ring[TAP_RING_CAP];
    uint32_t head;
    uint32_t tail;
    uint32_t len;
    os_unfair_lock filter_lock;
    TapHotkeyFilter filters[TAP_MAX_FILTERS];
    uint32_t filter_count;
} TapSessionCtx;

static void tap_set_nonblock_cloexec(int fd) {
    int fl = fcntl(fd, F_GETFL, 0);
    if (fl >= 0) (void)fcntl(fd, F_SETFL, fl | O_NONBLOCK);
    int fd_fl = fcntl(fd, F_GETFD, 0);
    if (fd_fl >= 0) (void)fcntl(fd, F_SETFD, fd_fl | FD_CLOEXEC);
}

static void tap_push_event(TapSessionCtx *ctx, const NativeTapEvent *ev) {
    os_unfair_lock_lock(&ctx->ring_lock);
    if (ctx->len < TAP_RING_CAP) {
        ctx->ring[ctx->tail] = *ev;
        ctx->tail = (ctx->tail + 1u) & TAP_RING_MASK;
        ctx->len++;
    }
    int wfd = ctx->wake_write_fd;
    os_unfair_lock_unlock(&ctx->ring_lock);
    if (wfd >= 0) {
        uint8_t b = 1u;
        ssize_t w = write(wfd, &b, 1u);
        (void)w;
    }
    gary_wm_mac_wake_main_runloop();
}

static CGEventRef wm_tap_callback(
    CGEventTapProxy proxy,
    CGEventType type,
    CGEventRef event,
    void *user_info
) {
    (void)proxy;
    if (user_info == NULL || event == NULL) {
        return event;
    }
    TapSessionCtx *ctx = (TapSessionCtx *)user_info;

    if (type == kCGEventTapDisabledByTimeout || type == kCGEventTapDisabledByUserInput) {
        bool was_enabled = atomic_load_explicit(&ctx->enabled, memory_order_acquire);
        if (was_enabled && !atomic_load_explicit(&ctx->stop_requested, memory_order_acquire)) {
            if (ctx->auto_reenable != 0u) {
                os_unfair_lock_lock(&ctx->port_lock);
                if (ctx->port != NULL) CGEventTapEnable(ctx->port, true);
                os_unfair_lock_unlock(&ctx->port_lock);
            } else {
                atomic_store_explicit(&ctx->enabled, false, memory_order_release);
            }
            NativeTapEvent ev;
            memset(&ev, 0, sizeof(ev));
            ev.notice_kind = type == kCGEventTapDisabledByTimeout ? 1u : 2u;
            ev.event_code = (uint32_t)type;
            tap_push_event(ctx, &ev);
        }
        return event;
    }

    if (!atomic_load_explicit(&ctx->enabled, memory_order_acquire)) {
        return event;
    }

    NativeTapEvent ev;
    memset(&ev, 0, sizeof(ev));
    ev.notice_kind = 0u;
    ev.event_code = (uint32_t)type;
    ev.flags = (uint64_t)CGEventGetFlags(event);
    CGPoint pt = CGEventGetLocation(event);
    ev.x = pt.x;
    ev.y = pt.y;
    ev.timestamp = (uint64_t)CGEventGetTimestamp(event);
    ev.keycode = CGEventGetIntegerValueField(event, kCGKeyboardEventKeycode);
    ev.autorepeat = (type == kCGEventKeyDown &&
                     CGEventGetIntegerValueField(event, kCGKeyboardEventAutorepeat) != 0)
        ? 1u
        : 0u;

    if ((uint32_t)type == 29u) {
        @autoreleasepool {
            NSEvent *ns_ev = [NSEvent eventWithCGEvent:event];
            if (ns_ev != nil) {
                NSSet<NSTouch *> *touches = [ns_ev allTouches];
                uint32_t tc = 0u;
                for (NSTouch *touch in touches) {
                    if (tc >= TAP_MAX_TOUCHES) break;
                    NSTouchPhase ph = touch.phase;
                    uint8_t out_ph = 0u;
                    if ((ph & NSTouchPhaseCancelled) != 0u) {
                        out_ph = 2u;
                    } else if ((ph & NSTouchPhaseEnded) != 0u) {
                        out_ph = 1u;
                    } else if ((ph & (NSTouchPhaseBegan | NSTouchPhaseMoved | NSTouchPhaseStationary)) != 0u) {
                        out_ph = 0u;
                    } else {
                        continue;
                    }
                    NSPoint pos = touch.normalizedPosition;
                    id dev = touch.device;
                    id ident = touch.identity;
                    ev.touches[tc].device_id = dev != nil ? (uint64_t)[dev hash] : 0u;
                    ev.touches[tc].touch_id = ident != nil ? (uint64_t)[ident hash] : 0u;
                    ev.touches[tc].x = pos.x;
                    ev.touches[tc].y = pos.y;
                    ev.touches[tc].phase = out_ph;
                    ev.touches[tc].resting = touch.isResting ? 1u : 0u;
                    tc++;
                }
                ev.touch_count = tc;
            }
        }
        if (ev.touch_count == 0u) {
            return event;
        }
    }

    bool consume = false;
    if (ctx->mode == 0u && type == kCGEventKeyDown) {
        os_unfair_lock_lock(&ctx->filter_lock);
        for (uint32_t i = 0u; i < ctx->filter_count; i++) {
            const TapHotkeyFilter *f = &ctx->filters[i];
            if ((int64_t)f->keycode == ev.keycode && (ev.flags & f->mod_mask) == f->mod_value) {
                consume = true;
                break;
            }
        }
        os_unfair_lock_unlock(&ctx->filter_lock);
    }

    tap_push_event(ctx, &ev);
    return consume ? NULL : event;
}

static void tap_signal_ready(TapSessionCtx *ctx, bool ok) {
    pthread_mutex_lock(&ctx->mu);
    ctx->started_ok = ok;
    ctx->ready = true;
    pthread_cond_signal(&ctx->cv);
    pthread_mutex_unlock(&ctx->mu);
}

static void *tap_runloop_thread(void *arg) {
    TapSessionCtx *ctx = (TapSessionCtx *)arg;
    CFMachPortRef port = CGEventTapCreate(
        (CGEventTapLocation)ctx->location,
        (CGEventTapPlacement)ctx->placement,
        (CGEventTapOptions)ctx->mode,
        (CGEventMask)ctx->mask,
        wm_tap_callback,
        ctx
    );
    if (port == NULL) {
        tap_signal_ready(ctx, false);
        return NULL;
    }
    CGEventTapEnable(port, false);
    CFRunLoopSourceRef source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, port, 0);
    CFRunLoopRef rl = CFRunLoopGetCurrent();
    if (source == NULL || rl == NULL) {
        if (source != NULL) CFRelease(source);
        CFMachPortInvalidate(port);
        CFRelease(port);
        tap_signal_ready(ctx, false);
        return NULL;
    }
    CFRetain(rl);
    os_unfair_lock_lock(&ctx->port_lock);
    ctx->port = port;
    ctx->runloop = rl;
    os_unfair_lock_unlock(&ctx->port_lock);

    CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
    CFRunLoopPerformBlock(rl, kCFRunLoopCommonModes, ^{
        tap_signal_ready(ctx, true);
    });
    CFRunLoopWakeUp(rl);
    CFRunLoopRun();

    os_unfair_lock_lock(&ctx->port_lock);
    ctx->port = NULL;
    ctx->runloop = NULL;
    os_unfair_lock_unlock(&ctx->port_lock);

    CGEventTapEnable(port, false);
    CFMachPortInvalidate(port);
    CFRunLoopRemoveSource(rl, source, kCFRunLoopCommonModes);
    CFRunLoopSourceInvalidate(source);
    CFRelease(source);
    CFRelease(port);
    CFRelease(rl);
    return NULL;
}

uint64_t gary_wm_mac_tap_create(
    uint32_t location,
    uint32_t placement,
    uint32_t mode,
    uint64_t mask,
    uint8_t auto_reenable
) {
    TapSessionCtx *ctx = (TapSessionCtx *)calloc(1u, sizeof(TapSessionCtx));
    if (ctx == NULL) return 0u;
    pthread_mutex_init(&ctx->mu, NULL);
    pthread_cond_init(&ctx->cv, NULL);
    ctx->port_lock = OS_UNFAIR_LOCK_INIT;
    ctx->ring_lock = OS_UNFAIR_LOCK_INIT;
    ctx->filter_lock = OS_UNFAIR_LOCK_INIT;
    ctx->location = location;
    ctx->placement = placement;
    ctx->mode = mode;
    ctx->mask = mask;
    ctx->auto_reenable = auto_reenable;
    ctx->wake_read_fd = -1;
    ctx->wake_write_fd = -1;
    atomic_store_explicit(&ctx->stop_requested, false, memory_order_relaxed);
    atomic_store_explicit(&ctx->enabled, false, memory_order_relaxed);

    int fds[2] = { -1, -1 };
    if (pipe(fds) == 0) {
        tap_set_nonblock_cloexec(fds[0]);
        tap_set_nonblock_cloexec(fds[1]);
        ctx->wake_read_fd = fds[0];
        ctx->wake_write_fd = fds[1];
    }

    if (mode == 1u || (mask & (1ULL << 29u)) != 0u) {
        CFMachPortRef port = CGEventTapCreate(
            (CGEventTapLocation)ctx->location,
            (CGEventTapPlacement)ctx->placement,
            (CGEventTapOptions)ctx->mode,
            (CGEventMask)ctx->mask,
            wm_tap_callback,
            ctx
        );
        if (port == NULL) {
            if (ctx->wake_read_fd >= 0) close(ctx->wake_read_fd);
            if (ctx->wake_write_fd >= 0) close(ctx->wake_write_fd);
            pthread_cond_destroy(&ctx->cv);
            pthread_mutex_destroy(&ctx->mu);
            free(ctx);
            return 0u;
        }
        CGEventTapEnable(port, false);
        CFRunLoopSourceRef source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, port, 0);
        CFRunLoopRef rl = CFRunLoopGetMain();
        if (source == NULL || rl == NULL) {
            if (source != NULL) CFRelease(source);
            CFMachPortInvalidate(port);
            CFRelease(port);
            if (ctx->wake_read_fd >= 0) close(ctx->wake_read_fd);
            if (ctx->wake_write_fd >= 0) close(ctx->wake_write_fd);
            pthread_cond_destroy(&ctx->cv);
            pthread_mutex_destroy(&ctx->mu);
            free(ctx);
            return 0u;
        }
        CFRetain(rl);
        os_unfair_lock_lock(&ctx->port_lock);
        ctx->port = port;
        ctx->runloop = rl;
        ctx->main_source = source;
        ctx->main_thread_mode = true;
        os_unfair_lock_unlock(&ctx->port_lock);
        CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
        CFRunLoopWakeUp(rl);
        return (uint64_t)(uintptr_t)ctx;
    }

    if (pthread_create(&ctx->thread, NULL, tap_runloop_thread, ctx) != 0) {
        if (ctx->wake_read_fd >= 0) close(ctx->wake_read_fd);
        if (ctx->wake_write_fd >= 0) close(ctx->wake_write_fd);
        pthread_cond_destroy(&ctx->cv);
        pthread_mutex_destroy(&ctx->mu);
        free(ctx);
        return 0u;
    }
    ctx->thread_spawned = true;

    pthread_mutex_lock(&ctx->mu);
    while (!ctx->ready) {
        pthread_cond_wait(&ctx->cv, &ctx->mu);
    }
    bool ok = ctx->started_ok;
    pthread_mutex_unlock(&ctx->mu);

    if (!ok) {
        pthread_join(ctx->thread, NULL);
        if (ctx->wake_read_fd >= 0) close(ctx->wake_read_fd);
        if (ctx->wake_write_fd >= 0) close(ctx->wake_write_fd);
        pthread_cond_destroy(&ctx->cv);
        pthread_mutex_destroy(&ctx->mu);
        free(ctx);
        return 0u;
    }
    return (uint64_t)(uintptr_t)ctx;
}

void gary_wm_mac_tap_set_enabled(uint64_t handle, uint8_t enabled) {
    if (handle == 0u) return;
    TapSessionCtx *ctx = (TapSessionCtx *)(uintptr_t)handle;
    atomic_store_explicit(&ctx->enabled, enabled != 0u, memory_order_release);
    os_unfair_lock_lock(&ctx->port_lock);
    if (ctx->port != NULL) {
        CGEventTapEnable(ctx->port, enabled != 0u);
    }
    os_unfair_lock_unlock(&ctx->port_lock);
}

int32_t gary_wm_mac_tap_wake_fd(uint64_t handle) {
    if (handle == 0u) return -1;
    TapSessionCtx *ctx = (TapSessionCtx *)(uintptr_t)handle;
    return ctx->wake_read_fd;
}

void gary_wm_mac_tap_set_hotkey_filters(
    uint64_t handle,
    const uint32_t *keycodes,
    uint64_t keycodes_len,
    const uint64_t *mod_masks,
    uint64_t mod_masks_len,
    const uint64_t *mod_values,
    uint64_t mod_values_len
) {
    if (handle == 0u) return;
    TapSessionCtx *ctx = (TapSessionCtx *)(uintptr_t)handle;
    uint64_t count = keycodes_len;
    if (mod_masks_len < count) count = mod_masks_len;
    if (mod_values_len < count) count = mod_values_len;
    if (count > TAP_MAX_FILTERS) count = TAP_MAX_FILTERS;
    os_unfair_lock_lock(&ctx->filter_lock);
    if (keycodes == NULL || mod_masks == NULL || mod_values == NULL || count == 0u) {
        ctx->filter_count = 0u;
    } else {
        for (uint64_t i = 0u; i < count; i++) {
            ctx->filters[i] = (TapHotkeyFilter){ keycodes[i], mod_masks[i], mod_values[i] };
        }
        ctx->filter_count = (uint32_t)count;
    }
    os_unfair_lock_unlock(&ctx->filter_lock);
}

uint8_t gary_wm_mac_tap_pop_event(
    uint64_t handle,
    uint32_t *out_notice_kind,
    uint32_t *out_event_code,
    uint64_t *out_flags,
    double *out_xy,
    uint64_t out_xy_len,
    uint64_t *out_timestamp,
    int64_t *out_keycode,
    uint8_t *out_autorepeat,
    uint32_t *out_touch_count,
    uint64_t *out_touch_dev_ids,
    uint64_t out_touch_dev_cap,
    uint64_t *out_touch_ids,
    uint64_t out_touch_id_cap,
    double *out_touch_xs,
    uint64_t out_touch_x_cap,
    double *out_touch_ys,
    uint64_t out_touch_y_cap,
    uint8_t *out_touch_phases,
    uint64_t out_touch_phase_cap,
    uint8_t *out_touch_resting,
    uint64_t out_touch_rest_cap
) {
    if (handle == 0u || out_notice_kind == NULL || out_event_code == NULL || out_flags == NULL ||
        out_xy == NULL || out_xy_len < 2u || out_timestamp == NULL || out_keycode == NULL ||
        out_touch_count == NULL) {
        return 0u;
    }
    TapSessionCtx *ctx = (TapSessionCtx *)(uintptr_t)handle;
    os_unfair_lock_lock(&ctx->ring_lock);
    if (ctx->len == 0u) {
        os_unfair_lock_unlock(&ctx->ring_lock);
        return 0u;
    }
    NativeTapEvent ev = ctx->ring[ctx->head];
    ctx->head = (ctx->head + 1u) & TAP_RING_MASK;
    ctx->len--;
    os_unfair_lock_unlock(&ctx->ring_lock);

    *out_notice_kind = ev.notice_kind;
    *out_event_code = ev.event_code;
    *out_flags = ev.flags;
    out_xy[0] = ev.x;
    out_xy[1] = ev.y;
    *out_timestamp = ev.timestamp;
    *out_keycode = ev.keycode;
    if (out_autorepeat != NULL) *out_autorepeat = ev.autorepeat;
    uint32_t tc = ev.touch_count;
    if (tc > TAP_MAX_TOUCHES) tc = TAP_MAX_TOUCHES;
    if (out_touch_dev_ids != NULL && out_touch_ids != NULL && out_touch_xs != NULL &&
        out_touch_ys != NULL && out_touch_phases != NULL && out_touch_resting != NULL) {
        uint64_t cap = out_touch_dev_cap;
        if (out_touch_id_cap < cap) cap = out_touch_id_cap;
        if (out_touch_x_cap < cap) cap = out_touch_x_cap;
        if (out_touch_y_cap < cap) cap = out_touch_y_cap;
        if (out_touch_phase_cap < cap) cap = out_touch_phase_cap;
        if (out_touch_rest_cap < cap) cap = out_touch_rest_cap;
        if ((uint64_t)tc > cap) tc = (uint32_t)cap;
        for (uint32_t i = 0u; i < tc; i++) {
            out_touch_dev_ids[i] = ev.touches[i].device_id;
            out_touch_ids[i] = ev.touches[i].touch_id;
            out_touch_xs[i] = ev.touches[i].x;
            out_touch_ys[i] = ev.touches[i].y;
            out_touch_phases[i] = ev.touches[i].phase;
            out_touch_resting[i] = ev.touches[i].resting;
        }
    } else {
        tc = 0u;
    }
    *out_touch_count = tc;
    return 1u;
}

void gary_wm_mac_tap_destroy(uint64_t handle) {
    if (handle == 0u) return;
    TapSessionCtx *ctx = (TapSessionCtx *)(uintptr_t)handle;
    atomic_store_explicit(&ctx->stop_requested, true, memory_order_release);
    atomic_store_explicit(&ctx->enabled, false, memory_order_release);
    if (ctx->main_thread_mode) {
        os_unfair_lock_lock(&ctx->port_lock);
        CFMachPortRef port = ctx->port;
        CFRunLoopRef rl = ctx->runloop;
        CFRunLoopSourceRef src = ctx->main_source;
        ctx->port = NULL;
        ctx->runloop = NULL;
        ctx->main_source = NULL;
        os_unfair_lock_unlock(&ctx->port_lock);
        if (port != NULL) {
            CGEventTapEnable(port, false);
            CFMachPortInvalidate(port);
        }
        if (rl != NULL && src != NULL) {
            CFRunLoopRemoveSource(rl, src, kCFRunLoopCommonModes);
        }
        if (src != NULL) {
            CFRunLoopSourceInvalidate(src);
            CFRelease(src);
        }
        if (port != NULL) CFRelease(port);
        if (rl != NULL) CFRelease(rl);
    } else {
        os_unfair_lock_lock(&ctx->port_lock);
        CFRunLoopRef rl = ctx->runloop;
        if (rl != NULL) CFRetain(rl);
        os_unfair_lock_unlock(&ctx->port_lock);
        if (rl != NULL) {
            CFRunLoopStop(rl);
            CFRunLoopWakeUp(rl);
            CFRelease(rl);
        }
        if (ctx->thread_spawned) {
            pthread_join(ctx->thread, NULL);
        }
    }
    if (ctx->wake_read_fd >= 0) close(ctx->wake_read_fd);
    if (ctx->wake_write_fd >= 0) close(ctx->wake_write_fd);
    pthread_cond_destroy(&ctx->cv);
    pthread_mutex_destroy(&ctx->mu);
    free(ctx);
}

typedef struct {
    uint64_t timestamp_nanos;
    uint64_t duration_nanos;
} DisplayTick;

@interface GaryWmDisplayLinkTarget : NSObject {
@public
    os_unfair_lock _lock;
    DisplayTick _ring[DL_RING_CAP];
    uint32_t _head;
    uint32_t _tail;
    uint32_t _len;
    int _wake_write_fd;
    bool _stopped;
    void *_owner;
}
- (void)tick:(CADisplayLink *)link;
@end

@implementation GaryWmDisplayLinkTarget
- (instancetype)initWithWakeFd:(int)wakeFd {
    self = [super init];
    if (self != nil) {
        _lock = OS_UNFAIR_LOCK_INIT;
        _wake_write_fd = wakeFd;
        _stopped = false;
        _owner = NULL;
    }
    return self;
}

- (void)tick:(CADisplayLink *)link {
    GaryWmDisplayLinkTarget *keepSelf = self;
    (void)keepSelf;
    CFTimeInterval ts = link.timestamp;
    CFTimeInterval dur = link.duration;
    double ts_ns = round(ts * 1000000000.0);
    uint64_t ts_u64 = (isnan(ts_ns) || ts_ns <= 0.0) ? 0u : (uint64_t)ts_ns;
    double dur_ns = round(dur * 1000000000.0);
    uint64_t dur_u64 = (isnan(dur_ns) || dur_ns <= 0.0) ? 0u : (uint64_t)dur_ns;

    int wfd = -1;
    os_unfair_lock_lock(&_lock);
    if (!_stopped) {
        if (_len < DL_RING_CAP) {
            _ring[_tail] = (DisplayTick){ ts_u64, dur_u64 };
            _tail = (_tail + 1u) & DL_RING_MASK;
            _len++;
        }
        wfd = _wake_write_fd;
    }
    os_unfair_lock_unlock(&_lock);
    if (wfd >= 0) {
        uint8_t b = 1u;
        ssize_t w = write(wfd, &b, 1u);
        (void)w;
    }
    gary_wm_mac_wake_main_runloop();
}
@end

typedef struct {
    void *target_retained;
    void *link_retained;
    void *screen_obs_retained;
    int wake_read_fd;
    int wake_write_fd;
    bool running;
} DisplayLinkHandle;

static void dl_invalidate_link_only(DisplayLinkHandle *h) {
    if (h->link_retained != NULL) {
        @autoreleasepool {
            CADisplayLink *link = (__bridge_transfer CADisplayLink *)h->link_retained;
            h->link_retained = NULL;
            [link invalidate];
        }
    }
}

static NSScreen *dl_fastest_screen(void) {
    NSScreen *best = nil;
    NSInteger best_fps = -1;
    for (NSScreen *s in [NSScreen screens]) {
        NSInteger fps = s.maximumFramesPerSecond;
        if (best == nil || fps > best_fps) {
            best = s;
            best_fps = fps;
        }
    }
    if (best == nil) {
        best = [NSScreen mainScreen];
    }
    return best;
}

static void dl_create_link(DisplayLinkHandle *h) {
    @autoreleasepool {
        NSScreen *screen = dl_fastest_screen();
        if (screen == nil) return;
        GaryWmDisplayLinkTarget *target = (__bridge GaryWmDisplayLinkTarget *)h->target_retained;
        CADisplayLink *link = [screen displayLinkWithTarget:target selector:@selector(tick:)];
        if (link == nil) return;
        NSInteger max_fps = screen.maximumFramesPerSecond;
        float max_f = max_fps <= 0 ? 120.0f : (float)(max_fps > 1000 ? 1000 : max_fps);
        float min_f = max_f >= 240.0f ? 120.0f : (max_f > 60.0f ? 60.0f : max_f);
        link.preferredFrameRateRange = CAFrameRateRangeMake(min_f, max_f, max_f);
        link.paused = NO;
        [link addToRunLoop:[NSRunLoop mainRunLoop] forMode:NSRunLoopCommonModes];
        h->link_retained = (__bridge_retained void *)link;
    }
}

uint64_t gary_wm_mac_display_link_create(void) {
    DisplayLinkHandle *h = (DisplayLinkHandle *)calloc(1u, sizeof(DisplayLinkHandle));
    if (h == NULL) return 0u;
    h->wake_read_fd = -1;
    h->wake_write_fd = -1;
    int fds[2] = { -1, -1 };
    if (pipe(fds) == 0) {
        tap_set_nonblock_cloexec(fds[0]);
        tap_set_nonblock_cloexec(fds[1]);
        h->wake_read_fd = fds[0];
        h->wake_write_fd = fds[1];
    }
    @autoreleasepool {
        GaryWmDisplayLinkTarget *target = [[GaryWmDisplayLinkTarget alloc] initWithWakeFd:h->wake_write_fd];
        target->_owner = h;
        h->target_retained = (__bridge_retained void *)target;
        id obs = [[NSNotificationCenter defaultCenter]
            addObserverForName:NSApplicationDidChangeScreenParametersNotification
                        object:nil
                         queue:[NSOperationQueue mainQueue]
                    usingBlock:^(NSNotification *note) {
            (void)note;
            DisplayLinkHandle *owner = NULL;
            os_unfair_lock_lock(&target->_lock);
            if (!target->_stopped) {
                owner = (DisplayLinkHandle *)target->_owner;
            }
            os_unfair_lock_unlock(&target->_lock);
            if (owner == NULL) return;
            dl_invalidate_link_only(owner);
            if (owner->running) {
                dl_create_link(owner);
            }
        }];
        if (obs != nil) {
            h->screen_obs_retained = (__bridge_retained void *)obs;
        }
    }
    return (uint64_t)(uintptr_t)h;
}

void gary_wm_mac_display_link_start(uint64_t handle) {
    if (handle == 0u) return;
    DisplayLinkHandle *h = (DisplayLinkHandle *)(uintptr_t)handle;
    h->running = true;
    if (h->link_retained != NULL) {
        @autoreleasepool {
            CADisplayLink *link = (__bridge CADisplayLink *)h->link_retained;
            link.paused = NO;
        }
    } else {
        dl_create_link(h);
    }
}

void gary_wm_mac_display_link_stop(uint64_t handle) {
    if (handle == 0u) return;
    DisplayLinkHandle *h = (DisplayLinkHandle *)(uintptr_t)handle;
    h->running = false;
    if (h->link_retained != NULL) {
        @autoreleasepool {
            CADisplayLink *link = (__bridge CADisplayLink *)h->link_retained;
            link.paused = YES;
        }
    }
}

void gary_wm_mac_display_link_invalidate(uint64_t handle) {
    if (handle == 0u) return;
    DisplayLinkHandle *h = (DisplayLinkHandle *)(uintptr_t)handle;
    h->running = false;
    if (h->link_retained != NULL) {
        @autoreleasepool {
            CADisplayLink *link = (__bridge_transfer CADisplayLink *)h->link_retained;
            h->link_retained = NULL;
            [link invalidate];
        }
    }
}

int32_t gary_wm_mac_display_link_wake_fd(uint64_t handle) {
    if (handle == 0u) return -1;
    return ((DisplayLinkHandle *)(uintptr_t)handle)->wake_read_fd;
}

uint8_t gary_wm_mac_display_link_pop_tick(uint64_t handle, uint64_t *out_ts, uint64_t *out_dur) {
    if (handle == 0u || out_ts == NULL || out_dur == NULL) return 0u;
    DisplayLinkHandle *h = (DisplayLinkHandle *)(uintptr_t)handle;
    if (h->target_retained == NULL) return 0u;
    GaryWmDisplayLinkTarget *target = (__bridge GaryWmDisplayLinkTarget *)h->target_retained;
    os_unfair_lock_lock(&target->_lock);
    if (target->_len == 0u) {
        os_unfair_lock_unlock(&target->_lock);
        return 0u;
    }
    DisplayTick tick = target->_ring[target->_head];
    target->_head = (target->_head + 1u) & DL_RING_MASK;
    target->_len--;
    os_unfair_lock_unlock(&target->_lock);
    *out_ts = tick.timestamp_nanos;
    *out_dur = tick.duration_nanos;
    return 1u;
}

void gary_wm_mac_display_link_destroy(uint64_t handle) {
    if (handle == 0u) return;
    DisplayLinkHandle *h = (DisplayLinkHandle *)(uintptr_t)handle;
    if (h->screen_obs_retained != NULL) {
        @autoreleasepool {
            id obs = (__bridge_transfer id)h->screen_obs_retained;
            h->screen_obs_retained = NULL;
            [[NSNotificationCenter defaultCenter] removeObserver:obs];
        }
    }
    gary_wm_mac_display_link_invalidate(handle);
    if (h->target_retained != NULL) {
        @autoreleasepool {
            GaryWmDisplayLinkTarget *target = (__bridge_transfer GaryWmDisplayLinkTarget *)h->target_retained;
            h->target_retained = NULL;
            os_unfair_lock_lock(&target->_lock);
            target->_stopped = true;
            target->_owner = NULL;
            os_unfair_lock_unlock(&target->_lock);
        }
    }
    if (h->wake_read_fd >= 0) close(h->wake_read_fd);
    if (h->wake_write_fd >= 0) close(h->wake_write_fd);
    free(h);
}
