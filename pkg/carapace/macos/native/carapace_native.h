#ifndef CARAPACE_NATIVE_H
#define CARAPACE_NATIVE_H

#import <CoreFoundation/CoreFoundation.h>
#import <Foundation/Foundation.h>
#import <math.h>
#import <stdbool.h>
#import <stdint.h>
#import <string.h>

extern void carapace_mac_wake_main_runloop(void);
extern double carapace_mac_primary_screen_height(void);
extern int32_t carapace_mac_spi_main_connection(void);
extern void carapace_mac_spi_move_overlay(int32_t cid, uint32_t wid, double x, double y);

static inline uint64_t carapace_copy_utf8_bytes(
    const uint8_t *bytes,
    uint64_t len,
    uint8_t *buf,
    uint64_t cap
) {
    if (bytes == NULL || buf == NULL || cap == 0u || len == 0u) return 0u;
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

static inline uint64_t carapace_copy_nsstring_utf8(NSString *s, uint8_t *buf, uint64_t cap) {
    if (s == nil || buf == NULL || cap == 0u) return 0u;
    NSData *data = [s dataUsingEncoding:NSUTF8StringEncoding];
    if (data == nil) return 0u;
    return carapace_copy_utf8_bytes((const uint8_t *)data.bytes, (uint64_t)data.length, buf, cap);
}

static inline NSString *carapace_nsstring_from_slice(const uint8_t *ptr, uint64_t len) {
    if (ptr == NULL || len == 0u) return @"";
    NSString *s = [[NSString alloc] initWithBytes:ptr length:(NSUInteger)len encoding:NSUTF8StringEncoding];
    return s != nil ? s : @"";
}

static inline bool carapace_cf_to_i64(CFTypeRef obj, bool allow_bool, bool exact_float, int64_t *out) {
    if (obj == NULL || out == NULL) return false;
    CFTypeID tid = CFGetTypeID(obj);
    if (tid == CFNumberGetTypeID()) {
        CFNumberRef num = (CFNumberRef)obj;
        if (!CFNumberIsFloatType(num)) {
            return CFNumberGetValue(num, kCFNumberSInt64Type, out) != false;
        }
        double f = 0.0;
        if (!CFNumberGetValue(num, kCFNumberDoubleType, &f)) return false;
        if (!isfinite(f) || f < -9223372036854775808.0 || f >= 9223372036854775808.0) return false;
        int64_t iv = (int64_t)f;
        if (exact_float && (double)iv != f) return false;
        *out = iv;
        return true;
    }
    if (allow_bool && tid == CFBooleanGetTypeID()) {
        *out = CFBooleanGetValue((CFBooleanRef)obj) ? 1 : 0;
        return true;
    }
    return false;
}

#endif
