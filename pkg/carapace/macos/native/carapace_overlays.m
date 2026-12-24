#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#import <ImageIO/ImageIO.h>
#import <QuartzCore/QuartzCore.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <fcntl.h>
#import <math.h>
#import <os/lock.h>
#import <stdbool.h>
#import <stdint.h>
#import <stdlib.h>
#import <string.h>
#import <unistd.h>

#import "carapace_native.h"

@interface CarapaceOverlayPanel : NSPanel
@end

@implementation CarapaceOverlayPanel
- (NSRect)constrainFrameRect:(NSRect)frameRect toScreen:(NSScreen *)screen {
    (void)screen;
    return frameRect;
}
@end

static NSRect cg_to_appkit_rect(double x, double y, double w, double h) {
    double ph = carapace_mac_primary_screen_height();
    return NSMakeRect(x, ph - (y + h), w, h);
}

static CarapaceOverlayPanel *create_unconstrained_panel(NSRect rect) {
    NSWindowStyleMask style = NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel;
    CarapaceOverlayPanel *panel = [[CarapaceOverlayPanel alloc] initWithContentRect:rect
                                                                      styleMask:style
                                                                        backing:NSBackingStoreBuffered
                                                                          defer:NO];
    panel.releasedWhenClosed = NO;
    panel.hasShadow = NO;
    panel.ignoresMouseEvents = YES;
    panel.animationBehavior = NSWindowAnimationBehaviorNone;
    return panel;
}

typedef struct {
    void *panel_retained;
    void *layer_retained;
    uint32_t window_id;
    int32_t cid;
} BorderPanelHandle;

uint64_t carapace_mac_border_panel_create(uint32_t *out_wid) {
    if (out_wid != NULL) *out_wid = 0u;
    @autoreleasepool {
        CarapaceOverlayPanel *panel = create_unconstrained_panel(NSMakeRect(-9999.0, -9999.0, 1.0, 1.0));
        if (panel == nil) return 0u;
        panel.opaque = NO;
        panel.backgroundColor = [NSColor clearColor];
        panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
                                   NSWindowCollectionBehaviorStationary |
                                   NSWindowCollectionBehaviorIgnoresCycle;
        NSView *view = [[NSView alloc] initWithFrame:NSMakeRect(0.0, 0.0, 1.0, 1.0)];
        CALayer *layer = [CALayer layer];
        if (layer == nil) {
            [panel close];
            return 0u;
        }
        layer.cornerCurve = kCACornerCurveContinuous;
        layer.masksToBounds = NO;
        view.layer = layer;
        view.wantsLayer = YES;
        panel.contentView = view;
        [panel orderOut:nil];

        NSInteger wnum = panel.windowNumber;
        if (wnum <= 0 || wnum > (NSInteger)UINT32_MAX) {
            [panel close];
            return 0u;
        }
        BorderPanelHandle *h = (BorderPanelHandle *)calloc(1u, sizeof(BorderPanelHandle));
        if (h == NULL) {
            [panel close];
            return 0u;
        }
        h->panel_retained = (__bridge_retained void *)panel;
        h->layer_retained = (__bridge_retained void *)layer;
        h->window_id = (uint32_t)wnum;
        h->cid = carapace_mac_spi_main_connection();
        if (out_wid != NULL) *out_wid = h->window_id;
        return (uint64_t)(uintptr_t)h;
    }
}

void carapace_mac_border_panel_apply_batch(
    uint64_t handle,
    uint8_t set_frame,
    double x,
    double y,
    double w,
    double h,
    uint8_t set_width,
    double width,
    uint8_t set_radius,
    double radius,
    uint8_t set_color,
    double r,
    double g,
    double b,
    double a,
    uint8_t set_level,
    int32_t level,
    uint8_t order_rel,
    uint8_t above,
    uint32_t target_wid,
    uint8_t order_out,
    uint8_t move_overlay,
    double move_x,
    double move_y
) {
    if (handle == 0u) return;
    BorderPanelHandle *bp = (BorderPanelHandle *)(uintptr_t)handle;
    bool needs_ca = (set_frame != 0u || set_width != 0u || set_radius != 0u || set_color != 0u);
    bool has_panel_work = (needs_ca || set_level != 0u || order_rel != 0u || order_out != 0u);
    if (has_panel_work) {
        @autoreleasepool {
            CarapaceOverlayPanel *panel = (__bridge CarapaceOverlayPanel *)bp->panel_retained;
            CALayer *layer = (__bridge CALayer *)bp->layer_retained;
            if (needs_ca) {
                [CATransaction begin];
                [CATransaction setDisableActions:YES];
            }
            if (set_frame != 0u) [panel setFrame:cg_to_appkit_rect(x, y, w, h) display:NO];
            if (set_width != 0u) layer.borderWidth = width;
            if (set_radius != 0u) layer.cornerRadius = radius;
            if (set_color != 0u) {
                CGColorRef cg = CGColorCreateSRGB(r, g, b, a);
                if (cg != NULL) {
                    layer.borderColor = cg;
                    CGColorRelease(cg);
                }
            }
            if (set_level != 0u) panel.level = (NSWindowLevel)level;
            if (order_rel != 0u) {
                NSWindowOrderingMode mode = above != 0u ? NSWindowAbove : NSWindowBelow;
                [panel orderWindow:mode relativeTo:(NSInteger)target_wid];
            }
            if (order_out != 0u) [panel orderOut:nil];
            if (needs_ca) {
                [CATransaction commit];
                [CATransaction flush];
            }
        }
    }
    if (move_overlay != 0u) {
        carapace_mac_spi_move_overlay(bp->cid, bp->window_id, move_x, move_y);
    }
}

void carapace_mac_border_panel_destroy(uint64_t handle) {
    if (handle == 0u) return;
    BorderPanelHandle *bp = (BorderPanelHandle *)(uintptr_t)handle;
    @autoreleasepool {
        CarapaceOverlayPanel *panel = (__bridge_transfer CarapaceOverlayPanel *)bp->panel_retained;
        CALayer *layer = (__bridge_transfer CALayer *)bp->layer_retained;
        (void)layer;
        [panel orderOut:nil];
        [panel close];
    }
    free(bp);
}

uint64_t carapace_mac_cover_panel_create(
    double x, double y, double w, double h,
    double r, double g, double b, double a,
    int32_t level
) {
    @autoreleasepool {
        CarapaceOverlayPanel *panel = create_unconstrained_panel(cg_to_appkit_rect(x, y, w, h));
        if (panel == nil) return 0u;
        panel.opaque = YES;
        panel.sharingType = NSWindowSharingNone;
        panel.level = (NSWindowLevel)level;
        panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
                                   NSWindowCollectionBehaviorStationary |
                                   NSWindowCollectionBehaviorIgnoresCycle;
        panel.backgroundColor = [NSColor colorWithSRGBRed:r green:g blue:b alpha:a];
        [panel orderFrontRegardless];
        return (uint64_t)(uintptr_t)(__bridge_retained void *)panel;
    }
}

void carapace_mac_cover_panel_update(
    uint64_t handle,
    double x, double y, double w, double h,
    double r, double g, double b, double a,
    uint8_t show
) {
    if (handle == 0u) return;
    @autoreleasepool {
        CarapaceOverlayPanel *panel = (__bridge CarapaceOverlayPanel *)(void *)(uintptr_t)handle;
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        [panel setFrame:cg_to_appkit_rect(x, y, w, h) display:NO];
        panel.backgroundColor = [NSColor colorWithSRGBRed:r green:g blue:b alpha:a];
        if (show != 0u) [panel orderFrontRegardless];
        [CATransaction commit];
        [CATransaction flush];
    }
}

void carapace_mac_cover_panel_hide(uint64_t handle) {
    if (handle == 0u) return;
    @autoreleasepool {
        CarapaceOverlayPanel *panel = (__bridge CarapaceOverlayPanel *)(void *)(uintptr_t)handle;
        [panel orderOut:nil];
    }
}

void carapace_mac_cover_panel_destroy(uint64_t handle) {
    if (handle == 0u) return;
    @autoreleasepool {
        CarapaceOverlayPanel *panel = (__bridge_transfer CarapaceOverlayPanel *)(void *)(uintptr_t)handle;
        [panel orderOut:nil];
        [panel close];
    }
}

typedef struct {
    void *panel_retained;
    void *root_retained;
    void *wp_retained;
    void *strip_retained;
    void *prev_retained;
    void *curr_retained;
    void *next_retained;
    double width;
    double height;
    double last_offset;
    bool has_last_offset;
    bool visible;
} SwipeOverlayHandle;

static CALayer *make_swipe_sublayer(CGColorRef backdrop) {
    CALayer *layer = [CALayer layer];
    if (layer == nil) return nil;
    layer.contentsGravity = kCAGravityResize;
    layer.backgroundColor = backdrop;
    layer.opaque = YES;
    return layer;
}

static void apply_swipe_slot(
    CALayer *layer,
    uint8_t kind,
    uint64_t cg_img_handle,
    double scale,
    uint8_t transparent_bg,
    CGColorRef backdrop
) {
    double s = (isfinite(scale) && scale > 0.0) ? scale : 1.0;
    if (kind == 0u) {
        layer.contents = nil;
        layer.contentsScale = s;
        layer.hidden = YES;
    } else if (kind == 1u) {
        layer.contents = nil;
        layer.contentsScale = s;
        if (transparent_bg != 0u) {
            layer.backgroundColor = NULL;
            layer.opaque = NO;
            layer.hidden = YES;
        } else {
            layer.backgroundColor = backdrop;
            layer.opaque = YES;
            layer.hidden = NO;
        }
    } else {
        layer.contents = (__bridge id)(CGImageRef)(uintptr_t)cg_img_handle;
        layer.contentsScale = s;
        if (transparent_bg != 0u) {
            layer.backgroundColor = NULL;
            layer.opaque = NO;
        } else {
            layer.backgroundColor = backdrop;
            layer.opaque = YES;
        }
        layer.hidden = NO;
    }
}

uint64_t carapace_mac_swipe_overlay_create(int32_t level) {
    @autoreleasepool {
        CarapaceOverlayPanel *panel = create_unconstrained_panel(NSZeroRect);
        if (panel == nil) return 0u;
        panel.opaque = NO;
        panel.backgroundColor = [NSColor clearColor];
        panel.level = (NSWindowLevel)level;
        panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
                                   NSWindowCollectionBehaviorStationary |
                                   NSWindowCollectionBehaviorIgnoresCycle |
                                   NSWindowCollectionBehaviorFullScreenAuxiliary;

        NSView *view = [[NSView alloc] initWithFrame:NSZeroRect];
        CALayer *root = [CALayer layer];
        if (root == nil) {
            [panel close];
            return 0u;
        }
        view.layer = root;
        view.wantsLayer = YES;
        panel.contentView = view;
        CGColorRef black = CGColorCreateGenericRGB(0.0, 0.0, 0.0, 1.0);
        CGColorRef backdrop = CGColorCreateGenericRGB(0.07, 0.07, 0.085, 1.0);
        CALayer *wp_l = [CALayer layer];
        CALayer *strip = [CALayer layer];
        CALayer *prev_l = make_swipe_sublayer(backdrop);
        CALayer *curr_l = make_swipe_sublayer(backdrop);
        CALayer *next_l = make_swipe_sublayer(backdrop);
        if (wp_l == nil || strip == nil || prev_l == nil || curr_l == nil || next_l == nil) {
            CGColorRelease(black);
            CGColorRelease(backdrop);
            [panel close];
            return 0u;
        }
        wp_l.contentsGravity = kCAGravityResizeAspectFill;
        wp_l.masksToBounds = YES;
        wp_l.opaque = YES;
        wp_l.hidden = YES;
        root.masksToBounds = YES;
        root.backgroundColor = black;
        strip.masksToBounds = NO;
        [root addSublayer:wp_l];
        [root addSublayer:strip];
        [strip addSublayer:prev_l];
        [strip addSublayer:curr_l];
        [strip addSublayer:next_l];
        CGColorRelease(black);
        CGColorRelease(backdrop);

        SwipeOverlayHandle *h = (SwipeOverlayHandle *)calloc(1u, sizeof(SwipeOverlayHandle));
        if (h == NULL) {
            [panel close];
            return 0u;
        }
        h->panel_retained = (__bridge_retained void *)panel;
        h->root_retained = (__bridge_retained void *)root;
        h->wp_retained = (__bridge_retained void *)wp_l;
        h->strip_retained = (__bridge_retained void *)strip;
        h->prev_retained = (__bridge_retained void *)prev_l;
        h->curr_retained = (__bridge_retained void *)curr_l;
        h->next_retained = (__bridge_retained void *)next_l;
        h->width = 1.0;
        h->height = 1.0;
        return (uint64_t)(uintptr_t)h;
    }
}

void carapace_mac_swipe_overlay_show(
    uint64_t handle,
    double x, double y, double w, double h,
    double scale,
    uint8_t prev_kind, uint64_t prev_img,
    uint8_t curr_kind, uint64_t curr_img,
    uint8_t next_kind, uint64_t next_img,
    double offset,
    uint8_t transparent_bg,
    uint64_t fixed_wp_img
) {
    if (handle == 0u || w <= 0.0 || h <= 0.0) return;
    SwipeOverlayHandle *ov = (SwipeOverlayHandle *)(uintptr_t)handle;
    @autoreleasepool {
        CarapaceOverlayPanel *panel = (__bridge CarapaceOverlayPanel *)ov->panel_retained;
        CALayer *root = (__bridge CALayer *)ov->root_retained;
        CALayer *wp_l = (__bridge CALayer *)ov->wp_retained;
        CALayer *strip = (__bridge CALayer *)ov->strip_retained;
        CALayer *prev_l = (__bridge CALayer *)ov->prev_retained;
        CALayer *curr_l = (__bridge CALayer *)ov->curr_retained;
        CALayer *next_l = (__bridge CALayer *)ov->next_retained;

        ov->width = w;
        ov->height = h;
        NSRect panel_r = cg_to_appkit_rect(x, y, w, h);
        [panel setFrame:panel_r display:NO];
        NSScreen *scr = nil;
        double best_area = 0.0;
        for (NSScreen *cand in [NSScreen screens]) {
            NSRect inter = NSIntersectionRect(cand.frame, panel_r);
            double area = inter.size.width * inter.size.height;
            if (area > best_area) {
                best_area = area;
                scr = cand;
            }
        }
        if (scr == nil) scr = panel.screen;
        CGRect wp_r = CGRectMake(0.0, 0.0, w, h);
        if (scr != nil) {
            NSRect sf = scr.frame;
            wp_r = CGRectMake(sf.origin.x - panel_r.origin.x,
                              sf.origin.y - panel_r.origin.y,
                              sf.size.width,
                              sf.size.height);
        }

        bool has_fixed_wp = (transparent_bg != 0u && fixed_wp_img != 0u);
        CGColorRef black = NULL;
        CGColorRef backdrop = NULL;
        if (transparent_bg != 0u && !has_fixed_wp) {
            panel.opaque = NO;
            panel.backgroundColor = [NSColor clearColor];
        } else {
            panel.opaque = YES;
            panel.backgroundColor = [NSColor blackColor];
            black = CGColorCreateGenericRGB(0.0, 0.0, 0.0, 1.0);
            backdrop = CGColorCreateGenericRGB(0.07, 0.07, 0.085, 1.0);
        }

        double s = (isfinite(scale) && scale > 0.0) ? scale : 1.0;
        double off = isfinite(offset) ? offset : 0.0;
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        CGRect root_r = CGRectMake(0.0, 0.0, w, h);
        root.frame = root_r;
        root.backgroundColor = (transparent_bg != 0u && !has_fixed_wp) ? NULL : black;
        wp_l.frame = wp_r;
        if (has_fixed_wp) {
            wp_l.contents = (__bridge id)(CGImageRef)(uintptr_t)fixed_wp_img;
            wp_l.contentsScale = s;
            wp_l.hidden = NO;
        } else {
            wp_l.contents = nil;
            wp_l.hidden = YES;
        }
        strip.transform = CATransform3DMakeTranslation(0.0, 0.0, 0.0);
        strip.frame = root_r;
        apply_swipe_slot(prev_l, prev_kind, prev_img, scale, transparent_bg, backdrop);
        apply_swipe_slot(curr_l, curr_kind, curr_img, scale, transparent_bg, backdrop);
        apply_swipe_slot(next_l, next_kind, next_img, scale, transparent_bg, backdrop);
        prev_l.frame = CGRectMake(-w, 0.0, w, h);
        curr_l.frame = CGRectMake(0.0, 0.0, w, h);
        next_l.frame = CGRectMake(w, 0.0, w, h);
        strip.transform = CATransform3DMakeTranslation(-off * w, 0.0, 0.0);
        [CATransaction commit];
        [CATransaction flush];
        if (black != NULL) CGColorRelease(black);
        if (backdrop != NULL) CGColorRelease(backdrop);

        ov->last_offset = off;
        ov->has_last_offset = true;
        if (!ov->visible) {
            [panel orderFrontRegardless];
            ov->visible = true;
        }
    }
}

void carapace_mac_swipe_overlay_update(uint64_t handle, double offset) {
    if (handle == 0u) return;
    SwipeOverlayHandle *ov = (SwipeOverlayHandle *)(uintptr_t)handle;
    if (!ov->visible) return;
    double off = isfinite(offset) ? offset : 0.0;
    if (ov->has_last_offset && fabs(off - ov->last_offset) < 1e-6) return;
    ov->last_offset = off;
    ov->has_last_offset = true;
    @autoreleasepool {
        CALayer *strip = (__bridge CALayer *)ov->strip_retained;
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        strip.transform = CATransform3DMakeTranslation(-off * ov->width, 0.0, 0.0);
        [CATransaction commit];
        [CATransaction flush];
    }
}

void carapace_mac_swipe_overlay_hide(uint64_t handle) {
    if (handle == 0u) return;
    SwipeOverlayHandle *ov = (SwipeOverlayHandle *)(uintptr_t)handle;
    ov->visible = false;
    ov->has_last_offset = false;
    @autoreleasepool {
        CarapaceOverlayPanel *panel = (__bridge CarapaceOverlayPanel *)ov->panel_retained;
        CALayer *wp_l = (__bridge CALayer *)ov->wp_retained;
        CALayer *prev_l = (__bridge CALayer *)ov->prev_retained;
        CALayer *curr_l = (__bridge CALayer *)ov->curr_retained;
        CALayer *next_l = (__bridge CALayer *)ov->next_retained;
        [panel orderOut:nil];
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        wp_l.contents = nil; wp_l.hidden = YES;
        prev_l.contents = nil; prev_l.hidden = YES;
        curr_l.contents = nil; curr_l.hidden = YES;
        next_l.contents = nil; next_l.hidden = YES;
        [CATransaction commit];
        [CATransaction flush];
    }
}

void carapace_mac_swipe_overlay_destroy(uint64_t handle) {
    if (handle == 0u) return;
    carapace_mac_swipe_overlay_hide(handle);
    SwipeOverlayHandle *ov = (SwipeOverlayHandle *)(uintptr_t)handle;
    @autoreleasepool {
        CarapaceOverlayPanel *panel = (__bridge_transfer CarapaceOverlayPanel *)ov->panel_retained;
        CALayer *root = (__bridge_transfer CALayer *)ov->root_retained;
        CALayer *wp_l = (__bridge_transfer CALayer *)ov->wp_retained;
        CALayer *strip = (__bridge_transfer CALayer *)ov->strip_retained;
        CALayer *prev_l = (__bridge_transfer CALayer *)ov->prev_retained;
        CALayer *curr_l = (__bridge_transfer CALayer *)ov->curr_retained;
        CALayer *next_l = (__bridge_transfer CALayer *)ov->next_retained;
        (void)root; (void)wp_l; (void)strip; (void)prev_l; (void)curr_l; (void)next_l;
        [panel close];
    }
    free(ov);
}

typedef struct {
    void *panel_retained;
    void *layer_retained;
    uint8_t is_target;
} PlaceholderHandle;

uint64_t carapace_mac_placeholder_create(uint8_t is_target) {
    @autoreleasepool {
        CarapaceOverlayPanel *panel = create_unconstrained_panel(NSZeroRect);
        if (panel == nil) return 0u;
        panel.opaque = NO;
        panel.backgroundColor = [NSColor clearColor];
        panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
                                   NSWindowCollectionBehaviorFullScreenAuxiliary |
                                   NSWindowCollectionBehaviorIgnoresCycle |
                                   NSWindowCollectionBehaviorTransient;
        NSView *view = [[NSView alloc] initWithFrame:NSMakeRect(0.0, 0.0, 1.0, 1.0)];
        CALayer *layer = [CALayer layer];
        if (layer == nil) {
            [panel close];
            return 0u;
        }
        layer.cornerCurve = kCACornerCurveContinuous;
        layer.borderWidth = 3.0;
        layer.masksToBounds = YES;
        view.layer = layer;
        view.wantsLayer = YES;
        panel.contentView = view;
        [panel orderOut:nil];

        PlaceholderHandle *h = (PlaceholderHandle *)calloc(1u, sizeof(PlaceholderHandle));
        if (h == NULL) {
            [panel close];
            return 0u;
        }
        h->panel_retained = (__bridge_retained void *)panel;
        h->layer_retained = (__bridge_retained void *)layer;
        h->is_target = is_target;
        return (uint64_t)(uintptr_t)h;
    }
}

void carapace_mac_placeholder_place(
    uint64_t handle,
    double x, double y, double w, double h,
    uint32_t below_wid,
    double radius
) {
    if (handle == 0u) return;
    PlaceholderHandle *ph = (PlaceholderHandle *)(uintptr_t)handle;
    @autoreleasepool {
        CarapaceOverlayPanel *panel = (__bridge CarapaceOverlayPanel *)ph->panel_retained;
        CALayer *layer = (__bridge CALayer *)ph->layer_retained;
        double r = (isfinite(radius) && radius > 0.0) ? radius : 0.0;
        NSColor *tint = ph->is_target != 0u ? [NSColor controlAccentColor] : [NSColor secondaryLabelColor];
        double fill_a = ph->is_target != 0u ? 0.2 : 0.06;
        double stroke_a = ph->is_target != 0u ? 0.9 : 0.45;
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        [panel setFrame:cg_to_appkit_rect(x, y, w, h) display:NO];
        layer.cornerRadius = r;
        layer.backgroundColor = [tint colorWithAlphaComponent:fill_a].CGColor;
        layer.borderColor = [tint colorWithAlphaComponent:stroke_a].CGColor;
        [panel orderWindow:NSWindowBelow relativeTo:(NSInteger)below_wid];
        [CATransaction commit];
        [CATransaction flush];
    }
}

void carapace_mac_placeholder_hide(uint64_t handle) {
    if (handle == 0u) return;
    PlaceholderHandle *ph = (PlaceholderHandle *)(uintptr_t)handle;
    @autoreleasepool {
        CarapaceOverlayPanel *panel = (__bridge CarapaceOverlayPanel *)ph->panel_retained;
        if (panel.isVisible) [panel orderOut:nil];
    }
}

void carapace_mac_placeholder_destroy(uint64_t handle) {
    if (handle == 0u) return;
    PlaceholderHandle *ph = (PlaceholderHandle *)(uintptr_t)handle;
    @autoreleasepool {
        CarapaceOverlayPanel *panel = (__bridge_transfer CarapaceOverlayPanel *)ph->panel_retained;
        CALayer *layer = (__bridge_transfer CALayer *)ph->layer_retained;
        (void)layer;
        [panel orderOut:nil];
        [panel close];
    }
    free(ph);
}

uint8_t carapace_mac_capture_authorized(void) {
    return CGPreflightScreenCaptureAccess() ? 1u : 0u;
}

uint8_t carapace_mac_capture_request_access(void) {
    return CGRequestScreenCaptureAccess() ? 1u : 0u;
}

void carapace_mac_capture_image_release(uint64_t handle) {
    if (handle == 0u) return;
    CGImageRelease((CGImageRef)(uintptr_t)handle);
}

static uint64_t load_image_from_file_url(NSURL *url, bool reject_multi_frame) {
    if (url == nil || !url.isFileURL) {
        return 0u;
    }
    NSURL *resolved = [url URLByResolvingSymlinksInPath];
    if (resolved == nil || !resolved.isFileURL) {
        return 0u;
    }
    NSString *path = resolved.path;
    if (path == nil || path.length == 0u) {
        return 0u;
    }
    NSFileManager *fm = [NSFileManager defaultManager];
    BOOL is_dir = NO;
    if (![fm fileExistsAtPath:path isDirectory:&is_dir] || is_dir) {
        return 0u;
    }
    if (![fm isReadableFileAtPath:path]) {
        return 0u;
    }
    NSNumber *is_regular = nil;
    if (![resolved getResourceValue:&is_regular forKey:NSURLIsRegularFileKey error:nil] ||
        is_regular == nil || !is_regular.boolValue) {
        return 0u;
    }
    CGImageSourceRef src = CGImageSourceCreateWithURL((__bridge CFURLRef)resolved, NULL);
    if (src == NULL) {
        return 0u;
    }
    size_t count = CGImageSourceGetCount(src);
    if (count == 0u || (reject_multi_frame && count != 1u)) {
        CFRelease(src);
        return 0u;
    }
    NSDictionary *opts = @{
        (__bridge id)kCGImageSourceCreateThumbnailFromImageAlways : @YES,
        (__bridge id)kCGImageSourceCreateThumbnailWithTransform : @YES,
        (__bridge id)kCGImageSourceShouldCacheImmediately : @YES,
        (__bridge id)kCGImageSourceThumbnailMaxPixelSize : @3840,
    };
    CGImageRef img = CGImageSourceCreateThumbnailAtIndex(src, 0u, (__bridge CFDictionaryRef)opts);
    if (img == NULL) {
        img = CGImageSourceCreateImageAtIndex(src, 0u, NULL);
    }
    CFRelease(src);
    if (img == NULL) {
        return 0u;
    }
    return (uint64_t)(uintptr_t)img;
}

uint64_t carapace_mac_load_image_file(const uint8_t *path_ptr, uint64_t path_len) {
    if (path_ptr == NULL || path_len == 0u || path_len > 65536u) {
        return 0u;
    }
    @autoreleasepool {
        NSString *raw = [[NSString alloc] initWithBytes:path_ptr
                                                 length:(NSUInteger)path_len
                                               encoding:NSUTF8StringEncoding];
        if (raw == nil || raw.length == 0u) {
            return 0u;
        }
        NSString *expanded = [raw stringByExpandingTildeInPath];
        NSURL *url = [NSURL fileURLWithPath:expanded];
        return load_image_from_file_url(url, false);
    }
}

uint64_t carapace_mac_load_desktop_wallpaper(uint32_t display_id) {
    if (display_id == 0u) {
        return 0u;
    }
    @autoreleasepool {
        NSScreen *target = nil;
        for (NSScreen *scr in [NSScreen screens]) {
            id num = scr.deviceDescription[@"NSScreenNumber"];
            if ([num isKindOfClass:[NSNumber class]] && [(NSNumber *)num unsignedIntValue] == display_id) {
                target = scr;
                break;
            }
        }
        if (target == nil) {
            return 0u;
        }
        NSURL *url = [[NSWorkspace sharedWorkspace] desktopImageURLForScreen:target];
        return load_image_from_file_url(url, true);
    }
}

enum {
    CAPTURE_RING_CAP = 32u,
    CAPTURE_RING_MASK = CAPTURE_RING_CAP - 1u,
};

typedef struct {
    uint64_t token;
    uint64_t image_handle;
} CaptureResult;

static os_unfair_lock g_cap_lock = OS_UNFAIR_LOCK_INIT;
static CaptureResult g_cap_ring[CAPTURE_RING_CAP];
static uint32_t g_cap_head = 0u;
static uint32_t g_cap_tail = 0u;
static uint32_t g_cap_len = 0u;

typedef enum {
    CAPTURE_MODE_WINDOWS_ONLY = 0,
    CAPTURE_MODE_SLIDE_WORKSPACE = 1,
    CAPTURE_MODE_WALLPAPER_ONLY = 2,
} CaptureMode;

static double clamp_capture_dim(double pts, double scale) {
    double px = round(pts * scale);
    if (px < 1.0) px = 1.0;
    if (px > 16384.0) px = 16384.0;
    return px;
}

static CGImageRef create_transparent_1x1_image(void) {
    uint8_t px[4] = { 0u, 0u, 0u, 0u };
    CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
    if (cs == NULL) return NULL;
    CGContextRef ctx = CGBitmapContextCreate(
        px,
        1u,
        1u,
        8u,
        4u,
        cs,
        (CGBitmapInfo)kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big
    );
    CGColorSpaceRelease(cs);
    if (ctx == NULL) return NULL;
    CGImageRef img = CGBitmapContextCreateImage(ctx);
    CGContextRelease(ctx);
    return img;
}

static SCScreenshotConfiguration *make_screenshot_config(
    double w, double h, double scale, bool has_src, CGRect src
) API_AVAILABLE(macos(26.0)) {
    SCScreenshotConfiguration *cfg = [[SCScreenshotConfiguration alloc] init];
    cfg.width = (NSInteger)clamp_capture_dim(w, scale);
    cfg.height = (NSInteger)clamp_capture_dim(h, scale);
    cfg.showsCursor = NO;
    cfg.displayIntent = SCScreenshotDisplayIntentLocal;
    cfg.dynamicRange = SCScreenshotDynamicRangeSDR;
    if (has_src) cfg.sourceRect = src;
    return cfg;
}

static void capture_push_result(uint64_t token, CGImageRef img) {
    uint64_t h = 0u;
    if (img != NULL) {
        CGImageRetain(img);
        h = (uint64_t)(uintptr_t)img;
    }
    os_unfair_lock_lock(&g_cap_lock);
    if (g_cap_len < CAPTURE_RING_CAP) {
        g_cap_ring[g_cap_tail] = (CaptureResult){ token, h };
        g_cap_tail = (g_cap_tail + 1u) & CAPTURE_RING_MASK;
        g_cap_len++;
        h = 0u;
    }
    os_unfair_lock_unlock(&g_cap_lock);
    if (h != 0u) CGImageRelease((CGImageRef)(uintptr_t)h);
    carapace_mac_wake_main_runloop();
}

uint8_t carapace_mac_capture_pop_result(uint64_t *out_token, uint64_t *out_image) {
    if (out_token == NULL || out_image == NULL) return 0u;
    os_unfair_lock_lock(&g_cap_lock);
    if (g_cap_len == 0u) {
        os_unfair_lock_unlock(&g_cap_lock);
        return 0u;
    }
    CaptureResult r = g_cap_ring[g_cap_head];
    g_cap_head = (g_cap_head + 1u) & CAPTURE_RING_MASK;
    g_cap_len--;
    os_unfair_lock_unlock(&g_cap_lock);
    *out_token = r.token;
    *out_image = r.image_handle;
    return 1u;
}

static void capture_filtered_async(
    uint64_t token,
    uint32_t display_id,
    double df_x, double df_y, double df_w, double df_h,
    double vp_x, double vp_y, double vp_w, double vp_h,
    double scale,
    CaptureMode mode
) {
    double cap_w = (mode == CAPTURE_MODE_WALLPAPER_ONLY) ? df_w : vp_w;
    double cap_h = (mode == CAPTURE_MODE_WALLPAPER_ONLY) ? df_h : vp_h;
    double lx = (mode == CAPTURE_MODE_WALLPAPER_ONLY) ? 0.0 : (vp_x - df_x);
    double ly = (mode == CAPTURE_MODE_WALLPAPER_ONLY) ? 0.0 : (vp_y - df_y);
    if (lx < 0.0) lx = 0.0;
    if (ly < 0.0) ly = 0.0;
    CGRect local_rect = CGRectMake(lx, ly, cap_w, cap_h);
    size_t pw = (size_t)clamp_capture_dim(cap_w, scale);
    size_t ph = (size_t)clamp_capture_dim(cap_h, scale);
    pid_t my_pid = getpid();
    [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                               onScreenWindowsOnly:YES
                                                 completionHandler:^(SCShareableContent *content, NSError *error) {
        (void)error;
        if (content == nil) {
            capture_push_result(token, NULL);
            return;
        }
        SCDisplay *target_disp = nil;
        for (SCDisplay *d in content.displays) {
            if (d.displayID == display_id) {
                target_disp = d;
                break;
            }
        }
        if (target_disp == nil) {
            capture_push_result(token, NULL);
            return;
        }
        if (mode == CAPTURE_MODE_WINDOWS_ONLY) {
            NSMutableArray<SCWindow *> *included = [NSMutableArray array];
            for (SCWindow *win in content.windows) {
                if (win.windowLayer < 0 || win.windowLayer >= 20) continue;
                if (win.owningApplication != nil) {
                    if (win.owningApplication.processID == my_pid) continue;
                    if ([win.owningApplication.bundleIdentifier isEqualToString:@"com.apple.dock"]) continue;
                }
                if (!CGRectIntersectsRect(win.frame, target_disp.frame)) continue;
                [included addObject:win];
            }
            if (included.count == 0u) {
                CGImageRef empty_img = create_transparent_1x1_image();
                capture_push_result(token, empty_img);
                if (empty_img != NULL) CGImageRelease(empty_img);
                return;
            }
            SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:target_disp includingWindows:included];
            if (@available(macOS 14.2, *)) {
                filter.includeMenuBar = NO;
            }
            SCStreamConfiguration *scfg = [[SCStreamConfiguration alloc] init];
            scfg.width = pw;
            scfg.height = ph;
            scfg.sourceRect = local_rect;
            scfg.showsCursor = NO;
            scfg.backgroundColor = CGColorGetConstantColor(kCGColorClear);
            scfg.scalesToFit = NO;
            if (@available(macOS 14.0, *)) {
                scfg.captureResolution = SCCaptureResolutionBest;
                [SCScreenshotManager captureImageWithFilter:filter
                                              configuration:scfg
                                          completionHandler:^(CGImageRef img, NSError *shot_err) {
                    (void)shot_err;
                    capture_push_result(token, img);
                }];
            } else {
                capture_push_result(token, NULL);
            }
            return;
        }

        NSMutableArray<SCWindow *> *excluded = [NSMutableArray array];
        for (SCWindow *win in content.windows) {
            bool drop = (mode == CAPTURE_MODE_WALLPAPER_ONLY)
                ? (win.windowLayer >= 0)
                : (win.owningApplication != nil && win.owningApplication.processID == my_pid);
            if (drop) [excluded addObject:win];
        }
        SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:target_disp excludingWindows:excluded];
        if (@available(macOS 14.2, *)) {
            filter.includeMenuBar = NO;
        }
        if (@available(macOS 26.0, *)) {
            SCScreenshotConfiguration *cfg = make_screenshot_config(cap_w, cap_h, scale, true, local_rect);
            [SCScreenshotManager captureScreenshotWithFilter:filter
                                               configuration:cfg
                                           completionHandler:^(SCScreenshotOutput *output, NSError *shot_err) {
                (void)shot_err;
                capture_push_result(token, output != nil ? output.sdrImage : NULL);
            }];
        } else if (@available(macOS 14.0, *)) {
            SCStreamConfiguration *scfg = [[SCStreamConfiguration alloc] init];
            scfg.width = pw;
            scfg.height = ph;
            scfg.sourceRect = local_rect;
            scfg.showsCursor = NO;
            scfg.scalesToFit = NO;
            scfg.captureResolution = SCCaptureResolutionBest;
            [SCScreenshotManager captureImageWithFilter:filter
                                          configuration:scfg
                                      completionHandler:^(CGImageRef img, NSError *shot_err) {
                (void)shot_err;
                capture_push_result(token, img);
            }];
        } else {
            capture_push_result(token, NULL);
        }
    }];
}

void carapace_mac_capture_rect_async(
    uint64_t token,
    uint32_t display_id,
    double df_x, double df_y, double df_w, double df_h,
    double x, double y, double w, double h,
    double scale,
    uint8_t exclude_desktop
) {
    if (!isfinite(x) || !isfinite(y) || !isfinite(w) || !isfinite(h) || w <= 0.0 || h <= 0.0 ||
        !CGPreflightScreenCaptureAccess()) {
        capture_push_result(token, NULL);
        return;
    }
    double s = (isfinite(scale) && scale > 0.0) ? scale : 1.0;
    @autoreleasepool {
        if (display_id != 0u &&
            isfinite(df_x) && isfinite(df_y) && isfinite(df_w) && isfinite(df_h) &&
            df_w > 0.0 && df_h > 0.0) {
            CaptureMode mode = (exclude_desktop != 0u)
                ? CAPTURE_MODE_WINDOWS_ONLY
                : CAPTURE_MODE_SLIDE_WORKSPACE;
            capture_filtered_async(token, display_id, df_x, df_y, df_w, df_h, x, y, w, h, s, mode);
            return;
        }
        if (@available(macOS 26.0, *)) {
            SCScreenshotConfiguration *cfg = make_screenshot_config(w, h, s, false, CGRectZero);
            [SCScreenshotManager captureScreenshotWithRect:CGRectMake(x, y, w, h)
                                             configuration:cfg
                                         completionHandler:^(SCScreenshotOutput *output, NSError *error) {
                (void)error;
                capture_push_result(token, output != nil ? output.sdrImage : NULL);
            }];
        } else {
            capture_push_result(token, NULL);
        }
    }
}

void carapace_mac_capture_wallpaper_async(
    uint64_t token,
    uint32_t display_id,
    double df_x, double df_y, double df_w, double df_h,
    double vp_x, double vp_y, double vp_w, double vp_h,
    double scale
) {
    (void)vp_x;
    (void)vp_y;
    (void)vp_w;
    (void)vp_h;
    if (display_id == 0u ||
        !isfinite(df_x) || !isfinite(df_y) || !isfinite(df_w) || !isfinite(df_h) || df_w <= 0.0 || df_h <= 0.0 ||
        !CGPreflightScreenCaptureAccess()) {
        capture_push_result(token, NULL);
        return;
    }
    double s = (isfinite(scale) && scale > 0.0) ? scale : 1.0;
    @autoreleasepool {
        capture_filtered_async(token, display_id, df_x, df_y, df_w, df_h, df_x, df_y, df_w, df_h, s, CAPTURE_MODE_WALLPAPER_ONLY);
    }
}
