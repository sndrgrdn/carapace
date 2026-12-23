#import <ApplicationServices/ApplicationServices.h>
#import <CoreFoundation/CoreFoundation.h>
#import <Foundation/Foundation.h>
#import <dlfcn.h>
#import <stdbool.h>
#import <stdint.h>
#import <stdlib.h>
#import <string.h>

extern AXError _AXUIElementGetWindow(AXUIElementRef element, CGWindowID *out_window) __attribute__((weak_import));

void gary_wm_mac_os_version(int64_t *out_major, int64_t *out_minor, int64_t *out_patch) {
    @autoreleasepool {
        NSOperatingSystemVersion v = [[NSProcessInfo processInfo] operatingSystemVersion];
        if (out_major != NULL) *out_major = (int64_t)v.majorVersion;
        if (out_minor != NULL) *out_minor = (int64_t)v.minorVersion;
        if (out_patch != NULL) *out_patch = (int64_t)v.patchVersion;
    }
}

static CFStringRef lookup_cf_string_symbol(const char *name) {
    void *sym = dlsym(RTLD_DEFAULT, name);
    if (sym == NULL) {
        CFStringRef cf_name = CFStringCreateWithCString(kCFAllocatorDefault, name, kCFStringEncodingUTF8);
        if (cf_name != NULL) {
            const CFStringRef bundle_ids[2] = {
                CFSTR("com.apple.HIServices"),
                CFSTR("com.apple.ApplicationServices"),
            };
            for (size_t i = 0; i < 2 && sym == NULL; i++) {
                CFBundleRef bundle = CFBundleGetBundleWithIdentifier(bundle_ids[i]);
                if (bundle != NULL) {
                    sym = CFBundleGetDataPointerForName(bundle, cf_name);
                }
            }
            CFRelease(cf_name);
        }
    }
    if (sym == NULL) {
        return NULL;
    }
    CFStringRef val = NULL;
    memcpy(&val, sym, sizeof(val));
    return val;
}

static bool resolve_all_apps_trust_keys(CFStringRef *out_opt, CFStringRef *out_all) {
    static dispatch_once_t once;
    static CFStringRef s_opt = NULL;
    static CFStringRef s_all = NULL;
    dispatch_once(&once, ^{
        s_opt = lookup_cf_string_symbol("kAXTrustedCheckOptionTargetBundleIdentifier");
        s_all = lookup_cf_string_symbol("kAXTrustedCheckTargetAllApplications");
    });
    if (s_opt == NULL || s_all == NULL) {
        return false;
    }
    *out_opt = s_opt;
    *out_all = s_all;
    return true;
}

uint8_t gary_wm_mac_all_apps_trust_keys(
    uint8_t *opt_buf,
    uint64_t opt_cap,
    uint64_t *out_opt_len,
    uint8_t *all_buf,
    uint64_t all_cap,
    uint64_t *out_all_len
) {
    if (out_opt_len != NULL) *out_opt_len = 0u;
    if (out_all_len != NULL) *out_all_len = 0u;
    CFStringRef opt_ref = NULL;
    CFStringRef all_ref = NULL;
    if (!resolve_all_apps_trust_keys(&opt_ref, &all_ref)) {
        return 0u;
    }
    if (opt_buf == NULL || all_buf == NULL || out_opt_len == NULL || out_all_len == NULL) {
        return 0u;
    }
    char opt_c[256];
    char all_c[256];
    if (!CFStringGetCString(opt_ref, opt_c, sizeof(opt_c), kCFStringEncodingUTF8) ||
        !CFStringGetCString(all_ref, all_c, sizeof(all_c), kCFStringEncodingUTF8)) {
        return 0u;
    }
    size_t ol = strlen(opt_c);
    size_t al = strlen(all_c);
    if (ol > opt_cap || al > all_cap) {
        return 0u;
    }
    memcpy(opt_buf, opt_c, ol);
    memcpy(all_buf, all_c, al);
    *out_opt_len = (uint64_t)ol;
    *out_all_len = (uint64_t)al;
    return 1u;
}

uint8_t gary_wm_mac_ax_is_trusted_standard(void) {
    return AXIsProcessTrusted() ? 1u : 0u;
}

uint8_t gary_wm_mac_ax_is_process_trusted(void) {
    CFStringRef opt_ref = NULL;
    CFStringRef all_ref = NULL;
    if (resolve_all_apps_trust_keys(&opt_ref, &all_ref)) {
        const void *keys[2] = { kAXTrustedCheckOptionPrompt, opt_ref };
        const void *vals[2] = { kCFBooleanFalse, all_ref };
        CFDictionaryRef dict = CFDictionaryCreate(
            kCFAllocatorDefault,
            keys,
            vals,
            2,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks
        );
        if (dict != NULL) {
            Boolean trusted = AXIsProcessTrustedWithOptions(dict);
            CFRelease(dict);
            return trusted ? 1u : 0u;
        }
    }
    return AXIsProcessTrusted() ? 1u : 0u;
}

static CFStringRef attr_cf_name(uint32_t attr_id) {
    switch (attr_id) {
        case 0u: return CFSTR("AXWindows");
        case 1u: return CFSTR("AXMainWindow");
        case 2u: return CFSTR("AXFocusedWindow");
        case 3u: return CFSTR("AXFocusedUIElement");
        case 4u: return CFSTR("AXFrontmost");
        case 5u: return CFSTR("AXManualAccessibility");
        case 6u: return CFSTR("AXPosition");
        case 7u: return CFSTR("AXSize");
        case 8u: return CFSTR("AXTitle");
        case 9u: return CFSTR("AXSubrole");
        case 10u: return CFSTR("AXMinimized");
        case 11u: return CFSTR("AXMain");
        case 12u: return CFSTR("AXFocused");
        case 13u: return CFSTR("AXHidden");
        case 14u: return CFSTR("AXEnhancedUserInterface");
        case 15u: return CFSTR("AXCloseButton");
        case 16u: return CFSTR("AXMinimizeButton");
        case 17u: return CFSTR("AXFullScreenButton");
        case 18u: return CFSTR("AXEnabled");
        default: return NULL;
    }
}

static CFStringRef action_cf_name(uint32_t action_id) {
    switch (action_id) {
        case 0u: return CFSTR("AXRaise");
        case 1u: return CFSTR("AXPress");
        default: return NULL;
    }
}

uint64_t gary_wm_mac_ax_application(int32_t pid) {
    if (pid <= 0) return 0u;
    AXUIElementRef el = AXUIElementCreateApplication((pid_t)pid);
    return (uint64_t)(uintptr_t)el;
}

uint64_t gary_wm_mac_ax_retain(uint64_t handle) {
    if (handle == 0u) return 0u;
    CFRetain((CFTypeRef)(uintptr_t)handle);
    return handle;
}

void gary_wm_mac_ax_release(uint64_t handle) {
    if (handle == 0u) return;
    CFRelease((CFTypeRef)(uintptr_t)handle);
}

uint8_t gary_wm_mac_ax_equal(uint64_t a, uint64_t b) {
    if (a == 0u || b == 0u) return a == b ? 1u : 0u;
    return CFEqual((CFTypeRef)(uintptr_t)a, (CFTypeRef)(uintptr_t)b) ? 1u : 0u;
}

uint8_t gary_wm_mac_ax_window_number(uint64_t handle, uint32_t *out_wid) {
    if (handle == 0u || out_wid == NULL) return 0u;
    if (&_AXUIElementGetWindow == NULL) return 0u;
    CGWindowID wid = 0u;
    AXError err = _AXUIElementGetWindow((AXUIElementRef)(uintptr_t)handle, &wid);
    if (err != kAXErrorSuccess) return 0u;
    *out_wid = (uint32_t)wid;
    return 1u;
}

int32_t gary_wm_mac_ax_set_timeout(uint64_t handle, float secs) {
    if (handle == 0u) return (int32_t)kAXErrorInvalidUIElement;
    return (int32_t)AXUIElementSetMessagingTimeout((AXUIElementRef)(uintptr_t)handle, secs);
}

int32_t gary_wm_mac_ax_copy_string(
    uint64_t handle,
    uint32_t attr_id,
    uint8_t *out_buf,
    uint64_t out_cap,
    uint64_t *out_len,
    uint8_t *out_present
) {
    if (out_len != NULL) *out_len = 0u;
    if (out_present != NULL) *out_present = 0u;
    CFStringRef name = attr_cf_name(attr_id);
    if (handle == 0u || name == NULL) return (int32_t)kAXErrorIllegalArgument;
    CFTypeRef raw = NULL;
    AXError err = AXUIElementCopyAttributeValue((AXUIElementRef)(uintptr_t)handle, name, &raw);
    if (err != kAXErrorSuccess) return (int32_t)err;
    if (raw == NULL) return (int32_t)kAXErrorNoValue;
    if (CFGetTypeID(raw) == CFStringGetTypeID() && out_buf != NULL && out_len != NULL && out_present != NULL) {
        @autoreleasepool {
            NSString *ns = (__bridge NSString *)raw;
            NSData *data = [ns dataUsingEncoding:NSUTF8StringEncoding];
            if (data != nil) {
                const uint8_t *bytes = (const uint8_t *)data.bytes;
                uint64_t copy_len = (uint64_t)data.length;
                if (copy_len > out_cap) {
                    copy_len = out_cap;
                    uint64_t i = copy_len;
                    while (i > 0u && (bytes[i - 1u] & 0xC0u) == 0x80u) i--;
                    if (i > 0u) {
                        uint8_t lead = bytes[i - 1u];
                        uint64_t need = (lead & 0x80u) == 0u ? 1u
                            : (lead & 0xE0u) == 0xC0u ? 2u
                            : (lead & 0xF0u) == 0xE0u ? 3u
                            : (lead & 0xF8u) == 0xF0u ? 4u : 0u;
                        if (need == 0u || (copy_len - (i - 1u)) < need) copy_len = i - 1u;
                    } else {
                        copy_len = 0u;
                    }
                }
                if (copy_len > 0u) {
                    memcpy(out_buf, bytes, (size_t)copy_len);
                }
                *out_len = copy_len;
                *out_present = 1u;
            }
        }
    }
    CFRelease(raw);
    return 0;
}

int32_t gary_wm_mac_ax_copy_bool(
    uint64_t handle,
    uint32_t attr_id,
    uint8_t *out_val,
    uint8_t *out_present
) {
    if (out_val != NULL) *out_val = 0u;
    if (out_present != NULL) *out_present = 0u;
    CFStringRef name = attr_cf_name(attr_id);
    if (handle == 0u || name == NULL) return (int32_t)kAXErrorIllegalArgument;
    CFTypeRef raw = NULL;
    AXError err = AXUIElementCopyAttributeValue((AXUIElementRef)(uintptr_t)handle, name, &raw);
    if (err != kAXErrorSuccess) return (int32_t)err;
    if (raw == NULL) return (int32_t)kAXErrorNoValue;
    if (CFGetTypeID(raw) == CFBooleanGetTypeID()) {
        if (out_val != NULL) *out_val = CFBooleanGetValue((CFBooleanRef)raw) ? 1u : 0u;
        if (out_present != NULL) *out_present = 1u;
    } else if (CFGetTypeID(raw) == CFNumberGetTypeID()) {
        double d = 0.0;
        if (CFNumberGetValue((CFNumberRef)raw, kCFNumberDoubleType, &d)) {
            if (d == 0.0) {
                if (out_val != NULL) *out_val = 0u;
                if (out_present != NULL) *out_present = 1u;
            } else if (d == 1.0) {
                if (out_val != NULL) *out_val = 1u;
                if (out_present != NULL) *out_present = 1u;
            }
        }
    }
    CFRelease(raw);
    return 0;
}

int32_t gary_wm_mac_ax_copy_element(
    uint64_t handle,
    uint32_t attr_id,
    uint64_t *out_el,
    uint8_t *out_present
) {
    if (out_el != NULL) *out_el = 0u;
    if (out_present != NULL) *out_present = 0u;
    CFStringRef name = attr_cf_name(attr_id);
    if (handle == 0u || name == NULL) return (int32_t)kAXErrorIllegalArgument;
    CFTypeRef raw = NULL;
    AXError err = AXUIElementCopyAttributeValue((AXUIElementRef)(uintptr_t)handle, name, &raw);
    if (err != kAXErrorSuccess) return (int32_t)err;
    if (raw == NULL) return (int32_t)kAXErrorNoValue;
    if (CFGetTypeID(raw) == AXUIElementGetTypeID()) {
        if (out_el != NULL) {
            *out_el = (uint64_t)(uintptr_t)raw;
            if (out_present != NULL) *out_present = 1u;
            return 0;
        }
        CFRelease(raw);
        if (out_present != NULL) *out_present = 1u;
        return 0;
    }
    CFRelease(raw);
    return 0;
}

int32_t gary_wm_mac_ax_copy_windows(
    uint64_t handle,
    uint64_t *out_els,
    uint64_t out_cap,
    uint32_t *out_count,
    uint8_t *out_present
) {
    if (out_count != NULL) *out_count = 0u;
    if (out_present != NULL) *out_present = 0u;
    if (handle == 0u) return (int32_t)kAXErrorIllegalArgument;
    CFTypeRef raw = NULL;
    AXError err = AXUIElementCopyAttributeValue((AXUIElementRef)(uintptr_t)handle, CFSTR("AXWindows"), &raw);
    if (err != kAXErrorSuccess) return (int32_t)err;
    if (raw == NULL) return (int32_t)kAXErrorNoValue;
    if (CFGetTypeID(raw) == CFArrayGetTypeID() && out_els != NULL && out_count != NULL) {
        CFArrayRef arr = (CFArrayRef)raw;
        CFIndex n = CFArrayGetCount(arr);
        uint32_t written = 0u;
        for (CFIndex i = 0; i < n && (uint64_t)written < out_cap; i++) {
            CFTypeRef item = CFArrayGetValueAtIndex(arr, i);
            if (item != NULL && CFGetTypeID(item) == AXUIElementGetTypeID()) {
                CFRetain(item);
                out_els[written++] = (uint64_t)(uintptr_t)item;
            }
        }
        *out_count = written;
        if (out_present != NULL) *out_present = 1u;
    }
    CFRelease(raw);
    return 0;
}

int32_t gary_wm_mac_ax_is_settable(uint64_t handle, uint32_t attr_id, uint8_t *out_settable) {
    if (out_settable != NULL) *out_settable = 0u;
    CFStringRef name = attr_cf_name(attr_id);
    if (handle == 0u || name == NULL) return (int32_t)kAXErrorIllegalArgument;
    Boolean ok = false;
    AXError err = AXUIElementIsAttributeSettable((AXUIElementRef)(uintptr_t)handle, name, &ok);
    if (err != kAXErrorSuccess) return (int32_t)err;
    if (out_settable != NULL) *out_settable = ok ? 1u : 0u;
    return 0;
}

int32_t gary_wm_mac_ax_set_position(uint64_t handle, double x, double y) {
    if (handle == 0u) return (int32_t)kAXErrorInvalidUIElement;
    CGPoint pt = CGPointMake(x, y);
    AXValueRef val = AXValueCreate(kAXValueTypeCGPoint, &pt);
    if (val == NULL) return (int32_t)kAXErrorIllegalArgument;
    AXError err = AXUIElementSetAttributeValue((AXUIElementRef)(uintptr_t)handle, CFSTR("AXPosition"), val);
    CFRelease(val);
    return (int32_t)err;
}

int32_t gary_wm_mac_ax_set_size(uint64_t handle, double w, double h) {
    if (handle == 0u) return (int32_t)kAXErrorInvalidUIElement;
    CGSize sz = CGSizeMake(w, h);
    AXValueRef val = AXValueCreate(kAXValueTypeCGSize, &sz);
    if (val == NULL) return (int32_t)kAXErrorIllegalArgument;
    AXError err = AXUIElementSetAttributeValue((AXUIElementRef)(uintptr_t)handle, CFSTR("AXSize"), val);
    CFRelease(val);
    return (int32_t)err;
}

int32_t gary_wm_mac_ax_set_bool(uint64_t handle, uint32_t attr_id, uint8_t val) {
    CFStringRef name = attr_cf_name(attr_id);
    if (handle == 0u || name == NULL) return (int32_t)kAXErrorIllegalArgument;
    CFBooleanRef b = val != 0u ? kCFBooleanTrue : kCFBooleanFalse;
    return (int32_t)AXUIElementSetAttributeValue((AXUIElementRef)(uintptr_t)handle, name, b);
}

int32_t gary_wm_mac_ax_perform_action(uint64_t handle, uint32_t action_id) {
    CFStringRef name = action_cf_name(action_id);
    if (handle == 0u || name == NULL) return (int32_t)kAXErrorIllegalArgument;
    return (int32_t)AXUIElementPerformAction((AXUIElementRef)(uintptr_t)handle, name);
}

uint8_t gary_wm_mac_ax_is_minimize_disabled(uint64_t handle) {
    if (handle == 0u) return 0u;
    CFTypeRef raw_btn = NULL;
    if (AXUIElementCopyAttributeValue((AXUIElementRef)(uintptr_t)handle, CFSTR("AXMinimizeButton"), &raw_btn) != kAXErrorSuccess || raw_btn == NULL) {
        return 0u;
    }
    uint8_t disabled = 0u;
    if (CFGetTypeID(raw_btn) == AXUIElementGetTypeID()) {
        AXUIElementRef btn = (AXUIElementRef)raw_btn;
        (void)AXUIElementSetMessagingTimeout(btn, 0.25f);
        CFTypeRef raw_en = NULL;
        if (AXUIElementCopyAttributeValue(btn, CFSTR("AXEnabled"), &raw_en) == kAXErrorSuccess && raw_en != NULL) {
            if (CFGetTypeID(raw_en) == CFBooleanGetTypeID() && !CFBooleanGetValue((CFBooleanRef)raw_en)) {
                disabled = 1u;
            }
            CFRelease(raw_en);
        }
    }
    CFRelease(raw_btn);
    return disabled;
}

uint8_t gary_wm_mac_ax_is_desktop_focused(int32_t pid) {
    if (pid <= 0) return 0u;
    AXUIElementRef app = AXUIElementCreateApplication((pid_t)pid);
    if (app == NULL) return 0u;
    (void)AXUIElementSetMessagingTimeout(app, 0.25f);
    const CFStringRef attrs[2] = { CFSTR("AXFocusedUIElement"), CFSTR("AXFocusedWindow") };
    uint8_t is_desktop = 0u;
    for (size_t i = 0; i < 2 && is_desktop == 0u; i++) {
        CFTypeRef raw_el = NULL;
        if (AXUIElementCopyAttributeValue(app, attrs[i], &raw_el) != kAXErrorSuccess || raw_el == NULL) {
            continue;
        }
        if (CFGetTypeID(raw_el) == AXUIElementGetTypeID()) {
            AXUIElementRef el = (AXUIElementRef)raw_el;
            (void)AXUIElementSetMessagingTimeout(el, 0.25f);
            CFTypeRef raw_sub = NULL;
            if (AXUIElementCopyAttributeValue(el, CFSTR("AXSubrole"), &raw_sub) == kAXErrorSuccess && raw_sub != NULL) {
                if (CFGetTypeID(raw_sub) == CFStringGetTypeID() &&
                    CFStringCompare((CFStringRef)raw_sub, CFSTR("AXDesktop"), 0) == kCFCompareEqualTo) {
                    is_desktop = 1u;
                }
                CFRelease(raw_sub);
            }
        }
        CFRelease(raw_el);
    }
    CFRelease(app);
    return is_desktop;
}

typedef struct {
    uint8_t kind;
    uint8_t bool_val;
    double num_val;
    uint64_t el_handle;
    char *str_val;
    size_t str_len;
} AxMultiSlot;

typedef struct {
    AxMultiSlot *slots;
    uint32_t len;
} AxMultiSnap;

static void ax_decode_cftype_into_slot(CFTypeRef val, AxMultiSlot *slot) {
    if (val == NULL) {
        slot->kind = 0u;
        return;
    }
    CFTypeID tid = CFGetTypeID(val);
    if (tid == AXUIElementGetTypeID()) {
        CFRetain(val);
        slot->kind = 4u;
        slot->el_handle = (uint64_t)(uintptr_t)val;
    } else if (tid == CFStringGetTypeID()) {
        @autoreleasepool {
            NSString *ns = (__bridge NSString *)val;
            NSData *data = [ns dataUsingEncoding:NSUTF8StringEncoding];
            if (data != nil) {
                char *buf = (char *)malloc(data.length + 1u);
                if (buf != NULL) {
                    if (data.length > 0u) memcpy(buf, data.bytes, data.length);
                    buf[data.length] = '\0';
                    slot->kind = 1u;
                    slot->str_val = buf;
                    slot->str_len = data.length;
                } else {
                    slot->kind = 5u;
                }
            } else {
                slot->kind = 5u;
            }
        }
    } else if (tid == CFBooleanGetTypeID()) {
        slot->kind = 2u;
        slot->bool_val = CFBooleanGetValue((CFBooleanRef)val) ? 1u : 0u;
    } else if (tid == CFNumberGetTypeID()) {
        double d = 0.0;
        if (CFNumberGetValue((CFNumberRef)val, kCFNumberDoubleType, &d)) {
            slot->kind = 3u;
            slot->num_val = d;
        } else {
            slot->kind = 5u;
        }
    } else {
        slot->kind = 5u;
    }
}

void gary_wm_mac_ax_multi_free(uint64_t snap_handle) {
    if (snap_handle == 0u) return;
    AxMultiSnap *snap = (AxMultiSnap *)(uintptr_t)snap_handle;
    for (uint32_t i = 0u; i < snap->len; i++) {
        if (snap->slots[i].str_val != NULL) {
            free(snap->slots[i].str_val);
        }
        if (snap->slots[i].el_handle != 0u) {
            CFRelease((CFTypeRef)(uintptr_t)snap->slots[i].el_handle);
        }
    }
    free(snap->slots);
    free(snap);
}

int32_t gary_wm_mac_ax_copy_multiple(
    uint64_t handle,
    const uint32_t *attr_ids,
    uint64_t attr_count,
    uint64_t *out_snap
) {
    if (out_snap != NULL) *out_snap = 0u;
    if (handle == 0u || out_snap == NULL) return (int32_t)kAXErrorIllegalArgument;
    if (attr_count == 0u) {
        AxMultiSnap *empty = (AxMultiSnap *)calloc(1u, sizeof(AxMultiSnap));
        if (empty == NULL) return (int32_t)kAXErrorFailure;
        *out_snap = (uint64_t)(uintptr_t)empty;
        return 0;
    }
    if (attr_ids == NULL || attr_count > 64u) return (int32_t)kAXErrorIllegalArgument;

    CFMutableArrayRef names = CFArrayCreateMutable(kCFAllocatorDefault, (CFIndex)attr_count, &kCFTypeArrayCallBacks);
    if (names == NULL) return (int32_t)kAXErrorFailure;
    for (uint64_t i = 0u; i < attr_count; i++) {
        CFStringRef n = attr_cf_name(attr_ids[i]);
        if (n == NULL) {
            CFRelease(names);
            return (int32_t)kAXErrorIllegalArgument;
        }
        CFArrayAppendValue(names, n);
    }

    AxMultiSnap *snap = (AxMultiSnap *)calloc(1u, sizeof(AxMultiSnap));
    if (snap == NULL) {
        CFRelease(names);
        return (int32_t)kAXErrorFailure;
    }
    snap->slots = (AxMultiSlot *)calloc((size_t)attr_count, sizeof(AxMultiSlot));
    if (snap->slots == NULL) {
        free(snap);
        CFRelease(names);
        return (int32_t)kAXErrorFailure;
    }
    snap->len = (uint32_t)attr_count;

    CFArrayRef values = NULL;
    AXError err = AXUIElementCopyMultipleAttributeValues((AXUIElementRef)(uintptr_t)handle, names, 0, &values);
    CFRelease(names);

    if (err == kAXErrorSuccess) {
        if (values != NULL) {
            if ((uint64_t)CFArrayGetCount(values) == attr_count) {
                for (uint64_t i = 0u; i < attr_count; i++) {
                    CFTypeRef item = CFArrayGetValueAtIndex(values, (CFIndex)i);
                    if (item != NULL && CFGetTypeID(item) == AXValueGetTypeID()) {
                        AXValueRef av = (AXValueRef)item;
                        if (AXValueGetType(av) == kAXValueAXErrorType) {
                            AXError inner = kAXErrorSuccess;
                            if (AXValueGetValue(av, kAXValueAXErrorType, &inner) && inner == kAXErrorInvalidUIElement) {
                                CFRelease(values);
                                gary_wm_mac_ax_multi_free((uint64_t)(uintptr_t)snap);
                                return (int32_t)kAXErrorInvalidUIElement;
                            }
                            snap->slots[i].kind = 0u;
                            continue;
                        }
                    }
                    ax_decode_cftype_into_slot(item, &snap->slots[i]);
                }
            }
            CFRelease(values);
        }
        *out_snap = (uint64_t)(uintptr_t)snap;
        return 0;
    }

    if (err == kAXErrorAttributeUnsupported || err == kAXErrorNotImplemented) {
        for (uint64_t i = 0u; i < attr_count; i++) {
            CFStringRef n = attr_cf_name(attr_ids[i]);
            CFTypeRef raw = NULL;
            AXError single_err = AXUIElementCopyAttributeValue((AXUIElementRef)(uintptr_t)handle, n, &raw);
            if (single_err == kAXErrorInvalidUIElement) {
                gary_wm_mac_ax_multi_free((uint64_t)(uintptr_t)snap);
                return (int32_t)kAXErrorInvalidUIElement;
            }
            if (single_err == kAXErrorSuccess && raw != NULL) {
                ax_decode_cftype_into_slot(raw, &snap->slots[i]);
                CFRelease(raw);
            } else {
                snap->slots[i].kind = 0u;
            }
        }
        *out_snap = (uint64_t)(uintptr_t)snap;
        return 0;
    }

    gary_wm_mac_ax_multi_free((uint64_t)(uintptr_t)snap);
    return (int32_t)err;
}

uint8_t gary_wm_mac_ax_multi_get(
    uint64_t snap_handle,
    uint32_t index,
    uint8_t *out_kind,
    uint8_t *str_buf,
    uint64_t str_cap,
    uint64_t *out_str_len,
    uint8_t *out_bool,
    double *out_num,
    uint64_t *out_el
) {
    if (out_kind) *out_kind = 0u;
    if (out_str_len) *out_str_len = 0u;
    if (out_bool) *out_bool = 0u;
    if (out_num) *out_num = 0.0;
    if (out_el) *out_el = 0u;
    if (snap_handle == 0u) return 0u;
    AxMultiSnap *snap = (AxMultiSnap *)(uintptr_t)snap_handle;
    if (index >= snap->len) return 0u;
    AxMultiSlot *slot = &snap->slots[index];
    if (out_kind) *out_kind = slot->kind;
    if (slot->kind == 1u && slot->str_val != NULL && str_buf != NULL && out_str_len != NULL) {
        const uint8_t *bytes = (const uint8_t *)slot->str_val;
        size_t n = slot->str_len;
        if (n > str_cap) {
            n = (size_t)str_cap;
            size_t i = n;
            while (i > 0u && (bytes[i - 1u] & 0xC0u) == 0x80u) i--;
            if (i > 0u) {
                uint8_t lead = bytes[i - 1u];
                size_t need = (lead & 0x80u) == 0u ? 1u
                    : (lead & 0xE0u) == 0xC0u ? 2u
                    : (lead & 0xF0u) == 0xE0u ? 3u
                    : (lead & 0xF8u) == 0xF0u ? 4u : 0u;
                if (need == 0u || (n - (i - 1u)) < need) n = i - 1u;
            } else {
                n = 0u;
            }
        }
        if (n > 0u) memcpy(str_buf, bytes, n);
        *out_str_len = (uint64_t)n;
    } else if (slot->kind == 2u && out_bool != NULL) {
        *out_bool = slot->bool_val;
    } else if (slot->kind == 3u && out_num != NULL) {
        *out_num = slot->num_val;
    } else if (slot->kind == 4u && out_el != NULL) {
        *out_el = 0u;
    }
    return 1u;
}
