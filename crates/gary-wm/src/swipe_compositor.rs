use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use gary_wm_config::WorkspaceNumber;
use gary_wm_core::effect::SwipeOverlayCommand;
use gary_wm_core::event::Event;
use gary_wm_core::model::DisplayUuid;
use gary_wm_core::swipe_transition::CaptureId;
use gary_wm_macos::MainThread;
use gary_wm_macos::appkit::swipe_overlay::{SwipeOverlay, SwipeSlot, SwipeSlots};
use gary_wm_macos::capture::{self, CapturedImage};
use gary_wm_types::Rect;

use crate::platform::{Seam, lock};

#[derive(Default)]
struct SnapshotCache {
    workspaces: BTreeMap<(DisplayUuid, WorkspaceNumber), CapturedImage>,
    wallpapers: BTreeMap<DisplayUuid, CapturedImage>,
}

enum OwnedSlot {
    Absent,
    Backdrop,
    Image(CapturedImage),
}

impl OwnedSlot {
    fn as_swipe_slot(&self) -> SwipeSlot<'_> {
        match self {
            Self::Absent => SwipeSlot::Absent,
            Self::Backdrop => SwipeSlot::Backdrop,
            Self::Image(img) => SwipeSlot::Image(img),
        }
    }
}

impl SnapshotCache {
    fn clone_slot(&self, display: &DisplayUuid, ws: Option<WorkspaceNumber>) -> OwnedSlot {
        let Some(ws) = ws else {
            return OwnedSlot::Absent;
        };
        self.workspaces
            .get(&(display.clone(), ws))
            .or_else(|| self.wallpapers.get(display))
            .cloned()
            .map_or(OwnedSlot::Backdrop, OwnedSlot::Image)
    }
}

/// Main-thread owner of the GPU swipe curtain and per-workspace / wallpaper `CGImage` cache.
pub struct SwipeCompositor {
    overlay: SwipeOverlay,
    cache: Arc<Mutex<SnapshotCache>>,
    seam: Seam,
}

impl SwipeCompositor {
    pub fn new(mtm: MainThread, seam: Seam) -> Self {
        Self {
            overlay: SwipeOverlay::new(mtm),
            cache: Arc::new(Mutex::new(SnapshotCache::default())),
            seam,
        }
    }

    pub fn capture_workspace(
        &self,
        id: CaptureId,
        display: DisplayUuid,
        viewport: Rect,
        scale: f64,
        workspace: WorkspaceNumber,
    ) {
        let cache = Arc::clone(&self.cache);
        let seam = self.seam.clone();
        capture::capture_rect(viewport, scale, move |img| {
            let ok = if let Some(image) = img {
                lock(&cache).workspaces.insert((display, workspace), image);
                true
            } else {
                false
            };
            seam.deliver(Event::WorkspaceCaptured { id, ok });
        });
    }

    pub fn capture_wallpaper(
        &self,
        display: DisplayUuid,
        display_id: u32,
        display_frame: Rect,
        viewport: Rect,
        scale: f64,
    ) {
        let cache = Arc::clone(&self.cache);
        capture::capture_wallpaper(display_id, display_frame, viewport, scale, move |img| {
            if let Some(image) = img {
                lock(&cache).wallpapers.insert(display, image);
            }
        });
    }

    pub fn execute_overlay(&mut self, cmd: SwipeOverlayCommand) {
        match cmd {
            SwipeOverlayCommand::Show {
                display,
                viewport,
                scale,
                origin,
                prev,
                next,
                offset,
            } => {
                // Clone only the lightweight `CFRetained` handles and drop the cache lock before
                // calling AppKit so background `SCScreenshotManager` completions never block.
                let (prev_slot, curr_slot, next_slot) = {
                    let cache = lock(&self.cache);
                    (
                        cache.clone_slot(&display, prev),
                        cache.clone_slot(&display, Some(origin)),
                        cache.clone_slot(&display, next),
                    )
                };
                let slots = SwipeSlots {
                    prev: prev_slot.as_swipe_slot(),
                    curr: curr_slot.as_swipe_slot(),
                    next: next_slot.as_swipe_slot(),
                };
                self.overlay.show(viewport, scale, slots, offset);
            }
            SwipeOverlayCommand::Update { offset } => self.overlay.update(offset),
            SwipeOverlayCommand::Hide => self.overlay.hide(),
        }
    }

    pub fn shutdown(&mut self) {
        self.overlay.hide();
        let mut cache = lock(&self.cache);
        cache.workspaces.clear();
        cache.wallpapers.clear();
    }
}
