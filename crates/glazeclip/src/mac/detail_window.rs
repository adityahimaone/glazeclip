//! Native Oyenza-styled floating windows for GlazeClip v0.4:
//! - `DetailWindow` (`⌘I`): full clip metadata, app icon, counts, hash, collections, Copy/Edit actions.
//! - `EditWindow` (`⌘E`): native editable `NSTextView` with `⌘↵` Save (`edit_clip_text`) & `Esc` Cancel.
//! - `RenamePinboardWindow`: clean floating dialog for renaming any Pinboard.
//!
//! All windows are allocated lazily on demand and released completely on `windowWillClose:`
//! to preserve 0% idle CPU and minimal RAM.

use std::cell::RefCell;
use std::ptr::NonNull;
use std::sync::mpsc;
use std::thread;

use block2::RcBlock;
use glaze_core::icons::GlazeIcon;
use glaze_core::model::{ClipKind, Rgba};
use glaze_core::theme::{format_byte_size, SettingsSurfaces, ThemePalette};
use glaze_crypto::{Argon2Params, OsSecretStore};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSBackingStoreType, NSBezelStyle, NSButton, NSColor, NSCompositingOperation,
    NSControlStateValueOn, NSEvent, NSEventModifierFlags, NSFocusRingType, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSGraphicsContext, NSImage,
    NSLineBreakMode, NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSScreen,
    NSScrollView, NSSecureTextField, NSStringDrawing, NSTextAlignment, NSTextField, NSTextView,
    NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGContext, CGMutablePath};
use objc2_foundation::{
    NSDictionary, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
    NSTimer,
};

use crate::controller::AppController;
use crate::mac::glass::system_is_dark;
use crate::mac::icons::draw_icon;
use crate::mac::keychain::{authenticate_device_owner, biometry_label, MacSecretStore};
use crate::mac::panel::{
    cached_app_icon, cached_thumbnail, refresh_strip, schedule_auto_hide_after_copy,
    trigger_copy_feedback, with_controller,
};
use crate::mac::settings_window::refresh_settings_window;

const DETAIL_W: CGFloat = 480.0;
const DETAIL_H: CGFloat = 430.0;

const EDIT_W: CGFloat = 520.0;
const EDIT_H: CGFloat = 360.0;

const RENAME_W: CGFloat = 360.0;
const RENAME_H: CGFloat = 148.0;

const VAULT_W: CGFloat = 436.0;
const VAULT_H: CGFloat = 232.0;

const RECOVERY_W: CGFloat = 460.0;
const RECOVERY_H: CGFloat = 216.0;

#[derive(Clone)]
struct DetailSnapshot {
    clip_id: String,
    clip_idx: usize,
    kind: ClipKind,
    source_app: String,
    source_bundle_id: Option<String>,
    created_rel: String,
    updated_rel: String,
    chars: usize,
    words: usize,
    lines: usize,
    byte_size: u64,
    hash_prefix: String,
    pinned: bool,
    collections_label: String,
    link_title: Option<String>,
    link_domain: Option<String>,
    image_dims: Option<(u32, u32)>,
    thumb_path: Option<String>,
    color_hex: Option<String>,
    text_body: Option<String>,
    editable: bool,
}

struct DetailWindowHandle {
    window: Retained<NSWindow>,
    _delegate: Retained<AuxWindowDelegate>,
    _target: Retained<AuxActionTarget>,
    snapshot: DetailSnapshot,
}

struct EditWindowHandle {
    window: Retained<NSWindow>,
    text_view: Retained<NSTextView>,
    _delegate: Retained<AuxWindowDelegate>,
    _target: Retained<AuxActionTarget>,
    clip_id: String,
    clip_idx: usize,
}

struct RenameWindowHandle {
    window: Retained<NSWindow>,
    input: Retained<NSTextField>,
    _delegate: Retained<AuxWindowDelegate>,
    _target: Retained<AuxActionTarget>,
    collection_id: String,
}

struct VaultUnlockHandle {
    window: Retained<NSWindow>,
    root: Retained<VaultUnlockContainerView>,
    input: Retained<NSSecureTextField>,
    remember_checkbox: Retained<NSButton>,
    _delegate: Retained<AuxWindowDelegate>,
    _target: Retained<AuxActionTarget>,
    is_setup: bool,
    error_message: Option<String>,
}

struct RecoveryPasskeyHandle {
    window: Retained<NSWindow>,
    passkey: zeroize::Zeroizing<String>,
    _delegate: Retained<AuxWindowDelegate>,
    _target: Retained<AuxActionTarget>,
}

thread_local! {
    static DETAIL_WIN: RefCell<Option<DetailWindowHandle>> = const { RefCell::new(None) };
    static EDIT_WIN: RefCell<Option<EditWindowHandle>> = const { RefCell::new(None) };
    static RENAME_WIN: RefCell<Option<RenameWindowHandle>> = const { RefCell::new(None) };
    static VAULT_WIN: RefCell<Option<VaultUnlockHandle>> = const { RefCell::new(None) };
    static RECOVERY_WIN: RefCell<Option<RecoveryPasskeyHandle>> = const { RefCell::new(None) };
    static BIO_POLL_TIMER: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };
}

/// Returns `true` if Detail, Edit, Pinboard Rename, Vault Unlock, or Recovery Passkey windows are open.
pub fn is_auxiliary_window_open() -> bool {
    let d = DETAIL_WIN.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|h| h.window.isVisible() || h.window.isKeyWindow())
    });
    let e = EDIT_WIN.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|h| h.window.isVisible() || h.window.isKeyWindow())
    });
    let r = RENAME_WIN.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|h| h.window.isVisible() || h.window.isKeyWindow())
    });
    let v = VAULT_WIN.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|h| h.window.isVisible() || h.window.isKeyWindow())
    });
    let rec = RECOVERY_WIN.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|h| h.window.isVisible() || h.window.isKeyWindow())
    });
    d || e || r || v || rec
}

/// Closes Detail and Edit windows (used on Esc cascade or panel hide).
pub fn close_detail_and_edit_windows() {
    close_detail_window();
    close_edit_window();
    close_vault_unlock_window();
    close_recovery_passkey_window();
}

pub fn close_recovery_passkey_window() {
    let win = RECOVERY_WIN.with(|s| s.borrow_mut().take().map(|h| h.window));
    if let Some(w) = win {
        w.orderOut(None);
    }
}

pub fn close_vault_unlock_window() {
    let win = VAULT_WIN.with(|s| s.borrow_mut().take().map(|h| h.window));
    if let Some(w) = win {
        w.orderOut(None);
    }
}

pub fn close_detail_window() {
    let win = DETAIL_WIN.with(|s| s.borrow_mut().take().map(|h| h.window));
    if let Some(w) = win {
        w.orderOut(None);
    }
    with_controller(|ctrl| {
        ctrl.detail_clip_id = None;
    });
}

pub fn close_edit_window() {
    let win = EDIT_WIN.with(|s| s.borrow_mut().take().map(|h| h.window));
    if let Some(w) = win {
        w.orderOut(None);
    }
    with_controller(|ctrl| {
        ctrl.edit_clip_id = None;
    });
}

pub fn close_rename_window() {
    let win = RENAME_WIN.with(|s| s.borrow_mut().take().map(|h| h.window));
    if let Some(w) = win {
        w.orderOut(None);
    }
}

/// Intercepts key events targeted at Detail, Edit, or Rename floating windows.
/// Returns `true` if the event was handled.
pub fn handle_auxiliary_key_event(event: &NSEvent) -> bool {
    let key_code = event.keyCode();
    let mods = event.modifierFlags();
    let cmd = mods.contains(NSEventModifierFlags::Command);

    // 0. Vault Unlock Window
    let vault_key = VAULT_WIN.with(|s| s.borrow().as_ref().is_some_and(|h| h.window.isKeyWindow()));
    if vault_key {
        match key_code {
            53 => {
                close_vault_unlock_window();
                return true;
            }
            36 | 76 => {
                commit_vault_unlock();
                return true;
            }
            _ => return false,
        }
    }

    // 1. Rename Pinboard Window
    let rename_key =
        RENAME_WIN.with(|s| s.borrow().as_ref().is_some_and(|h| h.window.isKeyWindow()));
    if rename_key {
        match key_code {
            53 => {
                // Esc -> cancel
                close_rename_window();
                return true;
            }
            36 | 76 => {
                // Return / Enter -> commit rename
                commit_rename_pinboard();
                return true;
            }
            _ => return false,
        }
    }

    // 2. Edit Window (`⌘↵` Save, `Esc` Cancel)
    let edit_key = EDIT_WIN.with(|s| s.borrow().as_ref().is_some_and(|h| h.window.isKeyWindow()));
    if edit_key {
        match key_code {
            53 => {
                close_edit_window();
                refresh_strip();
                return true;
            }
            36 | 76 if cmd => {
                commit_edit_clip();
                return true;
            }
            _ => return false,
        }
    }

    // 3. Detail Window (`Esc` Close, `⌘E` Edit, `⌘C` Copy if nothing selected)
    let detail_key =
        DETAIL_WIN.with(|s| s.borrow().as_ref().is_some_and(|h| h.window.isKeyWindow()));
    if detail_key {
        match key_code {
            53 => {
                close_detail_window();
                refresh_strip();
                return true;
            }
            14 if cmd => {
                // ⌘E -> switch to Edit window
                let idx = DETAIL_WIN.with(|s| {
                    s.borrow()
                        .as_ref()
                        .filter(|h| h.snapshot.editable)
                        .map(|h| h.snapshot.clip_idx)
                });
                if let Some(i) = idx {
                    close_detail_window();
                    open_edit_window(i);
                    return true;
                }
            }
            _ => {}
        }
    }

    false
}

/// Opens the Oyenza-styled `DetailWindow` (`⌘I`) for the clip at `clip_idx`.
pub fn open_detail_window(clip_idx: usize) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    close_detail_window();
    close_edit_window();

    let sys_dark = system_is_dark(mtm);
    let data = with_controller(|ctrl| {
        ctrl.open_detail_by_index(clip_idx)?;
        let stored = ctrl.visible_clips.get(clip_idx)?.clone();
        let now_ms = AppController::now_ms();
        let text_body = stored.clip.text_content.clone();
        let chars = text_body.as_deref().map(|t| t.chars().count()).unwrap_or(0);
        let words = text_body
            .as_deref()
            .map(|t| t.split_whitespace().count())
            .unwrap_or(0);
        let lines = text_body
            .as_deref()
            .map(|t| t.lines().count().max(1))
            .unwrap_or(0);

        let col_names: Vec<String> = ctrl
            .collections
            .iter()
            .filter_map(|c| {
                let f = glaze_core::model::ClipFilter {
                    collection_id: Some(c.collection.id.clone()),
                    ..glaze_core::model::ClipFilter::default()
                };
                let found = ctrl
                    .history
                    .search_clips("", &f, 500)
                    .ok()
                    .is_some_and(|list| list.iter().any(|item| item.clip.id == stored.clip.id));
                if found {
                    Some(c.collection.name.clone())
                } else {
                    None
                }
            })
            .collect();
        let collections_label = if col_names.is_empty() {
            "History".to_string()
        } else {
            col_names.join(", ")
        };

        let snapshot = DetailSnapshot {
            clip_id: stored.clip.id.clone(),
            clip_idx,
            kind: stored.clip.kind,
            source_app: stored
                .clip
                .source_app
                .clone()
                .unwrap_or_else(|| stored.clip.kind.as_str().to_string()),
            source_bundle_id: stored.clip.source_bundle_id.clone(),
            created_rel: format_rel_time(stored.clip.created_at_ms, now_ms),
            updated_rel: format_rel_time(stored.clip.updated_at_ms, now_ms),
            chars,
            words,
            lines,
            byte_size: stored.clip.byte_size,
            hash_prefix: stored.clip.content_hash.chars().take(12).collect(),
            pinned: stored.clip.pinned,
            collections_label,
            link_title: stored.link_title.clone(),
            link_domain: stored.clip.domain.clone(),
            image_dims: stored.clip.image_width.zip(stored.clip.image_height),
            thumb_path: stored
                .thumb_path
                .clone()
                .or(stored.raw_blob_path.clone())
                .or(stored.blob_path.clone()),
            color_hex: stored.clip.color_hex.clone(),
            editable: text_body.is_some(),
            text_body,
        };
        Some((snapshot, ctrl.palette(sys_dark)))
    })
    .flatten();

    let Some((snapshot, palette)) = data else {
        return;
    };

    let frame = centered_frame(mtm, DETAIL_W, DETAIL_H);
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::FullSizeContentView;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            style,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    window.setTitle(&NSString::from_str("Clip Inspector"));
    window.setTitlebarAppearsTransparent(true);
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setMovableByWindowBackground(true);
    window.setLevel(29);
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    apply_appearance(&window, &palette);

    let sf = SettingsSurfaces::for_appearance(palette.is_light);
    let root_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(DETAIL_W, DETAIL_H));
    let root = DetailHeaderView::new(mtm, root_rect);
    let target = AuxActionTarget::new(mtm);

    // Content body inside root (flipped coordinates: header is 0..170, content is 174..372, footer is 378..430)
    let body_frame = NSRect::new(
        NSPoint::new(18.0, 174.0),
        NSSize::new(DETAIL_W - 36.0, 196.0),
    );
    if snapshot.kind != ClipKind::Image {
        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), body_frame);
        scroll.setHasVerticalScroller(true);
        scroll.setDrawsBackground(false);
        scroll.setWantsLayer(true);
        if let Some(layer) = scroll.layer() {
            layer.setCornerRadius(10.0);
            layer.setMasksToBounds(true);
            let bg = rgba_ns(sf.group);
            layer.setBackgroundColor(Some(&bg.CGColor()));
            let edge = rgba_ns(sf.edge);
            layer.setBorderColor(Some(&edge.CGColor()));
            layer.setBorderWidth(1.0);
        }

        let tv_rect = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(body_frame.size.width - 4.0, body_frame.size.height),
        );
        let tv = NSTextView::initWithFrame(NSTextView::alloc(mtm), tv_rect);
        tv.setEditable(false);
        tv.setSelectable(true);
        tv.setRichText(false);
        tv.setDrawsBackground(false);
        tv.setHorizontallyResizable(false);
        tv.setVerticallyResizable(true);
        tv.setTextContainerInset(NSSize::new(10.0, 10.0));
        let font = if snapshot.kind == ClipKind::Code {
            NSFont::monospacedSystemFontOfSize_weight(12.0, 0.0)
        } else {
            NSFont::systemFontOfSize(12.5)
        };
        tv.setFont(Some(&font));
        tv.setTextColor(Some(&rgba_ns(sf.text_primary)));
        let display_text = snapshot
            .text_body
            .as_deref()
            .or(snapshot.color_hex.as_deref())
            .unwrap_or("(No text content)");
        tv.setString(&NSString::from_str(display_text));
        scroll.setDocumentView(Some(&tv));
        root.addSubview(&scroll);
    }

    // Bottom action bar: Copy, Edit (if text), Close
    let btn_y = DETAIL_H - 42.0;
    let close_btn = make_button(
        mtm,
        "Close",
        NSRect::new(
            NSPoint::new(DETAIL_W - 18.0 - 76.0, btn_y),
            NSSize::new(76.0, 28.0),
        ),
        &target,
        sel!(auxCloseDetail:),
    );
    root.addSubview(&close_btn);

    let copy_btn = make_button(
        mtm,
        "Copy",
        NSRect::new(
            NSPoint::new(DETAIL_W - 18.0 - 76.0 - 8.0 - 76.0, btn_y),
            NSSize::new(76.0, 28.0),
        ),
        &target,
        sel!(auxCopyDetail:),
    );
    root.addSubview(&copy_btn);

    if snapshot.editable {
        let edit_btn = make_button(
            mtm,
            "Edit (⌘E)",
            NSRect::new(NSPoint::new(18.0, btn_y), NSSize::new(96.0, 28.0)),
            &target,
            sel!(auxEditFromDetail:),
        );
        root.addSubview(&edit_btn);
    }

    window.setContentView(Some(&root));
    let delegate = AuxWindowDelegate::new(mtm);
    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

    DETAIL_WIN.with(|slot| {
        *slot.borrow_mut() = Some(DetailWindowHandle {
            window: window.clone(),
            _delegate: delegate,
            _target: target,
            snapshot,
        });
    });

    root.setNeedsDisplay(true);
    window.makeKeyAndOrderFront(None);
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

/// Opens the Oyenza-styled `EditWindow` (`⌘E`) for the text-editable clip at `clip_idx`.
pub fn open_edit_window(clip_idx: usize) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    close_detail_window();
    close_edit_window();

    let sys_dark = system_is_dark(mtm);
    let data = with_controller(|ctrl| {
        let clip_id = ctrl.open_edit_by_index(clip_idx)?;
        let stored = ctrl.visible_clips.get(clip_idx)?;
        let text = stored.clip.text_content.clone()?;
        let kind = stored.clip.kind;
        Some((clip_id, text, kind, ctrl.palette(sys_dark)))
    })
    .flatten();

    let Some((clip_id, initial_text, kind, palette)) = data else {
        return;
    };

    let frame = centered_frame(mtm, EDIT_W, EDIT_H);
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::FullSizeContentView;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            style,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    window.setTitle(&NSString::from_str("Edit Clip"));
    window.setTitlebarAppearsTransparent(true);
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setMovableByWindowBackground(true);
    window.setLevel(29);
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    apply_appearance(&window, &palette);

    let sf = SettingsSurfaces::for_appearance(palette.is_light);
    let root_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(EDIT_W, EDIT_H));
    let root = EditContainerView::new(mtm, root_rect);
    let target = AuxActionTarget::new(mtm);

    let scroll_frame = NSRect::new(
        NSPoint::new(18.0, 48.0),
        NSSize::new(EDIT_W - 36.0, EDIT_H - 102.0),
    );
    let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), scroll_frame);
    scroll.setHasVerticalScroller(true);
    scroll.setDrawsBackground(false);
    scroll.setWantsLayer(true);
    if let Some(layer) = scroll.layer() {
        layer.setCornerRadius(10.0);
        layer.setMasksToBounds(true);
        let bg = rgba_ns(sf.group);
        layer.setBackgroundColor(Some(&bg.CGColor()));
        let edge = rgba_ns(sf.blue);
        layer.setBorderColor(Some(&edge.CGColor()));
        layer.setBorderWidth(1.2);
    }

    let tv_rect = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(scroll_frame.size.width - 4.0, scroll_frame.size.height),
    );
    let tv = NSTextView::initWithFrame(NSTextView::alloc(mtm), tv_rect);
    tv.setEditable(true);
    tv.setSelectable(true);
    tv.setRichText(false);
    tv.setDrawsBackground(false);
    tv.setHorizontallyResizable(false);
    tv.setVerticallyResizable(true);
    tv.setTextContainerInset(NSSize::new(10.0, 10.0));
    let font = if kind == ClipKind::Code {
        NSFont::monospacedSystemFontOfSize_weight(12.5, 0.0)
    } else {
        NSFont::systemFontOfSize(13.0)
    };
    tv.setFont(Some(&font));
    let primary = rgba_ns(sf.text_primary);
    tv.setTextColor(Some(&primary));
    tv.setInsertionPointColor(Some(&primary));
    tv.setString(&NSString::from_str(&initial_text));
    scroll.setDocumentView(Some(&tv));
    root.addSubview(&scroll);

    let btn_y = EDIT_H - 42.0;
    let save_btn = make_button(
        mtm,
        "Save (⌘↵)",
        NSRect::new(
            NSPoint::new(EDIT_W - 18.0 - 98.0, btn_y),
            NSSize::new(98.0, 28.0),
        ),
        &target,
        sel!(auxSaveEdit:),
    );
    root.addSubview(&save_btn);

    let cancel_btn = make_button(
        mtm,
        "Cancel",
        NSRect::new(
            NSPoint::new(EDIT_W - 18.0 - 98.0 - 8.0 - 76.0, btn_y),
            NSSize::new(76.0, 28.0),
        ),
        &target,
        sel!(auxCancelEdit:),
    );
    root.addSubview(&cancel_btn);

    window.setContentView(Some(&root));
    let delegate = AuxWindowDelegate::new(mtm);
    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

    EDIT_WIN.with(|slot| {
        *slot.borrow_mut() = Some(EditWindowHandle {
            window: window.clone(),
            text_view: tv.clone(),
            _delegate: delegate,
            _target: target,
            clip_id,
            clip_idx,
        });
    });

    window.makeKeyAndOrderFront(None);
    window.makeFirstResponder(Some(&tv));
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

/// Opens a crisp floating Rename Pinboard dialog for `collection_id`.
pub fn open_rename_pinboard_window(collection_id: String, current_name: String) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    close_rename_window();

    let sys_dark = system_is_dark(mtm);
    let palette = with_controller(|ctrl| ctrl.palette(sys_dark)).unwrap_or_else(|| {
        ThemePalette::resolve_for_edge(
            glaze_core::theme::GlazeTheme::LiquidGlaze,
            glaze_core::theme::ColorMode::System,
            glaze_core::theme::AccentPreset::Cyan,
            sys_dark,
            false,
            glaze_core::theme::PanelEdge::Bottom,
            glaze_core::theme::PanelFrameMode::FlushDocked,
        )
    });

    let frame = centered_frame(mtm, RENAME_W, RENAME_H);
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::FullSizeContentView;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            style,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    window.setTitle(&NSString::from_str("Rename Pinboard"));
    window.setTitlebarAppearsTransparent(true);
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setMovableByWindowBackground(true);
    window.setLevel(30);
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    apply_appearance(&window, &palette);

    let sf = SettingsSurfaces::for_appearance(palette.is_light);
    let root_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(RENAME_W, RENAME_H));
    let root = RenameContainerView::new(mtm, root_rect);
    let target = AuxActionTarget::new(mtm);

    // Borderless input nested inside a drawn frosted capsule at y = 48..78
    let input = NSTextField::initWithFrame(
        NSTextField::alloc(mtm),
        NSRect::new(NSPoint::new(28.0, 54.0), NSSize::new(RENAME_W - 56.0, 20.0)),
    );
    input.setBezeled(false);
    input.setBordered(false);
    input.setDrawsBackground(false);
    input.setFocusRingType(NSFocusRingType::None);
    input.setFont(Some(&NSFont::systemFontOfSize(13.0)));
    input.setTextColor(Some(&rgba_ns(sf.text_primary)));
    input.setPlaceholderString(Some(&NSString::from_str("Pinboard name…")));
    input.setStringValue(&NSString::from_str(&current_name));
    root.addSubview(&input);

    let btn_y = RENAME_H - 44.0;
    let save_btn = make_primary_button(
        mtm,
        "Rename",
        NSRect::new(
            NSPoint::new(RENAME_W - 18.0 - 86.0, btn_y),
            NSSize::new(86.0, 28.0),
        ),
        &target,
        sel!(auxSaveRename:),
        sf.blue,
    );
    root.addSubview(&save_btn);

    let cancel_btn = make_cancel_button(
        mtm,
        "Cancel",
        NSRect::new(
            NSPoint::new(RENAME_W - 18.0 - 86.0 - 8.0 - 74.0, btn_y),
            NSSize::new(74.0, 28.0),
        ),
        &target,
        sel!(auxCancelRename:),
    );
    root.addSubview(&cancel_btn);

    window.setContentView(Some(&root));
    let delegate = AuxWindowDelegate::new(mtm);
    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

    RENAME_WIN.with(|slot| {
        *slot.borrow_mut() = Some(RenameWindowHandle {
            window: window.clone(),
            input: input.clone(),
            _delegate: delegate,
            _target: target,
            collection_id,
        });
    });

    window.makeKeyAndOrderFront(None);
    window.makeFirstResponder(Some(&input));
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

/// Opens a sleek Oyenza-styled floating Vault Unlock / Setup modal (ADR-039).
pub fn open_unlock_vault_window() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    close_vault_unlock_window();

    let (is_setup, already_unlocked) = with_controller(|ctrl| {
        (
            !ctrl.vault_is_initialized(),
            ctrl.vault_session.is_unlocked(),
        )
    })
    .unwrap_or((true, false));

    if already_unlocked {
        refresh_strip();
        refresh_settings_window();
        return;
    }

    let sys_dark = system_is_dark(mtm);
    let palette = with_controller(|c| c.palette(sys_dark)).unwrap_or_else(|| {
        ThemePalette::resolve_for_edge(
            glaze_core::theme::GlazeTheme::LiquidGlaze,
            glaze_core::theme::ColorMode::System,
            glaze_core::theme::AccentPreset::Cyan,
            sys_dark,
            false,
            glaze_core::theme::PanelEdge::Bottom,
            glaze_core::theme::PanelFrameMode::FlushDocked,
        )
    });
    let sf = SettingsSurfaces::for_appearance(palette.is_light);

    let frame = centered_frame(mtm, VAULT_W, VAULT_H);
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::FullSizeContentView;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            style,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    let title = if is_setup {
        "Create Vault Passphrase"
    } else {
        "Unlock Vault"
    };
    window.setTitle(&NSString::from_str(title));
    window.setTitlebarAppearsTransparent(true);
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setMovableByWindowBackground(true);
    window.setLevel(30);
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    apply_appearance(&window, &palette);

    let root_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(VAULT_W, VAULT_H));
    let root = VaultUnlockContainerView::new(mtm, root_rect);
    let target = AuxActionTarget::new(mtm);

    // Borderless NSSecureTextField nested cleanly inside the drawn frosted capsule at y = 78..112
    let input = NSSecureTextField::initWithFrame(
        NSSecureTextField::alloc(mtm),
        NSRect::new(NSPoint::new(28.0, 85.0), NSSize::new(VAULT_W - 56.0, 20.0)),
    );
    input.setBezeled(false);
    input.setBordered(false);
    input.setDrawsBackground(false);
    input.setFocusRingType(NSFocusRingType::None);
    input.setFont(Some(&NSFont::systemFontOfSize(13.0)));
    input.setTextColor(Some(&rgba_ns(sf.text_primary)));
    input.setPlaceholderString(Some(&NSString::from_str(if is_setup {
        "Choose a strong master passphrase…"
    } else {
        "Master passphrase or glaze-pk-… recovery passkey"
    })));
    root.addSubview(&input);

    // Optional Touch ID + macOS Keychain enrollment checkbox
    let bio_label = biometry_label();
    let remember_checkbox = unsafe {
        NSButton::checkboxWithTitle_target_action(
            &NSString::from_str(&format!("Enable {bio_label} + macOS Keychain unlock")),
            None,
            None,
            mtm,
        )
    };
    remember_checkbox.setFrame(NSRect::new(
        NSPoint::new(18.0, 140.0),
        NSSize::new(VAULT_W - 36.0, 20.0),
    ));
    remember_checkbox.setState(NSControlStateValueOn);
    root.addSubview(&remember_checkbox);

    let btn_y = VAULT_H - 44.0;
    let has_keychain = !is_setup && MacSecretStore::new().has_keychain_entry();
    if has_keychain {
        let bio_btn_title = format!("Unlock with {bio_label}");
        let quick_btn = make_button(
            mtm,
            &bio_btn_title,
            NSRect::new(NSPoint::new(18.0, btn_y), NSSize::new(152.0, 28.0)),
            &target,
            sel!(auxQuickUnlockVault:),
        );
        root.addSubview(&quick_btn);
    }

    let primary_title = if is_setup { "Create Vault" } else { "Unlock" };
    let primary_w = if is_setup { 112.0 } else { 86.0 };
    let unlock_btn = make_primary_button(
        mtm,
        primary_title,
        NSRect::new(
            NSPoint::new(VAULT_W - 18.0 - primary_w, btn_y),
            NSSize::new(primary_w, 28.0),
        ),
        &target,
        sel!(auxSubmitVaultUnlock:),
        sf.blue,
    );
    root.addSubview(&unlock_btn);

    let cancel_btn = make_cancel_button(
        mtm,
        "Cancel",
        NSRect::new(
            NSPoint::new(VAULT_W - 18.0 - primary_w - 8.0 - 74.0, btn_y),
            NSSize::new(74.0, 28.0),
        ),
        &target,
        sel!(auxCancelVaultUnlock:),
    );
    root.addSubview(&cancel_btn);

    window.setContentView(Some(&root));
    let delegate = AuxWindowDelegate::new(mtm);
    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

    VAULT_WIN.with(|slot| {
        *slot.borrow_mut() = Some(VaultUnlockHandle {
            window: window.clone(),
            root: root.clone(),
            input: input.clone(),
            remember_checkbox,
            _delegate: delegate,
            _target: target,
            is_setup,
            error_message: None,
        });
    });

    window.makeKeyAndOrderFront(None);
    window.makeFirstResponder(Some(&input));
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

fn commit_vault_unlock() {
    let info = VAULT_WIN.with(|slot| {
        slot.borrow().as_ref().map(|h| {
            (
                h.input.stringValue().to_string(),
                h.remember_checkbox.state() == NSControlStateValueOn,
            )
        })
    });
    let Some((passphrase, remember)) = info else {
        return;
    };
    if passphrase.trim().is_empty() {
        set_vault_unlock_error("Please enter a master passphrase.");
        return;
    }

    let result = with_controller(|ctrl| {
        ctrl.unlock_vault_with_secret_input(&passphrase, Argon2Params::default())
    });

    match result {
        Some(Ok(key_bytes)) => {
            let store = MacSecretStore::new();
            if remember {
                let _ = store.seal_master_key(&key_bytes);
            } else {
                let _ = store.clear_master_key();
            }
            close_vault_unlock_window();
            let toast = with_controller(|c| c.toast_message.clone())
                .flatten()
                .unwrap_or_else(|| "Vault unlocked".to_string());
            trigger_copy_feedback(None, Some(&toast));
            refresh_strip();
            refresh_settings_window();
        }
        Some(Err(err)) => {
            set_vault_unlock_error(&err);
        }
        None => {
            close_vault_unlock_window();
        }
    }
}

/// Triggers native macOS `LocalAuthentication` (`Touch ID` / `Apple Watch` / login passcode)
/// on a background thread (never freezing AppKit) and unseals the Keychain master key on success.
pub fn trigger_biometric_vault_unlock() {
    let already_pending = BIO_POLL_TIMER.with(|t| t.borrow().is_some());
    if already_pending {
        return;
    }

    let (tx, rx) = mpsc::channel::<Result<zeroize::Zeroizing<[u8; 32]>, String>>();
    let _ = thread::Builder::new()
        .name("glaze-local-auth".to_string())
        .spawn(move || {
            let res =
                authenticate_device_owner("unlock your GlazeClip encrypted Vault").and_then(|()| {
                    let store = MacSecretStore::new();
                    store
                        .unseal_master_key("Unlock GlazeClip Vault")
                        .map_err(|e| format!("Keychain unlock failed: {e}"))
                });
            let _ = tx.send(res);
        });

    let bio_name = biometry_label();
    let block = RcBlock::new(move |timer: NonNull<NSTimer>| match rx.try_recv() {
        Ok(outcome) => {
            unsafe { timer.as_ref().invalidate() };
            BIO_POLL_TIMER.with(|slot| *slot.borrow_mut() = None);
            match outcome {
                Ok(raw_key) => {
                    let res = with_controller(|ctrl| ctrl.unlock_vault_with_raw_key(raw_key));
                    match res {
                        Some(Ok(())) => {
                            close_vault_unlock_window();
                            trigger_copy_feedback(
                                None,
                                Some(&format!("Vault unlocked with {bio_name}")),
                            );
                            refresh_strip();
                            refresh_settings_window();
                        }
                        Some(Err(e)) => set_vault_unlock_error(&e),
                        None => close_vault_unlock_window(),
                    }
                }
                Err(e) => set_vault_unlock_error(&e),
            }
        }
        Err(mpsc::TryRecvError::Disconnected) => {
            unsafe { timer.as_ref().invalidate() };
            BIO_POLL_TIMER.with(|slot| *slot.borrow_mut() = None);
        }
        Err(mpsc::TryRecvError::Empty) => {}
    });

    let timer =
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.04, true, &block) };
    BIO_POLL_TIMER.with(|slot| *slot.borrow_mut() = Some(timer));
}

fn commit_quick_unlock_vault() {
    trigger_biometric_vault_unlock();
}

/// Opens a sleek one-time floating sheet displaying a newly generated offline Recovery Passkey
/// (`glaze-pk-…`) so the user can copy it into Apple Passwords / 1Password (ADR-040).
pub fn open_recovery_passkey_window(passkey: zeroize::Zeroizing<String>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    close_recovery_passkey_window();

    let sys_dark = system_is_dark(mtm);
    let palette = with_controller(|c| c.palette(sys_dark)).unwrap_or_else(|| {
        ThemePalette::resolve_for_edge(
            glaze_core::theme::GlazeTheme::LiquidGlaze,
            glaze_core::theme::ColorMode::System,
            glaze_core::theme::AccentPreset::Cyan,
            sys_dark,
            false,
            glaze_core::theme::PanelEdge::Bottom,
            glaze_core::theme::PanelFrameMode::FlushDocked,
        )
    });
    let sf = SettingsSurfaces::for_appearance(palette.is_light);

    let frame = centered_frame(mtm, RECOVERY_W, RECOVERY_H);
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::FullSizeContentView;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            style,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    window.setTitle(&NSString::from_str("Offline Recovery Passkey"));
    window.setTitlebarAppearsTransparent(true);
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setMovableByWindowBackground(true);
    window.setLevel(30);
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    apply_appearance(&window, &palette);

    let root_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(RECOVERY_W, RECOVERY_H));
    let root = RecoveryPasskeyContainerView::new(mtm, root_rect);
    let target = AuxActionTarget::new(mtm);

    // Selectable read-only monospaced field displaying the glaze-pk-... passkey
    let field = NSTextField::initWithFrame(
        NSTextField::alloc(mtm),
        NSRect::new(
            NSPoint::new(26.0, 84.0),
            NSSize::new(RECOVERY_W - 52.0, 56.0),
        ),
    );
    field.setEditable(false);
    field.setSelectable(true);
    field.setBezeled(false);
    field.setBordered(false);
    field.setDrawsBackground(false);
    field.setFocusRingType(NSFocusRingType::None);
    field.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(12.0, 0.2)));
    field.setTextColor(Some(&rgba_ns(sf.text_primary)));
    field.setStringValue(&NSString::from_str(passkey.as_str()));
    root.addSubview(&field);

    let btn_y = RECOVERY_H - 44.0;
    let copy_btn = make_primary_button(
        mtm,
        "Copy Passkey",
        NSRect::new(
            NSPoint::new(RECOVERY_W - 18.0 - 116.0, btn_y),
            NSSize::new(116.0, 28.0),
        ),
        &target,
        sel!(auxCopyRecoveryPasskey:),
        sf.blue,
    );
    root.addSubview(&copy_btn);

    let done_btn = make_cancel_button(
        mtm,
        "Done",
        NSRect::new(
            NSPoint::new(RECOVERY_W - 18.0 - 116.0 - 8.0 - 72.0, btn_y),
            NSSize::new(72.0, 28.0),
        ),
        &target,
        sel!(auxCloseRecoveryPasskey:),
    );
    root.addSubview(&done_btn);

    window.setContentView(Some(&root));
    let delegate = AuxWindowDelegate::new(mtm);
    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

    RECOVERY_WIN.with(|slot| {
        *slot.borrow_mut() = Some(RecoveryPasskeyHandle {
            window: window.clone(),
            passkey,
            _delegate: delegate,
            _target: target,
        });
    });

    window.makeKeyAndOrderFront(None);
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

fn set_vault_unlock_error(msg: &str) {
    VAULT_WIN.with(|slot| {
        if let Some(h) = slot.borrow_mut().as_mut() {
            h.error_message = Some(msg.to_string());
            h.root.setNeedsDisplay(true);
        }
    });
}

fn commit_edit_clip() {
    let info = EDIT_WIN.with(|slot| {
        slot.borrow().as_ref().map(|h| {
            (
                h.clip_id.clone(),
                h.clip_idx,
                h.text_view.string().to_string(),
            )
        })
    });
    let Some((clip_id, clip_idx, new_text)) = info else {
        return;
    };
    let saved = with_controller(|ctrl| ctrl.edit_clip_text(&clip_id, &new_text).unwrap_or(false))
        .unwrap_or(false);
    close_edit_window();
    if saved {
        trigger_copy_feedback(Some(clip_idx), Some("Clip updated"));
    }
    refresh_strip();
}

fn commit_rename_pinboard() {
    let info = RENAME_WIN.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|h| (h.collection_id.clone(), h.input.stringValue().to_string()))
    });
    let Some((col_id, new_name)) = info else {
        return;
    };
    let trimmed = new_name.trim().to_string();
    if !trimmed.is_empty() {
        let renamed =
            with_controller(|ctrl| ctrl.rename_collection(&col_id, &trimmed).unwrap_or(false))
                .unwrap_or(false);
        if renamed {
            trigger_copy_feedback(None, Some(&format!("Renamed to {trimmed}")));
        }
    }
    close_rename_window();
    refresh_strip();
    refresh_settings_window();
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeAuxWindowDelegate"]
    struct AuxWindowDelegate;

    unsafe impl NSObjectProtocol for AuxWindowDelegate {}

    unsafe impl NSWindowDelegate for AuxWindowDelegate {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, notification: &NSNotification) {
            let obj = notification.object();
            let obj_ptr = obj.as_ref().map(Retained::as_ptr);

            DETAIL_WIN.with(|slot| {
                let matches = slot.borrow().as_ref().is_some_and(|h| {
                    obj_ptr.is_some_and(|p| p == Retained::as_ptr(&h.window).cast())
                });
                if matches {
                    *slot.borrow_mut() = None;
                    with_controller(|ctrl| ctrl.detail_clip_id = None);
                }
            });
            EDIT_WIN.with(|slot| {
                let matches = slot.borrow().as_ref().is_some_and(|h| {
                    obj_ptr.is_some_and(|p| p == Retained::as_ptr(&h.window).cast())
                });
                if matches {
                    *slot.borrow_mut() = None;
                    with_controller(|ctrl| ctrl.edit_clip_id = None);
                }
            });
            RENAME_WIN.with(|slot| {
                let matches = slot.borrow().as_ref().is_some_and(|h| {
                    obj_ptr.is_some_and(|p| p == Retained::as_ptr(&h.window).cast())
                });
                if matches {
                    *slot.borrow_mut() = None;
                }
            });

            VAULT_WIN.with(|slot| {
                let matches = slot.borrow().as_ref().is_some_and(|h| {
                    obj_ptr.is_some_and(|p| p == Retained::as_ptr(&h.window).cast())
                });
                if matches {
                    *slot.borrow_mut() = None;
                }
            });

            RECOVERY_WIN.with(|slot| {
                let matches = slot.borrow().as_ref().is_some_and(|h| {
                    obj_ptr.is_some_and(|p| p == Retained::as_ptr(&h.window).cast())
                });
                if matches {
                    *slot.borrow_mut() = None;
                }
            });
        }
    }
);

impl AuxWindowDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeAuxActionTarget"]
    struct AuxActionTarget;

    unsafe impl NSObjectProtocol for AuxActionTarget {}

    impl AuxActionTarget {
        #[unsafe(method(auxCloseDetail:))]
        fn aux_close_detail(&self, _sender: Option<&AnyObject>) {
            close_detail_window();
            refresh_strip();
        }

        #[unsafe(method(auxCopyDetail:))]
        fn aux_copy_detail(&self, _sender: Option<&AnyObject>) {
            let idx = DETAIL_WIN.with(|s| s.borrow().as_ref().map(|h| h.snapshot.clip_idx));
            if let Some(i) = idx {
                let backend = glaze_clipboard::native_backend();
                let ok = with_controller(|ctrl| {
                    ctrl.copy_clip_by_index(i, false, backend.as_ref()).is_ok()
                })
                .unwrap_or(false);
                if ok {
                    trigger_copy_feedback(Some(i), Some("Copied"));
                    schedule_auto_hide_after_copy();
                }
                refresh_strip();
            }
        }

        #[unsafe(method(auxEditFromDetail:))]
        fn aux_edit_from_detail(&self, _sender: Option<&AnyObject>) {
            let idx = DETAIL_WIN.with(|s| s.borrow().as_ref().map(|h| h.snapshot.clip_idx));
            close_detail_window();
            if let Some(i) = idx {
                open_edit_window(i);
            }
        }

        #[unsafe(method(auxSaveEdit:))]
        fn aux_save_edit(&self, _sender: Option<&AnyObject>) {
            commit_edit_clip();
        }

        #[unsafe(method(auxCancelEdit:))]
        fn aux_cancel_edit(&self, _sender: Option<&AnyObject>) {
            close_edit_window();
            refresh_strip();
        }

        #[unsafe(method(auxSaveRename:))]
        fn aux_save_rename(&self, _sender: Option<&AnyObject>) {
            commit_rename_pinboard();
        }

        #[unsafe(method(auxCancelRename:))]
        fn aux_cancel_rename(&self, _sender: Option<&AnyObject>) {
            close_rename_window();
        }

        #[unsafe(method(auxSubmitVaultUnlock:))]
        fn aux_submit_vault_unlock(&self, _sender: Option<&AnyObject>) {
            commit_vault_unlock();
        }

        #[unsafe(method(auxQuickUnlockVault:))]
        fn aux_quick_unlock_vault(&self, _sender: Option<&AnyObject>) {
            commit_quick_unlock_vault();
        }

        #[unsafe(method(auxCancelVaultUnlock:))]
        fn aux_cancel_vault_unlock(&self, _sender: Option<&AnyObject>) {
            close_vault_unlock_window();
        }

        #[unsafe(method(auxCopyRecoveryPasskey:))]
        fn aux_copy_recovery_passkey(&self, _sender: Option<&AnyObject>) {
            let pk = RECOVERY_WIN.with(|s| s.borrow().as_ref().map(|h| h.passkey.clone()));
            if let Some(passkey) = pk {
                let backend = glaze_clipboard::native_backend();
                let hash = glaze_core::hash::sha256_hex(passkey.as_bytes());
                let ok = with_controller(|ctrl| {
                    ctrl.policy.self_record.mark_self_write(Some(hash));
                    let wrote = backend
                        .write_payload(Some(passkey.as_str()), None, None, None, &[], true, true)
                        .is_ok();
                    if wrote {
                        ctrl.schedule_vault_clipboard_clear(passkey.as_str());
                    }
                    wrote
                })
                .unwrap_or(false);
                if ok {
                    trigger_copy_feedback(None, Some("Recovery Passkey copied (clears in 20s)"));
                }
            }
        }

        #[unsafe(method(auxCloseRecoveryPasskey:))]
        fn aux_close_recovery_passkey(&self, _sender: Option<&AnyObject>) {
            close_recovery_passkey_window();
        }
    }
);

impl AuxActionTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeDetailHeaderView"]
    struct DetailHeaderView;

    impl DetailHeaderView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let Some(ns_ctx) = NSGraphicsContext::currentContext() else {
                return;
            };
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let ctx = ns_ctx.CGContext();
            let bounds = self.bounds();
            let sys_dark = system_is_dark(mtm);
            let is_light = with_controller(|c| c.palette(sys_dark).is_light).unwrap_or(!sys_dark);
            let sf = SettingsSurfaces::for_appearance(is_light);

            fill_rect(
                &ctx,
                CGRect::new(
                    CGPoint::new(0.0, 0.0),
                    CGSize::new(bounds.size.width, bounds.size.height),
                ),
                rgba_tuple(sf.ground),
            );

            let snap = DETAIL_WIN.with(|s| s.borrow().as_ref().map(|h| h.snapshot.clone()));
            let Some(snap) = snap else {
                return;
            };

            // Title bar header
            draw_text(
                "Clip Inspector",
                NSRect::new(NSPoint::new(80.0, 9.0), NSSize::new(bounds.size.width - 160.0, 18.0)),
                13.0,
                true,
                false,
                NSTextAlignment::Center,
                rgba_ns(sf.text_secondary),
            );

            // Hero app icon + name + kind pill
            let icon_x = 18.0;
            let icon_y = 38.0;
            if let Some(img) = cached_app_icon(
                snap.source_bundle_id.as_deref(),
                Some(snap.source_app.as_str()),
            ) {
                draw_nsimage(
                    &img,
                    NSRect::new(NSPoint::new(icon_x, icon_y), NSSize::new(32.0, 32.0)),
                );
            } else {
                fill_rounded_rect(
                    &ctx,
                    CGRect::new(CGPoint::new(icon_x, icon_y), CGSize::new(32.0, 32.0)),
                    8.0,
                    rgba_tuple(sf.blue),
                );
                draw_icon(
                    &ctx,
                    kind_icon(snap.kind),
                    CGRect::new(
                        CGPoint::new(icon_x + 7.0, icon_y + 7.0),
                        CGSize::new(18.0, 18.0),
                    ),
                    (1.0, 1.0, 1.0, 1.0),
                );
            }

            draw_text(
                &snap.source_app,
                NSRect::new(
                    NSPoint::new(icon_x + 42.0, icon_y + 1.0),
                    NSSize::new(bounds.size.width - 160.0, 18.0),
                ),
                14.5,
                true,
                false,
                NSTextAlignment::Left,
                rgba_ns(sf.text_primary),
            );
            let subtitle = format!(
                "{} · Created {} · {}",
                snap.kind.as_str(),
                snap.created_rel,
                if snap.pinned { "Pinned" } else { "Unpinned" }
            );
            draw_text(
                &subtitle,
                NSRect::new(
                    NSPoint::new(icon_x + 42.0, icon_y + 19.0),
                    NSSize::new(bounds.size.width - 80.0, 15.0),
                ),
                11.5,
                false,
                true,
                NSTextAlignment::Left,
                rgba_ns(sf.text_muted),
            );

            // Metadata grid card (y = 80..164)
            let meta_rect = CGRect::new(
                CGPoint::new(18.0, 80.0),
                CGSize::new(bounds.size.width - 36.0, 84.0),
            );
            fill_rounded_rect(&ctx, meta_rect, 10.0, rgba_tuple(sf.group));

            let col1_x = meta_rect.origin.x + 12.0;
            let col2_x = meta_rect.origin.x + meta_rect.size.width * 0.5 + 4.0;
            let half_w = meta_rect.size.width * 0.5 - 18.0;

            let metric_a = if let Some((w, h)) = snap.image_dims {
                format!("Dimensions: {w} × {h}")
            } else if let Some(ref hex) = snap.color_hex {
                format!("Color: {hex}")
            } else {
                format!("Chars: {} · Words: {}", snap.chars, snap.words)
            };
            let metric_b = if snap.lines > 0 {
                format!("Lines: {} · Size: {}", snap.lines, format_byte_size(snap.byte_size))
            } else {
                format!("Size: {}", format_byte_size(snap.byte_size))
            };

            draw_text(
                &metric_a,
                NSRect::new(NSPoint::new(col1_x, 90.0), NSSize::new(half_w, 16.0)),
                11.5,
                false,
                true,
                NSTextAlignment::Left,
                rgba_ns(sf.text_primary),
            );
            draw_text(
                &metric_b,
                NSRect::new(NSPoint::new(col2_x, 90.0), NSSize::new(half_w, 16.0)),
                11.5,
                false,
                true,
                NSTextAlignment::Left,
                rgba_ns(sf.text_primary),
            );

            draw_text(
                &format!("Collections: {}", snap.collections_label),
                NSRect::new(NSPoint::new(col1_x, 114.0), NSSize::new(half_w, 16.0)),
                11.5,
                false,
                false,
                NSTextAlignment::Left,
                rgba_ns(sf.text_secondary),
            );
            draw_text(
                &format!("Updated: {}", snap.updated_rel),
                NSRect::new(NSPoint::new(col2_x, 114.0), NSSize::new(half_w, 16.0)),
                11.5,
                false,
                true,
                NSTextAlignment::Left,
                rgba_ns(sf.text_secondary),
            );

            let line3_left = if let Some(ref title) = snap.link_title {
                format!("Title: {title}")
            } else if let Some(ref domain) = snap.link_domain {
                format!("Domain: {domain}")
            } else {
                format!("ID: {}", snap.clip_id)
            };
            draw_text(
                &line3_left,
                NSRect::new(NSPoint::new(col1_x, 138.0), NSSize::new(half_w, 16.0)),
                11.0,
                false,
                false,
                NSTextAlignment::Left,
                rgba_ns(sf.text_muted),
            );
            draw_text(
                &format!("SHA-256: {}…", snap.hash_prefix),
                NSRect::new(NSPoint::new(col2_x, 138.0), NSSize::new(half_w, 16.0)),
                11.0,
                false,
                true,
                NSTextAlignment::Left,
                rgba_ns(sf.text_muted),
            );

            // For Image clips, render the image inside the body frame
            if snap.kind == ClipKind::Image {
                let img_rect = CGRect::new(
                    CGPoint::new(18.0, 174.0),
                    CGSize::new(bounds.size.width - 36.0, 196.0),
                );
                fill_rounded_rect(&ctx, img_rect, 10.0, rgba_tuple(sf.group));
                if let Some(img) = snap.thumb_path.as_deref().and_then(cached_thumbnail) {
                    CGContext::save_g_state(Some(&ctx));
                    let p = rounded_rect_path(img_rect, 10.0);
                    CGContext::add_path(Some(&ctx), Some(&p));
                    CGContext::clip(Some(&ctx));
                    draw_nsimage(
                        &img,
                        NSRect::new(
                            NSPoint::new(img_rect.origin.x, img_rect.origin.y),
                            NSSize::new(img_rect.size.width, img_rect.size.height),
                        ),
                    );
                    CGContext::restore_g_state(Some(&ctx));
                }
            }
        }
    }
);

impl DetailHeaderView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let v: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: frame] };
        v.setWantsLayer(true);
        v
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeEditContainerView"]
    struct EditContainerView;

    impl EditContainerView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let Some(ns_ctx) = NSGraphicsContext::currentContext() else {
                return;
            };
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let ctx = ns_ctx.CGContext();
            let bounds = self.bounds();
            let sys_dark = system_is_dark(mtm);
            let is_light = with_controller(|c| c.palette(sys_dark).is_light).unwrap_or(!sys_dark);
            let sf = SettingsSurfaces::for_appearance(is_light);

            fill_rect(
                &ctx,
                CGRect::new(
                    CGPoint::new(0.0, 0.0),
                    CGSize::new(bounds.size.width, bounds.size.height),
                ),
                rgba_tuple(sf.ground),
            );
            draw_text(
                "Edit Clip Text",
                NSRect::new(NSPoint::new(80.0, 12.0), NSSize::new(bounds.size.width - 160.0, 18.0)),
                13.5,
                true,
                false,
                NSTextAlignment::Center,
                rgba_ns(sf.text_primary),
            );
            draw_text(
                "⌘↵ Save · Esc Cancel",
                NSRect::new(
                    NSPoint::new(18.0, bounds.size.height - 36.0),
                    NSSize::new(220.0, 16.0),
                ),
                11.0,
                false,
                false,
                NSTextAlignment::Left,
                rgba_ns(sf.text_muted),
            );
        }
    }
);

impl EditContainerView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let v: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: frame] };
        v.setWantsLayer(true);
        v
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeRenameContainerView"]
    struct RenameContainerView;

    impl RenameContainerView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let Some(ns_ctx) = NSGraphicsContext::currentContext() else {
                return;
            };
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let ctx = ns_ctx.CGContext();
            let bounds = self.bounds();
            let sys_dark = system_is_dark(mtm);
            let is_light = with_controller(|c| c.palette(sys_dark).is_light).unwrap_or(!sys_dark);
            let sf = SettingsSurfaces::for_appearance(is_light);

            fill_rect(
                &ctx,
                CGRect::new(
                    CGPoint::new(0.0, 0.0),
                    CGSize::new(bounds.size.width, bounds.size.height),
                ),
                rgba_tuple(sf.ground),
            );
            draw_text(
                "Rename Pinboard",
                NSRect::new(
                    NSPoint::new(80.0, 10.0),
                    NSSize::new(bounds.size.width - 160.0, 18.0),
                ),
                13.5,
                true,
                false,
                NSTextAlignment::Center,
                rgba_ns(sf.text_primary),
            );
            let cap = CGRect::new(
                CGPoint::new(18.0, 46.0),
                CGSize::new(bounds.size.width - 36.0, 34.0),
            );
            fill_rounded_rect(&ctx, cap, 9.0, rgba_tuple(sf.group));
            stroke_rounded_rect(&ctx, cap, 9.0, rgba_tuple(sf.blue), 1.4);
            draw_text(
                "↵ Save · Esc Cancel",
                NSRect::new(
                    NSPoint::new(18.0, bounds.size.height - 37.0),
                    NSSize::new(150.0, 16.0),
                ),
                11.0,
                false,
                false,
                NSTextAlignment::Left,
                rgba_ns(sf.text_muted),
            );
        }
    }
);

impl RenameContainerView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let v: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: frame] };
        v.setWantsLayer(true);
        v
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeVaultUnlockContainerView"]
    struct VaultUnlockContainerView;

    impl VaultUnlockContainerView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let Some(ns_ctx) = NSGraphicsContext::currentContext() else {
                return;
            };
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let ctx = ns_ctx.CGContext();
            let bounds = self.bounds();
            let sys_dark = system_is_dark(mtm);
            let is_light = with_controller(|c| c.palette(sys_dark).is_light).unwrap_or(!sys_dark);
            let sf = SettingsSurfaces::for_appearance(is_light);

            fill_rect(
                &ctx,
                CGRect::new(
                    CGPoint::new(0.0, 0.0),
                    CGSize::new(bounds.size.width, bounds.size.height),
                ),
                rgba_tuple(sf.ground),
            );

            let (is_setup, err_msg) = VAULT_WIN.with(|s| {
                s.borrow()
                    .as_ref()
                    .map(|h| (h.is_setup, h.error_message.clone()))
                    .unwrap_or((false, None))
            });

            draw_text(
                if is_setup {
                    "Create Vault Passphrase"
                } else {
                    "Unlock Vault"
                },
                NSRect::new(
                    NSPoint::new(80.0, 10.0),
                    NSSize::new(bounds.size.width - 160.0, 18.0),
                ),
                13.5,
                true,
                false,
                NSTextAlignment::Center,
                rgba_ns(sf.text_primary),
            );

            draw_text(
                if is_setup {
                    "Encrypted locally with Argon2id + XChaCha20-Poly1305."
                } else {
                    "Enter your master passphrase to decrypt Vault secrets."
                },
                NSRect::new(
                    NSPoint::new(18.0, 44.0),
                    NSSize::new(bounds.size.width - 36.0, 18.0),
                ),
                12.0,
                false,
                false,
                NSTextAlignment::Left,
                rgba_ns(sf.text_secondary),
            );

            let cap = CGRect::new(
                CGPoint::new(18.0, 78.0),
                CGSize::new(bounds.size.width - 36.0, 34.0),
            );
            fill_rounded_rect(&ctx, cap, 9.0, rgba_tuple(sf.group));
            let stroke_col = if err_msg.is_some() {
                (1.0, 0.27, 0.23, 0.95)
            } else {
                rgba_tuple(sf.blue)
            };
            stroke_rounded_rect(&ctx, cap, 9.0, stroke_col, 1.4);

            if let Some(err) = err_msg {
                draw_text(
                    &err,
                    NSRect::new(
                        NSPoint::new(20.0, 116.0),
                        NSSize::new(bounds.size.width - 40.0, 16.0),
                    ),
                    11.0,
                    false,
                    false,
                    NSTextAlignment::Left,
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.34, 0.30, 1.0),
                );
            }
        }
    }
);

impl VaultUnlockContainerView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let v: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: frame] };
        v.setWantsLayer(true);
        v
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeRecoveryPasskeyContainerView"]
    struct RecoveryPasskeyContainerView;

    impl RecoveryPasskeyContainerView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let Some(ns_ctx) = NSGraphicsContext::currentContext() else {
                return;
            };
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let ctx = ns_ctx.CGContext();
            let bounds = self.bounds();
            let sys_dark = system_is_dark(mtm);
            let is_light = with_controller(|c| c.palette(sys_dark).is_light).unwrap_or(!sys_dark);
            let sf = SettingsSurfaces::for_appearance(is_light);

            fill_rect(
                &ctx,
                CGRect::new(
                    CGPoint::new(0.0, 0.0),
                    CGSize::new(bounds.size.width, bounds.size.height),
                ),
                rgba_tuple(sf.ground),
            );

            draw_text(
                "Offline Recovery Passkey",
                NSRect::new(
                    NSPoint::new(80.0, 10.0),
                    NSSize::new(bounds.size.width - 160.0, 18.0),
                ),
                13.5,
                true,
                false,
                NSTextAlignment::Center,
                rgba_ns(sf.text_primary),
            );

            draw_text(
                "Save this 256-bit passkey in Apple Passwords or 1Password. It is shown only once.",
                NSRect::new(
                    NSPoint::new(18.0, 44.0),
                    NSSize::new(bounds.size.width - 36.0, 28.0),
                ),
                11.5,
                false,
                false,
                NSTextAlignment::Left,
                rgba_ns(sf.text_secondary),
            );

            let box_r = CGRect::new(
                CGPoint::new(18.0, 76.0),
                CGSize::new(bounds.size.width - 36.0, 72.0),
            );
            fill_rounded_rect(&ctx, box_r, 10.0, rgba_tuple(sf.group));
            stroke_rounded_rect(&ctx, box_r, 10.0, rgba_tuple(sf.blue), 1.3);
        }
    }
);

impl RecoveryPasskeyContainerView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let v: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: frame] };
        v.setWantsLayer(true);
        v
    }
}

fn make_button(
    mtm: MainThreadMarker,
    title: &str,
    frame: NSRect,
    target: &AuxActionTarget,
    action: objc2::runtime::Sel,
) -> Retained<NSButton> {
    let btn = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str(title),
            Some(target),
            Some(action),
            mtm,
        )
    };
    btn.setFrame(frame);
    btn.setBezelStyle(NSBezelStyle::Push);
    btn
}

fn make_primary_button(
    mtm: MainThreadMarker,
    title: &str,
    frame: NSRect,
    target: &AuxActionTarget,
    action: objc2::runtime::Sel,
    accent: Rgba,
) -> Retained<NSButton> {
    let btn = make_button(mtm, title, frame, target, action);
    btn.setKeyEquivalent(&NSString::from_str("\r"));
    btn.setBezelColor(Some(&rgba_ns(accent)));
    btn
}

fn make_cancel_button(
    mtm: MainThreadMarker,
    title: &str,
    frame: NSRect,
    target: &AuxActionTarget,
    action: objc2::runtime::Sel,
) -> Retained<NSButton> {
    let btn = make_button(mtm, title, frame, target, action);
    btn.setKeyEquivalent(&NSString::from_str("\u{1b}"));
    btn
}

fn apply_appearance(window: &NSWindow, palette: &ThemePalette) {
    let name = unsafe {
        if palette.is_light {
            NSAppearanceNameAqua
        } else {
            NSAppearanceNameDarkAqua
        }
    };
    window.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
}

fn centered_frame(mtm: MainThreadMarker, w: CGFloat, h: CGFloat) -> NSRect {
    if let Some(screen) = NSScreen::mainScreen(mtm) {
        let vis = screen.visibleFrame();
        let x = vis.origin.x + ((vis.size.width - w) * 0.5).max(0.0);
        let y = vis.origin.y + ((vis.size.height - h) * 0.5).max(0.0);
        NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
    } else {
        NSRect::new(NSPoint::new(300.0, 260.0), NSSize::new(w, h))
    }
}

fn kind_icon(kind: ClipKind) -> GlazeIcon {
    match kind {
        ClipKind::Image => GlazeIcon::Image,
        ClipKind::Link => GlazeIcon::Link,
        ClipKind::Code => GlazeIcon::Code,
        ClipKind::File => GlazeIcon::File,
        ClipKind::Color => GlazeIcon::Palette,
        ClipKind::Text => GlazeIcon::PlainText,
    }
}

fn format_rel_time(ts_ms: i64, now_ms: i64) -> String {
    let diff = now_ms.saturating_sub(ts_ms);
    if diff < 60_000 {
        return "Just now".to_string();
    }
    let m = diff / 60_000;
    if m < 60 {
        return format!("{m} min ago");
    }
    let h = m / 60;
    if h < 24 {
        return if h == 1 {
            "1 hr ago".to_string()
        } else {
            format!("{h} hrs ago")
        };
    }
    let d = h / 24;
    if d == 1 {
        "1 day ago".to_string()
    } else {
        format!("{d} days ago")
    }
}

fn rgba_tuple(c: Rgba) -> (f64, f64, f64, f64) {
    let a = c.to_f32_array();
    (
        f64::from(a[0]),
        f64::from(a[1]),
        f64::from(a[2]),
        f64::from(a[3]),
    )
}

fn rgba_ns(c: Rgba) -> Retained<NSColor> {
    let a = c.to_f32_array();
    NSColor::colorWithSRGBRed_green_blue_alpha(
        f64::from(a[0]),
        f64::from(a[1]),
        f64::from(a[2]),
        f64::from(a[3]),
    )
}

fn draw_nsimage(img: &NSImage, rect: NSRect) {
    let zero = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
    unsafe {
        img.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            rect,
            zero,
            NSCompositingOperation::SourceOver,
            1.0,
            true,
            None,
        );
    }
}

fn draw_text(
    text: &str,
    rect: NSRect,
    size: f64,
    bold: bool,
    tabular: bool,
    alignment: NSTextAlignment,
    color: Retained<NSColor>,
) {
    let font = if tabular {
        NSFont::monospacedDigitSystemFontOfSize_weight(size, if bold { 0.3 } else { 0.0 })
    } else if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    let para = NSMutableParagraphStyle::new();
    para.setAlignment(alignment);
    para.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    let ns_str = NSString::from_str(text);
    unsafe {
        let keys = [
            NSFontAttributeName,
            NSForegroundColorAttributeName,
            NSParagraphStyleAttributeName,
        ];
        let vals: [&AnyObject; 3] = [&*font, &*color, &*para];
        let attrs = NSDictionary::from_slices(&keys, &vals);
        ns_str.drawInRect_withAttributes(rect, Some(&attrs));
    }
}

fn fill_rect(ctx: &CGContext, rect: CGRect, rgba: (f64, f64, f64, f64)) {
    CGContext::save_g_state(Some(ctx));
    CGContext::set_rgb_fill_color(Some(ctx), rgba.0, rgba.1, rgba.2, rgba.3);
    CGContext::fill_rect(Some(ctx), rect);
    CGContext::restore_g_state(Some(ctx));
}

fn rounded_rect_path(rect: CGRect, radius: CGFloat) -> CFRetained<CGMutablePath> {
    let r = radius
        .min(rect.size.width * 0.5)
        .min(rect.size.height * 0.5);
    let path = CGMutablePath::new();
    let min_x = rect.origin.x;
    let max_x = rect.origin.x + rect.size.width;
    let min_y = rect.origin.y;
    let max_y = rect.origin.y + rect.size.height;
    unsafe {
        CGMutablePath::move_to_point(Some(&path), std::ptr::null(), min_x + r, min_y);
        CGMutablePath::add_arc_to_point(
            Some(&path),
            std::ptr::null(),
            max_x,
            min_y,
            max_x,
            max_y,
            r,
        );
        CGMutablePath::add_arc_to_point(
            Some(&path),
            std::ptr::null(),
            max_x,
            max_y,
            min_x,
            max_y,
            r,
        );
        CGMutablePath::add_arc_to_point(
            Some(&path),
            std::ptr::null(),
            min_x,
            max_y,
            min_x,
            min_y,
            r,
        );
        CGMutablePath::add_arc_to_point(
            Some(&path),
            std::ptr::null(),
            min_x,
            min_y,
            max_x,
            min_y,
            r,
        );
    }
    CGMutablePath::close_subpath(Some(&path));
    path
}

fn fill_rounded_rect(ctx: &CGContext, rect: CGRect, radius: CGFloat, rgba: (f64, f64, f64, f64)) {
    let path = rounded_rect_path(rect, radius);
    CGContext::save_g_state(Some(ctx));
    CGContext::set_rgb_fill_color(Some(ctx), rgba.0, rgba.1, rgba.2, rgba.3);
    CGContext::add_path(Some(ctx), Some(&path));
    CGContext::fill_path(Some(ctx));
    CGContext::restore_g_state(Some(ctx));
}

fn stroke_rounded_rect(
    ctx: &CGContext,
    rect: CGRect,
    radius: CGFloat,
    rgba: (f64, f64, f64, f64),
    width: CGFloat,
) {
    let path = rounded_rect_path(rect, radius);
    CGContext::save_g_state(Some(ctx));
    CGContext::set_rgb_stroke_color(Some(ctx), rgba.0, rgba.1, rgba.2, rgba.3);
    CGContext::set_line_width(Some(ctx), width);
    CGContext::add_path(Some(ctx), Some(&path));
    CGContext::stroke_path(Some(ctx));
    CGContext::restore_g_state(Some(ctx));
}
