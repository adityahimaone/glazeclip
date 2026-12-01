//! Non-activating 4-edge Liquid Glass `GlazePanel` (`NSPanel`), flush screen-edge docking,
//! on-demand 120Hz spring driver (0% idle CPU), bounded rubber-band `ScrollPhysics`,
//! morphing frosted search capsule, dynamic `⌘` modifier badge reveal, rich link cards,
//! joyful copy/paste prism celebration + trackpad haptics, Pinboard management, and Paste Queue.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::ptr::NonNull;
use std::time::Instant;

use block2::RcBlock;
use glaze_core::classify::CodeLanguage;
use glaze_core::glass::{accent_for_kind, contrast_ratio};
use glaze_core::highlight::{tokenize, TokenKind};
use glaze_core::icons::GlazeIcon;
use glaze_core::model::{ClipKind, Rgba};
use glaze_core::spring::{ease_out_expo, ScrollPhysics, SpringConfig, SpringState};
use glaze_core::theme::{
    format_byte_size, GlazeTheme, PanelEdge, PanelFrameMode, ShelfDensity, ThemePalette,
};
use glaze_core::transform::TextTransform;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, AnyThread, ClassType, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAttributedStringNSStringDrawing, NSBackingStoreType, NSColor, NSCompositingOperation,
    NSControlStateValueOff, NSControlStateValueOn, NSControlTextEditingDelegate, NSEvent,
    NSEventModifierFlags, NSEventPhase, NSEventType, NSFocusRingType, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSGraphicsContext, NSHapticFeedbackManager,
    NSHapticFeedbackPattern, NSHapticFeedbackPerformanceTime, NSHapticFeedbackPerformer, NSImage,
    NSLineBreakMode, NSMenu, NSMenuItem, NSMutableParagraphStyle, NSPanel,
    NSParagraphStyleAttributeName, NSScreen, NSStringDrawing, NSText, NSTextAlignment, NSTextField,
    NSTextFieldDelegate, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindowCollectionBehavior,
    NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGColorSpace, CGContext, CGGradient, CGGradientDrawingOptions, CGInterpolationQuality,
    CGMutablePath,
};
use objc2_foundation::{
    NSDictionary, NSMutableAttributedString, NSNotification, NSObject, NSObjectProtocol, NSPoint,
    NSRange, NSRect, NSSize, NSString, NSTimer,
};

use crate::controller::{ActiveTab, AppController};
use crate::mac::detail_window::{
    close_detail_and_edit_windows, open_detail_window, open_edit_window,
    open_rename_pinboard_window, open_unlock_vault_window,
};
use crate::mac::glass::{
    create_themed_glass_view_for_edge, system_is_dark, system_reduce_motion,
    system_reduce_transparency,
};
use crate::mac::icons::{
    colored_dot_nsimage, draw_animated_checkmark, draw_close_x_icon, draw_icon,
    icon_template_nsimage, pinboard_icon_from_name, PINBOARD_COLOR_SWATCHES, PINBOARD_ICON_CHOICES,
};
use crate::mac::settings_window::{open_settings_window, refresh_settings_window};

pub const PANEL_WIDTH: f64 = 720.0;
pub const PANEL_HEIGHT: f64 = 266.0;
const CHROME_H_HORIZ: CGFloat = 46.0;
const CHROME_H_VERT: CGFloat = 76.0;
const CARD_GAP: CGFloat = 12.0;
const CARD_PADDING: CGFloat = 12.0;
const BANNER_HEIGHT: CGFloat = 40.0;
const AUTO_SCROLL_MARGIN: CGFloat = 16.0;

const SEARCH_COLLAPSED_W: CGFloat = 28.0;
const SEARCH_EXPANDED_W: CGFloat = 248.0;
const SEARCH_CAPSULE_H: CGFloat = 28.0;

const CMD_BADGE_STAGGER_SECS: f32 = 0.015; // 15ms per card (0..9)
const CMD_BADGE_MIN_SCALE: f64 = 0.88;
const SHIMMER_DURATION_MS: f32 = 260.0;
const BORDER_PULSE_DURATION_MS: f32 = 420.0;
const TOAST_HOLD_MS: f32 = 1100.0;
const SCROLLBAR_HOLD_MS: f32 = 650.0;
const DISCRETE_WHEEL_RELEASE_MS: f32 = 90.0;

/// Exact macOS ANSI virtual keycodes for top-row digits `1` through `9`.
/// Note: macOS keycodes are NOT sequential (`5` is `23`, `6` is `22`, `7` is `26`, `8` is `28`, `9` is `25`).
const DIGIT_KEYCODES: [u16; 9] = [18, 19, 20, 21, 23, 22, 26, 28, 25];

struct PanelUiHandles {
    panel: Retained<GlazePanel>,
    glass_view: Retained<NSView>,
    search_field: Retained<NSTextField>,
    strip_view: Retained<CardStripView>,
    _search_delegate: Retained<SearchFieldDelegate>,
    _ctx_target: Retained<CardContextMenuTarget>,
    _pb_target: Retained<PinboardMenuTarget>,
}

#[derive(Clone)]
enum ChromeAction {
    SelectTab(ActiveTab),
    CreatePinboard,
    ToggleSearch,
    ClearSearch,
    CycleFilter,
    TogglePin,
    CycleEdge,
    ToggleFrameStyle,
    OpenSettings,
    SaveSecretToVault,
    UnlockVault,
    BiometricUnlockVault,
    LockVault,
    ToggleVaultRevealAll,
    ToggleVaultItemReveal(String),
    CopyVaultItem(usize),
    OpenCardMenu(usize, CGRect),
    SelectAndPasteCard(usize),
    PasteNextQueue,
    ClearPasteQueue,
}

struct HitBox {
    rect: CGRect,
    action: ChromeAction,
}

struct JoyfulFeedbackState {
    card_idx: Option<usize>,
    press_scale: SpringState,
    press_rebound_ms: f32,
    shimmer_elapsed_ms: f32,
    shimmer_active: bool,
    border_pulse_elapsed_ms: f32,
    border_pulse_active: bool,
    toast_t: SpringState,
    toast_check_progress: f32,
    toast_hold_ms: f32,
    toast_text: String,
}

impl Default for JoyfulFeedbackState {
    fn default() -> Self {
        Self {
            card_idx: None,
            press_scale: SpringState::new(1.0),
            press_rebound_ms: 0.0,
            shimmer_elapsed_ms: 0.0,
            shimmer_active: false,
            border_pulse_elapsed_ms: 0.0,
            border_pulse_active: false,
            toast_t: SpringState::new(0.0),
            toast_check_progress: 0.0,
            toast_hold_ms: 0.0,
            toast_text: String::new(),
        }
    }
}

struct PanelMotionState {
    panel_progress: SpringState,
    panel_hiding: bool,
    panel_target: NSRect,
    panel_edge: PanelEdge,
    panel_reduce_motion: bool,
    scroll: ScrollPhysics,
    scroll_idle_release_ms: Option<f32>,
    scrollbar_alpha: SpringState,
    scrollbar_hold_ms: f32,
    search_width_t: SpringState,
    search_opacity_t: SpringState,
    cmd_held: bool,
    cmd_held_since: Option<Instant>,
    cmd_badge_springs: [SpringState; 9],
    celebration: JoyfulFeedbackState,
    auto_hide_delay_ms: Option<f32>,
    last_tick: Option<Instant>,
}

impl Default for PanelMotionState {
    fn default() -> Self {
        Self {
            panel_progress: SpringState::new(0.0),
            panel_hiding: false,
            panel_target: NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(PANEL_WIDTH, PANEL_HEIGHT),
            ),
            panel_edge: PanelEdge::Bottom,
            panel_reduce_motion: false,
            scroll: ScrollPhysics::new(),
            scroll_idle_release_ms: None,
            scrollbar_alpha: SpringState::new(0.0),
            scrollbar_hold_ms: 0.0,
            search_width_t: SpringState::new(0.0),
            search_opacity_t: SpringState::new(0.0),
            cmd_held: false,
            cmd_held_since: None,
            cmd_badge_springs: [SpringState::new(0.0); 9],
            celebration: JoyfulFeedbackState::default(),
            auto_hide_delay_ms: None,
            last_tick: None,
        }
    }
}

thread_local! {
    static SHARED_CTRL: RefCell<Option<AppController>> = const { RefCell::new(None) };
    static PANEL_UI: RefCell<Option<PanelUiHandles>> = const { RefCell::new(None) };
    static MOTION: RefCell<PanelMotionState> = RefCell::new(PanelMotionState::default());
    static ANIM_TIMER: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };
    static HOVER_POINT: Cell<Option<(f64, f64)>> = const { Cell::new(None) };
    static HOVER_CARD_IDX: Cell<Option<usize>> = const { Cell::new(None) };
    static HOVER_HIT_IDX: Cell<Option<usize>> = const { Cell::new(None) };
    static CONTEXT_CARD_IDX: Cell<Option<usize>> = const { Cell::new(None) };
    static CONTEXT_PINBOARD_ID: RefCell<Option<String>> = const { RefCell::new(None) };
    static HIT_BOXES: RefCell<Vec<HitBox>> = const { RefCell::new(Vec::new()) };

    // Main-thread icon & thumbnail caches
    static APP_ICON_CACHE: RefCell<HashMap<String, Option<Retained<NSImage>>>> = RefCell::new(HashMap::new());
    static THUMB_CACHE: RefCell<HashMap<String, Option<Retained<NSImage>>>> = RefCell::new(HashMap::new());
    static THUMB_LOW_RES_CACHE: RefCell<HashMap<String, bool>> = RefCell::new(HashMap::new());
    static FILE_ICON_CACHE: RefCell<HashMap<String, Option<Retained<NSImage>>>> = RefCell::new(HashMap::new());
}

/// Installs the `AppController` into the main-thread UI state slot.
pub fn install_controller(ctrl: AppController) {
    SHARED_CTRL.with(|slot| {
        *slot.borrow_mut() = Some(ctrl);
    });
}

/// Runs a closure with mutable access to the main-thread `AppController`.
pub fn with_controller<R>(f: impl FnOnce(&mut AppController) -> R) -> Option<R> {
    SHARED_CTRL.with(|slot| slot.borrow_mut().as_mut().map(f))
}

/// Registers the live panel UI handles on the main thread.
pub fn install_panel_ui(mtm: MainThreadMarker, dark_mode: bool) {
    let (panel, glass_view, search_field, strip_view, search_delegate, ctx_target, pb_target) =
        GlazePanel::create_with_parts(mtm, dark_mode);
    panel.orderOut(None);
    PANEL_UI.with(|slot| {
        *slot.borrow_mut() = Some(PanelUiHandles {
            panel,
            glass_view,
            search_field,
            strip_view,
            _search_delegate: search_delegate,
            _ctx_target: ctx_target,
            _pb_target: pb_target,
        });
    });
    apply_theme_and_layout();
}

/// Returns whether Reduce Motion is active via macOS Accessibility or controller state.
fn effective_reduce_motion() -> bool {
    let ctrl_rm = with_controller(|c| c.reduce_motion).unwrap_or(false);
    ctrl_rm || system_reduce_motion()
}

/// Triggers native Force Touch trackpad haptic tap when `settings.haptics_enabled` is true.
fn perform_haptic_tap() {
    let enabled = with_controller(|c| c.settings.haptics_enabled).unwrap_or(true);
    if !enabled {
        return;
    }
    let performer = NSHapticFeedbackManager::defaultPerformer();
    performer.performFeedbackPattern_performanceTime(
        NSHapticFeedbackPattern::Generic,
        NSHapticFeedbackPerformanceTime::Now,
    );
}

/// Triggers joyful copy/paste/action feedback (ADR-035):
/// - Trackpad haptic tap (when `haptics_enabled == true`)
/// - Card press compression (`1.0 -> 0.975 -> 1.0`, `SpringConfig::BOUNCY_JOY`)
/// - `260ms` diagonal cyan-violet prism shimmer sweep across the card
/// - `420ms` cyan-to-violet accent border pulse on the card
/// - Inside-Card Prism Glass Pill Stamp (or compact chrome-bar pill when `card_idx` is `None`)
///   springing in (`SNAPPY`, `0.88 -> 1.0`), holding `1100ms`, then fading cleanly
pub fn trigger_copy_feedback(card_idx: Option<usize>, label: Option<&str>) {
    perform_haptic_tap();
    let rm = effective_reduce_motion();
    let fallback_msg = with_controller(|c| c.toast_message.clone()).flatten();
    let toast_label = label
        .map(ToString::to_string)
        .or(fallback_msg)
        .unwrap_or_else(|| "Copied".to_string());

    with_controller(|c| {
        c.toast_message = Some(toast_label.clone());
    });

    MOTION.with(|m| {
        let mut st = m.borrow_mut();
        let cel = &mut st.celebration;
        cel.card_idx = card_idx;
        if card_idx.is_some() {
            cel.border_pulse_elapsed_ms = 0.0;
            cel.border_pulse_active = true;
            if !rm {
                cel.press_scale.set_target(0.975);
                cel.press_rebound_ms = 85.0;
                cel.shimmer_elapsed_ms = 0.0;
                cel.shimmer_active = true;
            } else {
                cel.press_scale = SpringState::new(1.0);
                cel.press_rebound_ms = 0.0;
                cel.shimmer_active = false;
            }
        } else {
            cel.press_scale = SpringState::new(1.0);
            cel.press_rebound_ms = 0.0;
            cel.shimmer_active = false;
            cel.border_pulse_active = false;
        }
        cel.toast_text = toast_label;
        cel.toast_t.set_target(1.0);
        cel.toast_hold_ms = TOAST_HOLD_MS;
        cel.toast_check_progress = if rm { 1.0 } else { 0.0 };
    });

    wake_animation_driver();
}

/// Schedules an automatic dock dismissal shortly after a copy action (unless **Keep Pinned `⌘P`**
/// is active), giving the user a crisp `240ms` flash of the inside-card `[check] Copied` celebration
/// before gliding the dock shut without needing manual dismissal.
pub fn schedule_auto_hide_after_copy() {
    let should_hide = with_controller(|c| c.should_hide_after_paste()).unwrap_or(false);
    if !should_hide {
        return;
    }
    let rm = effective_reduce_motion();
    MOTION.with(|m| {
        m.borrow_mut().auto_hide_delay_ms = Some(if rm { 140.0 } else { 240.0 });
    });
    wake_animation_driver();
}

/// Wakes the single unified on-demand 120Hz (`~8.33ms`) animation driver.
/// Automatically invalidates and drops itself (`0%` idle CPU) as soon as all springs settle.
fn wake_animation_driver() {
    let already_running = ANIM_TIMER.with(|t| t.borrow().is_some());
    if already_running {
        return;
    }

    MOTION.with(|m| {
        m.borrow_mut().last_tick = Some(Instant::now());
    });

    let block = RcBlock::new(move |timer: NonNull<NSTimer>| {
        if !step_all_animations() {
            unsafe { timer.as_ref().invalidate() };
            ANIM_TIMER.with(|slot| {
                *slot.borrow_mut() = None;
            });
            MOTION.with(|m| {
                m.borrow_mut().last_tick = None;
            });
        }
    });

    let timer =
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0 / 120.0, true, &block) };
    ANIM_TIMER.with(|slot| {
        *slot.borrow_mut() = Some(timer);
    });
}

fn step_all_animations() -> bool {
    let rm = effective_reduce_motion();
    let mut any_moving = false;
    let mut needs_repaint = false;
    let mut panel_frame_update: Option<(NSRect, f64)> = None;
    let mut should_order_out = false;
    let mut search_sync: Option<(f64, bool)> = None;
    let mut clear_toast = false;
    let mut trigger_auto_hide = false;

    MOTION.with(|m| {
        let mut st = m.borrow_mut();
        let now = Instant::now();
        let dt = st
            .last_tick
            .map(|prev| now.duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 120.0)
            .clamp(0.001, 0.033);
        st.last_tick = Some(now);
        let dt_ms = dt * 1000.0;

        // 1. Interruptible panel reveal / dismiss spring
        let prev_panel_v = st.panel_progress.value;
        let panel_cfg = if st.panel_reduce_motion || rm {
            SpringConfig {
                duration_ms: 140.0,
                epsilon: 0.001,
            }
        } else {
            SpringConfig::SNAPPY
        };
        // Note: under reduce_motion we still animate opacity smoothly over 140ms (zero slide/scale!)
        let panel_moving = st.panel_progress.step(dt, panel_cfg, false);
        if panel_moving || (st.panel_progress.value - prev_panel_v).abs() > 1e-4 {
            let p = st.panel_progress.value.clamp(0.0, 1.0) as f64;
            let frame = interpolated_panel_frame(
                st.panel_target,
                st.panel_edge,
                p,
                st.panel_reduce_motion || rm,
            );
            panel_frame_update = Some((frame, p));
            any_moving |= panel_moving;
        }
        if st.panel_hiding && st.panel_progress.target <= 0.01 && st.panel_progress.value <= 0.01 {
            st.panel_hiding = false;
            st.panel_progress = SpringState::new(0.0);
            should_order_out = true;
        }

        // 2. Bounded Rubber-Band Scroller (`ScrollPhysics`) + discrete-wheel release debounce
        if let Some(ref mut rem) = st.scroll_idle_release_ms {
            *rem -= dt_ms;
            if *rem <= 0.0 {
                st.scroll_idle_release_ms = None;
                st.scroll.release_overscroll();
                any_moving = true;
            } else {
                any_moving = true;
            }
        }
        let prev_scroll = st.scroll.offset;
        let scroll_moving = st.scroll.step(dt, rm);
        if scroll_moving || (st.scroll.offset - prev_scroll).abs() > 0.05 {
            needs_repaint = true;
            any_moving |= scroll_moving;
        }

        // 3. Auto-hiding capsule scrollbar alpha (fades cleanly to 0% after 650ms idle)
        if st.scrollbar_hold_ms > 0.0 {
            st.scrollbar_hold_ms = (st.scrollbar_hold_ms - dt_ms).max(0.0);
            if st.scrollbar_hold_ms <= 0.0 {
                st.scrollbar_alpha.set_target(0.0);
            }
            any_moving = true;
        }
        let prev_sb = st.scrollbar_alpha.value;
        let sb_moving = st.scrollbar_alpha.step(dt, SpringConfig::SMOOTH, rm);
        if sb_moving || (st.scrollbar_alpha.value - prev_sb).abs() > 0.002 {
            needs_repaint = true;
            any_moving |= sb_moving;
        }

        // 4. Morphing Search Capsule (`SpringConfig::SEARCH_MORPH`, 28pt <-> 248pt)
        let prev_sw = st.search_width_t.value;
        let sw_moving = st.search_width_t.step(dt, SpringConfig::SEARCH_MORPH, rm);
        let prev_so = st.search_opacity_t.value;
        let so_moving = st.search_opacity_t.step(dt, SpringConfig::SNAPPY, false);
        if sw_moving
            || so_moving
            || (st.search_width_t.value - prev_sw).abs() > 0.001
            || (st.search_opacity_t.value - prev_so).abs() > 0.001
        {
            needs_repaint = true;
            any_moving |= sw_moving || so_moving;
            search_sync = Some((
                st.search_width_t.value.clamp(0.0, 1.0) as f64,
                st.search_width_t.target > 0.5,
            ));
        }

        // 5. Dynamic `⌘` modifier reveal (`SpringConfig::SNAPPY`, 15ms per-card stagger)
        let cmd_held = st.cmd_held;
        let elapsed_cmd = st
            .cmd_held_since
            .map(|t| now.duration_since(t).as_secs_f32())
            .unwrap_or(0.0);
        for (i, sp) in st.cmd_badge_springs.iter_mut().enumerate() {
            if cmd_held {
                let delay = if rm {
                    0.0
                } else {
                    i as f32 * CMD_BADGE_STAGGER_SECS
                };
                if elapsed_cmd >= delay {
                    sp.set_target(1.0);
                } else {
                    any_moving = true;
                }
            } else {
                sp.set_target(0.0);
            }
            let prev = sp.value;
            // Under reduce_motion, fade opacity over 120ms (zero scale/stagger in renderer)
            let moving = sp.step(dt, SpringConfig::SNAPPY, false);
            if moving || (sp.value - prev).abs() > 0.002 {
                needs_repaint = true;
                any_moving |= moving;
            }
        }

        // 6. Joyful Copy/Paste Celebration (BOUNCY_JOY press + 260ms shimmer + Checkmark toast)
        {
            let cel = &mut st.celebration;
            if cel.press_rebound_ms > 0.0 {
                cel.press_rebound_ms = (cel.press_rebound_ms - dt_ms).max(0.0);
                if cel.press_rebound_ms <= 0.0 {
                    cel.press_scale.set_target(1.0);
                }
                any_moving = true;
            }
            let prev_ps = cel.press_scale.value;
            let ps_moving = cel.press_scale.step_damped(
                dt,
                SpringConfig::BOUNCY_JOY.duration_ms,
                SpringConfig::BOUNCY_JOY_ZETA,
                rm,
            );
            if ps_moving || (cel.press_scale.value - prev_ps).abs() > 0.0005 {
                needs_repaint = true;
                any_moving |= ps_moving;
            }

            if cel.shimmer_active {
                cel.shimmer_elapsed_ms += dt_ms;
                needs_repaint = true;
                if cel.shimmer_elapsed_ms >= SHIMMER_DURATION_MS {
                    cel.shimmer_active = false;
                } else {
                    any_moving = true;
                }
            }

            if cel.border_pulse_active {
                cel.border_pulse_elapsed_ms += dt_ms;
                needs_repaint = true;
                if cel.border_pulse_elapsed_ms >= BORDER_PULSE_DURATION_MS {
                    cel.border_pulse_active = false;
                } else {
                    any_moving = true;
                }
            }

            if cel.toast_hold_ms > 0.0 {
                cel.toast_hold_ms = (cel.toast_hold_ms - dt_ms).max(0.0);
                if cel.toast_hold_ms <= 0.0 {
                    cel.toast_t.set_target(0.0);
                }
                any_moving = true;
            }
            let prev_tt = cel.toast_t.value;
            let tt_moving = cel.toast_t.step(dt, SpringConfig::SNAPPY, false);
            if cel.toast_t.target > 0.5 && cel.toast_check_progress < 1.0 {
                cel.toast_check_progress = if rm {
                    1.0
                } else {
                    (cel.toast_check_progress + dt_ms / 190.0).min(1.0)
                };
                needs_repaint = true;
                any_moving = true;
            }
            if tt_moving || (cel.toast_t.value - prev_tt).abs() > 0.002 {
                needs_repaint = true;
                any_moving |= tt_moving;
            }
            if cel.toast_t.target <= 0.01 && cel.toast_t.value <= 0.01 && !cel.toast_text.is_empty()
            {
                cel.toast_text.clear();
                cel.card_idx = None;
                clear_toast = true;
                needs_repaint = true;
            }
        }

        // 7. Auto-close countdown after copying from the dock (unless Keep Pinned)
        if let Some(rem) = st.auto_hide_delay_ms {
            let next = rem - dt_ms;
            if next <= 0.0 {
                st.auto_hide_delay_ms = None;
                trigger_auto_hide = true;
            } else {
                st.auto_hide_delay_ms = Some(next);
                any_moving = true;
            }
        }
    });

    if clear_toast {
        with_controller(|c| {
            c.toast_message = None;
        });
    }

    if trigger_auto_hide {
        let should_hide =
            with_controller(|c| c.panel_visible && c.should_hide_after_paste()).unwrap_or(false);
        if should_hide {
            hide_panel();
            return true;
        }
    }

    if let Some((frame, alpha)) = panel_frame_update {
        PANEL_UI.with(|slot| {
            if let Some(ui) = slot.borrow().as_ref() {
                ui.panel.setFrame_display(frame, true);
                ui.panel.setAlphaValue(alpha);
            }
        });
    }

    if let Some((t, expanding)) = search_sync {
        sync_search_field_layout(t, expanding);
    }

    if should_order_out {
        PANEL_UI.with(|slot| {
            if let Some(ui) = slot.borrow().as_ref() {
                ui.panel.orderOut(None);
            }
        });
    } else if needs_repaint {
        PANEL_UI.with(|slot| {
            if let Some(ui) = slot.borrow().as_ref() {
                if ui.panel.isVisible() {
                    ui.strip_view.setNeedsDisplay(true);
                }
            }
        });
    }

    any_moving
}

fn interpolated_panel_frame(
    target: NSRect,
    edge: PanelEdge,
    progress: f64,
    reduce_motion: bool,
) -> NSRect {
    if reduce_motion {
        return target;
    }
    let (dx, dy) = edge.slide_vector(24.0);
    let rem = (1.0 - progress).clamp(0.0, 1.0);
    NSRect::new(
        NSPoint::new(
            target.origin.x + f64::from(dx) * rem,
            target.origin.y - f64::from(dy) * rem,
        ),
        target.size,
    )
}

/// Returns the zero-waste horizontal dock height for `density` (ADR-034):
/// `CHROME_H_HORIZ (46pt)` + `4pt` gap + card height + `12pt` symmetric bottom margin.
pub const fn tight_horizontal_panel_height(density: ShelfDensity) -> f64 {
    match density {
        ShelfDensity::Compact => 230.0,
        ShelfDensity::Comfortable => PANEL_HEIGHT, // 266.0
        ShelfDensity::Spacious => 306.0,
    }
}

/// Computes the exact 4-edge panel `NSRect` on the active screen.
///
/// - When `dock_margin == 0.0` (default `Glass` & flush-docked themes):
///   - `Bottom`: flush to `screen.frame().origin.y` (very bottom pixel), full screen width.
///   - `Top`: flush right under menu bar (`vis.origin.y + vis.size.height - h`), full screen width.
///   - `Left`: flush to `screen.frame().origin.x`, full `vis.size.height`.
///   - `Right`: flush to `screen.frame().origin.x + screen.frame().size.width - w`, full `vis.size.height`.
/// - When `dock_margin > 0.0` (`Pill` / `FloatingDeck`): floats `dock_margin` (12pt) inset from screen edge.
pub fn compute_panel_frame(
    mtm: MainThreadMarker,
    edge: PanelEdge,
    dock_margin: f32,
    density: ShelfDensity,
) -> NSRect {
    let (full, vis) = NSScreen::mainScreen(mtm)
        .map(|s| (s.frame(), s.visibleFrame()))
        .unwrap_or_else(|| {
            let r = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1440.0, 900.0));
            (r, r)
        });
    let margin = f64::from(dock_margin);

    if margin <= 0.0 {
        match edge {
            PanelEdge::Bottom => {
                let h = tight_horizontal_panel_height(density);
                let w = full.size.width.max(480.0);
                NSRect::new(
                    NSPoint::new(full.origin.x, full.origin.y),
                    NSSize::new(w, h),
                )
            }
            PanelEdge::Top => {
                let h = tight_horizontal_panel_height(density);
                let w = full.size.width.max(480.0);
                NSRect::new(
                    NSPoint::new(full.origin.x, vis.origin.y + vis.size.height - h),
                    NSSize::new(w, h),
                )
            }
            PanelEdge::Left => {
                let w = f64::from(density.vertical_panel_width());
                let top = vis.origin.y + vis.size.height;
                let h = (top - full.origin.y).max(360.0);
                NSRect::new(
                    NSPoint::new(full.origin.x, full.origin.y),
                    NSSize::new(w, h),
                )
            }
            PanelEdge::Right => {
                let w = f64::from(density.vertical_panel_width());
                let top = vis.origin.y + vis.size.height;
                let h = (top - full.origin.y).max(360.0);
                NSRect::new(
                    NSPoint::new(full.origin.x + full.size.width - w, full.origin.y),
                    NSSize::new(w, h),
                )
            }
        }
    } else {
        match edge {
            PanelEdge::Bottom => {
                let h = tight_horizontal_panel_height(density);
                let w = (vis.size.width - margin * 2.0).max(480.0);
                NSRect::new(
                    NSPoint::new(vis.origin.x + margin, vis.origin.y + margin),
                    NSSize::new(w, h),
                )
            }
            PanelEdge::Top => {
                let h = tight_horizontal_panel_height(density);
                let w = (vis.size.width - margin * 2.0).max(480.0);
                NSRect::new(
                    NSPoint::new(
                        vis.origin.x + margin,
                        vis.origin.y + vis.size.height - h - margin,
                    ),
                    NSSize::new(w, h),
                )
            }
            PanelEdge::Left => {
                let w = f64::from(density.vertical_panel_width());
                let h = (vis.size.height - margin * 2.0).max(360.0);
                NSRect::new(
                    NSPoint::new(vis.origin.x + margin, vis.origin.y + margin),
                    NSSize::new(w, h),
                )
            }
            PanelEdge::Right => {
                let w = f64::from(density.vertical_panel_width());
                let h = (vis.size.height - margin * 2.0).max(360.0);
                NSRect::new(
                    NSPoint::new(
                        vis.origin.x + vis.size.width - w - margin,
                        vis.origin.y + margin,
                    ),
                    NSSize::new(w, h),
                )
            }
        }
    }
}

/// Default bottom strip frame helper used by `create_panel_layout_smoke_test`.
pub fn default_bottom_strip_frame(mtm: MainThreadMarker) -> NSRect {
    compute_panel_frame(mtm, PanelEdge::Bottom, 0.0, ShelfDensity::Comfortable)
}

/// Computes `(capsule_rect_flipped, field_rect_nonflipped, clear_rect_flipped, count_rect_flipped)`
/// anchored right-to-left from the `search` trigger icon.
fn compute_search_capsule_geometry(
    edge: PanelEdge,
    size: NSSize,
    t: f64,
    has_kind_filter: bool,
    has_query: bool,
) -> (CGRect, NSRect, CGRect, CGRect) {
    let is_horiz = edge.is_horizontal();
    let ry = if is_horiz { 8.0 } else { 42.0 };
    let btn_sz = 30.0;
    let gap = 2.0;

    // Right edge of the search trigger icon sits left of: Gear, WindowFrame, MoveArrows, Pin, Filter
    let filter_w = if has_kind_filter { 68.0 } else { btn_sz };
    let trigger_right = if is_horiz {
        size.width - 12.0 - (btn_sz + gap) * 4.0 - (filter_w + gap)
    } else {
        (size.width - 12.0 - (btn_sz + gap) * 4.0 - (filter_w + gap)).max(size.width - 12.0)
    };

    let expanded_w = if is_horiz {
        SEARCH_EXPANDED_W.min((size.width * 0.32).max(168.0))
    } else {
        (size.width - 24.0).clamp(140.0, SEARCH_EXPANDED_W)
    };
    let cap_w = SEARCH_COLLAPSED_W + (expanded_w - SEARCH_COLLAPSED_W) * t.clamp(0.0, 1.0);
    let cap_x = if is_horiz {
        (trigger_right - cap_w).max(14.0)
    } else {
        12.0
    };
    let cap_rect = CGRect::new(
        CGPoint::new(cap_x, ry),
        CGSize::new(cap_w, SEARCH_CAPSULE_H),
    );

    let clear_rect = CGRect::new(
        CGPoint::new(cap_rect.origin.x + cap_rect.size.width - 24.0, ry + 4.0),
        CGSize::new(20.0, 20.0),
    );
    let count_w = if has_query { 28.0 } else { 0.0 };
    let count_rect = CGRect::new(
        CGPoint::new(clear_rect.origin.x - count_w - 4.0, ry + 5.0),
        CGSize::new(count_w, 18.0),
    );

    let trailing_reserve = 28.0 + if has_query { count_w + 6.0 } else { 0.0 };
    let field_x = cap_rect.origin.x + 28.0;
    let field_w = (cap_rect.size.width - 28.0 - trailing_reserve).max(16.0);
    let field_h = 18.0;
    // Convert flipped `ry + 5.0` into non-flipped AppKit `glass_view` coordinates
    let field_y_nonflipped = size.height - (ry + 5.0 + field_h);
    let field_rect = NSRect::new(
        NSPoint::new(field_x, field_y_nonflipped),
        NSSize::new(field_w, field_h),
    );

    (cap_rect, field_rect, clear_rect, count_rect)
}

fn sync_search_field_layout(t: f64, expanding: bool) {
    let info = with_controller(|ctrl| {
        (
            ctrl.settings.panel_edge,
            ctrl.filter.kind.is_some(),
            !ctrl.search_query.is_empty(),
        )
    });
    let Some((edge, has_filter, has_query)) = info else {
        return;
    };

    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            let size = ui.glass_view.bounds().size;
            let (_, field_rect, _, _) =
                compute_search_capsule_geometry(edge, size, t, has_filter, has_query);
            ui.search_field.setFrame(field_rect);
            if expanding || t >= 0.25 {
                if ui.search_field.isHidden() {
                    ui.search_field.setHidden(false);
                }
            } else if !ui.search_field.isHidden() {
                ui.search_field.setHidden(true);
            }
        }
    });
}

/// Applies the current theme, appearance, directional edge geometry, and search field layout live.
pub fn apply_theme_and_layout() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let sys_dark = system_is_dark(mtm);
    let reduce_trans = system_reduce_transparency();
    let reduce_mot = system_reduce_motion();

    let params = with_controller(|ctrl| {
        ctrl.reduce_transparency = reduce_trans;
        ctrl.reduce_motion = reduce_mot;
        (
            ctrl.palette(sys_dark),
            ctrl.settings.panel_edge,
            ctrl.settings.density,
            ctrl.search_expanded || !ctrl.search_query.is_empty(),
            ctrl.filter.kind.is_some(),
            !ctrl.search_query.is_empty(),
        )
    });

    let Some((palette, edge, density, show_search, has_filter, has_query)) = params else {
        return;
    };

    let target_frame = compute_panel_frame(mtm, edge, palette.dock_margin, density);
    let content_rect = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(target_frame.size.width, target_frame.size.height),
    );

    let search_t = MOTION.with(|m| {
        let mut st = m.borrow_mut();
        st.panel_target = target_frame;
        st.panel_edge = edge;
        st.panel_reduce_motion = reduce_mot;
        if show_search && st.search_width_t.target < 0.5 {
            st.search_width_t = SpringState::new(1.0);
            st.search_opacity_t = SpringState::new(1.0);
        }
        st.search_width_t.value.clamp(0.0, 1.0) as f64
    });

    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow_mut().as_mut() {
            ui.panel.setFrame_display(target_frame, true);
            ui.panel.setHasShadow(true);
            let (new_glass, _kind) =
                create_themed_glass_view_for_edge(mtm, content_rect, &palette, edge);

            // Re-parent strip_view and search_field into the new themed glass container
            ui.strip_view.setFrame(content_rect);
            new_glass.addSubview(&ui.strip_view);

            let (_, search_rect, _, _) = compute_search_capsule_geometry(
                edge,
                content_rect.size,
                search_t,
                has_filter,
                has_query,
            );
            ui.search_field.setFrame(search_rect);
            ui.search_field.setHidden(!show_search && search_t < 0.25);
            ui.search_field
                .setTextColor(Some(&rgba_to_nscolor(palette.text_primary.to_f32_array())));
            new_glass.addSubview(&ui.search_field);

            ui.panel.setContentView(Some(&new_glass));
            ui.glass_view = new_glass;
            ui.strip_view.setNeedsDisplay(true);
        }
    });

    sync_scroll_bounds();
}

/// Computes `(content_extent, viewport_extent, card_primary_len, step, content_top)` for the active strip.
fn compute_strip_metrics(
    vw: f64,
    vh: f64,
    is_horiz: bool,
    density: ShelfDensity,
    count: usize,
    has_banner: bool,
) -> (f32, f32, f64, f64, f64) {
    let chrome_h = if is_horiz {
        CHROME_H_HORIZ
    } else {
        CHROME_H_VERT
    };
    let content_top = chrome_h + 4.0 + if has_banner { BANNER_HEIGHT + 8.0 } else { 0.0 };

    if is_horiz {
        let (cw_f32, _) = density.horizontal_card_size();
        let cw = f64::from(cw_f32);
        let step = cw + CARD_GAP;
        let content_len = if count == 0 {
            0.0
        } else {
            (14.0 + count as f64 * step - CARD_GAP + 14.0) as f32
        };
        (content_len, vw.max(1.0) as f32, cw, step, content_top)
    } else {
        let ch = f64::from(density.vertical_card_height());
        let step = ch + CARD_GAP;
        let viewport_h = (vh - content_top - 10.0).max(120.0);
        let content_len = if count == 0 {
            0.0
        } else {
            (count as f64 * step - CARD_GAP + 14.0) as f32
        };
        (content_len, viewport_h as f32, ch, step, content_top)
    }
}

/// Recomputes exact `content_extent` & `viewport_extent` and updates `ScrollPhysics::set_bounds`.
fn sync_scroll_bounds() -> (f32, f32) {
    let view_size = PANEL_UI.with(|slot| {
        slot.borrow().as_ref().map(|ui| {
            let b = ui.strip_view.bounds();
            (b.size.width, b.size.height)
        })
    });
    let Some((vw, vh)) = view_size else {
        return (0.0, 0.0);
    };
    let info = with_controller(|ctrl| {
        let count = if ctrl.active_tab == ActiveTab::Vault {
            ctrl.vault_items.len()
        } else {
            ctrl.visible_clips.len()
        };
        (
            ctrl.settings.panel_edge.is_horizontal(),
            ctrl.settings.density,
            count,
            ctrl.ephemeral_secret.is_some(),
        )
    });
    let Some((is_horiz, density, count, has_banner)) = info else {
        return (0.0, 0.0);
    };
    let (content_len, viewport_len, _, _, _) =
        compute_strip_metrics(vw, vh, is_horiz, density, count, has_banner);
    MOTION.with(|m| {
        m.borrow_mut().scroll.set_bounds(content_len, viewport_len);
    });
    (content_len, viewport_len)
}

/// Shows the non-activating Liquid Glass panel with an interruptible `SNAPPY` spring reveal
/// (or a `140ms` opacity-only fade with zero slide/scale under Reduce Motion).
pub fn show_panel() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let sys_dark = system_is_dark(mtm);
    let (edge, dock_margin, density, reduce_motion) = with_controller(|ctrl| {
        ctrl.panel_visible = true;
        let _ = ctrl.refresh_visible_clips();
        let pal = ctrl.palette(sys_dark);
        (
            ctrl.settings.panel_edge,
            pal.dock_margin,
            ctrl.settings.density,
            ctrl.reduce_motion || system_reduce_motion(),
        )
    })
    .unwrap_or((PanelEdge::Bottom, 0.0, ShelfDensity::Comfortable, false));

    let already_settled_open = is_panel_visible()
        && MOTION.with(|m| {
            let st = m.borrow();
            !st.panel_hiding && (st.panel_progress.value - 1.0).abs() < 0.01
        });
    if already_settled_open {
        refresh_strip();
        return;
    }

    let was_mid_flight = MOTION.with(|m| {
        let st = m.borrow();
        st.panel_progress.value > 0.01 && st.panel_progress.value < 0.99
    });

    if !was_mid_flight {
        apply_theme_and_layout();
    }

    let target = compute_panel_frame(mtm, edge, dock_margin, density);
    let cur_p = MOTION.with(|m| {
        let mut st = m.borrow_mut();
        st.auto_hide_delay_ms = None;
        st.panel_hiding = false;
        st.panel_target = target;
        st.panel_edge = edge;
        st.panel_reduce_motion = reduce_motion;
        st.panel_progress.set_target(1.0);
        st.panel_progress.value.clamp(0.0, 1.0) as f64
    });

    let live_frame = interpolated_panel_frame(target, edge, cur_p, reduce_motion);
    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            ui.panel.setFrame_display(live_frame, true);
            ui.panel.setAlphaValue(cur_p);
            ui.panel.orderFrontRegardless();
            ui.panel.makeKeyWindow();
            ui.strip_view.setNeedsDisplay(true);
        }
    });

    sync_scroll_bounds();
    wake_animation_driver();
}

/// Interruptibly dismisses the Liquid Glass panel with `SNAPPY` spring exit
/// (or `140ms` opacity-only fade under Reduce Motion) and closes Quick Look / Detail / Edit.
pub fn hide_panel() {
    let close_ql = with_controller(|ctrl| {
        ctrl.panel_visible = false;
        let was_ql = ctrl.quick_look_open;
        ctrl.quick_look_open = false;
        ctrl.detail_clip_id = None;
        ctrl.edit_clip_id = None;
        ctrl.clear_vault_reveal_state();
        was_ql
    })
    .unwrap_or(false);

    if close_ql {
        close_native_quick_look();
    }
    close_detail_and_edit_windows();

    let rm = effective_reduce_motion();
    let already_hidden = MOTION.with(|m| {
        let mut st = m.borrow_mut();
        st.auto_hide_delay_ms = None;
        st.cmd_held = false;
        st.cmd_held_since = None;
        for sp in &mut st.cmd_badge_springs {
            sp.set_target(0.0);
        }
        st.panel_reduce_motion = rm;
        st.panel_hiding = true;
        st.panel_progress.set_target(0.0);
        st.panel_progress.value <= 0.01
    });

    if already_hidden {
        MOTION.with(|m| {
            let mut st = m.borrow_mut();
            st.panel_hiding = false;
            st.panel_progress = SpringState::new(0.0);
        });
        PANEL_UI.with(|slot| {
            if let Some(ui) = slot.borrow().as_ref() {
                ui.panel.orderOut(None);
            }
        });
    } else {
        wake_animation_driver();
    }
}

/// Toggles panel visibility (interruptible mid-flight!).
pub fn toggle_panel() {
    if is_panel_visible() {
        hide_panel();
    } else {
        show_panel();
    }
}

/// Returns whether the panel is currently open (visible and not currently dismissing).
pub fn is_panel_visible() -> bool {
    let win_vis = PANEL_UI.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|ui| ui.panel.isVisible())
    });
    if !win_vis {
        return false;
    }
    MOTION.with(|m| !m.borrow().panel_hiding)
}

/// Repaints the card strip if the panel is currently visible.
pub fn refresh_strip() {
    sync_scroll_bounds();
    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            if ui.panel.isVisible() {
                ui.strip_view.setNeedsDisplay(true);
            }
        }
    });
}

/// Expands and focuses the Morphing Search Capsule (`⌘F` / search icon), capturing keystrokes immediately.
pub fn expand_and_focus_search() {
    let info = with_controller(|ctrl| {
        ctrl.search_expanded = true;
        (
            ctrl.settings.panel_edge,
            ctrl.filter.kind.is_some(),
            !ctrl.search_query.is_empty(),
        )
    });
    let Some((edge, has_filter, has_query)) = info else {
        return;
    };

    let t = MOTION.with(|m| {
        let mut st = m.borrow_mut();
        st.search_width_t.set_target(1.0);
        st.search_opacity_t.set_target(1.0);
        st.search_width_t.value.clamp(0.0, 1.0) as f64
    });

    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            let (_, rect, _, _) = compute_search_capsule_geometry(
                edge,
                ui.glass_view.bounds().size,
                t.max(0.35),
                has_filter,
                has_query,
            );
            ui.search_field.setFrame(rect);
            ui.search_field.setHidden(false);
            ui.panel.makeKeyWindow();
            ui.panel.makeFirstResponder(Some(&ui.search_field));
            ui.strip_view.setNeedsDisplay(true);
        }
    });
    wake_animation_driver();
}

/// Smoothly collapses the Morphing Search Capsule back to the `28pt` search icon and clears query.
pub fn collapse_and_clear_search() {
    clear_search_field();
    with_controller(|ctrl| {
        ctrl.search_expanded = false;
        let _ = ctrl.set_search_query(String::new());
    });
    MOTION.with(|m| {
        let mut st = m.borrow_mut();
        st.search_width_t.set_target(0.0);
        st.search_opacity_t.set_target(0.0);
        st.scroll.scroll_to(0.0);
    });
    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            ui.panel.makeFirstResponder(Some(&ui.strip_view));
            ui.strip_view.setNeedsDisplay(true);
        }
    });
    sync_scroll_bounds();
    wake_animation_driver();
}

/// Clears the native search field text.
pub fn clear_search_field() {
    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            ui.search_field.setStringValue(&NSString::from_str(""));
        }
    });
}

/// Returns true if the native search field currently has non-empty text.
pub fn search_field_has_text() -> bool {
    PANEL_UI.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|ui| !ui.search_field.stringValue().to_string().is_empty())
    })
}

/// Returns true if the search field (or its active field editor `NSText`) currently has keyboard focus.
fn is_search_field_focused() -> bool {
    PANEL_UI.with(|slot| {
        let binding = slot.borrow();
        let Some(ui) = binding.as_ref() else {
            return false;
        };
        if ui.search_field.isHidden() {
            return false;
        }
        let Some(resp) = ui.panel.firstResponder() else {
            return false;
        };
        let resp_ptr: *const AnyObject = Retained::as_ptr(&resp).cast();
        let field_ptr: *const AnyObject = Retained::as_ptr(&ui.search_field).cast();
        if resp_ptr == field_ptr {
            return true;
        }
        resp.isKindOfClass(NSText::class())
    })
}

/// Tracks `NSEventModifierFlags::Command` from `FlagsChanged` monitors to drive the
/// staggered `120ms` `SNAPPY` `⌘1`–`⌘9` badge reveal.
pub fn handle_panel_flags_changed(event: &NSEvent) {
    if !is_panel_visible() {
        return;
    }
    if event.r#type() != NSEventType::FlagsChanged {
        return;
    }
    let cmd_now = event
        .modifierFlags()
        .contains(NSEventModifierFlags::Command);
    let changed = MOTION.with(|m| {
        let mut st = m.borrow_mut();
        if st.cmd_held == cmd_now {
            return false;
        }
        st.cmd_held = cmd_now;
        if cmd_now {
            st.cmd_held_since = Some(Instant::now());
        } else {
            st.cmd_held_since = None;
            for sp in &mut st.cmd_badge_springs {
                sp.set_target(0.0);
            }
        }
        true
    });
    if changed {
        wake_animation_driver();
    }
}

/// Smoothly spring-scrolls the strip via `ScrollPhysics::ensure_visible` so the selected card
/// is cleanly visible with `16pt` margin.
pub fn ensure_selected_visible() {
    let view_info = PANEL_UI.with(|slot| {
        slot.borrow().as_ref().map(|ui| {
            let b = ui.strip_view.bounds();
            (b.size.width, b.size.height)
        })
    });
    let Some((vw, vh)) = view_info else {
        return;
    };

    let layout = with_controller(|ctrl| {
        (
            ctrl.settings.panel_edge.is_horizontal(),
            ctrl.settings.density,
            ctrl.selected_index,
            ctrl.visible_clips.len(),
            ctrl.ephemeral_secret.is_some(),
        )
    });
    let Some((is_horiz, density, selected, count, has_banner)) = layout else {
        return;
    };

    let (content_len, viewport_len, card_len, step, _) =
        compute_strip_metrics(vw, vh, is_horiz, density, count, has_banner);

    MOTION.with(|m| {
        let mut st = m.borrow_mut();
        st.scroll.set_bounds(content_len, viewport_len);
        if count == 0 {
            st.scroll.scroll_to(0.0);
        } else {
            let item_start = if is_horiz {
                (14.0 + selected as f64 * step) as f32
            } else {
                (selected as f64 * step) as f32
            };
            st.scroll.ensure_visible(
                item_start,
                card_len as f32,
                viewport_len,
                AUTO_SCROLL_MARGIN as f32,
            );
        }
        if st.scroll.max_scroll > 2.0 {
            st.scrollbar_alpha.set_target(1.0);
            st.scrollbar_hold_ms = SCROLLBAR_HOLD_MS;
        }
    });
    wake_animation_driver();
}

/// Smoothly scrolls strip back to offset `0.0`.
fn scroll_strip_to_start() {
    sync_scroll_bounds();
    MOTION.with(|m| {
        m.borrow_mut().scroll.scroll_to(0.0);
    });
    wake_animation_driver();
}

/// Handles 1:1 PastePal + Kinetic Prism keyboard shortcuts intercepted by the local event monitor.
pub fn handle_panel_key_event(event: &NSEvent) -> bool {
    if !is_panel_visible() {
        return false;
    }

    let key_code = event.keyCode();
    let mods = event.modifierFlags();
    let cmd = mods.contains(NSEventModifierFlags::Command);
    let shift = mods.contains(NSEventModifierFlags::Shift);
    let search_focused = is_search_field_focused();
    let search_empty = !search_field_has_text();

    // ⌘1–⌘9 (exact macOS ANSI keycode mapping!) -> instant newest-order paste
    if cmd {
        if let Some(slot) = DIGIT_KEYCODES.iter().position(|&kc| kc == key_code) {
            let backend = glaze_clipboard::native_backend();
            let result = with_controller(|ctrl| {
                let ok = ctrl
                    .paste_clip_by_index(slot, shift, backend.as_ref())
                    .is_ok();
                (ok, ok && ctrl.should_hide_after_paste())
            })
            .unwrap_or((false, false));
            if result.0 {
                if result.1 {
                    perform_haptic_tap();
                    hide_panel();
                } else {
                    trigger_copy_feedback(Some(slot), Some("Pasted"));
                    ensure_selected_visible();
                    refresh_strip();
                }
            }
            return true;
        }
    }

    let search_has_selection = PANEL_UI.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|ui| ui.panel.firstResponder())
            .and_then(|fr| fr.downcast::<NSText>().ok())
            .is_some_and(|txt| txt.selectedRange().length > 0)
    });

    match key_code {
        // ⌘, (43) -> Open Advanced settings
        43 if cmd => {
            open_settings_window();
            true
        }
        // ⌘P (35) -> Toggle Keep Panel Pinned
        35 if cmd => {
            with_controller(|ctrl| {
                ctrl.toggle_panel_pinned();
            });
            refresh_strip();
            refresh_settings_window();
            true
        }
        // ⌘F (3) -> Expand & focus Morphing Search Capsule
        3 if cmd => {
            expand_and_focus_search();
            true
        }
        // ⌘I (34) -> Open Detail Inspector for selected clip
        34 if cmd => {
            let idx = with_controller(|ctrl| {
                if ctrl.selected_clip().is_some() {
                    Some(ctrl.selected_index)
                } else {
                    None
                }
            })
            .flatten();
            if let Some(i) = idx {
                open_detail_window(i);
                refresh_strip();
                return true;
            }
            false
        }
        // ⌘E (14) -> Open Quick Inline Text Editor for selected clip
        14 if cmd => {
            let idx = with_controller(|ctrl| {
                if ctrl
                    .selected_clip()
                    .and_then(|c| c.clip.text_content.as_ref())
                    .is_some()
                {
                    Some(ctrl.selected_index)
                } else {
                    None
                }
            })
            .flatten();
            if let Some(i) = idx {
                open_edit_window(i);
                refresh_strip();
                return true;
            }
            false
        }
        // ⌘⇧Q (12) -> Toggle selected clip in/out of Sequential Paste Queue
        12 if cmd && shift => {
            let outcome = with_controller(|ctrl| {
                let idx = ctrl.selected_index;
                let pos = ctrl.toggle_queue_clip_by_index(idx);
                (idx, pos, ctrl.toast_message.clone())
            });
            if let Some((idx, _pos, toast)) = outcome {
                trigger_copy_feedback(Some(idx), toast.as_deref());
                refresh_strip();
                return true;
            }
            false
        }
        // ⌘C (8) / ⇧⌘C -> Smart Search-Aware Copy (ADR-038):
        // Copies the active clip whenever no text is highlighted inside the Search field,
        // then plays the inside-card celebration and auto-closes the dock (unless Keep Pinned).
        8 if cmd && (!search_focused || !search_has_selection) => {
            let backend = glaze_clipboard::native_backend();
            let copied = with_controller(|ctrl| {
                let idx = ctrl.selected_index;
                if ctrl.active_tab == ActiveTab::Vault {
                    if ctrl.vault_session.is_locked() {
                        return (false, true, idx, None);
                    }
                    let ok = ctrl
                        .copy_vault_item_by_index(idx, backend.as_ref())
                        .unwrap_or(false);
                    (ok, false, idx, ctrl.toast_message.clone())
                } else {
                    let ok = ctrl
                        .copy_clip_by_index(idx, shift, backend.as_ref())
                        .is_ok();
                    (ok, false, idx, ctrl.toast_message.clone())
                }
            });
            match copied {
                Some((_, true, _, _)) => open_unlock_vault_window(),
                Some((true, false, idx, toast)) => {
                    trigger_copy_feedback(Some(idx), toast.as_deref());
                    schedule_auto_hide_after_copy();
                }
                _ => {}
            }
            refresh_strip();
            true
        }
        // ⌘⇧L (37 + Cmd + Shift) -> Immediately lock Vault from anywhere in the dock (ADR-041)
        37 if cmd && shift => {
            let did_lock = with_controller(|ctrl| {
                if ctrl.vault_session.is_unlocked() {
                    ctrl.lock_vault();
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if did_lock {
                trigger_copy_feedback(None, Some("Vault locked"));
                refresh_strip();
                refresh_settings_window();
            }
            true
        }
        // ⌘L (37) -> Toggle pin / lock on selected clip
        37 if cmd => {
            let pinned_res = with_controller(|ctrl| {
                let idx = ctrl.selected_index;
                let ok = ctrl.toggle_pin_by_index(idx).unwrap_or(false);
                (ok, ctrl.toast_message.clone())
            });
            if let Some((true, toast)) = pinned_res {
                trigger_copy_feedback(None, toast.as_deref());
            }
            refresh_strip();
            true
        }
        // ⌘[ (33) -> Previous tab
        33 if cmd => {
            with_controller(|ctrl| {
                let _ = ctrl.cycle_tab_prev();
            });
            scroll_strip_to_start();
            refresh_strip();
            true
        }
        // ⌘] (30) -> Next tab
        30 if cmd => {
            with_controller(|ctrl| {
                let _ = ctrl.cycle_tab_next();
            });
            scroll_strip_to_start();
            refresh_strip();
            true
        }
        // Tab (48) / ⇧Tab -> Cycle tabs forward / backward
        48 => {
            with_controller(|ctrl| {
                if shift {
                    let _ = ctrl.cycle_tab_prev();
                } else {
                    let _ = ctrl.cycle_tab_next();
                }
            });
            scroll_strip_to_start();
            refresh_strip();
            true
        }
        // Home (115) or ⌘← (123 + Cmd) -> Jump to newest clip & smoothly scroll to 0
        115 => {
            with_controller(|ctrl| ctrl.select_first());
            scroll_strip_to_start();
            refresh_strip();
            true
        }
        123 if cmd && (!search_focused || search_empty) => {
            with_controller(|ctrl| ctrl.select_first());
            scroll_strip_to_start();
            refresh_strip();
            true
        }
        // ⌘→ (124 + Cmd) -> Jump to last clip & smoothly spring-scroll to end
        124 if cmd && (!search_focused || search_empty) => {
            with_controller(|ctrl| {
                let len = ctrl.current_list_len();
                if len > 0 {
                    ctrl.selected_index = len - 1;
                }
            });
            ensure_selected_visible();
            refresh_strip();
            true
        }
        // ⌫ Backspace (51) when search empty -> delete selected clip
        51 if search_empty => {
            with_controller(|ctrl| {
                let idx = ctrl.selected_index;
                let _ = ctrl.delete_clip_by_index(idx);
            });
            ensure_selected_visible();
            refresh_strip();
            true
        }
        // Esc (53) -> cascade: Edit -> Detail -> Quick Look -> clear search -> collapse search -> hide
        53 => {
            let outcome = with_controller(|ctrl| {
                let had_aux = ctrl.edit_clip_id.is_some() || ctrl.detail_clip_id.is_some();
                let was_ql = ctrl.quick_look_open;
                let had_query = !ctrl.search_query.is_empty();
                let was_expanded = ctrl.search_expanded;
                let _ = ctrl.handle_escape();
                (
                    had_aux,
                    was_ql,
                    had_query,
                    was_expanded,
                    ctrl.search_expanded,
                    !ctrl.panel_visible,
                )
            });
            if let Some((had_aux, was_ql, had_query, was_expanded, search_expanded, hide)) = outcome
            {
                if had_aux {
                    close_detail_and_edit_windows();
                }
                if was_ql {
                    close_native_quick_look();
                }
                if had_query {
                    clear_search_field();
                    scroll_strip_to_start();
                }
                if was_expanded && !search_expanded {
                    collapse_and_clear_search();
                }
                if hide {
                    hide_panel();
                } else {
                    refresh_strip();
                }
            } else {
                hide_panel();
            }
            true
        }
        // Return / Enter (36) -> paste selected clip (or unlock/copy Vault item on Vault tab)
        36 => {
            let backend = glaze_clipboard::native_backend();
            let vault_action = with_controller(|ctrl| {
                if ctrl.active_tab == ActiveTab::Vault {
                    if ctrl.vault_session.is_locked() {
                        Some((false, 0, None))
                    } else {
                        let idx = ctrl.selected_index;
                        let ok = ctrl
                            .copy_vault_item_by_index(idx, backend.as_ref())
                            .unwrap_or(false);
                        Some((ok, idx, ctrl.toast_message.clone()))
                    }
                } else {
                    None
                }
            })
            .flatten();
            if let Some((ok, idx, toast)) = vault_action {
                if !ok && toast.is_none() {
                    open_unlock_vault_window();
                } else if ok {
                    trigger_copy_feedback(Some(idx), toast.as_deref());
                    schedule_auto_hide_after_copy();
                    refresh_strip();
                }
                return true;
            }
            let result = with_controller(|ctrl| {
                let idx = ctrl.selected_index;
                let ok = ctrl
                    .paste_clip_by_index(idx, shift, backend.as_ref())
                    .is_ok();
                (ok, idx, ok && ctrl.should_hide_after_paste())
            })
            .unwrap_or((false, 0, false));
            if result.0 {
                if result.2 {
                    perform_haptic_tap();
                    hide_panel();
                } else {
                    trigger_copy_feedback(Some(result.1), Some("Pasted"));
                    refresh_strip();
                }
            }
            true
        }
        // Space (49) when search NOT focused -> Quick Look
        49 if !search_focused => {
            with_controller(|ctrl| ctrl.toggle_quick_look());
            toggle_native_quick_look();
            refresh_strip();
            true
        }
        // Up (126) always steps to previous filtered clip; Left (123) when search not focused or empty
        126 => {
            with_controller(|ctrl| ctrl.select_prev());
            ensure_selected_visible();
            refresh_strip();
            true
        }
        123 if !search_focused || search_empty => {
            with_controller(|ctrl| ctrl.select_prev());
            ensure_selected_visible();
            refresh_strip();
            true
        }
        // Down (125) always steps to next filtered clip; Right (124) when search not focused or empty
        125 => {
            with_controller(|ctrl| ctrl.select_next());
            ensure_selected_visible();
            refresh_strip();
            true
        }
        124 if !search_focused || search_empty => {
            with_controller(|ctrl| ctrl.select_next());
            ensure_selected_visible();
            refresh_strip();
            true
        }
        // ⌘⇧V (9) -> hide panel
        9 if cmd && shift => {
            hide_panel();
            true
        }
        // ⌘Z (6) -> undo delete when search empty
        6 if cmd && search_empty => {
            let restored = with_controller(|ctrl| {
                let ok = ctrl.undo_delete().ok().flatten().is_some();
                (ok, ctrl.toast_message.clone())
            });
            if let Some((true, toast)) = restored {
                trigger_copy_feedback(None, toast.as_deref());
            }
            ensure_selected_visible();
            refresh_strip();
            true
        }
        _ => false,
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeSearchFieldDelegate"]
    pub struct SearchFieldDelegate;

    unsafe impl NSObjectProtocol for SearchFieldDelegate {}

    unsafe impl NSControlTextEditingDelegate for SearchFieldDelegate {
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, _notification: &NSNotification) {
            let query = PANEL_UI.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|ui| ui.search_field.stringValue().to_string())
                    .unwrap_or_default()
            });
            with_controller(|ctrl| {
                let _ = ctrl.set_search_query(query);
            });
            let t = MOTION.with(|m| m.borrow().search_width_t.value.clamp(0.0, 1.0) as f64);
            sync_search_field_layout(t, true);
            scroll_strip_to_start();
            refresh_strip();
        }
    }

    unsafe impl NSTextFieldDelegate for SearchFieldDelegate {}
);

impl SearchFieldDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

define_class!(
    /// Target for dual-trigger PastePal card action dropdown (`Gear` click & right-click).
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeCardContextMenuTarget"]
    struct CardContextMenuTarget;

    unsafe impl NSObjectProtocol for CardContextMenuTarget {}

    impl CardContextMenuTarget {
        #[unsafe(method(ctxCopy:))]
        fn ctx_copy(&self, _sender: Option<&AnyObject>) {
            copy_context_card(false);
        }

        #[unsafe(method(ctxCopyPlain:))]
        fn ctx_copy_plain(&self, _sender: Option<&AnyObject>) {
            copy_context_card(true);
        }

        #[unsafe(method(ctxPaste:))]
        fn ctx_paste(&self, _sender: Option<&AnyObject>) {
            paste_context_card(false);
        }

        #[unsafe(method(ctxPastePlain:))]
        fn ctx_paste_plain(&self, _sender: Option<&AnyObject>) {
            paste_context_card(true);
        }

        #[unsafe(method(ctxDetail:))]
        fn ctx_detail(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                open_detail_window(idx);
                refresh_strip();
            }
        }

        #[unsafe(method(ctxEdit:))]
        fn ctx_edit(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                open_edit_window(idx);
                refresh_strip();
            }
        }

        #[unsafe(method(ctxToggleQueue:))]
        fn ctx_toggle_queue(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                let toast = with_controller(|ctrl| {
                    let _ = ctrl.toggle_queue_clip_by_index(idx);
                    ctrl.toast_message.clone()
                })
                .flatten();
                trigger_copy_feedback(Some(idx), toast.as_deref());
                refresh_strip();
            }
        }

        #[unsafe(method(ctxView:))]
        fn ctx_view(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                with_controller(|ctrl| {
                    ctrl.selected_index = idx;
                    ctrl.toggle_quick_look();
                });
                toggle_native_quick_look();
                refresh_strip();
            }
        }

        #[unsafe(method(ctxViewPlain:))]
        fn ctx_view_plain(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                with_controller(|ctrl| {
                    ctrl.selected_index = idx;
                    ctrl.toast_message = Some("Viewing as Plain Text".to_string());
                    ctrl.toggle_quick_look();
                });
                toggle_native_quick_look();
                refresh_strip();
            }
        }

        #[unsafe(method(ctxTogglePin:))]
        fn ctx_toggle_pin(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                let toast = with_controller(|ctrl| {
                    let _ = ctrl.toggle_pin_by_index(idx);
                    ctrl.toast_message.clone()
                })
                .flatten();
                trigger_copy_feedback(None, toast.as_deref());
                refresh_strip();
            }
        }

        #[unsafe(method(ctxAddToPinboard:))]
        fn ctx_add_to_pinboard(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            let tag: isize = unsafe { msg_send![sender, tag] };
            if tag < 0 {
                return;
            }
            let col_idx = tag as usize;
            if let Some(card_idx) = CONTEXT_CARD_IDX.get() {
                let toast = with_controller(|ctrl| {
                    if let Some(col_id) = ctrl
                        .collections
                        .get(col_idx)
                        .map(|c| c.collection.id.clone())
                    {
                        let _ = ctrl.add_clip_by_index_to_collection(card_idx, &col_id);
                    }
                    ctrl.toast_message.clone()
                })
                .flatten();
                trigger_copy_feedback(Some(card_idx), toast.as_deref());
                refresh_strip();
            }
        }

        #[unsafe(method(ctxNewCollectionAndAdd:))]
        fn ctx_new_collection_and_add(&self, _sender: Option<&AnyObject>) {
            if let Some(card_idx) = CONTEXT_CARD_IDX.get() {
                let toast = with_controller(|ctrl| {
                    if let Ok(col_id) = ctrl.create_quick_pinboard() {
                        let _ = ctrl.add_clip_by_index_to_collection(card_idx, &col_id);
                    }
                    ctrl.toast_message.clone()
                })
                .flatten();
                trigger_copy_feedback(Some(card_idx), toast.as_deref());
                refresh_strip();
                refresh_settings_window();
            }
        }

        #[unsafe(method(ctxTransformStripUrl:))]
        fn ctx_transform_strip_url(&self, _sender: Option<&AnyObject>) {
            transform_context_card(TextTransform::StripTrackingUrl);
        }

        #[unsafe(method(ctxTransformTrim:))]
        fn ctx_transform_trim(&self, _sender: Option<&AnyObject>) {
            transform_context_card(TextTransform::TrimWhitespace);
        }

        #[unsafe(method(ctxTransformUpper:))]
        fn ctx_transform_upper(&self, _sender: Option<&AnyObject>) {
            transform_context_card(TextTransform::Uppercase);
        }

        #[unsafe(method(ctxTransformLower:))]
        fn ctx_transform_lower(&self, _sender: Option<&AnyObject>) {
            transform_context_card(TextTransform::Lowercase);
        }

        #[unsafe(method(ctxSaveVault:))]
        fn ctx_save_vault(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                let toast = with_controller(|ctrl| {
                    let _ = ctrl.save_clip_to_vault(idx);
                    ctrl.toast_message.clone()
                })
                .flatten();
                trigger_copy_feedback(Some(idx), toast.as_deref());
                refresh_strip();
            }
        }

        #[unsafe(method(ctxDelete:))]
        fn ctx_delete(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                with_controller(|ctrl| {
                    let _ = ctrl.delete_clip_by_index(idx);
                });
                ensure_selected_visible();
                refresh_strip();
            }
        }
    }
);

impl CardContextMenuTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

define_class!(
    /// Target for Pinboard pill right-click / double-click management menu.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazePinboardMenuTarget"]
    struct PinboardMenuTarget;

    unsafe impl NSObjectProtocol for PinboardMenuTarget {}

    impl PinboardMenuTarget {
        #[unsafe(method(pbRename:))]
        fn pb_rename(&self, _sender: Option<&AnyObject>) {
            let Some(id) = CONTEXT_PINBOARD_ID.with(|s| s.borrow().clone()) else {
                return;
            };
            let cur_name = with_controller(|ctrl| {
                ctrl.collections
                    .iter()
                    .find(|c| c.collection.id == id)
                    .map(|c| c.collection.name.clone())
            })
            .flatten()
            .unwrap_or_default();
            open_rename_pinboard_window(id, cur_name);
        }

        #[unsafe(method(pbSetColor:))]
        fn pb_set_color(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            let tag: isize = unsafe { msg_send![sender, tag] };
            let Some((_, hex)) = PINBOARD_COLOR_SWATCHES.get(tag as usize) else {
                return;
            };
            let Some(id) = CONTEXT_PINBOARD_ID.with(|s| s.borrow().clone()) else {
                return;
            };
            with_controller(|ctrl| {
                let _ = ctrl.set_collection_style(&id, Some(hex), None);
            });
            refresh_strip();
            refresh_settings_window();
        }

        #[unsafe(method(pbSetIcon:))]
        fn pb_set_icon(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            let tag: isize = unsafe { msg_send![sender, tag] };
            let Some((key, _, _)) = PINBOARD_ICON_CHOICES.get(tag as usize) else {
                return;
            };
            let Some(id) = CONTEXT_PINBOARD_ID.with(|s| s.borrow().clone()) else {
                return;
            };
            with_controller(|ctrl| {
                let _ = ctrl.set_collection_style(&id, None, Some(key));
            });
            refresh_strip();
            refresh_settings_window();
        }

        #[unsafe(method(pbMoveLeft:))]
        fn pb_move_left(&self, _sender: Option<&AnyObject>) {
            let Some(id) = CONTEXT_PINBOARD_ID.with(|s| s.borrow().clone()) else {
                return;
            };
            with_controller(|ctrl| {
                let _ = ctrl.reorder_collection(&id, -1);
            });
            refresh_strip();
            refresh_settings_window();
        }

        #[unsafe(method(pbMoveRight:))]
        fn pb_move_right(&self, _sender: Option<&AnyObject>) {
            let Some(id) = CONTEXT_PINBOARD_ID.with(|s| s.borrow().clone()) else {
                return;
            };
            with_controller(|ctrl| {
                let _ = ctrl.reorder_collection(&id, 1);
            });
            refresh_strip();
            refresh_settings_window();
        }

        #[unsafe(method(pbDelete:))]
        fn pb_delete(&self, _sender: Option<&AnyObject>) {
            let Some(id) = CONTEXT_PINBOARD_ID.with(|s| s.borrow().clone()) else {
                return;
            };
            with_controller(|ctrl| {
                let _ = ctrl.delete_collection(&id);
            });
            scroll_strip_to_start();
            refresh_strip();
            refresh_settings_window();
        }
    }
);

impl PinboardMenuTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

fn build_pinboard_menu(
    mtm: MainThreadMarker,
    col_id: &str,
    target: &PinboardMenuTarget,
) -> Option<Retained<NSMenu>> {
    CONTEXT_PINBOARD_ID.with(|s| *s.borrow_mut() = Some(col_id.to_string()));
    let info = with_controller(|ctrl| {
        let idx = ctrl
            .collections
            .iter()
            .position(|c| c.collection.id == col_id)?;
        let col = &ctrl.collections[idx].collection;
        Some((
            col.color_hex.clone(),
            col.icon.clone(),
            idx > 0,
            idx + 1 < ctrl.collections.len(),
        ))
    })
    .flatten()?;

    let (cur_color, cur_icon, can_left, can_right) = info;
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Pinboard"));

    let make = |title: &str, action: Option<Sel>, icon: GlazeIcon| -> Retained<NSMenuItem> {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                action,
                &NSString::from_str(""),
            )
        };
        item.setImage(Some(&icon_template_nsimage(icon, 15.0)));
        if action.is_some() {
            unsafe { item.setTarget(Some(target)) };
        }
        item
    };

    menu.addItem(&make(
        "Rename Pinboard…",
        Some(sel!(pbRename:)),
        GlazeIcon::Edit,
    ));

    // Color submenu (8 swatches)
    let color_parent = make("Color", None, GlazeIcon::Palette);
    let color_sub = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Color"));
    for (i, (name, hex)) in PINBOARD_COLOR_SWATCHES.iter().enumerate() {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(name),
                Some(sel!(pbSetColor:)),
                &NSString::from_str(""),
            )
        };
        item.setTag(i as isize);
        item.setImage(Some(&colored_dot_nsimage(parse_hex_color(hex), 12.0)));
        let active = cur_color
            .as_deref()
            .is_some_and(|c| c.eq_ignore_ascii_case(hex));
        item.setState(if active {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        unsafe { item.setTarget(Some(target)) };
        color_sub.addItem(&item);
    }
    color_parent.setSubmenu(Some(&color_sub));
    menu.addItem(&color_parent);

    // Icon submenu (8 GlazeIcons)
    let icon_parent = make("Icon", None, GlazeIcon::Sparkles);
    let icon_sub = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Icon"));
    for (i, (key, name, glyph)) in PINBOARD_ICON_CHOICES.iter().enumerate() {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(name),
                Some(sel!(pbSetIcon:)),
                &NSString::from_str(""),
            )
        };
        item.setTag(i as isize);
        item.setImage(Some(&icon_template_nsimage(*glyph, 15.0)));
        let active = cur_icon
            .as_deref()
            .unwrap_or("folder")
            .eq_ignore_ascii_case(key);
        item.setState(if active {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        unsafe { item.setTarget(Some(target)) };
        icon_sub.addItem(&item);
    }
    icon_parent.setSubmenu(Some(&icon_sub));
    menu.addItem(&icon_parent);

    menu.addItem(&NSMenuItem::separatorItem(mtm));

    if can_left {
        menu.addItem(&make(
            "Move Left",
            Some(sel!(pbMoveLeft:)),
            GlazeIcon::MoveArrows,
        ));
    }
    if can_right {
        menu.addItem(&make(
            "Move Right",
            Some(sel!(pbMoveRight:)),
            GlazeIcon::MoveArrows,
        ));
    }
    if can_left || can_right {
        menu.addItem(&NSMenuItem::separatorItem(mtm));
    }

    menu.addItem(&make(
        "Delete Pinboard",
        Some(sel!(pbDelete:)),
        GlazeIcon::Trash,
    ));

    Some(menu)
}

fn copy_context_card(force_plain: bool) {
    let Some(idx) = CONTEXT_CARD_IDX.get() else {
        return;
    };
    let backend = glaze_clipboard::native_backend();
    let res = with_controller(|ctrl| {
        let shift = force_plain ^ ctrl.always_plain_text;
        let ok = ctrl
            .copy_clip_by_index(idx, shift, backend.as_ref())
            .is_ok();
        (ok, ctrl.toast_message.clone())
    });
    if let Some((true, toast)) = res {
        trigger_copy_feedback(Some(idx), toast.as_deref());
        schedule_auto_hide_after_copy();
    }
    refresh_strip();
}

fn paste_context_card(force_plain: bool) {
    let Some(idx) = CONTEXT_CARD_IDX.get() else {
        return;
    };
    let backend = glaze_clipboard::native_backend();
    let res = with_controller(|ctrl| {
        let shift = force_plain ^ ctrl.always_plain_text;
        let ok = ctrl
            .paste_clip_by_index(idx, shift, backend.as_ref())
            .is_ok();
        (ok, ok && ctrl.should_hide_after_paste())
    })
    .unwrap_or((false, false));
    if res.0 {
        if res.1 {
            perform_haptic_tap();
            hide_panel();
        } else {
            trigger_copy_feedback(Some(idx), Some("Pasted"));
            refresh_strip();
        }
    }
}

fn transform_context_card(transform: TextTransform) {
    let Some(idx) = CONTEXT_CARD_IDX.get() else {
        return;
    };
    let backend = glaze_clipboard::native_backend();
    let res = with_controller(|ctrl| {
        let ok = ctrl
            .apply_transform_by_index(idx, transform, backend.as_ref())
            .ok()
            .flatten()
            .is_some();
        (ok, ctrl.toast_message.clone())
    });
    if let Some((true, toast)) = res {
        trigger_copy_feedback(Some(idx), toast.as_deref());
        schedule_auto_hide_after_copy();
    }
    refresh_strip();
}

/// Builds the full PastePal + v0.4 native `NSMenu` for clip `idx`, with monochrome vector
/// template icons on every row.
fn build_card_action_menu(
    mtm: MainThreadMarker,
    idx: usize,
    target: &CardContextMenuTarget,
) -> Option<Retained<NSMenu>> {
    CONTEXT_CARD_IDX.set(Some(idx));

    let info = with_controller(|ctrl| {
        ctrl.selected_index = idx;
        let clip = ctrl.visible_clips.get(idx)?;
        let in_queue = ctrl.queue_position(&clip.clip.id).is_some();
        let has_text = clip.clip.text_content.is_some();
        let is_link = clip.clip.kind == ClipKind::Link;
        let collections: Vec<(String, String)> = ctrl
            .collections
            .iter()
            .map(|c| {
                (
                    c.collection.name.clone(),
                    c.collection
                        .color_hex
                        .clone()
                        .unwrap_or_else(|| "#0A84FF".to_string()),
                )
            })
            .collect();
        Some((clip.clip.pinned, in_queue, has_text, is_link, collections))
    })
    .flatten()?;

    let (is_pinned, in_queue, has_text, is_link, collections) = info;
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Card"));
    let icon_sz = 15.0;

    let make_item = |title: &str,
                     action: Option<Sel>,
                     key: &str,
                     mask: NSEventModifierFlags,
                     icon: GlazeIcon|
     -> Retained<NSMenuItem> {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                action,
                &NSString::from_str(key),
            )
        };
        if !key.is_empty() {
            item.setKeyEquivalentModifierMask(mask);
        }
        item.setImage(Some(&icon_template_nsimage(icon, icon_sz)));
        if action.is_some() {
            unsafe { item.setTarget(Some(target)) };
        }
        item
    };

    // Copy & Paste group
    menu.addItem(&make_item(
        "Copy",
        Some(sel!(ctxCopy:)),
        "c",
        NSEventModifierFlags::Command,
        GlazeIcon::Copy,
    ));
    menu.addItem(&make_item(
        "Copy as Plain Text",
        Some(sel!(ctxCopyPlain:)),
        "c",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
        GlazeIcon::PlainText,
    ));
    if is_link {
        menu.addItem(&make_item(
            "Copy Clean URL",
            Some(sel!(ctxTransformStripUrl:)),
            "",
            NSEventModifierFlags::empty(),
            GlazeIcon::Link,
        ));
    }
    menu.addItem(&make_item(
        "Paste",
        Some(sel!(ctxPaste:)),
        "\r",
        NSEventModifierFlags::empty(),
        GlazeIcon::Paste,
    ));
    menu.addItem(&make_item(
        "Paste as Plain Text",
        Some(sel!(ctxPastePlain:)),
        "\r",
        NSEventModifierFlags::Shift,
        GlazeIcon::PlainText,
    ));
    menu.addItem(&make_item(
        if in_queue {
            "Remove from Queue"
        } else {
            "Add to Queue"
        },
        Some(sel!(ctxToggleQueue:)),
        "q",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
        GlazeIcon::Sparkles,
    ));

    menu.addItem(&NSMenuItem::separatorItem(mtm));

    // Add to collection submenu
    let col_parent = make_item(
        "Add to collection",
        None,
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Folder,
    );
    let col_sub = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Collections"));
    for (ci, (name, color_hex)) in collections.iter().enumerate() {
        let sub_item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(name),
                Some(sel!(ctxAddToPinboard:)),
                &NSString::from_str(""),
            )
        };
        sub_item.setTag(ci as isize);
        sub_item.setImage(Some(&colored_dot_nsimage(parse_hex_color(color_hex), 12.0)));
        unsafe { sub_item.setTarget(Some(target)) };
        col_sub.addItem(&sub_item);
    }
    if !collections.is_empty() {
        col_sub.addItem(&NSMenuItem::separatorItem(mtm));
    }
    let new_col_item = make_item(
        "New Collection",
        Some(sel!(ctxNewCollectionAndAdd:)),
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Plus,
    );
    col_sub.addItem(&new_col_item);
    col_parent.setSubmenu(Some(&col_sub));
    menu.addItem(&col_parent);

    menu.addItem(&NSMenuItem::separatorItem(mtm));

    // Detail / Edit / View / Pin / Transform / Vault group
    menu.addItem(&make_item(
        "Detail",
        Some(sel!(ctxDetail:)),
        "i",
        NSEventModifierFlags::Command,
        GlazeIcon::Info,
    ));
    if has_text {
        menu.addItem(&make_item(
            "Edit",
            Some(sel!(ctxEdit:)),
            "e",
            NSEventModifierFlags::Command,
            GlazeIcon::Edit,
        ));
    }
    menu.addItem(&make_item(
        "View",
        Some(sel!(ctxView:)),
        " ",
        NSEventModifierFlags::empty(),
        GlazeIcon::View,
    ));
    menu.addItem(&make_item(
        "View as Plain Text",
        Some(sel!(ctxViewPlain:)),
        " ",
        NSEventModifierFlags::Shift,
        GlazeIcon::PlainText,
    ));
    menu.addItem(&make_item(
        if is_pinned {
            "Unpin / Unlock"
        } else {
            "Pin / Lock"
        },
        Some(sel!(ctxTogglePin:)),
        "l",
        NSEventModifierFlags::Command,
        if is_pinned {
            GlazeIcon::PinFill
        } else {
            GlazeIcon::Pin
        },
    ));

    let transform_parent = make_item(
        "Transform",
        None,
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Transform,
    );
    let tf_sub = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Transform"));
    tf_sub.addItem(&make_item(
        "Strip Tracking URL",
        Some(sel!(ctxTransformStripUrl:)),
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Link,
    ));
    tf_sub.addItem(&make_item(
        "Trim Whitespace",
        Some(sel!(ctxTransformTrim:)),
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Sparkles,
    ));
    tf_sub.addItem(&make_item(
        "UPPERCASE",
        Some(sel!(ctxTransformUpper:)),
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Edit,
    ));
    tf_sub.addItem(&make_item(
        "lowercase",
        Some(sel!(ctxTransformLower:)),
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Edit,
    ));
    transform_parent.setSubmenu(Some(&tf_sub));
    menu.addItem(&transform_parent);

    menu.addItem(&make_item(
        "Save to Vault",
        Some(sel!(ctxSaveVault:)),
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Lock,
    ));

    menu.addItem(&NSMenuItem::separatorItem(mtm));

    menu.addItem(&make_item(
        "Delete",
        Some(sel!(ctxDelete:)),
        "\u{0008}",
        NSEventModifierFlags::empty(),
        GlazeIcon::Trash,
    ));

    Some(menu)
}

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazePanel"]
    pub struct GlazePanel;

    impl GlazePanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }

        /// Override AppKit's automatic frame clamping so flush-docked panels can sit
        /// cleanly at `screen.frame().origin.y` without macOS pushing the bottom dock upward.
        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain_frame_rect(
            &self,
            frame_rect: NSRect,
            _screen: Option<&NSScreen>,
        ) -> NSRect {
            frame_rect
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&AnyObject>) {
            hide_panel();
        }
    }
);

impl GlazePanel {
    /// Creates the default panel (used by smoke tests; `defer: true` for `< 100 ms` boot).
    pub fn create(mtm: MainThreadMarker, dark_mode: bool) -> Retained<Self> {
        let (panel, _, _, _, _, _, _) = Self::create_with_parts(mtm, dark_mode);
        panel
    }

    #[allow(clippy::type_complexity)]
    fn create_with_parts(
        mtm: MainThreadMarker,
        dark_mode: bool,
    ) -> (
        Retained<Self>,
        Retained<NSView>,
        Retained<NSTextField>,
        Retained<CardStripView>,
        Retained<SearchFieldDelegate>,
        Retained<CardContextMenuTarget>,
        Retained<PinboardMenuTarget>,
    ) {
        let frame = default_bottom_strip_frame(mtm);
        let style = NSWindowStyleMask::NonactivatingPanel
            | NSWindowStyleMask::FullSizeContentView
            | NSWindowStyleMask::Borderless;

        let panel: Retained<Self> = unsafe {
            msg_send![
                Self::alloc(mtm),
                initWithContentRect: frame,
                styleMask: style,
                backing: NSBackingStoreType::Buffered,
                defer: true
            ]
        };

        // Above macOS Dock (kCGDockWindowLevel = 20) and menu bar (24), below popup menus (101).
        const GLAZE_PANEL_LEVEL: isize = 27;
        panel.setLevel(GLAZE_PANEL_LEVEL);
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setHidesOnDeactivate(false);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary,
        );

        let content_rect = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(frame.size.width, frame.size.height),
        );
        let palette = ThemePalette::resolve_for_edge(
            GlazeTheme::LiquidGlaze,
            if dark_mode {
                glaze_core::theme::ColorMode::Dark
            } else {
                glaze_core::theme::ColorMode::Light
            },
            glaze_core::theme::AccentPreset::Cyan,
            dark_mode,
            system_reduce_transparency(),
            PanelEdge::Bottom,
            PanelFrameMode::FlushDocked,
        );
        let (glass_view, _kind) =
            create_themed_glass_view_for_edge(mtm, content_rect, &palette, PanelEdge::Bottom);

        let strip_view = CardStripView::new(mtm, content_rect);
        glass_view.addSubview(&strip_view);

        // Borderless NSTextField nested inside the custom Core Graphics frosted search capsule
        let (_, search_frame, _, _) = compute_search_capsule_geometry(
            PanelEdge::Bottom,
            content_rect.size,
            0.0,
            false,
            false,
        );
        let search_field = NSTextField::initWithFrame(NSTextField::alloc(mtm), search_frame);
        search_field.setPlaceholderString(Some(&NSString::from_str("Search clips…")));
        search_field.setBezeled(false);
        search_field.setBordered(false);
        search_field.setDrawsBackground(false);
        search_field.setFocusRingType(NSFocusRingType::None);
        search_field.setFont(Some(&NSFont::systemFontOfSize(12.5)));
        search_field.setHidden(true);
        let search_delegate = SearchFieldDelegate::new(mtm);
        unsafe {
            search_field.setDelegate(Some(ProtocolObject::from_ref(&*search_delegate)));
        }
        glass_view.addSubview(&search_field);

        panel.setContentView(Some(&glass_view));
        let ctx_target = CardContextMenuTarget::new(mtm);
        let pb_target = PinboardMenuTarget::new(mtm);
        (
            panel,
            glass_view,
            search_field,
            strip_view,
            search_delegate,
            ctx_target,
            pb_target,
        )
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeCardStripView"]
    pub struct CardStripView;

    impl CardStripView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty_rect: NSRect) {
            self.paint_all(dirty_rect);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let _ = handle_panel_key_event(event);
        }

        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, event: &NSEvent) {
            handle_panel_flags_changed(event);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.handle_mouse_down(event);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.handle_right_mouse_down(event);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.handle_mouse_moved(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            let had_hover = HOVER_POINT.get().is_some()
                || HOVER_CARD_IDX.get().is_some()
                || HOVER_HIT_IDX.get().is_some();
            HOVER_POINT.set(None);
            HOVER_CARD_IDX.set(None);
            HOVER_HIT_IDX.set(None);
            MOTION.with(|m| {
                let mut st = m.borrow_mut();
                if st.scrollbar_hold_ms <= 0.0 && st.scrollbar_alpha.target > 0.0 {
                    st.scrollbar_alpha.set_target(0.0);
                }
            });
            wake_animation_driver();
            if had_hover {
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let is_horiz =
                with_controller(|c| c.settings.panel_edge.is_horizontal()).unwrap_or(true);
            let dx = event.scrollingDeltaX();
            let dy = event.scrollingDeltaY();
            let delta = if is_horiz {
                if dx.abs() > dy.abs() { dx } else { dy }
            } else {
                dy
            };

            sync_scroll_bounds();
            let rm = effective_reduce_motion();
            let phase = event.phase();
            let mphase = event.momentumPhase();
            let ended = phase.contains(NSEventPhase::Ended)
                || phase.contains(NSEventPhase::Cancelled)
                || mphase.contains(NSEventPhase::Ended)
                || mphase.contains(NSEventPhase::Cancelled);
            let is_discrete = phase.is_empty() && mphase.is_empty();

            MOTION.with(|m| {
                let mut st = m.borrow_mut();
                if rm {
                    let next = (st.scroll.target - delta as f32).clamp(0.0, st.scroll.max_scroll);
                    st.scroll.scroll_to(next);
                } else {
                    st.scroll.is_dragging = !ended;
                    st.scroll.apply_wheel(-(delta as f32));
                }

                if ended {
                    st.scroll.release_overscroll();
                    st.scroll_idle_release_ms = None;
                } else if is_discrete {
                    st.scroll_idle_release_ms = Some(DISCRETE_WHEEL_RELEASE_MS);
                } else {
                    st.scroll_idle_release_ms = None;
                }

                if st.scroll.max_scroll > 2.0 {
                    st.scrollbar_alpha.set_target(1.0);
                    st.scrollbar_hold_ms = SCROLLBAR_HOLD_MS;
                }
            });

            wake_animation_driver();
        }
    }
);

impl CardStripView {
    pub fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let view: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: frame] };
        view.setWantsLayer(true);
        let opts = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                frame,
                opts,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        view
    }

    fn handle_mouse_moved(&self, event: &NSEvent) {
        let win_pt = event.locationInWindow();
        let pt = self.convertPoint_fromView(win_pt, None);
        HOVER_POINT.set(Some((pt.x, pt.y)));

        let (hovered_hit, hovered_card) = HIT_BOXES.with(|boxes| {
            let mut hit_idx = None;
            let mut card_idx = None;
            for (i, b) in boxes.borrow().iter().enumerate().rev() {
                if point_in_rect(pt, b.rect) {
                    if hit_idx.is_none() {
                        hit_idx = Some(i);
                    }
                    match b.action {
                        ChromeAction::SelectAndPasteCard(idx)
                        | ChromeAction::OpenCardMenu(idx, _)
                            if card_idx.is_none() =>
                        {
                            card_idx = Some(idx);
                        }
                        _ => {}
                    }
                }
            }
            (hit_idx, card_idx)
        });

        let prev_card = HOVER_CARD_IDX.get();
        // Briefly reveal the auto-hiding capsule scrollbar when entering the card strip
        if hovered_card.is_some() && prev_card.is_none() {
            let needs_wake = MOTION.with(|m| {
                let mut st = m.borrow_mut();
                if st.scroll.max_scroll > 2.0 {
                    st.scrollbar_alpha.set_target(1.0);
                    st.scrollbar_hold_ms = SCROLLBAR_HOLD_MS;
                    return true;
                }
                false
            });
            if needs_wake {
                wake_animation_driver();
            }
        }

        if hovered_hit != HOVER_HIT_IDX.get() || hovered_card != HOVER_CARD_IDX.get() {
            HOVER_HIT_IDX.set(hovered_hit);
            HOVER_CARD_IDX.set(hovered_card);
            self.setNeedsDisplay(true);
        }
    }

    fn handle_mouse_down(&self, event: &NSEvent) {
        let win_pt = event.locationInWindow();
        let pt = self.convertPoint_fromView(win_pt, None);
        let shift = event.modifierFlags().contains(NSEventModifierFlags::Shift);
        let click_count = event.clickCount();

        let matched = HIT_BOXES.with(|boxes| {
            for b in boxes.borrow().iter().rev() {
                if point_in_rect(pt, b.rect) {
                    return Some((b.rect, b.action.clone()));
                }
            }
            None
        });

        let Some((hit_rect, action)) = matched else {
            return;
        };

        match action {
            ChromeAction::SelectTab(tab) => {
                // Double-clicking a Pinboard pill opens its full management menu
                if click_count >= 2 {
                    if let ActiveTab::Collection(ref col_id) = tab {
                        if let Some(mtm) = MainThreadMarker::new() {
                            PANEL_UI.with(|slot| {
                                let binding = slot.borrow();
                                let Some(ui) = binding.as_ref() else {
                                    return;
                                };
                                if let Some(menu) = build_pinboard_menu(mtm, col_id, &ui._pb_target)
                                {
                                    let loc = NSPoint::new(
                                        hit_rect.origin.x,
                                        hit_rect.origin.y + hit_rect.size.height + 2.0,
                                    );
                                    menu.popUpMenuPositioningItem_atLocation_inView(
                                        None,
                                        loc,
                                        Some(self),
                                    );
                                }
                            });
                            return;
                        }
                    }
                }
                let (open_vault_unlock, locked_vault_now) = with_controller(|ctrl| {
                    let is_vault = tab == ActiveTab::Vault;
                    if is_vault
                        && ctrl.active_tab == ActiveTab::Vault
                        && ctrl.vault_session.is_unlocked()
                    {
                        ctrl.lock_vault();
                        return (false, true);
                    }
                    let _ = ctrl.set_tab(tab);
                    (is_vault && ctrl.vault_session.is_locked(), false)
                })
                .unwrap_or((false, false));
                scroll_strip_to_start();
                if locked_vault_now {
                    trigger_copy_feedback(None, Some("Vault locked"));
                    refresh_settings_window();
                }
                self.setNeedsDisplay(true);
                if open_vault_unlock {
                    open_unlock_vault_window();
                }
            }
            ChromeAction::CreatePinboard => {
                with_controller(|ctrl| {
                    let _ = ctrl.create_quick_pinboard();
                });
                self.setNeedsDisplay(true);
                refresh_settings_window();
            }
            ChromeAction::ToggleSearch => {
                let expanded = with_controller(|ctrl| ctrl.search_expanded).unwrap_or(false);
                if !expanded {
                    expand_and_focus_search();
                } else {
                    collapse_and_clear_search();
                }
            }
            ChromeAction::ClearSearch => {
                collapse_and_clear_search();
            }
            ChromeAction::CycleFilter => {
                with_controller(|ctrl| {
                    ctrl.cycle_kind_filter();
                });
                scroll_strip_to_start();
                self.setNeedsDisplay(true);
            }
            ChromeAction::TogglePin => {
                with_controller(|ctrl| {
                    ctrl.toggle_panel_pinned();
                });
                self.setNeedsDisplay(true);
                refresh_settings_window();
            }
            ChromeAction::CycleEdge => {
                with_controller(|ctrl| {
                    ctrl.cycle_panel_edge();
                });
                scroll_strip_to_start();
                apply_theme_and_layout();
                refresh_settings_window();
            }
            ChromeAction::ToggleFrameStyle => {
                with_controller(|ctrl| match ctrl.settings.theme {
                    GlazeTheme::LiquidGlaze => ctrl.set_theme(GlazeTheme::Pill),
                    GlazeTheme::Pill => ctrl.set_theme(GlazeTheme::LiquidGlaze),
                    _ => {
                        let next = match ctrl.settings.frame_mode {
                            PanelFrameMode::FlushDocked => PanelFrameMode::FloatingDeck,
                            PanelFrameMode::FloatingDeck => PanelFrameMode::FlushDocked,
                        };
                        ctrl.set_frame_mode(next);
                    }
                });
                apply_theme_and_layout();
                refresh_settings_window();
            }
            ChromeAction::OpenSettings => {
                open_settings_window();
            }
            ChromeAction::UnlockVault => {
                open_unlock_vault_window();
            }
            ChromeAction::BiometricUnlockVault => {
                crate::mac::detail_window::trigger_biometric_vault_unlock();
            }
            ChromeAction::LockVault => {
                with_controller(|ctrl| ctrl.lock_vault());
                trigger_copy_feedback(None, Some("Vault locked"));
                self.setNeedsDisplay(true);
                refresh_settings_window();
            }
            ChromeAction::ToggleVaultRevealAll => {
                let toast = with_controller(|ctrl| {
                    let revealed = ctrl.toggle_vault_reveal_all();
                    if revealed {
                        "Secrets revealed"
                    } else {
                        "Secrets masked"
                    }
                });
                if let Some(msg) = toast {
                    trigger_copy_feedback(None, Some(msg));
                }
                self.setNeedsDisplay(true);
            }
            ChromeAction::ToggleVaultItemReveal(item_id) => {
                with_controller(|ctrl| {
                    ctrl.toggle_vault_item_reveal(&item_id);
                });
                self.setNeedsDisplay(true);
            }
            ChromeAction::CopyVaultItem(idx) => {
                let backend = glaze_clipboard::native_backend();
                let res = with_controller(|ctrl| {
                    ctrl.selected_index = idx;
                    let ok = ctrl
                        .copy_vault_item_by_index(idx, backend.as_ref())
                        .unwrap_or(false);
                    (ok, ctrl.toast_message.clone())
                });
                if let Some((true, toast)) = res {
                    trigger_copy_feedback(Some(idx), toast.as_deref());
                    schedule_auto_hide_after_copy();
                }
                self.setNeedsDisplay(true);
            }
            ChromeAction::SaveSecretToVault => {
                let toast = with_controller(|ctrl| {
                    let _ = ctrl.save_ephemeral_secret_to_vault();
                    ctrl.toast_message.clone()
                })
                .flatten();
                trigger_copy_feedback(None, toast.as_deref());
                self.setNeedsDisplay(true);
            }
            ChromeAction::PasteNextQueue => {
                let backend = glaze_clipboard::native_backend();
                let res = with_controller(|ctrl| {
                    let pasted = ctrl
                        .paste_next_in_queue(shift, backend.as_ref())
                        .ok()
                        .flatten()
                        .is_some();
                    (
                        pasted,
                        pasted && ctrl.should_hide_after_paste(),
                        ctrl.toast_message.clone(),
                    )
                })
                .unwrap_or((false, false, None));
                if res.0 {
                    if res.1 {
                        perform_haptic_tap();
                        hide_panel();
                    } else {
                        trigger_copy_feedback(None, res.2.as_deref());
                        self.setNeedsDisplay(true);
                    }
                }
            }
            ChromeAction::ClearPasteQueue => {
                with_controller(|ctrl| {
                    ctrl.clear_paste_queue();
                });
                trigger_copy_feedback(None, Some("Paste Queue cleared"));
                self.setNeedsDisplay(true);
            }
            ChromeAction::OpenCardMenu(idx, gear_rect) => {
                let Some(mtm) = MainThreadMarker::new() else {
                    return;
                };
                self.setNeedsDisplay(true);
                PANEL_UI.with(|slot| {
                    let binding = slot.borrow();
                    let Some(ui) = binding.as_ref() else {
                        return;
                    };
                    if let Some(menu) = build_card_action_menu(mtm, idx, &ui._ctx_target) {
                        let loc = NSPoint::new(
                            gear_rect.origin.x,
                            gear_rect.origin.y + gear_rect.size.height + 2.0,
                        );
                        menu.popUpMenuPositioningItem_atLocation_inView(None, loc, Some(self));
                    }
                });
            }
            ChromeAction::SelectAndPasteCard(idx) => {
                let backend = glaze_clipboard::native_backend();
                let res = with_controller(|ctrl| {
                    if idx < ctrl.visible_clips.len() {
                        let ok = ctrl
                            .paste_clip_by_index(idx, shift, backend.as_ref())
                            .is_ok();
                        (ok, ok && ctrl.should_hide_after_paste())
                    } else {
                        (false, false)
                    }
                })
                .unwrap_or((false, false));
                if res.0 {
                    if res.1 {
                        perform_haptic_tap();
                        hide_panel();
                    } else {
                        trigger_copy_feedback(Some(idx), Some("Pasted"));
                        self.setNeedsDisplay(true);
                    }
                }
            }
        }
    }

    fn handle_right_mouse_down(&self, event: &NSEvent) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let win_pt = event.locationInWindow();
        let pt = self.convertPoint_fromView(win_pt, None);

        enum RightTarget {
            Card(usize),
            Pinboard(String),
        }

        let target = HIT_BOXES.with(|boxes| {
            for b in boxes.borrow().iter().rev() {
                if point_in_rect(pt, b.rect) {
                    match &b.action {
                        ChromeAction::SelectTab(ActiveTab::Collection(col_id)) => {
                            return Some(RightTarget::Pinboard(col_id.clone()));
                        }
                        ChromeAction::SelectAndPasteCard(idx)
                        | ChromeAction::OpenCardMenu(idx, _) => {
                            return Some(RightTarget::Card(*idx));
                        }
                        _ => {}
                    }
                }
            }
            None
        });

        let Some(target) = target else {
            return;
        };

        PANEL_UI.with(|slot| {
            let binding = slot.borrow();
            let Some(ui) = binding.as_ref() else {
                return;
            };
            match target {
                RightTarget::Pinboard(col_id) => {
                    if let Some(menu) = build_pinboard_menu(mtm, &col_id, &ui._pb_target) {
                        NSMenu::popUpContextMenu_withEvent_forView(&menu, event, self);
                    }
                }
                RightTarget::Card(idx) => {
                    if let Some(menu) = build_card_action_menu(mtm, idx, &ui._ctx_target) {
                        NSMenu::popUpContextMenu_withEvent_forView(&menu, event, self);
                    }
                }
            }
        });
    }

    fn paint_all(&self, dirty_rect: NSRect) {
        let Some(ns_ctx) = NSGraphicsContext::currentContext() else {
            return;
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let cg_ctx = ns_ctx.CGContext();
        let sys_dark = system_is_dark(mtm);
        let bounds = self.bounds();
        let hover_pt = HOVER_POINT.get().map(|(x, y)| NSPoint::new(x, y));
        let rm = effective_reduce_motion();

        HIT_BOXES.with(|b| b.borrow_mut().clear());

        let motion_snap = MOTION.with(|m| {
            let st = m.borrow();
            (
                st.scroll,
                st.scrollbar_alpha.value.clamp(0.0, 1.0) as f64,
                st.search_width_t.value.clamp(0.0, 1.0) as f64,
                st.search_opacity_t.value.clamp(0.0, 1.0) as f64,
                [
                    st.cmd_badge_springs[0].value,
                    st.cmd_badge_springs[1].value,
                    st.cmd_badge_springs[2].value,
                    st.cmd_badge_springs[3].value,
                    st.cmd_badge_springs[4].value,
                    st.cmd_badge_springs[5].value,
                    st.cmd_badge_springs[6].value,
                    st.cmd_badge_springs[7].value,
                    st.cmd_badge_springs[8].value,
                ],
                st.celebration.card_idx,
                st.celebration.press_scale.value as f64,
                st.celebration.shimmer_active,
                st.celebration.shimmer_elapsed_ms,
                st.celebration.border_pulse_active,
                st.celebration.border_pulse_elapsed_ms,
                st.celebration.toast_t.value.clamp(0.0, 1.0) as f64,
                st.celebration.toast_check_progress as f64,
                st.celebration.toast_text.clone(),
            )
        });
        let (
            scroll_phys,
            scrollbar_alpha,
            search_t,
            search_opacity,
            badge_vals,
            cel_card_idx,
            cel_press_scale,
            cel_shimmer_active,
            cel_shimmer_ms,
            cel_border_pulse_active,
            cel_border_pulse_ms,
            toast_t,
            toast_check_p,
            toast_text,
        ) = motion_snap;

        with_controller(|ctrl| {
            let palette = ctrl.palette(sys_dark);
            let edge = ctrl.settings.panel_edge;
            let density = ctrl.settings.density;
            let is_horiz = edge.is_horizontal();
            let chrome_h = if is_horiz {
                CHROME_H_HORIZ
            } else {
                CHROME_H_VERT
            };
            let (content_len, viewport_len, _, _, _) = compute_strip_metrics(
                bounds.size.width,
                bounds.size.height,
                is_horiz,
                density,
                ctrl.visible_clips.len(),
                ctrl.ephemeral_secret.is_some(),
            );

            // Keep scroll bounds exact during paint
            MOTION.with(|m| {
                m.borrow_mut().scroll.set_bounds(content_len, viewport_len);
            });

            // Subtle specular inner-edge highlight rim (respecting flush vs floating geometry)
            let spec = palette.specular_rim.to_f32_array();
            let rim_rgba = (
                f64::from(spec[0]),
                f64::from(spec[1]),
                f64::from(spec[2]),
                f64::from(spec[3]) * 0.75,
            );
            let r_inset = f64::from(palette.panel_radius);
            match edge {
                PanelEdge::Bottom => fill_rect(
                    &cg_ctx,
                    CGRect::new(
                        CGPoint::new(r_inset, 0.0),
                        CGSize::new((bounds.size.width - r_inset * 2.0).max(0.0), 1.0),
                    ),
                    rim_rgba,
                ),
                PanelEdge::Top => fill_rect(
                    &cg_ctx,
                    CGRect::new(
                        CGPoint::new(r_inset, bounds.size.height - 1.0),
                        CGSize::new((bounds.size.width - r_inset * 2.0).max(0.0), 1.0),
                    ),
                    rim_rgba,
                ),
                PanelEdge::Left => fill_rect(
                    &cg_ctx,
                    CGRect::new(
                        CGPoint::new(bounds.size.width - 1.0, r_inset),
                        CGSize::new(1.0, (bounds.size.height - r_inset * 2.0).max(0.0)),
                    ),
                    rim_rgba,
                ),
                PanelEdge::Right => fill_rect(
                    &cg_ctx,
                    CGRect::new(
                        CGPoint::new(0.0, r_inset),
                        CGSize::new(1.0, (bounds.size.height - r_inset * 2.0).max(0.0)),
                    ),
                    rim_rgba,
                ),
            }

            // Global feedback (cel_card_idx == None) renders inside the chrome bar (ADR-035)
            let global_toast: Option<(&str, f64, f64)> = if cel_card_idx.is_none() {
                if toast_t > 0.01 && !toast_text.is_empty() {
                    Some((toast_text.as_str(), toast_t, toast_check_p))
                } else if let Some(ref fallback) = ctrl.toast_message {
                    if fallback.is_empty() {
                        None
                    } else {
                        Some((fallback.as_str(), 1.0, 1.0))
                    }
                } else {
                    None
                }
            } else {
                None
            };

            // 1. Borderless Vector Chrome Toolbar + Morphing Search Capsule + Paste Queue Pill + Global Feedback Pill
            paint_chrome_bar(
                &cg_ctx,
                ctrl,
                &palette,
                bounds.size,
                edge,
                hover_pt,
                search_t,
                search_opacity,
                global_toast,
                rm,
            );

            let mut content_top = chrome_h + 4.0;

            // 2. Secret Guard top banner (vector Shield icon, zero emoji)
            if let Some(ref secret) = ctrl.ephemeral_secret {
                let banner_rect = CGRect::new(
                    CGPoint::new(14.0, content_top),
                    CGSize::new(bounds.size.width - 28.0, BANNER_HEIGHT),
                );
                fill_rounded_rect(&cg_ctx, banner_rect, 10.0, (0.95, 0.28, 0.25, 0.20));
                stroke_rounded_rect(&cg_ctx, banner_rect, 10.0, (0.95, 0.35, 0.30, 0.65), 1.0);
                draw_icon(
                    &cg_ctx,
                    GlazeIcon::Shield,
                    CGRect::new(
                        CGPoint::new(24.0, content_top + 12.0),
                        CGSize::new(16.0, 16.0),
                    ),
                    (0.98, 0.42, 0.38, 1.0),
                );
                let label = format!(
                    "Secret Guard ({:?}) · {} — Click to Save to Vault",
                    secret.kind, secret.masked_preview
                );
                draw_text_styled(
                    &label,
                    NSRect::new(
                        NSPoint::new(46.0, content_top + 11.0),
                        NSSize::new((bounds.size.width - 68.0).max(60.0), 18.0),
                    ),
                    12.0,
                    true,
                    false,
                    NSTextAlignment::Left,
                    rgba_to_nscolor(palette.text_primary.to_f32_array()),
                );
                register_hit(banner_rect, ChromeAction::SaveSecretToVault);
                content_top += BANNER_HEIGHT + 8.0;
            }

            // 3. Vault Tab (Locked CTA OR Unlocked interactive secret cards)
            if ctrl.active_tab == ActiveTab::Vault {
                if ctrl.vault_session.is_locked() {
                    let cx = bounds.size.width * 0.5;
                    let cy = content_top + ((bounds.size.height - content_top - 12.0) * 0.5);
                    let badge_r =
                        CGRect::new(CGPoint::new(cx - 18.0, cy - 54.0), CGSize::new(36.0, 36.0));
                    let blue_c = palette.accent.to_f32_array();
                    fill_rounded_rect(
                        &cg_ctx,
                        badge_r,
                        10.0,
                        (
                            f64::from(blue_c[0]),
                            f64::from(blue_c[1]),
                            f64::from(blue_c[2]),
                            0.18,
                        ),
                    );
                    draw_icon(
                        &cg_ctx,
                        GlazeIcon::Lock,
                        CGRect::new(
                            CGPoint::new(badge_r.origin.x + 9.0, badge_r.origin.y + 9.0),
                            CGSize::new(18.0, 18.0),
                        ),
                        (
                            f64::from(blue_c[0]),
                            f64::from(blue_c[1]),
                            f64::from(blue_c[2]),
                            1.0,
                        ),
                    );
                    draw_text_styled(
                        "Encrypted Vault is Locked",
                        NSRect::new(
                            NSPoint::new(cx - 160.0, cy - 10.0),
                            NSSize::new(320.0, 20.0),
                        ),
                        14.0,
                        true,
                        false,
                        NSTextAlignment::Center,
                        rgba_to_nscolor(palette.text_primary.to_f32_array()),
                    );
                    draw_text_styled(
                        "Argon2id + XChaCha20-Poly1305 · Click below to unlock your secrets",
                        NSRect::new(
                            NSPoint::new(cx - 220.0, cy + 12.0),
                            NSSize::new(440.0, 16.0),
                        ),
                        11.5,
                        false,
                        false,
                        NSTextAlignment::Center,
                        rgba_to_nscolor(palette.text_muted.to_f32_array()),
                    );
                    let has_kc = crate::mac::keychain::MacSecretStore::new().has_keychain_entry();
                    if has_kc {
                        let bio = crate::mac::keychain::biometry_label();
                        let bio_rect = CGRect::new(
                            CGPoint::new(cx - 144.0, cy + 36.0),
                            CGSize::new(152.0, 30.0),
                        );
                        fill_rounded_rect(
                            &cg_ctx,
                            bio_rect,
                            15.0,
                            (
                                f64::from(blue_c[0]),
                                f64::from(blue_c[1]),
                                f64::from(blue_c[2]),
                                1.0,
                            ),
                        );
                        draw_text_styled(
                            &format!("Unlock with {bio}"),
                            NSRect::new(
                                NSPoint::new(bio_rect.origin.x, bio_rect.origin.y + 6.5),
                                NSSize::new(bio_rect.size.width, 18.0),
                            ),
                            12.0,
                            true,
                            false,
                            NSTextAlignment::Center,
                            NSColor::whiteColor(),
                        );
                        register_hit(bio_rect, ChromeAction::BiometricUnlockVault);

                        let pass_rect = CGRect::new(
                            CGPoint::new(cx + 16.0, cy + 36.0),
                            CGSize::new(128.0, 30.0),
                        );
                        let card_bg = palette.card_bg.to_f32_array();
                        fill_rounded_rect(
                            &cg_ctx,
                            pass_rect,
                            15.0,
                            (
                                f64::from(card_bg[0]),
                                f64::from(card_bg[1]),
                                f64::from(card_bg[2]),
                                0.92,
                            ),
                        );
                        draw_text_styled(
                            "Use Passphrase",
                            NSRect::new(
                                NSPoint::new(pass_rect.origin.x, pass_rect.origin.y + 6.5),
                                NSSize::new(pass_rect.size.width, 18.0),
                            ),
                            12.0,
                            true,
                            false,
                            NSTextAlignment::Center,
                            rgba_to_nscolor(palette.text_primary.to_f32_array()),
                        );
                        register_hit(pass_rect, ChromeAction::UnlockVault);
                    } else {
                        let btn_rect = CGRect::new(
                            CGPoint::new(cx - 68.0, cy + 36.0),
                            CGSize::new(136.0, 30.0),
                        );
                        fill_rounded_rect(
                            &cg_ctx,
                            btn_rect,
                            15.0,
                            (
                                f64::from(blue_c[0]),
                                f64::from(blue_c[1]),
                                f64::from(blue_c[2]),
                                1.0,
                            ),
                        );
                        draw_text_styled(
                            "Unlock Vault",
                            NSRect::new(
                                NSPoint::new(btn_rect.origin.x, btn_rect.origin.y + 6.5),
                                NSSize::new(btn_rect.size.width, 18.0),
                            ),
                            12.5,
                            true,
                            false,
                            NSTextAlignment::Center,
                            NSColor::whiteColor(),
                        );
                        register_hit(btn_rect, ChromeAction::UnlockVault);
                    }
                    return;
                }

                if ctrl.vault_items.is_empty() {
                    let cx = bounds.size.width * 0.5;
                    let cy = content_top + ((bounds.size.height - content_top - 12.0) * 0.5);
                    draw_text_styled(
                        "Vault is Unlocked — right-click any clip and choose \"Save to Vault\"",
                        NSRect::new(
                            NSPoint::new(20.0, cy - 12.0),
                            NSSize::new(bounds.size.width - 40.0, 20.0),
                        ),
                        13.0,
                        false,
                        false,
                        NSTextAlignment::Center,
                        rgba_to_nscolor(palette.text_muted.to_f32_array()),
                    );
                    let lock_rect =
                        CGRect::new(CGPoint::new(cx - 52.0, cy + 16.0), CGSize::new(104.0, 26.0));
                    let card_bg = palette.card_bg.to_f32_array();
                    fill_rounded_rect(
                        &cg_ctx,
                        lock_rect,
                        13.0,
                        (
                            f64::from(card_bg[0]),
                            f64::from(card_bg[1]),
                            f64::from(card_bg[2]),
                            0.9,
                        ),
                    );
                    draw_text_styled(
                        "Lock Vault",
                        NSRect::new(
                            NSPoint::new(lock_rect.origin.x, lock_rect.origin.y + 5.0),
                            NSSize::new(lock_rect.size.width, 16.0),
                        ),
                        11.5,
                        true,
                        false,
                        NSTextAlignment::Center,
                        rgba_to_nscolor(palette.text_primary.to_f32_array()),
                    );
                    register_hit(lock_rect, ChromeAction::LockVault);
                    return;
                }

                // Render unlocked Vault secret cards (masked by default or Smart Safe Preview
                // via per-card Eye / chrome Reveal toggle; click or ⌘C copies with 20s auto-clear)
                let now_ms = AppController::now_ms();
                let (cw, ch_raw) = density.horizontal_card_size();
                let cw = f64::from(cw);
                let ch =
                    f64::from(ch_raw).min((bounds.size.height - content_top - 12.0).max(120.0));
                let mut x = 14.0 - f64::from(scroll_phys.offset);
                let blue_c = palette.accent.to_f32_array();
                let card_bg = palette.card_bg.to_f32_array();
                let border_c = palette.card_border.to_f32_array();
                let vault_count = ctrl.vault_items.len();
                for idx in 0..vault_count {
                    let (item_id, item_label, item_updated_at) = {
                        let item = &ctrl.vault_items[idx];
                        (item.id.clone(), item.label.clone(), item.updated_at)
                    };
                    let revealed = ctrl.is_vault_item_revealed(&item_id);
                    let safe_preview = if revealed {
                        ctrl.vault_item_safe_preview(idx)
                    } else {
                        None
                    };
                    let card_rect = CGRect::new(CGPoint::new(x, content_top), CGSize::new(cw, ch));
                    let selected = idx == ctrl.selected_index;
                    fill_rounded_rect(
                        &cg_ctx,
                        card_rect,
                        14.0,
                        (
                            f64::from(card_bg[0]),
                            f64::from(card_bg[1]),
                            f64::from(card_bg[2]),
                            f64::from(card_bg[3]),
                        ),
                    );
                    stroke_rounded_rect(
                        &cg_ctx,
                        card_rect,
                        14.0,
                        if selected {
                            (
                                f64::from(blue_c[0]),
                                f64::from(blue_c[1]),
                                f64::from(blue_c[2]),
                                1.0,
                            )
                        } else {
                            (
                                f64::from(border_c[0]),
                                f64::from(border_c[1]),
                                f64::from(border_c[2]),
                                f64::from(border_c[3]),
                            )
                        },
                        if selected { 1.8 } else { 1.0 },
                    );
                    draw_icon(
                        &cg_ctx,
                        if revealed {
                            GlazeIcon::Unlock
                        } else {
                            GlazeIcon::Lock
                        },
                        CGRect::new(
                            CGPoint::new(x + 12.0, content_top + 12.0),
                            CGSize::new(16.0, 16.0),
                        ),
                        (
                            f64::from(blue_c[0]),
                            f64::from(blue_c[1]),
                            f64::from(blue_c[2]),
                            1.0,
                        ),
                    );
                    draw_text_styled(
                        &format_card_relative_time(item_updated_at, now_ms),
                        NSRect::new(
                            NSPoint::new(x + cw - 88.0, content_top + 12.0),
                            NSSize::new(76.0, 15.0),
                        ),
                        10.5,
                        false,
                        true,
                        NSTextAlignment::Right,
                        rgba_to_nscolor(palette.text_muted.to_f32_array()),
                    );
                    draw_text_styled(
                        &item_label,
                        NSRect::new(
                            NSPoint::new(x + 12.0, content_top + 38.0),
                            NSSize::new(cw - 24.0, 20.0),
                        ),
                        13.0,
                        true,
                        false,
                        NSTextAlignment::Left,
                        rgba_to_nscolor(palette.text_primary.to_f32_array()),
                    );
                    if let Some(preview_text) = safe_preview.as_deref().filter(|s| !s.is_empty()) {
                        draw_text_styled(
                            preview_text,
                            NSRect::new(
                                NSPoint::new(x + 12.0, content_top + 62.0),
                                NSSize::new(cw - 24.0, (ch - 96.0).max(34.0)),
                            ),
                            12.0,
                            false,
                            true,
                            NSTextAlignment::Left,
                            rgba_to_nscolor(palette.text_primary.to_f32_array()),
                        );
                    } else {
                        draw_text_styled(
                            "••••••••••••",
                            NSRect::new(
                                NSPoint::new(x + 12.0, content_top + 68.0),
                                NSSize::new(cw - 24.0, 20.0),
                            ),
                            14.0,
                            false,
                            true,
                            NSTextAlignment::Left,
                            rgba_to_nscolor(palette.text_muted.to_f32_array()),
                        );
                    }
                    draw_text_styled(
                        "Click or ⌘C to copy (20s clear)",
                        NSRect::new(
                            NSPoint::new(x + 12.0, content_top + ch - 25.0),
                            NSSize::new((cw - 48.0).max(60.0), 15.0),
                        ),
                        10.0,
                        false,
                        false,
                        NSTextAlignment::Left,
                        rgba_to_nscolor(palette.text_muted.to_f32_array()),
                    );
                    // Card click copies the secret; register Eye button AFTER so Eye wins hit-test
                    register_hit(card_rect, ChromeAction::CopyVaultItem(idx));

                    let eye_rect = CGRect::new(
                        CGPoint::new(x + cw - 34.0, content_top + ch - 31.0),
                        CGSize::new(26.0, 24.0),
                    );
                    let eye_hovered = hover_pt.is_some_and(|pt| point_in_rect(pt, eye_rect));
                    if revealed {
                        fill_rounded_rect(
                            &cg_ctx,
                            eye_rect,
                            7.0,
                            (
                                f64::from(blue_c[0]),
                                f64::from(blue_c[1]),
                                f64::from(blue_c[2]),
                                if eye_hovered { 0.28 } else { 0.18 },
                            ),
                        );
                    } else if eye_hovered {
                        fill_rounded_rect(
                            &cg_ctx,
                            eye_rect,
                            7.0,
                            hover_wash_rgba(palette.is_light),
                        );
                    }
                    let eye_tint = if revealed {
                        (
                            f64::from(blue_c[0]),
                            f64::from(blue_c[1]),
                            f64::from(blue_c[2]),
                            1.0,
                        )
                    } else if eye_hovered {
                        let p = palette.text_primary.to_f32_array();
                        (f64::from(p[0]), f64::from(p[1]), f64::from(p[2]), 1.0)
                    } else {
                        icon_default_rgba(&palette)
                    };
                    draw_icon(
                        &cg_ctx,
                        GlazeIcon::Eye,
                        CGRect::new(
                            CGPoint::new(eye_rect.origin.x + 5.5, eye_rect.origin.y + 4.5),
                            CGSize::new(15.0, 15.0),
                        ),
                        eye_tint,
                    );
                    register_hit(eye_rect, ChromeAction::ToggleVaultItemReveal(item_id));
                    x += cw + CARD_GAP;
                }
                return;
            }

            // 3b. Empty state for History / Favorites / Pinboard tabs
            if ctrl.visible_clips.is_empty() {
                let msg = if ctrl.search_query.is_empty() {
                    "No clips yet — copy anything (⌘C) and press ⌘⇧V"
                } else {
                    "No clips match your search"
                };
                draw_text_styled(
                    msg,
                    NSRect::new(
                        NSPoint::new(20.0, content_top + 44.0),
                        NSSize::new(bounds.size.width - 40.0, 24.0),
                    ),
                    13.0,
                    false,
                    false,
                    NSTextAlignment::Left,
                    rgba_to_nscolor(palette.text_muted.to_f32_array()),
                );
                return;
            }

            // 4. Tactile Cards (Horizontal strip OR Vertical stack)
            let now_ms = AppController::now_ms();
            let scroll = f64::from(scroll_phys.offset);
            let hovered_card = HOVER_CARD_IDX.get();
            let always_show_badges = ctrl.settings.always_show_shortcuts;

            let strip_clip = CGRect::new(
                CGPoint::new(0.0, content_top - 2.0),
                CGSize::new(
                    bounds.size.width,
                    (bounds.size.height - content_top + 2.0).max(40.0),
                ),
            );
            CGContext::save_g_state(Some(&cg_ctx));
            CGContext::clip_to_rect(Some(&cg_ctx), strip_clip);

            if is_horiz {
                let (cw, _) = density.horizontal_card_size();
                let cw = f64::from(cw);
                let ch = (bounds.size.height - content_top - 12.0).max(120.0);
                let mut x = 14.0 - scroll;

                for (idx, stored) in ctrl.visible_clips.iter().enumerate() {
                    let card_rect = CGRect::new(CGPoint::new(x, content_top), CGSize::new(cw, ch));
                    if card_rect.origin.x + card_rect.size.width < dirty_rect.origin.x - 16.0 {
                        x += cw + CARD_GAP;
                        continue;
                    }
                    if card_rect.origin.x > dirty_rect.origin.x + dirty_rect.size.width + 16.0 {
                        break;
                    }
                    let badge_t = if idx < 9 {
                        if always_show_badges {
                            1.0
                        } else {
                            f64::from(badge_vals[idx].clamp(0.0, 1.0))
                        }
                    } else {
                        0.0
                    };
                    let q_pos = ctrl.queue_position(&stored.clip.id);
                    let press_s = if cel_card_idx == Some(idx) && !rm {
                        cel_press_scale
                    } else {
                        1.0
                    };
                    let shimmer_t = if cel_card_idx == Some(idx) && cel_shimmer_active && !rm {
                        Some((cel_shimmer_ms / SHIMMER_DURATION_MS).clamp(0.0, 1.0))
                    } else {
                        None
                    };
                    let border_pulse_t = if cel_card_idx == Some(idx) && cel_border_pulse_active {
                        Some(
                            (cel_border_pulse_ms / BORDER_PULSE_DURATION_MS).clamp(0.0, 1.0) as f64,
                        )
                    } else {
                        None
                    };
                    let card_stamp =
                        if cel_card_idx == Some(idx) && toast_t > 0.01 && !toast_text.is_empty() {
                            Some((toast_text.as_str(), toast_t, toast_check_p))
                        } else {
                            None
                        };
                    paint_card(
                        &cg_ctx,
                        card_rect,
                        idx,
                        stored,
                        &ctrl.device_id,
                        idx == ctrl.selected_index,
                        hovered_card == Some(idx),
                        hover_pt,
                        &palette,
                        now_ms,
                        badge_t,
                        q_pos,
                        press_s,
                        shimmer_t,
                        border_pulse_t,
                        card_stamp,
                        rm,
                    );
                    x += cw + CARD_GAP;
                }
            } else {
                let cw = (bounds.size.width - 28.0).max(200.0);
                let ch = f64::from(density.vertical_card_height());
                let mut y = content_top - scroll;

                for (idx, stored) in ctrl.visible_clips.iter().enumerate() {
                    let card_rect = CGRect::new(CGPoint::new(14.0, y), CGSize::new(cw, ch));
                    if card_rect.origin.y + card_rect.size.height < content_top - 16.0 {
                        y += ch + CARD_GAP;
                        continue;
                    }
                    if card_rect.origin.y > bounds.size.height + 16.0 {
                        break;
                    }
                    let badge_t = if idx < 9 {
                        if always_show_badges {
                            1.0
                        } else {
                            f64::from(badge_vals[idx].clamp(0.0, 1.0))
                        }
                    } else {
                        0.0
                    };
                    let q_pos = ctrl.queue_position(&stored.clip.id);
                    let press_s = if cel_card_idx == Some(idx) && !rm {
                        cel_press_scale
                    } else {
                        1.0
                    };
                    let shimmer_t = if cel_card_idx == Some(idx) && cel_shimmer_active && !rm {
                        Some((cel_shimmer_ms / SHIMMER_DURATION_MS).clamp(0.0, 1.0))
                    } else {
                        None
                    };
                    let border_pulse_t = if cel_card_idx == Some(idx) && cel_border_pulse_active {
                        Some(
                            (cel_border_pulse_ms / BORDER_PULSE_DURATION_MS).clamp(0.0, 1.0) as f64,
                        )
                    } else {
                        None
                    };
                    let card_stamp =
                        if cel_card_idx == Some(idx) && toast_t > 0.01 && !toast_text.is_empty() {
                            Some((toast_text.as_str(), toast_t, toast_check_p))
                        } else {
                            None
                        };
                    paint_card(
                        &cg_ctx,
                        card_rect,
                        idx,
                        stored,
                        &ctrl.device_id,
                        idx == ctrl.selected_index,
                        hovered_card == Some(idx),
                        hover_pt,
                        &palette,
                        now_ms,
                        badge_t,
                        q_pos,
                        press_s,
                        shimmer_t,
                        border_pulse_t,
                        card_stamp,
                        rm,
                    );
                    y += ch + CARD_GAP;
                }
            }

            // 5. Dynamic 28pt edge scroll-fade gradients (ONLY when can_scroll_start / can_scroll_end)
            paint_edge_scroll_fades(&cg_ctx, strip_clip, is_horiz, &scroll_phys, &palette);

            CGContext::restore_g_state(Some(&cg_ctx));

            // 6. Auto-hiding 3pt capsule scrollbar thumb tucked into the 12pt bottom gutter (ADR-034)
            paint_capsule_scrollbar(
                &cg_ctx,
                bounds.size,
                content_top,
                is_horiz,
                &scroll_phys,
                viewport_len,
                content_len,
                scrollbar_alpha,
                palette.is_light,
            );
        });
    }
}

fn active_blue(is_light: bool) -> (f64, f64, f64, f64) {
    if is_light {
        (0.0, 122.0 / 255.0, 1.0, 1.0) // #007AFF
    } else {
        (10.0 / 255.0, 132.0 / 255.0, 1.0, 1.0) // #0A84FF
    }
}

fn prism_violet() -> (f64, f64, f64, f64) {
    (139.0 / 255.0, 92.0 / 255.0, 246.0 / 255.0, 1.0) // #8B5CF6
}

fn hover_wash_rgba(is_light: bool) -> (f64, f64, f64, f64) {
    if is_light {
        (0.0, 0.0, 0.0, 0.07)
    } else {
        (1.0, 1.0, 1.0, 0.10)
    }
}

fn icon_default_rgba(palette: &ThemePalette) -> (f64, f64, f64, f64) {
    let s = palette.text_secondary.to_f32_array();
    (f64::from(s[0]), f64::from(s[1]), f64::from(s[2]), 0.92)
}

#[allow(clippy::too_many_arguments)]
fn draw_borderless_icon_button(
    ctx: &CGContext,
    rect: CGRect,
    icon: GlazeIcon,
    icon_size: CGFloat,
    active: bool,
    hovered: bool,
    palette: &ThemePalette,
) {
    if hovered {
        fill_rounded_rect(ctx, rect, 7.0, hover_wash_rgba(palette.is_light));
    }
    let tint = if active {
        active_blue(palette.is_light)
    } else if hovered {
        let p = palette.text_primary.to_f32_array();
        (f64::from(p[0]), f64::from(p[1]), f64::from(p[2]), 1.0)
    } else {
        icon_default_rgba(palette)
    };
    let icon_rect = CGRect::new(
        CGPoint::new(
            rect.origin.x + (rect.size.width - icon_size) * 0.5,
            rect.origin.y + (rect.size.height - icon_size) * 0.5,
        ),
        CGSize::new(icon_size, icon_size),
    );
    draw_icon(ctx, icon, icon_rect, tint);
}

#[allow(clippy::too_many_arguments)]
fn draw_nav_tab_pill(
    ctx: &CGContext,
    rect: CGRect,
    label: Option<&str>,
    icon: Option<GlazeIcon>,
    dot_hex: Option<&str>,
    active: bool,
    hovered: bool,
    palette: &ThemePalette,
) {
    let radius = rect.size.height * 0.5;
    if active {
        fill_rounded_rect(ctx, rect, radius, active_blue(palette.is_light));
    } else if hovered {
        fill_rounded_rect(ctx, rect, radius, hover_wash_rgba(palette.is_light));
    }

    let content_rgba = if active {
        (1.0, 1.0, 1.0, 1.0)
    } else {
        let c = palette.text_primary.to_f32_array();
        (f64::from(c[0]), f64::from(c[1]), f64::from(c[2]), 0.88)
    };

    let mut x = rect.origin.x + 10.0;
    if let Some(ic) = icon {
        let sz = 14.0;
        let icon_x = if label.is_none() {
            rect.origin.x + (rect.size.width - sz) * 0.5
        } else {
            x
        };
        let icon_rgba = if active {
            (1.0, 1.0, 1.0, 1.0)
        } else if let Some(hex) = dot_hex {
            parse_hex_color(hex)
        } else {
            content_rgba
        };
        let ir = CGRect::new(
            CGPoint::new(icon_x, rect.origin.y + (rect.size.height - sz) * 0.5),
            CGSize::new(sz, sz),
        );
        draw_icon(ctx, ic, ir, icon_rgba);
        x += sz + 6.0;
    } else if let Some(hex) = dot_hex {
        let dot = if active {
            (1.0, 1.0, 1.0, 0.92)
        } else {
            parse_hex_color(hex)
        };
        fill_rounded_rect(
            ctx,
            CGRect::new(
                CGPoint::new(x, rect.origin.y + (rect.size.height - 7.0) * 0.5),
                CGSize::new(7.0, 7.0),
            ),
            3.5,
            dot,
        );
        x += 12.0;
    }

    if let Some(text) = label {
        let color = NSColor::colorWithSRGBRed_green_blue_alpha(
            content_rgba.0,
            content_rgba.1,
            content_rgba.2,
            content_rgba.3,
        );
        draw_text_styled(
            text,
            NSRect::new(
                NSPoint::new(x, rect.origin.y + (rect.size.height - 15.0) * 0.5),
                NSSize::new((rect.origin.x + rect.size.width - x - 6.0).max(12.0), 16.0),
            ),
            12.0,
            active,
            false,
            NSTextAlignment::Left,
            color,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_chrome_bar(
    ctx: &CGContext,
    ctrl: &AppController,
    palette: &ThemePalette,
    size: NSSize,
    edge: PanelEdge,
    hover_pt: Option<NSPoint>,
    search_t: f64,
    search_opacity: f64,
    global_toast: Option<(&str, f64, f64)>,
    reduce_motion: bool,
) {
    let width = size.width;
    let is_horiz = edge.is_horizontal();
    let is_hovered = |r: CGRect| hover_pt.is_some_and(|pt| point_in_rect(pt, r));
    let has_filter = ctrl.filter.kind.is_some();
    let has_query = !ctrl.search_query.is_empty();

    let (cap_rect, _, clear_rect, count_rect) =
        compute_search_capsule_geometry(edge, size, search_t, has_filter, has_query);
    let search_morphing = search_t > 0.02;

    // Paste Queue pill reserve when queue non-empty + Vault unlocked controls reserve (ADR-041)
    let q_len = ctrl.paste_queue.len();
    let vault_unlocked_active =
        ctrl.active_tab == ActiveTab::Vault && ctrl.vault_session.is_unlocked();
    let queue_reserve = if is_horiz && q_len > 0 { 164.0 } else { 0.0 };
    let vault_reserve = if is_horiz && vault_unlocked_active {
        146.0
    } else {
        0.0
    };

    // --- Left Cluster: History, Favorites, Pinboards, Plus, Vault ---
    let mut lx = 14.0;
    let ly = 8.0;
    let pill_h = 28.0;
    let right_limit = if is_horiz {
        if search_morphing {
            cap_rect.origin.x - 10.0
        } else {
            width - 236.0
        }
    } else {
        width - 14.0
    };
    let left_limit = if is_horiz {
        (right_limit - queue_reserve - vault_reserve).max(190.0)
    } else {
        width - 78.0
    };

    // 1. History
    let hist_w = if is_horiz { 84.0 } else { 78.0 };
    let hist_r = CGRect::new(CGPoint::new(lx, ly), CGSize::new(hist_w, pill_h));
    draw_nav_tab_pill(
        ctx,
        hist_r,
        Some("History"),
        Some(GlazeIcon::Clock),
        None,
        ctrl.active_tab == ActiveTab::History,
        is_hovered(hist_r),
        palette,
    );
    register_hit(hist_r, ChromeAction::SelectTab(ActiveTab::History));
    lx += hist_w + 4.0;

    // 2. Favorites
    let fav_active = ctrl.active_tab == ActiveTab::Favorites;
    let (fav_w, fav_label) = if is_horiz {
        (92.0, Some("Favorites"))
    } else {
        (32.0, None)
    };
    let fav_r = CGRect::new(CGPoint::new(lx, ly), CGSize::new(fav_w, pill_h));
    draw_nav_tab_pill(
        ctx,
        fav_r,
        fav_label,
        Some(if fav_active {
            GlazeIcon::StarFill
        } else {
            GlazeIcon::Star
        }),
        None,
        fav_active,
        is_hovered(fav_r),
        palette,
    );
    register_hit(fav_r, ChromeAction::SelectTab(ActiveTab::Favorites));
    lx += fav_w + 4.0;

    // 3. Pinboard pills (colored dot OR custom GlazeIcon tinted with pinboard color; right-click or double-click manages!)
    let max_pinboards = if is_horiz { 5 } else { 2 };
    for col in ctrl.collections.iter().take(max_pinboards) {
        let custom_icon = col
            .collection
            .icon
            .as_deref()
            .filter(|ic| !ic.eq_ignore_ascii_case("folder"))
            .map(|ic| pinboard_icon_from_name(Some(ic)));
        let extra = if custom_icon.is_some() { 34.0 } else { 30.0 };
        let w = (col.collection.name.chars().count() as f64 * 6.8 + extra).clamp(62.0, 128.0);
        if lx + w > left_limit {
            break;
        }
        let r = CGRect::new(CGPoint::new(lx, ly), CGSize::new(w, pill_h));
        let tab = ActiveTab::Collection(col.collection.id.clone());
        draw_nav_tab_pill(
            ctx,
            r,
            Some(&col.collection.name),
            custom_icon,
            Some(col.collection.color_hex.as_deref().unwrap_or("#0A84FF")),
            ctrl.active_tab == tab,
            is_hovered(r),
            palette,
        );
        register_hit(r, ChromeAction::SelectTab(tab));
        lx += w + 4.0;
    }

    // 4. Borderless Plus (+) icon
    let plus_r = CGRect::new(CGPoint::new(lx, ly - 1.0), CGSize::new(30.0, 30.0));
    if lx + 30.0 <= left_limit + 34.0 {
        draw_borderless_icon_button(
            ctx,
            plus_r,
            GlazeIcon::Plus,
            15.0,
            false,
            is_hovered(plus_r),
            palette,
        );
        register_hit(plus_r, ChromeAction::CreatePinboard);
        lx += 32.0;
    }

    // 5. Borderless Lock / Unlock (Vault) icon
    let vault_r = CGRect::new(CGPoint::new(lx, ly - 1.0), CGSize::new(30.0, 30.0));
    if lx + 30.0 <= right_limit {
        let vault_icon = if ctrl.vault_session.is_locked() {
            GlazeIcon::Lock
        } else {
            GlazeIcon::Unlock
        };
        draw_borderless_icon_button(
            ctx,
            vault_r,
            vault_icon,
            15.0,
            ctrl.active_tab == ActiveTab::Vault,
            is_hovered(vault_r),
            palette,
        );
        register_hit(vault_r, ChromeAction::SelectTab(ActiveTab::Vault));
        lx += 34.0;
    }

    // 5b. Unlocked Vault quick controls in chrome bar: Reveal/Mask pill + one-click Lock pill (ADR-041)
    if vault_unlocked_active {
        let blue = active_blue(palette.is_light);
        let reveal_active = ctrl.vault_reveal_all;
        let reveal_lbl = if reveal_active { "Mask" } else { "Reveal" };
        let reveal_w = if reveal_active { 62.0 } else { 70.0 };
        let reveal_r = CGRect::new(CGPoint::new(lx, ly), CGSize::new(reveal_w, pill_h));
        if lx + reveal_w <= right_limit {
            let hov = is_hovered(reveal_r);
            if reveal_active {
                fill_rounded_rect(
                    ctx,
                    reveal_r,
                    pill_h * 0.5,
                    (blue.0, blue.1, blue.2, if hov { 0.28 } else { 0.20 }),
                );
                stroke_rounded_rect(
                    ctx,
                    reveal_r,
                    pill_h * 0.5,
                    (blue.0, blue.1, blue.2, 0.55),
                    1.0,
                );
            } else {
                let bg = if hov {
                    hover_wash_rgba(palette.is_light)
                } else if palette.is_light {
                    (0.0, 0.0, 0.0, 0.04)
                } else {
                    (1.0, 1.0, 1.0, 0.06)
                };
                fill_rounded_rect(ctx, reveal_r, pill_h * 0.5, bg);
                stroke_rounded_rect(
                    ctx,
                    reveal_r,
                    pill_h * 0.5,
                    if palette.is_light {
                        (0.0, 0.0, 0.0, 0.12)
                    } else {
                        (1.0, 1.0, 1.0, 0.14)
                    },
                    1.0,
                );
            }
            let icon_tint = if reveal_active {
                blue
            } else if hov {
                let p = palette.text_primary.to_f32_array();
                (f64::from(p[0]), f64::from(p[1]), f64::from(p[2]), 1.0)
            } else {
                icon_default_rgba(palette)
            };
            draw_icon(
                ctx,
                GlazeIcon::Eye,
                CGRect::new(
                    CGPoint::new(reveal_r.origin.x + 9.0, reveal_r.origin.y + 7.5),
                    CGSize::new(13.0, 13.0),
                ),
                icon_tint,
            );
            draw_text_styled(
                reveal_lbl,
                NSRect::new(
                    NSPoint::new(reveal_r.origin.x + 25.0, reveal_r.origin.y + 6.5),
                    NSSize::new(reveal_w - 31.0, 15.0),
                ),
                11.5,
                true,
                false,
                NSTextAlignment::Left,
                if reveal_active {
                    NSColor::colorWithSRGBRed_green_blue_alpha(blue.0, blue.1, blue.2, 1.0)
                } else {
                    rgba_to_nscolor(palette.text_primary.to_f32_array())
                },
            );
            register_hit(reveal_r, ChromeAction::ToggleVaultRevealAll);
            lx += reveal_w + 6.0;
        }

        let lock_w = 60.0;
        let lock_r = CGRect::new(CGPoint::new(lx, ly), CGSize::new(lock_w, pill_h));
        if lx + lock_w <= right_limit {
            let hov = is_hovered(lock_r);
            let bg = if hov {
                (0.95, 0.30, 0.28, 0.22)
            } else if palette.is_light {
                (0.0, 0.0, 0.0, 0.04)
            } else {
                (1.0, 1.0, 1.0, 0.06)
            };
            let border = if hov {
                (0.95, 0.30, 0.28, 0.55)
            } else if palette.is_light {
                (0.0, 0.0, 0.0, 0.12)
            } else {
                (1.0, 1.0, 1.0, 0.14)
            };
            fill_rounded_rect(ctx, lock_r, pill_h * 0.5, bg);
            stroke_rounded_rect(ctx, lock_r, pill_h * 0.5, border, 1.0);
            let lock_tint = if hov {
                (0.98, 0.36, 0.34, 1.0)
            } else {
                let p = palette.text_primary.to_f32_array();
                (f64::from(p[0]), f64::from(p[1]), f64::from(p[2]), 0.92)
            };
            draw_icon(
                ctx,
                GlazeIcon::Lock,
                CGRect::new(
                    CGPoint::new(lock_r.origin.x + 9.0, lock_r.origin.y + 7.5),
                    CGSize::new(13.0, 13.0),
                ),
                lock_tint,
            );
            draw_text_styled(
                "Lock",
                NSRect::new(
                    NSPoint::new(lock_r.origin.x + 25.0, lock_r.origin.y + 6.5),
                    NSSize::new(lock_w - 31.0, 15.0),
                ),
                11.5,
                true,
                false,
                NSTextAlignment::Left,
                if hov {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.98, 0.36, 0.34, 1.0)
                } else {
                    rgba_to_nscolor(palette.text_primary.to_f32_array())
                },
            );
            register_hit(lock_r, ChromeAction::LockVault);
            lx += lock_w + 6.0;
        }
    }

    // 6. Sequential Paste Queue pill (`Queue N · Paste Next` + `×`) when queue is non-empty
    if q_len > 0 && is_horiz {
        let q_label = format!("Queue {q_len} · Paste Next");
        let q_w = (q_label.chars().count() as f64 * 6.4 + 34.0).clamp(132.0, 168.0);
        let q_max_x = if search_morphing {
            cap_rect.origin.x - 8.0
        } else {
            width - 236.0
        };
        let qx = lx.min((q_max_x - q_w).max(lx));
        if qx + q_w <= q_max_x + 4.0 {
            let qr = CGRect::new(CGPoint::new(qx, ly), CGSize::new(q_w, pill_h));
            let pv = prism_violet();
            let bg_a = if is_hovered(qr) { 0.28 } else { 0.20 };
            fill_rounded_rect(ctx, qr, pill_h * 0.5, (pv.0, pv.1, pv.2, bg_a));
            stroke_rounded_rect(ctx, qr, pill_h * 0.5, (pv.0, pv.1, pv.2, 0.55), 1.0);

            let paste_hit = CGRect::new(
                qr.origin,
                CGSize::new((qr.size.width - 24.0).max(40.0), pill_h),
            );
            register_hit(paste_hit, ChromeAction::PasteNextQueue);

            draw_text_styled(
                &q_label,
                NSRect::new(
                    NSPoint::new(qr.origin.x + 10.0, qr.origin.y + 6.5),
                    NSSize::new((qr.size.width - 32.0).max(40.0), 15.0),
                ),
                11.0,
                true,
                true,
                NSTextAlignment::Left,
                NSColor::colorWithSRGBRed_green_blue_alpha(
                    if palette.is_light { 0.42 } else { 0.80 },
                    if palette.is_light { 0.22 } else { 0.68 },
                    1.0,
                    1.0,
                ),
            );

            let q_clear = CGRect::new(
                CGPoint::new(qr.origin.x + qr.size.width - 22.0, qr.origin.y + 4.0),
                CGSize::new(20.0, 20.0),
            );
            if is_hovered(q_clear) {
                fill_rounded_rect(ctx, q_clear, 10.0, (pv.0, pv.1, pv.2, 0.28));
            }
            draw_close_x_icon(
                ctx,
                CGRect::new(
                    CGPoint::new(q_clear.origin.x + 5.0, q_clear.origin.y + 5.0),
                    CGSize::new(10.0, 10.0),
                ),
                (pv.0, pv.1, pv.2, 0.95),
            );
            register_hit(q_clear, ChromeAction::ClearPasteQueue);
        }
    }

    // --- Right Cluster: Search (or Morphing Capsule), Filter, Pin, MoveArrows, WindowFrame, Gear ---
    let ry = if is_horiz { 7.0 } else { 41.0 };
    let mut rx = width - 12.0;
    let btn_sz = 30.0;
    let gap = 2.0;

    // 1. Gear (Advanced settings)
    rx -= btn_sz;
    let gear_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(btn_sz, btn_sz));
    draw_borderless_icon_button(
        ctx,
        gear_r,
        GlazeIcon::Gear,
        16.0,
        false,
        is_hovered(gear_r),
        palette,
    );
    register_hit(gear_r, ChromeAction::OpenSettings);

    // 2. WindowFrame (toggle Glass FlushDocked <-> Pill FloatingDeck)
    rx -= btn_sz + gap;
    let frame_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(btn_sz, btn_sz));
    let is_floating = palette.dock_margin > 0.0;
    draw_borderless_icon_button(
        ctx,
        frame_r,
        GlazeIcon::WindowFrame,
        16.0,
        is_floating,
        is_hovered(frame_r),
        palette,
    );
    register_hit(frame_r, ChromeAction::ToggleFrameStyle);

    // 3. MoveArrows (cycle screen edge)
    rx -= btn_sz + gap;
    let edge_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(btn_sz, btn_sz));
    draw_borderless_icon_button(
        ctx,
        edge_r,
        GlazeIcon::MoveArrows,
        16.0,
        false,
        is_hovered(edge_r),
        palette,
    );
    register_hit(edge_r, ChromeAction::CycleEdge);

    // 4. Pin / PinFill
    rx -= btn_sz + gap;
    let pin_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(btn_sz, btn_sz));
    draw_borderless_icon_button(
        ctx,
        pin_r,
        if ctrl.settings.panel_pinned {
            GlazeIcon::PinFill
        } else {
            GlazeIcon::Pin
        },
        16.0,
        ctrl.settings.panel_pinned,
        is_hovered(pin_r),
        palette,
    );
    register_hit(pin_r, ChromeAction::TogglePin);

    // 5. Filter ChevronDown
    if let Some(kind) = ctrl.filter.kind {
        let lbl = kind.as_str();
        let fw = (lbl.len() as f64 * 6.8 + 26.0).max(52.0);
        rx -= fw + gap;
        let filt_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(fw, btn_sz));
        if is_hovered(filt_r) {
            fill_rounded_rect(ctx, filt_r, 7.0, hover_wash_rgba(palette.is_light));
        }
        let blue = active_blue(palette.is_light);
        draw_text_styled(
            lbl,
            NSRect::new(
                NSPoint::new(filt_r.origin.x + 6.0, filt_r.origin.y + 7.0),
                NSSize::new(fw - 22.0, 16.0),
            ),
            11.5,
            true,
            false,
            NSTextAlignment::Left,
            NSColor::colorWithSRGBRed_green_blue_alpha(blue.0, blue.1, blue.2, blue.3),
        );
        draw_icon(
            ctx,
            GlazeIcon::ChevronDown,
            CGRect::new(
                CGPoint::new(filt_r.origin.x + fw - 17.0, filt_r.origin.y + 8.0),
                CGSize::new(13.0, 13.0),
            ),
            blue,
        );
        register_hit(filt_r, ChromeAction::CycleFilter);
    } else {
        rx -= btn_sz + gap;
        let filt_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(btn_sz, btn_sz));
        draw_borderless_icon_button(
            ctx,
            filt_r,
            GlazeIcon::ChevronDown,
            15.0,
            false,
            is_hovered(filt_r),
            palette,
        );
        register_hit(filt_r, ChromeAction::CycleFilter);
    }

    // 6. Morphing Frosted Search Capsule (`28pt -> 248pt`) OR collapsed search icon
    if search_morphing {
        let alpha = search_opacity.clamp(0.0, 1.0);
        let focused = is_search_field_focused();
        let blue = active_blue(palette.is_light);

        let fill = if palette.is_light {
            (0.0, 0.0, 0.0, 0.065 * alpha)
        } else {
            (1.0, 1.0, 1.0, 0.11 * alpha)
        };
        let border = if focused {
            (blue.0, blue.1, blue.2, 0.78 * alpha)
        } else if palette.is_light {
            (0.0, 0.0, 0.0, 0.12 * alpha)
        } else {
            (1.0, 1.0, 1.0, 0.16 * alpha)
        };
        fill_rounded_rect(ctx, cap_rect, SEARCH_CAPSULE_H * 0.5, fill);
        if focused {
            // Subtle outer accent rim glow
            let glow_rect = CGRect::new(
                CGPoint::new(cap_rect.origin.x - 1.5, cap_rect.origin.y - 1.5),
                CGSize::new(cap_rect.size.width + 3.0, cap_rect.size.height + 3.0),
            );
            stroke_rounded_rect(
                ctx,
                glow_rect,
                (SEARCH_CAPSULE_H + 3.0) * 0.5,
                (blue.0, blue.1, blue.2, 0.22 * alpha),
                2.0,
            );
        }
        stroke_rounded_rect(ctx, cap_rect, SEARCH_CAPSULE_H * 0.5, border, 1.0);

        // Leading 14×14 GlazeIcon::Search
        draw_icon(
            ctx,
            GlazeIcon::Search,
            CGRect::new(
                CGPoint::new(cap_rect.origin.x + 9.0, cap_rect.origin.y + 7.0),
                CGSize::new(14.0, 14.0),
            ),
            if focused {
                (blue.0, blue.1, blue.2, alpha)
            } else {
                let d = icon_default_rgba(palette);
                (d.0, d.1, d.2, d.3 * alpha)
            },
        );

        // Live match-count pill when query is non-empty
        if has_query && search_t >= 0.55 {
            fill_rounded_rect(
                ctx,
                count_rect,
                count_rect.size.height * 0.5,
                (blue.0, blue.1, blue.2, 0.18 * alpha),
            );
            let count_str = ctrl.visible_clips.len().to_string();
            draw_text_styled(
                &count_str,
                NSRect::new(
                    NSPoint::new(count_rect.origin.x + 2.0, count_rect.origin.y + 2.0),
                    NSSize::new(count_rect.size.width - 4.0, 14.0),
                ),
                10.5,
                true,
                true,
                NSTextAlignment::Center,
                NSColor::colorWithSRGBRed_green_blue_alpha(blue.0, blue.1, blue.2, alpha),
            );
        }

        // Clickable trailing `×` clear button
        if search_t >= 0.35 {
            if is_hovered(clear_rect) {
                fill_rounded_rect(ctx, clear_rect, 10.0, hover_wash_rgba(palette.is_light));
            }
            let x_tint = icon_default_rgba(palette);
            draw_close_x_icon(
                ctx,
                CGRect::new(
                    CGPoint::new(clear_rect.origin.x + 4.5, clear_rect.origin.y + 4.5),
                    CGSize::new(11.0, 11.0),
                ),
                (x_tint.0, x_tint.1, x_tint.2, x_tint.3 * alpha),
            );
            register_hit(clear_rect, ChromeAction::ClearSearch);
        }
    } else {
        rx -= btn_sz + gap;
        let srch_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(btn_sz, btn_sz));
        draw_borderless_icon_button(
            ctx,
            srch_r,
            GlazeIcon::Search,
            16.0,
            ctrl.search_expanded || has_query,
            is_hovered(srch_r),
            palette,
        );
        register_hit(srch_r, ChromeAction::ToggleSearch);
    }

    // 7. Compact Global Feedback Frosted Pill inside the chrome bar (just left of search trigger, ADR-035)
    if let Some((msg, alpha, check_p)) = global_toast {
        if alpha > 0.01 && !msg.is_empty() {
            let search_left_x = if search_morphing {
                cap_rect.origin.x
            } else {
                rx
            };
            let pill_h = 24.0;
            let max_pill_w = if is_horiz {
                (search_left_x - 24.0).clamp(80.0, 230.0)
            } else {
                (width - 28.0).clamp(80.0, 220.0)
            };
            let pill_w = (msg.chars().count() as f64 * 6.2 + 34.0).clamp(76.0, max_pill_w);
            let pill_x = if is_horiz {
                (search_left_x - pill_w - 8.0).max(14.0)
            } else {
                (width - pill_w - 14.0).max(14.0)
            };
            let pill_y = if is_horiz { ly + 2.0 } else { 9.0 };
            let pill_r = CGRect::new(CGPoint::new(pill_x, pill_y), CGSize::new(pill_w, pill_h));
            let scale = if reduce_motion {
                1.0
            } else {
                0.92 + 0.08 * alpha
            };

            CGContext::save_g_state(Some(ctx));
            if !reduce_motion && (scale - 1.0).abs() > 0.001 {
                let cx = pill_r.origin.x + pill_w * 0.5;
                let cy = pill_r.origin.y + pill_h * 0.5;
                CGContext::translate_ctm(Some(ctx), cx, cy);
                CGContext::scale_ctm(Some(ctx), scale, scale);
                CGContext::translate_ctm(Some(ctx), -cx, -cy);
            }
            let bg = if palette.is_light {
                (0.10, 0.12, 0.16, 0.88 * alpha)
            } else {
                (0.11, 0.13, 0.19, 0.90 * alpha)
            };
            fill_rounded_rect(ctx, pill_r, pill_h * 0.5, bg);
            stroke_rounded_rect(
                ctx,
                pill_r,
                pill_h * 0.5,
                (0.72, 0.90, 1.0, 0.30 * alpha),
                1.0,
            );

            let badge_r = CGRect::new(
                CGPoint::new(pill_r.origin.x + 5.0, pill_r.origin.y + 4.5),
                CGSize::new(15.0, 15.0),
            );
            fill_rounded_rect(ctx, badge_r, 7.5, (0.188, 0.820, 0.345, alpha));
            draw_animated_checkmark(
                ctx,
                CGRect::new(
                    CGPoint::new(badge_r.origin.x + 2.5, badge_r.origin.y + 2.5),
                    CGSize::new(10.0, 10.0),
                ),
                check_p,
                (1.0, 1.0, 1.0, alpha),
            );
            draw_text_styled(
                msg,
                NSRect::new(
                    NSPoint::new(pill_r.origin.x + 24.0, pill_r.origin.y + 5.0),
                    NSSize::new((pill_w - 32.0).max(20.0), 14.0),
                ),
                10.8,
                true,
                false,
                NSTextAlignment::Left,
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, alpha),
            );
            CGContext::restore_g_state(Some(ctx));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_card(
    ctx: &CGContext,
    rect: CGRect,
    idx: usize,
    stored: &glaze_storage::StoredClip,
    local_device_id: &str,
    is_selected: bool,
    is_hovered: bool,
    hover_pt: Option<NSPoint>,
    palette: &ThemePalette,
    now_ms: i64,
    cmd_badge_t: f64,
    queue_pos: Option<usize>,
    press_scale: f64,
    shimmer_t: Option<f32>,
    border_pulse_t: Option<f64>,
    card_stamp: Option<(&str, f64, f64)>,
    reduce_motion: bool,
) {
    let scaled = (press_scale - 1.0).abs() > 0.0005 && !reduce_motion;
    if scaled {
        let cx = rect.origin.x + rect.size.width * 0.5;
        let cy = rect.origin.y + rect.size.height * 0.5;
        CGContext::save_g_state(Some(ctx));
        CGContext::translate_ctm(Some(ctx), cx, cy);
        CGContext::scale_ctm(Some(ctx), press_scale, press_scale);
        CGContext::translate_ctm(Some(ctx), -cx, -cy);
    }

    let radius = f64::from(palette.card_radius);
    let inner_r = f64::from(palette.inner_radius);
    let bg = if is_selected {
        palette.card_selected_bg.to_f32_array()
    } else if is_hovered {
        palette.card_hover_bg.to_f32_array()
    } else {
        palette.card_bg.to_f32_array()
    };
    let border = if is_selected {
        let b = active_blue(palette.is_light);
        [b.0 as f32, b.1 as f32, b.2 as f32, 0.95]
    } else {
        palette.card_border.to_f32_array()
    };

    fill_rounded_rect(
        ctx,
        rect,
        radius,
        (
            f64::from(bg[0]),
            f64::from(bg[1]),
            f64::from(bg[2]),
            f64::from(bg[3]),
        ),
    );
    stroke_rounded_rect(
        ctx,
        rect,
        radius,
        (
            f64::from(border[0]),
            f64::from(border[1]),
            f64::from(border[2]),
            f64::from(border[3]),
        ),
        if is_selected { 1.8 } else { 1.0 },
    );

    // Subtle top specular highlight rim
    let spec = palette.specular_rim.to_f32_array();
    fill_rect(
        ctx,
        CGRect::new(
            CGPoint::new(rect.origin.x + radius, rect.origin.y + 0.5),
            CGSize::new((rect.size.width - radius * 2.0).max(0.0), 1.0),
        ),
        (
            f64::from(spec[0]),
            f64::from(spec[1]),
            f64::from(spec[2]),
            f64::from(spec[3]) * 0.55,
        ),
    );

    // Base card hit box first (so bottom-right Gear button on top wins hit-testing)
    register_hit(rect, ChromeAction::SelectAndPasteCard(idx));

    let text_primary = rgba_to_nscolor(palette.text_primary.to_f32_array());
    let text_muted = rgba_to_nscolor(palette.text_muted.to_f32_array());
    let blue = active_blue(palette.is_light);

    // --- 1:1 Clean Card Header: ONLY 20×20 real OS app icon on left (+ optional Q{pos} & dynamic ⌘N pill) + tabular timestamp on right ---
    let hx = rect.origin.x + CARD_PADDING;
    let hy = rect.origin.y + 9.0;
    let mut cur_x = hx;

    let drew_app_icon = cached_app_icon(
        stored.clip.source_bundle_id.as_deref(),
        stored.clip.source_app.as_deref(),
    )
    .map(|icon| {
        draw_nsimage(
            &icon,
            NSRect::new(NSPoint::new(cur_x, hy), NSSize::new(20.0, 20.0)),
        );
        cur_x += 25.0;
    })
    .is_some();

    if !drew_app_icon {
        let ka = accent_for_kind(stored.clip.kind).to_f32_array();
        draw_icon(
            ctx,
            kind_vector_icon(stored.clip.kind),
            CGRect::new(CGPoint::new(cur_x + 1.0, hy + 1.0), CGSize::new(18.0, 18.0)),
            (f64::from(ka[0]), f64::from(ka[1]), f64::from(ka[2]), 0.92),
        );
        cur_x += 24.0;
    }

    // Prism-violet Paste Queue badge (`Q1`, `Q2`, ...) next to top-left icon
    if let Some(pos) = queue_pos {
        let q_label = format!("Q{pos}");
        let qw = if pos >= 10 { 30.0 } else { 24.0 };
        let qr = CGRect::new(CGPoint::new(cur_x, hy + 1.0), CGSize::new(qw, 18.0));
        let pv = prism_violet();
        fill_rounded_rect(ctx, qr, 6.0, pv);
        draw_text_styled(
            &q_label,
            NSRect::new(
                NSPoint::new(qr.origin.x + 1.0, qr.origin.y + 2.0),
                NSSize::new(qw - 2.0, 14.0),
            ),
            10.5,
            true,
            true,
            NSTextAlignment::Center,
            NSColor::whiteColor(),
        );
        cur_x += qw + 5.0;
    }

    // Dynamic `⌘1`–`⌘9` pill badge (revealed on holding ⌘ with 15ms stagger, or pinned when always_show_shortcuts == true)
    if idx < 9 && cmd_badge_t > 0.02 {
        let bw = 26.0;
        let bh = 18.0;
        let scale = if reduce_motion {
            1.0
        } else {
            CMD_BADGE_MIN_SCALE + (1.0 - CMD_BADGE_MIN_SCALE) * cmd_badge_t
        };
        let y_off = if reduce_motion {
            0.0
        } else {
            -2.5 * (1.0 - cmd_badge_t)
        };
        let br = CGRect::new(CGPoint::new(cur_x, hy + 1.0 + y_off), CGSize::new(bw, bh));
        let bcx = br.origin.x + bw * 0.5;
        let bcy = br.origin.y + bh * 0.5;

        CGContext::save_g_state(Some(ctx));
        if !reduce_motion {
            CGContext::translate_ctm(Some(ctx), bcx, bcy);
            CGContext::scale_ctm(Some(ctx), scale, scale);
            CGContext::translate_ctm(Some(ctx), -bcx, -bcy);
        }
        fill_rounded_rect(ctx, br, 6.0, (blue.0, blue.1, blue.2, 0.94 * cmd_badge_t));
        let badge = format!("⌘{}", idx + 1);
        draw_text_styled(
            &badge,
            NSRect::new(
                NSPoint::new(br.origin.x + 1.0, br.origin.y + 1.5),
                NSSize::new(bw - 2.0, 15.0),
            ),
            10.5,
            true,
            true,
            NSTextAlignment::Center,
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, cmd_badge_t),
        );
        CGContext::restore_g_state(Some(ctx));
    }

    // Right-aligned tabular relative timestamp ("4 min ago", "1 hr ago")
    let rel_time = format_card_relative_time(stored.clip.created_at_ms, now_ms);
    let time_w = 66.0;
    let time_x = rect.origin.x + rect.size.width - CARD_PADDING - time_w;
    draw_text_styled(
        &rel_time,
        NSRect::new(NSPoint::new(time_x, hy + 2.5), NSSize::new(time_w, 15.0)),
        10.5,
        false,
        true,
        NSTextAlignment::Right,
        text_muted.clone(),
    );

    // Origin OS vector badge (Mac Apple logo / Windows 4-pane logo, ADR-042)
    // Remote synced clips get a crisp accent-tinted glass badge; local clips show subtle muted OS icon.
    let (origin_os, is_remote) =
        crate::controller::clip_origin_os(&stored.device_id, local_device_id);
    let os_badge_w = if is_remote { 18.0 } else { 13.0 };
    let os_x = time_x - os_badge_w - 4.0;
    if is_remote {
        let pill_r = CGRect::new(CGPoint::new(os_x, hy + 1.0), CGSize::new(18.0, 18.0));
        fill_rounded_rect(ctx, pill_r, 5.5, (blue.0, blue.1, blue.2, 0.18));
        draw_icon(
            ctx,
            origin_os.icon(),
            CGRect::new(CGPoint::new(os_x + 3.0, hy + 4.0), CGSize::new(12.0, 12.0)),
            blue,
        );
    } else {
        let m = palette.text_muted.to_f32_array();
        draw_icon(
            ctx,
            origin_os.icon(),
            CGRect::new(CGPoint::new(os_x, hy + 4.0), CGSize::new(12.0, 12.0)),
            (f64::from(m[0]), f64::from(m[1]), f64::from(m[2]), 0.72),
        );
    }

    // Crisp vector PinFill indicator if pinned (sits cleanly left of OS badge)
    if stored.clip.pinned {
        let pin_sz = 11.0;
        let pin_x = os_x - pin_sz - 5.0;
        draw_icon(
            ctx,
            GlazeIcon::PinFill,
            CGRect::new(CGPoint::new(pin_x, hy + 4.0), CGSize::new(pin_sz, pin_sz)),
            blue,
        );
    }

    // --- Card Body ---
    let body_y = hy + 25.0;
    let body_h = (rect.size.height - 67.0).max(38.0);
    let body_w = rect.size.width - CARD_PADDING * 2.0;

    match stored.clip.kind {
        ClipKind::Image => {
            let container = CGRect::new(CGPoint::new(hx, body_y), CGSize::new(body_w, body_h));
            if let Some(img) = resolve_best_image_path(stored).and_then(cached_thumbnail) {
                let ns_sz = img.size();
                let (img_w, img_h) = if ns_sz.width > 0.0 && ns_sz.height > 0.0 {
                    (ns_sz.width, ns_sz.height)
                } else if let (Some(w), Some(h)) =
                    (stored.clip.image_width, stored.clip.image_height)
                {
                    (f64::from(w), f64::from(h))
                } else {
                    (body_w, body_h)
                };
                let fit_rect = compute_aspect_fit_rect(img_w, img_h, container);
                CGContext::save_g_state(Some(ctx));
                CGContext::set_interpolation_quality(Some(ctx), CGInterpolationQuality::High);
                let clip_path = rounded_rect_path(fit_rect, 8.0);
                CGContext::add_path(Some(ctx), Some(&clip_path));
                CGContext::clip(Some(ctx));
                draw_nsimage(
                    &img,
                    NSRect::new(
                        NSPoint::new(fit_rect.origin.x, fit_rect.origin.y),
                        NSSize::new(fit_rect.size.width, fit_rect.size.height),
                    ),
                );
                CGContext::restore_g_state(Some(ctx));
                let ib = palette.image_inner_border.to_f32_array();
                stroke_rounded_rect(
                    ctx,
                    fit_rect,
                    8.0,
                    (
                        f64::from(ib[0]),
                        f64::from(ib[1]),
                        f64::from(ib[2]),
                        f64::from(ib[3]),
                    ),
                    1.0,
                );
            } else {
                draw_multiline_text(
                    &stored.clip.preview,
                    NSRect::new(NSPoint::new(hx, body_y), NSSize::new(body_w, body_h)),
                    12.0,
                    text_primary,
                );
            }
        }
        ClipKind::Code => {
            if let Some(ref code) = stored.clip.text_content {
                let lang = stored.clip.language.as_deref().and_then(parse_code_lang);
                draw_syntax_code(
                    code,
                    lang,
                    NSRect::new(NSPoint::new(hx, body_y), NSSize::new(body_w, body_h)),
                    palette.is_light,
                );
            } else {
                draw_multiline_text(
                    &stored.clip.preview,
                    NSRect::new(NSPoint::new(hx, body_y), NSSize::new(body_w, body_h)),
                    11.5,
                    text_primary,
                );
            }
        }
        ClipKind::Color => {
            if let Some(rgba) = stored.clip.color_rgba {
                let c = rgba.to_f32_array();
                let swatch = CGRect::new(
                    CGPoint::new(hx, body_y),
                    CGSize::new(body_w, (body_h - 22.0).max(34.0)),
                );
                fill_rounded_rect(
                    ctx,
                    swatch,
                    inner_r,
                    (f64::from(c[0]), f64::from(c[1]), f64::from(c[2]), 1.0),
                );
                let ratio_white = contrast_ratio(Rgba::rgb(255, 255, 255), rgba);
                let ratio_black = contrast_ratio(Rgba::rgb(0, 0, 0), rgba);
                let best = ratio_white.max(ratio_black);
                let badge = if best >= 7.0 {
                    "AAA"
                } else if best >= 4.5 {
                    "AA"
                } else {
                    "AA Large"
                };
                let badge_color = if ratio_white >= ratio_black {
                    NSColor::whiteColor()
                } else {
                    NSColor::blackColor()
                };
                draw_text_styled(
                    badge,
                    NSRect::new(
                        NSPoint::new(swatch.origin.x + 8.0, swatch.origin.y + 6.0),
                        NSSize::new(64.0, 15.0),
                    ),
                    10.5,
                    true,
                    false,
                    NSTextAlignment::Left,
                    badge_color,
                );
            }
            let hex = stored
                .clip
                .color_hex
                .as_deref()
                .unwrap_or(&stored.clip.preview);
            draw_text_styled(
                hex,
                NSRect::new(
                    NSPoint::new(hx, body_y + (body_h - 18.0).max(36.0)),
                    NSSize::new(body_w, 18.0),
                ),
                12.5,
                true,
                true,
                NSTextAlignment::Left,
                text_primary,
            );
        }
        ClipKind::Link => {
            let og_img = stored.thumb_path.as_deref().and_then(cached_thumbnail);
            let url_display = stored
                .clip
                .text_content
                .as_deref()
                .unwrap_or(&stored.clip.preview);

            if let Some(img) = og_img {
                let og_h = (body_h * 0.56).clamp(54.0, 90.0);
                let og_rect = CGRect::new(CGPoint::new(hx, body_y), CGSize::new(body_w, og_h));
                let ns_sz = img.size();
                let from_rect = compute_aspect_fill_source_rect(
                    ns_sz.width,
                    ns_sz.height,
                    og_rect.size.width,
                    og_rect.size.height,
                );
                CGContext::save_g_state(Some(ctx));
                CGContext::set_interpolation_quality(Some(ctx), CGInterpolationQuality::High);
                let clip_path = rounded_rect_path(og_rect, 8.0);
                CGContext::add_path(Some(ctx), Some(&clip_path));
                CGContext::clip(Some(ctx));
                // Crisp light backing so transparent OG cards (e.g. GitHub) pop cleanly
                fill_rect(ctx, og_rect, (1.0, 1.0, 1.0, 0.96));
                draw_nsimage_cropped(
                    &img,
                    NSRect::new(
                        NSPoint::new(og_rect.origin.x, og_rect.origin.y),
                        NSSize::new(og_rect.size.width, og_rect.size.height),
                    ),
                    from_rect,
                );
                CGContext::restore_g_state(Some(ctx));
                let ib = palette.image_inner_border.to_f32_array();
                stroke_rounded_rect(
                    ctx,
                    og_rect,
                    8.0,
                    (
                        f64::from(ib[0]),
                        f64::from(ib[1]),
                        f64::from(ib[2]),
                        f64::from(ib[3]),
                    ),
                    1.0,
                );

                let mut ly = body_y + og_h + 6.0;
                let rem_h = (body_y + body_h - ly).max(20.0);
                if let Some(ref title) = stored.link_title {
                    let title_h = (rem_h - 16.0).clamp(16.0, 32.0);
                    draw_multiline_bold_text(
                        title,
                        NSRect::new(NSPoint::new(hx, ly), NSSize::new(body_w, title_h)),
                        11.8,
                        text_primary,
                    );
                    ly += title_h + 2.0;
                }
                draw_text_styled(
                    url_display,
                    NSRect::new(
                        NSPoint::new(hx, ly),
                        NSSize::new(body_w, (body_y + body_h - ly).clamp(14.0, 16.0)),
                    ),
                    10.5,
                    false,
                    false,
                    NSTextAlignment::Left,
                    text_muted.clone(),
                );
            } else if let Some(ref title) = stored.link_title {
                let title_h = (body_h * 0.34).clamp(24.0, 36.0);
                draw_multiline_bold_text(
                    title,
                    NSRect::new(NSPoint::new(hx, body_y), NSSize::new(body_w, title_h)),
                    11.8,
                    text_primary,
                );
                let url_y = body_y + title_h + 4.0;
                draw_multiline_text(
                    url_display,
                    NSRect::new(
                        NSPoint::new(hx, url_y),
                        NSSize::new(body_w, (body_y + body_h - url_y).max(16.0)),
                    ),
                    10.5,
                    text_muted.clone(),
                );
            } else {
                // Clean PastePal-style plain URL card (2-3 lines in primary text, zero noisy chrome)
                draw_multiline_text(
                    url_display,
                    NSRect::new(NSPoint::new(hx, body_y), NSSize::new(body_w, body_h)),
                    12.0,
                    text_primary,
                );
            }
        }
        ClipKind::File => {
            if let Some(first_path) = stored.clip.file_paths.first() {
                if let Some(icon) = cached_file_icon(first_path) {
                    draw_nsimage(
                        &icon,
                        NSRect::new(NSPoint::new(hx, body_y + 4.0), NSSize::new(32.0, 32.0)),
                    );
                }
            }
            draw_multiline_text(
                &stored.clip.preview,
                NSRect::new(
                    NSPoint::new(hx + 40.0, body_y + 4.0),
                    NSSize::new((body_w - 40.0).max(40.0), body_h - 4.0),
                ),
                12.0,
                text_primary,
            );
        }
        ClipKind::Text => {
            draw_multiline_text(
                &stored.clip.preview,
                NSRect::new(NSPoint::new(hx, body_y), NSSize::new(body_w, body_h)),
                12.5,
                text_primary,
            );
        }
    }

    // --- Card Footer: Real cached favicon (for Links) or vector kind icon + tabular metric; bottom-right Gear ---
    let footer_y = rect.origin.y + rect.size.height - 24.0;
    let show_gear = is_selected || is_hovered;
    let gear_reserve = if show_gear { 26.0 } else { 0.0 };

    let mut drew_favicon = false;
    if stored.clip.kind == ClipKind::Link {
        if let Some(fav_img) = stored.favicon_path.as_deref().and_then(cached_thumbnail) {
            let fav_r = CGRect::new(CGPoint::new(hx, footer_y + 1.5), CGSize::new(14.0, 14.0));
            CGContext::save_g_state(Some(ctx));
            CGContext::set_interpolation_quality(Some(ctx), CGInterpolationQuality::High);
            let clip_p = rounded_rect_path(fav_r, 3.0);
            CGContext::add_path(Some(ctx), Some(&clip_p));
            CGContext::clip(Some(ctx));
            draw_nsimage(
                &fav_img,
                NSRect::new(
                    NSPoint::new(fav_r.origin.x, fav_r.origin.y),
                    NSSize::new(fav_r.size.width, fav_r.size.height),
                ),
            );
            CGContext::restore_g_state(Some(ctx));
            drew_favicon = true;
        }
    }
    if !drew_favicon {
        let link_is_rich = stored.clip.kind == ClipKind::Link
            && (stored.thumb_path.is_some() || stored.link_title.is_some());
        let icon_color = if link_is_rich {
            blue
        } else {
            let muted_arr = palette.text_muted.to_f32_array();
            (
                f64::from(muted_arr[0]),
                f64::from(muted_arr[1]),
                f64::from(muted_arr[2]),
                0.9,
            )
        };
        draw_icon(
            ctx,
            kind_vector_icon(stored.clip.kind),
            CGRect::new(CGPoint::new(hx, footer_y + 2.0), CGSize::new(13.0, 13.0)),
            icon_color,
        );
    }

    let metrics = format_card_metrics(stored);
    draw_text_styled(
        &metrics,
        NSRect::new(
            NSPoint::new(hx + 18.0, footer_y + 1.5),
            NSSize::new((body_w - 18.0 - gear_reserve).max(32.0), 15.0),
        ),
        10.5,
        false,
        true,
        NSTextAlignment::Left,
        text_muted,
    );

    if show_gear {
        let gear_rect = CGRect::new(
            CGPoint::new(
                rect.origin.x + rect.size.width - CARD_PADDING - 20.0,
                footer_y - 3.0,
            ),
            CGSize::new(24.0, 24.0),
        );
        let gear_hovered = hover_pt.is_some_and(|pt| point_in_rect(pt, gear_rect));
        draw_borderless_icon_button(
            ctx,
            gear_rect,
            GlazeIcon::Gear,
            15.0,
            false,
            gear_hovered,
            palette,
        );
        register_hit(gear_rect, ChromeAction::OpenCardMenu(idx, gear_rect));
    }

    // 420ms cyan-to-prism-violet accent border pulse on copied/pasted card (ADR-035)
    if let Some(pulse_t) = border_pulse_t {
        paint_border_pulse(ctx, rect, radius, pulse_t, reduce_motion);
    }

    // 260ms diagonal cyan-violet prism shimmer sweep clipped to the card rounded rect
    if let Some(raw_t) = shimmer_t {
        paint_prism_shimmer(ctx, rect, radius, raw_t, palette.is_light);
    }

    // Inside-Card Prism Glass Pill Stamp at lower-center (ADR-035)
    if let Some((label, alpha, check_p)) = card_stamp {
        paint_inside_card_stamp(ctx, rect, label, alpha, check_p, reduce_motion);
    }

    if scaled {
        CGContext::restore_g_state(Some(ctx));
    }
}

/// Paints a `420ms` cyan-to-prism-violet accent border pulse decaying smoothly around the card.
fn paint_border_pulse(
    ctx: &CGContext,
    rect: CGRect,
    radius: CGFloat,
    raw_t: f64,
    reduce_motion: bool,
) {
    let t = raw_t.clamp(0.0, 1.0);
    let intensity = (1.0 - t).powf(1.5).clamp(0.0, 1.0);
    if intensity <= 0.01 {
        return;
    }
    // Smoothly transition from Prism Cyan (#06B6D4) -> Prism Violet (#8B5CF6)
    let r = 0.024 + (0.545 - 0.024) * t;
    let g = 0.714 + (0.361 - 0.714) * t;
    let b = 0.831 + (0.965 - 0.831) * t;

    if !reduce_motion {
        let glow_rect = CGRect::new(
            CGPoint::new(rect.origin.x - 1.0, rect.origin.y - 1.0),
            CGSize::new(rect.size.width + 2.0, rect.size.height + 2.0),
        );
        stroke_rounded_rect(
            ctx,
            glow_rect,
            radius + 1.0,
            (r, g, b, 0.34 * intensity),
            3.2,
        );
    }
    stroke_rounded_rect(ctx, rect, radius, (r, g, b, 0.94 * intensity), 1.8);
}

/// Paints the Inside-Card Prism Glass Pill Stamp at lower-center of the copied/pasted card
/// (`height 26pt`, `corner_radius 13pt`, `y = card_rect.origin.y + card_rect.size.height - 48.0`,
/// springing in `scale 0.88 -> 1.0` with progressive checkmark draw; opacity-only under `reduce_motion`).
fn paint_inside_card_stamp(
    ctx: &CGContext,
    card_rect: CGRect,
    label: &str,
    alpha: f64,
    check_progress: f64,
    reduce_motion: bool,
) {
    if alpha <= 0.01 || label.is_empty() {
        return;
    }
    let pill_h = 26.0;
    let radius = 13.0;
    let max_w = (card_rect.size.width - 20.0).max(84.0);
    let pill_w = (label.chars().count() as f64 * 6.5 + 38.0).clamp(84.0, max_w);
    let px = card_rect.origin.x + (card_rect.size.width - pill_w) * 0.5;
    let py = card_rect.origin.y + card_rect.size.height - 48.0;
    let pill_rect = CGRect::new(CGPoint::new(px, py), CGSize::new(pill_w, pill_h));

    let scale = if reduce_motion {
        1.0
    } else {
        0.88 + 0.12 * alpha
    };
    let cx = pill_rect.origin.x + pill_w * 0.5;
    let cy = pill_rect.origin.y + pill_h * 0.5;

    CGContext::save_g_state(Some(ctx));
    if !reduce_motion && (scale - 1.0).abs() > 0.001 {
        CGContext::translate_ctm(Some(ctx), cx, cy);
        CGContext::scale_ctm(Some(ctx), scale, scale);
        CGContext::translate_ctm(Some(ctx), -cx, -cy);
    }

    // Subtle soft drop shadow beneath pill
    let shadow_rect = CGRect::new(
        CGPoint::new(pill_rect.origin.x - 1.0, pill_rect.origin.y + 2.0),
        CGSize::new(pill_w + 2.0, pill_h + 1.0),
    );
    fill_rounded_rect(
        ctx,
        shadow_rect,
        radius + 1.0,
        (0.0, 0.0, 0.0, 0.26 * alpha),
    );

    // Translucent frosted prism glass backing + crisp 1px specular rim highlight
    fill_rounded_rect(ctx, pill_rect, radius, (0.09, 0.11, 0.16, 0.88 * alpha));
    let sheen_rect = CGRect::new(
        CGPoint::new(pill_rect.origin.x + 1.0, pill_rect.origin.y + 1.0),
        CGSize::new(pill_w - 2.0, pill_h * 0.46),
    );
    fill_rounded_rect(ctx, sheen_rect, radius - 1.0, (1.0, 1.0, 1.0, 0.08 * alpha));
    stroke_rounded_rect(ctx, pill_rect, radius, (0.72, 0.90, 1.0, 0.36 * alpha), 1.0);

    // Leading emerald badge (#30D158) + progressive animated checkmark stroke draw
    let badge_r = CGRect::new(
        CGPoint::new(pill_rect.origin.x + 6.0, pill_rect.origin.y + 5.0),
        CGSize::new(16.0, 16.0),
    );
    fill_rounded_rect(ctx, badge_r, 8.0, (0.188, 0.820, 0.345, alpha));
    draw_animated_checkmark(
        ctx,
        CGRect::new(
            CGPoint::new(badge_r.origin.x + 3.0, badge_r.origin.y + 3.0),
            CGSize::new(10.0, 10.0),
        ),
        check_progress,
        (1.0, 1.0, 1.0, alpha),
    );

    draw_text_styled(
        label,
        NSRect::new(
            NSPoint::new(pill_rect.origin.x + 26.0, pill_rect.origin.y + 5.5),
            NSSize::new((pill_w - 34.0).max(20.0), 15.0),
        ),
        11.2,
        true,
        false,
        NSTextAlignment::Left,
        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, alpha),
    );

    CGContext::restore_g_state(Some(ctx));
}

/// Paints a `260ms` diagonal cyan-violet prism sheen sweeping left-to-right across the copied card.
fn paint_prism_shimmer(ctx: &CGContext, rect: CGRect, radius: CGFloat, raw_t: f32, is_light: bool) {
    let eased = f64::from(ease_out_expo(raw_t));
    let Some(space) = CGColorSpace::new_device_rgb() else {
        return;
    };
    let peak = if is_light { 0.30 } else { 0.24 };
    let comps: [CGFloat; 16] = [
        0.024,
        0.714,
        0.831,
        0.0, // Prism Cyan transparent
        0.024,
        0.714,
        0.831,
        peak, // Prism Cyan peak
        0.545,
        0.361,
        0.965,
        peak * 0.9, // Prism Violet peak
        0.545,
        0.361,
        0.965,
        0.0, // Prism Violet transparent
    ];
    let locs: [CGFloat; 4] = [0.0, 0.38, 0.64, 1.0];
    let Some(grad) = (unsafe {
        CGGradient::with_color_components(Some(&space), comps.as_ptr(), locs.as_ptr(), 4)
    }) else {
        return;
    };

    let band_w = rect.size.width * 0.42;
    let center_x = rect.origin.x - band_w + (rect.size.width + band_w * 2.0) * eased;
    let tilt = rect.size.height * 0.35;

    CGContext::save_g_state(Some(ctx));
    let clip = rounded_rect_path(rect, radius);
    CGContext::add_path(Some(ctx), Some(&clip));
    CGContext::clip(Some(ctx));
    CGContext::draw_linear_gradient(
        Some(ctx),
        Some(&grad),
        CGPoint::new(center_x - band_w * 0.5, rect.origin.y),
        CGPoint::new(
            center_x + band_w * 0.5 + tilt,
            rect.origin.y + rect.size.height,
        ),
        CGGradientDrawingOptions::empty(),
    );
    CGContext::restore_g_state(Some(ctx));
}

/// Paints dynamic `28pt` edge scroll-fade gradients ONLY when `can_scroll_start()` or `can_scroll_end()` is true.
fn paint_edge_scroll_fades(
    ctx: &CGContext,
    strip_rect: CGRect,
    is_horiz: bool,
    scroll: &ScrollPhysics,
    palette: &ThemePalette,
) {
    let Some(space) = CGColorSpace::new_device_rgb() else {
        return;
    };
    let bg = palette.panel_bg.to_f32_array();
    let r = f64::from(bg[0]);
    let g = f64::from(bg[1]);
    let b = f64::from(bg[2]);
    let max_a = if palette.is_light { 0.55 } else { 0.68 };
    let fade_span = 28.0;

    if scroll.can_scroll_start() {
        let strength = ((scroll.offset - 2.0) / 24.0).clamp(0.0, 1.0) as f64;
        let comps: [CGFloat; 8] = [r, g, b, max_a * strength, r, g, b, 0.0];
        let locs: [CGFloat; 2] = [0.0, 1.0];
        if let Some(grad) = unsafe {
            CGGradient::with_color_components(Some(&space), comps.as_ptr(), locs.as_ptr(), 2)
        } {
            CGContext::save_g_state(Some(ctx));
            if is_horiz {
                let fr = CGRect::new(
                    strip_rect.origin,
                    CGSize::new(fade_span, strip_rect.size.height),
                );
                CGContext::clip_to_rect(Some(ctx), fr);
                CGContext::draw_linear_gradient(
                    Some(ctx),
                    Some(&grad),
                    CGPoint::new(fr.origin.x, fr.origin.y),
                    CGPoint::new(fr.origin.x + fade_span, fr.origin.y),
                    CGGradientDrawingOptions::empty(),
                );
            } else {
                let fr = CGRect::new(
                    strip_rect.origin,
                    CGSize::new(strip_rect.size.width, fade_span),
                );
                CGContext::clip_to_rect(Some(ctx), fr);
                CGContext::draw_linear_gradient(
                    Some(ctx),
                    Some(&grad),
                    CGPoint::new(fr.origin.x, fr.origin.y),
                    CGPoint::new(fr.origin.x, fr.origin.y + fade_span),
                    CGGradientDrawingOptions::empty(),
                );
            }
            CGContext::restore_g_state(Some(ctx));
        }
    }

    if scroll.can_scroll_end() {
        let rem = (scroll.max_scroll - scroll.offset - 2.0).max(0.0);
        let strength = (rem / 24.0).clamp(0.0, 1.0) as f64;
        let comps: [CGFloat; 8] = [r, g, b, 0.0, r, g, b, max_a * strength];
        let locs: [CGFloat; 2] = [0.0, 1.0];
        if let Some(grad) = unsafe {
            CGGradient::with_color_components(Some(&space), comps.as_ptr(), locs.as_ptr(), 2)
        } {
            CGContext::save_g_state(Some(ctx));
            if is_horiz {
                let x0 = strip_rect.origin.x + strip_rect.size.width - fade_span;
                let fr = CGRect::new(
                    CGPoint::new(x0, strip_rect.origin.y),
                    CGSize::new(fade_span, strip_rect.size.height),
                );
                CGContext::clip_to_rect(Some(ctx), fr);
                CGContext::draw_linear_gradient(
                    Some(ctx),
                    Some(&grad),
                    CGPoint::new(x0, fr.origin.y),
                    CGPoint::new(x0 + fade_span, fr.origin.y),
                    CGGradientDrawingOptions::empty(),
                );
            } else {
                let y0 = strip_rect.origin.y + strip_rect.size.height - fade_span;
                let fr = CGRect::new(
                    CGPoint::new(strip_rect.origin.x, y0),
                    CGSize::new(strip_rect.size.width, fade_span),
                );
                CGContext::clip_to_rect(Some(ctx), fr);
                CGContext::draw_linear_gradient(
                    Some(ctx),
                    Some(&grad),
                    CGPoint::new(fr.origin.x, y0),
                    CGPoint::new(fr.origin.x, y0 + fade_span),
                    CGGradientDrawingOptions::empty(),
                );
            }
            CGContext::restore_g_state(Some(ctx));
        }
    }
}

/// Paints the subtle auto-hiding `3pt` capsule scrollbar thumb along the bottom/right edge.
#[allow(clippy::too_many_arguments)]
fn paint_capsule_scrollbar(
    ctx: &CGContext,
    size: NSSize,
    content_top: CGFloat,
    is_horiz: bool,
    scroll: &ScrollPhysics,
    viewport_len: f32,
    content_len: f32,
    alpha: f64,
    is_light: bool,
) {
    if alpha <= 0.02 {
        return;
    }
    let Some((start_frac, len_frac)) = scroll.thumb_fraction(viewport_len, content_len) else {
        return;
    };
    let thickness = 3.0;
    let color = if is_light {
        (0.0, 0.0, 0.0, 0.34 * alpha)
    } else {
        (1.0, 1.0, 1.0, 0.42 * alpha)
    };

    if is_horiz {
        let track_x = 16.0;
        let track_w = (size.width - 32.0).max(40.0);
        let thumb_w = (track_w * f64::from(len_frac)).max(28.0).min(track_w);
        let thumb_x = track_x
            + (track_w - thumb_w)
                * (f64::from(start_frac) / (1.0 - f64::from(len_frac)).max(0.001)).clamp(0.0, 1.0);
        // Centered cleanly inside the 12pt bottom gutter (ADR-034)
        let thumb_r = CGRect::new(
            CGPoint::new(thumb_x, size.height - 7.5),
            CGSize::new(thumb_w, thickness),
        );
        fill_rounded_rect(ctx, thumb_r, thickness * 0.5, color);
    } else {
        let track_y = content_top + 4.0;
        let track_h = (size.height - track_y - 10.0).max(40.0);
        let thumb_h = (track_h * f64::from(len_frac)).max(28.0).min(track_h);
        let thumb_y = track_y
            + (track_h - thumb_h)
                * (f64::from(start_frac) / (1.0 - f64::from(len_frac)).max(0.001)).clamp(0.0, 1.0);
        let thumb_r = CGRect::new(
            CGPoint::new(size.width - thickness - 4.0, thumb_y),
            CGSize::new(thickness, thumb_h),
        );
        fill_rounded_rect(ctx, thumb_r, thickness * 0.5, color);
    }
}

fn kind_vector_icon(kind: ClipKind) -> GlazeIcon {
    match kind {
        ClipKind::Image => GlazeIcon::Image,
        ClipKind::Link => GlazeIcon::Link,
        ClipKind::Code => GlazeIcon::Code,
        ClipKind::File => GlazeIcon::File,
        ClipKind::Color => GlazeIcon::Palette,
        ClipKind::Text => GlazeIcon::PlainText,
    }
}

fn format_card_relative_time(created_ms: i64, now_ms: i64) -> String {
    let diff_ms = now_ms.saturating_sub(created_ms);
    if diff_ms < 60_000 {
        return "Just now".to_string();
    }
    let minutes = diff_ms / 60_000;
    if minutes < 60 {
        return format!("{minutes} min ago");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return if hours == 1 {
            "1 hr ago".to_string()
        } else {
            format!("{hours} hrs ago")
        };
    }
    let days = hours / 24;
    if days == 1 {
        "1 day ago".to_string()
    } else {
        format!("{days} days ago")
    }
}

fn format_card_metrics(stored: &glaze_storage::StoredClip) -> String {
    match stored.clip.kind {
        ClipKind::Image => {
            if let (Some(w), Some(h)) = (stored.clip.image_width, stored.clip.image_height) {
                format!("{w} × {h}")
            } else {
                format_byte_size(stored.clip.byte_size)
            }
        }
        ClipKind::Code => {
            let lang = stored
                .clip
                .language
                .as_deref()
                .unwrap_or("code")
                .to_ascii_lowercase();
            let lines = stored
                .clip
                .text_content
                .as_deref()
                .map(|t| t.lines().count().max(1))
                .unwrap_or(1);
            format!("{lang} · {lines} lines")
        }
        ClipKind::Text => {
            let chars = stored
                .clip
                .text_content
                .as_deref()
                .map(|t| t.chars().count())
                .unwrap_or(0);
            if chars == 1 {
                "1 character".to_string()
            } else {
                format!("{chars} characters")
            }
        }
        ClipKind::Link => {
            let chars = stored
                .clip
                .text_content
                .as_deref()
                .map(|t| t.chars().count())
                .unwrap_or(0);
            if chars == 1 {
                "1 character".to_string()
            } else {
                format!("{chars} characters")
            }
        }
        ClipKind::Color => stored
            .clip
            .color_hex
            .clone()
            .unwrap_or_else(|| "Color".to_string()),
        ClipKind::File => {
            let n = stored.clip.file_paths.len().max(1);
            if n == 1 {
                "1 file".to_string()
            } else {
                format!("{n} files")
            }
        }
    }
}

/// Resolves the real macOS application icon for `(bundle_id, app_name)`:
/// 1. `NSWorkspace::URLForApplicationWithBundleIdentifier` -> `iconForFile`
/// 2. Scan `NSWorkspace::runningApplications` matching `bundleIdentifier` OR case-insensitive `localizedName` -> `running_app.icon()`
/// 3. Fallback to `/Applications/{app_name}.app` or `/System/Applications/{app_name}.app`
pub fn cached_app_icon(
    bundle_id: Option<&str>,
    app_name: Option<&str>,
) -> Option<Retained<NSImage>> {
    let bid = bundle_id.map(str::trim).filter(|s| !s.is_empty());
    let name = app_name.map(str::trim).filter(|s| !s.is_empty());
    if bid.is_none() && name.is_none() {
        return None;
    }

    let key = format!(
        "{}|{}",
        bid.unwrap_or(""),
        name.unwrap_or("").to_ascii_lowercase()
    );
    APP_ICON_CACHE.with(|cache| {
        if let Some(existing) = cache.borrow().get(&key) {
            return existing.clone();
        }
        let ws = NSWorkspace::sharedWorkspace();

        // 1. Direct bundle identifier lookup
        let mut icon = bid
            .and_then(|b| ws.URLForApplicationWithBundleIdentifier(&NSString::from_str(b)))
            .and_then(|url| url.path())
            .map(|path| ws.iconForFile(&path));

        // 2. Running applications fallback (catches Antigravity, Ego Lite, cmux, Electron/dev apps)
        if icon.is_none() {
            let running = ws.runningApplications();
            for app in running.iter() {
                let bid_match = bid.is_some_and(|want| {
                    app.bundleIdentifier()
                        .is_some_and(|got| got.to_string().eq_ignore_ascii_case(want))
                });
                let name_match = !bid_match
                    && name.is_some_and(|want| {
                        app.localizedName()
                            .is_some_and(|got| got.to_string().eq_ignore_ascii_case(want))
                    });
                if bid_match || name_match {
                    if let Some(found) = app.icon() {
                        icon = Some(found);
                        break;
                    }
                }
            }
        }

        // 3. Common /Applications bundle path fallback when app is no longer running
        if icon.is_none() {
            if let Some(app_n) = name {
                for base in [
                    "/Applications",
                    "/System/Applications",
                    "/System/Applications/Utilities",
                ] {
                    let candidate = format!("{base}/{app_n}.app");
                    if Path::new(&candidate).exists() {
                        icon = Some(ws.iconForFile(&NSString::from_str(&candidate)));
                        break;
                    }
                }
            }
        }

        cache.borrow_mut().insert(key, icon.clone());
        icon
    })
}

/// Computes an exact aspect-ratio-preserving rect centered horizontally and vertically
/// inside `container` (ADR-032: wide or tall screenshots are never squished or cropped).
pub fn compute_aspect_fit_rect(img_w: f64, img_h: f64, container: CGRect) -> CGRect {
    if img_w <= 0.0 || img_h <= 0.0 || container.size.width <= 0.0 || container.size.height <= 0.0 {
        return container;
    }
    let scale = (container.size.width / img_w).min(container.size.height / img_h);
    let draw_w = (img_w * scale).min(container.size.width);
    let draw_h = (img_h * scale).min(container.size.height);
    let x = container.origin.x + (container.size.width - draw_w) * 0.5;
    let y = container.origin.y + (container.size.height - draw_h) * 0.5;
    CGRect::new(CGPoint::new(x, y), CGSize::new(draw_w, draw_h))
}

/// Computes a centered aspect-fill source crop rectangle in `NSImage` coordinate space
/// (`0..img_w`, `0..img_h`) matching `target_w / target_h` with zero distortion (ADR-033).
pub fn compute_aspect_fill_source_rect(
    img_w: f64,
    img_h: f64,
    target_w: f64,
    target_h: f64,
) -> NSRect {
    if img_w <= 0.0 || img_h <= 0.0 || target_w <= 0.0 || target_h <= 0.0 {
        return NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
    }
    let img_aspect = img_w / img_h;
    let dst_aspect = target_w / target_h;
    if img_aspect > dst_aspect {
        let crop_w = img_h * dst_aspect;
        let crop_x = (img_w - crop_w) * 0.5;
        NSRect::new(NSPoint::new(crop_x, 0.0), NSSize::new(crop_w, img_h))
    } else {
        let crop_h = img_w / dst_aspect;
        let crop_y = (img_h - crop_h) * 0.5;
        NSRect::new(NSPoint::new(0.0, crop_y), NSSize::new(img_w, crop_h))
    }
}

fn is_thumb_low_res_cached(path: &str) -> bool {
    THUMB_LOW_RES_CACHE.with(|cache| {
        if let Some(&cached) = cache.borrow().get(path) {
            return cached;
        }
        let low_res = glaze_storage::thumbnail_is_low_res(Path::new(path));
        cache.borrow_mut().insert(path.to_string(), low_res);
        low_res
    })
}

/// Resolves the sharpest on-disk image path for an image clip:
/// if `thumb_path` is still a legacy `<= 320px` thumbnail while `raw_blob_path` exists on disk,
/// prefers `raw_blob_path` directly so Retina rendering is crystal sharp even before backfill finishes.
fn resolve_best_image_path(stored: &glaze_storage::StoredClip) -> Option<&str> {
    let raw = stored
        .raw_blob_path
        .as_deref()
        .or(stored.blob_path.as_deref())
        .filter(|p| Path::new(p).is_file());
    if let Some(tp) = stored.thumb_path.as_deref() {
        if Path::new(tp).is_file() {
            if raw.is_some() && is_thumb_low_res_cached(tp) {
                return raw;
            }
            return Some(tp);
        }
    }
    raw.or(stored.thumb_path.as_deref())
}

/// Evicts any cached `NSImage` and low-res probe entry for `path` (called after Retina upgrade
/// or background link thumbnail completion).
pub fn evict_thumbnail_cache(path: &str) {
    THUMB_CACHE.with(|cache| {
        cache.borrow_mut().remove(path);
    });
    THUMB_LOW_RES_CACHE.with(|cache| {
        cache.borrow_mut().remove(path);
    });
}

pub fn cached_thumbnail(path: &str) -> Option<Retained<NSImage>> {
    THUMB_CACHE.with(|cache| {
        if let Some(existing) = cache.borrow().get(path) {
            return existing.clone();
        }
        let img = NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path));
        cache.borrow_mut().insert(path.to_string(), img.clone());
        img
    })
}

fn cached_file_icon(path: &str) -> Option<Retained<NSImage>> {
    FILE_ICON_CACHE.with(|cache| {
        if let Some(existing) = cache.borrow().get(path) {
            return existing.clone();
        }
        let ws = NSWorkspace::sharedWorkspace();
        let icon = Some(ws.iconForFile(&NSString::from_str(path)));
        cache.borrow_mut().insert(path.to_string(), icon.clone());
        icon
    })
}

fn draw_nsimage(img: &NSImage, rect: NSRect) {
    let zero = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
    draw_nsimage_cropped(img, rect, zero);
}

fn draw_nsimage_cropped(img: &NSImage, dst_rect: NSRect, from_rect: NSRect) {
    unsafe {
        img.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            dst_rect,
            from_rect,
            NSCompositingOperation::SourceOver,
            1.0,
            true,
            None,
        );
    }
}

fn draw_syntax_code(code: &str, lang: Option<CodeLanguage>, rect: NSRect, is_light: bool) {
    let snippet: String = code.chars().take(280).collect();
    let tokens = tokenize(&snippet, lang);
    let font = NSFont::monospacedSystemFontOfSize_weight(11.0, 0.0);
    let attr_str = NSMutableAttributedString::new();

    for tok in tokens {
        let Some(slice) = snippet.get(tok.start..tok.end) else {
            continue;
        };
        let (r, g, b) = token_color(tok.kind, is_light);
        let color = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0);
        let ns_piece = NSString::from_str(slice);
        let len = ns_piece.length();
        let piece = NSMutableAttributedString::initWithString(
            NSMutableAttributedString::alloc(),
            &ns_piece,
        );
        unsafe {
            let keys = [NSFontAttributeName, NSForegroundColorAttributeName];
            let vals: [&AnyObject; 2] = [&*font, &*color];
            let attrs = NSDictionary::from_slices(&keys, &vals);
            piece.setAttributes_range(Some(&attrs), NSRange::new(0, len));
        }
        attr_str.appendAttributedString(&piece);
    }

    attr_str.drawInRect(rect);
}

/// Toggles native macOS `QLPreviewPanel` via runtime class lookup if available.
pub fn toggle_native_quick_look() {
    if let Some(cls) = AnyClass::get(c"QLPreviewPanel") {
        unsafe {
            let shared: *mut AnyObject = msg_send![cls, sharedPreviewPanel];
            if !shared.is_null() {
                let visible: bool = msg_send![shared, isVisible];
                if visible {
                    let _: () = msg_send![shared, orderOut: std::ptr::null::<AnyObject>()];
                } else {
                    let _: () =
                        msg_send![shared, makeKeyAndOrderFront: std::ptr::null::<AnyObject>()];
                }
            }
        }
    }
}

/// Closes native macOS `QLPreviewPanel` if it is currently visible.
pub fn close_native_quick_look() {
    if let Some(cls) = AnyClass::get(c"QLPreviewPanel") {
        unsafe {
            let shared: *mut AnyObject = msg_send![cls, sharedPreviewPanel];
            if !shared.is_null() {
                let visible: bool = msg_send![shared, isVisible];
                if visible {
                    let _: () = msg_send![shared, orderOut: std::ptr::null::<AnyObject>()];
                }
            }
        }
    }
}

fn register_hit(rect: CGRect, action: ChromeAction) {
    HIT_BOXES.with(|b| b.borrow_mut().push(HitBox { rect, action }));
}

fn point_in_rect(pt: NSPoint, rect: CGRect) -> bool {
    pt.x >= rect.origin.x
        && pt.x <= rect.origin.x + rect.size.width
        && pt.y >= rect.origin.y
        && pt.y <= rect.origin.y + rect.size.height
}

fn rgba_to_nscolor(rgba: [f32; 4]) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(
        f64::from(rgba[0]),
        f64::from(rgba[1]),
        f64::from(rgba[2]),
        f64::from(rgba[3]),
    )
}

fn parse_hex_color(hex: &str) -> (f64, f64, f64, f64) {
    let h = hex.trim_start_matches('#');
    if h.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&h[0..2], 16),
            u8::from_str_radix(&h[2..4], 16),
            u8::from_str_radix(&h[4..6], 16),
        ) {
            return (
                f64::from(r) / 255.0,
                f64::from(g) / 255.0,
                f64::from(b) / 255.0,
                1.0,
            );
        }
    }
    (0.04, 0.52, 1.0, 1.0)
}

fn draw_text_styled(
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

fn draw_multiline_text(text: &str, rect: NSRect, size: f64, color: Retained<NSColor>) {
    let font = NSFont::systemFontOfSize(size);
    let para = NSMutableParagraphStyle::new();
    para.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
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

fn draw_multiline_bold_text(text: &str, rect: NSRect, size: f64, color: Retained<NSColor>) {
    let font = NSFont::boldSystemFontOfSize(size);
    let para = NSMutableParagraphStyle::new();
    para.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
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

fn parse_code_lang(name: &str) -> Option<CodeLanguage> {
    match name {
        "Rust" => Some(CodeLanguage::Rust),
        "TypeScript" => Some(CodeLanguage::TypeScript),
        "JavaScript" => Some(CodeLanguage::JavaScript),
        "Python" => Some(CodeLanguage::Python),
        "Go" => Some(CodeLanguage::Go),
        "SQL" => Some(CodeLanguage::Sql),
        "JSON" => Some(CodeLanguage::Json),
        "Shell" => Some(CodeLanguage::Shell),
        "Swift" => Some(CodeLanguage::Swift),
        "HTML" => Some(CodeLanguage::Html),
        "CSS" => Some(CodeLanguage::Css),
        _ => None,
    }
}

fn token_color(kind: TokenKind, is_light: bool) -> (f64, f64, f64) {
    if is_light {
        match kind {
            TokenKind::Keyword => (0.55, 0.22, 0.82),
            TokenKind::String => (0.08, 0.52, 0.28),
            TokenKind::Number => (0.76, 0.36, 0.06),
            TokenKind::Comment => (0.45, 0.49, 0.56),
            TokenKind::Type => (0.08, 0.44, 0.72),
            TokenKind::Function => (0.14, 0.38, 0.85),
            _ => (0.12, 0.14, 0.18),
        }
    } else {
        match kind {
            TokenKind::Keyword => (0.78, 0.56, 0.98),
            TokenKind::String => (0.52, 0.88, 0.64),
            TokenKind::Number => (0.98, 0.74, 0.42),
            TokenKind::Comment => (0.56, 0.60, 0.68),
            TokenKind::Type => (0.48, 0.82, 0.96),
            TokenKind::Function => (0.55, 0.76, 1.0),
            _ => (0.92, 0.94, 0.97),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tight_dock_height_matches_adr_034() {
        assert_eq!(PANEL_HEIGHT, 266.0);
        assert_eq!(tight_horizontal_panel_height(ShelfDensity::Compact), 230.0);
        assert_eq!(
            tight_horizontal_panel_height(ShelfDensity::Comfortable),
            266.0
        );
        assert_eq!(tight_horizontal_panel_height(ShelfDensity::Spacious), 306.0);
    }

    #[test]
    fn compute_aspect_fit_rect_preserves_aspect_and_centers_wide_screenshots() {
        let container = CGRect::new(CGPoint::new(12.0, 34.0), CGSize::new(200.0, 140.0));

        // 841x606 screenshot (aspect 1.3878 < 200/140=1.4286 -> height constrained, centered X)
        let r1 = compute_aspect_fit_rect(841.0, 606.0, container);
        assert!((r1.size.height - 140.0).abs() < 1e-6);
        assert!(((r1.size.width / r1.size.height) - (841.0 / 606.0)).abs() < 1e-6);
        assert!((r1.origin.y - 34.0).abs() < 1e-6);
        assert!(((r1.origin.x - 12.0) - (200.0 - r1.size.width) * 0.5).abs() < 1e-6);

        // 1440x386 ultra-wide screenshot -> width constrained (200pt), centered vertically
        let r2 = compute_aspect_fit_rect(1440.0, 386.0, container);
        assert!((r2.size.width - 200.0).abs() < 1e-6);
        assert!(((r2.size.width / r2.size.height) - (1440.0 / 386.0)).abs() < 1e-6);
        assert!((r2.origin.x - 12.0).abs() < 1e-6);
        assert!(((r2.origin.y - 34.0) - (140.0 - r2.size.height) * 0.5).abs() < 1e-6);

        // 2390x1098 wide screenshot -> width constrained (200pt), centered vertically
        let r3 = compute_aspect_fit_rect(2390.0, 1098.0, container);
        assert!((r3.size.width - 200.0).abs() < 1e-6);
        assert!(((r3.size.width / r3.size.height) - (2390.0 / 1098.0)).abs() < 1e-6);
        assert!(r3.origin.y > container.origin.y);
    }

    #[test]
    fn compute_aspect_fill_source_rect_crops_centered_without_distortion() {
        // GitHub OG 1200x600 (2.0) into 200x76 (2.6316): crops top/bottom evenly
        let src = compute_aspect_fill_source_rect(1200.0, 600.0, 200.0, 76.0);
        assert!((src.size.width - 1200.0).abs() < 1e-6);
        assert!(((src.size.width / src.size.height) - (200.0 / 76.0)).abs() < 1e-6);
        assert!((src.origin.x).abs() < 1e-6);
        assert!((src.origin.y - (600.0 - src.size.height) * 0.5).abs() < 1e-6);

        // Wide panoramic 2400x600 (4.0) into 200x80 (2.5): crops left/right evenly
        let src2 = compute_aspect_fill_source_rect(2400.0, 600.0, 200.0, 80.0);
        assert!((src2.size.height - 600.0).abs() < 1e-6);
        assert!(((src2.size.width / src2.size.height) - 2.5).abs() < 1e-6);
        assert!((src2.origin.y).abs() < 1e-6);
        assert!((src2.origin.x - (2400.0 - src2.size.width) * 0.5).abs() < 1e-6);
    }
}
