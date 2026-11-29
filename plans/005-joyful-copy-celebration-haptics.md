# 005 — Add tactile copy/paste celebration, prism shimmer, inside-card prism glass pill stamp, and trackpad haptics

- **Status**: UPDATED (v0.4.1 — ADR-035 Inside-Card Prism Glass Pill Stamp)
- **Commit**: a623eac (superseded geometry in v0.4.1 per ADR-034 & ADR-035)
- **Severity**: MEDIUM
- **Category**: Physicality & Origin, Missed Opportunities, Accessibility
- **Estimated scope**: 2 files (`crates/glazeclip/src/mac/panel.rs`, `crates/glazeclip/src/win/render.rs`), ~240 LOC

## Problem

Copying (`⌘C` / `⇧⌘C`), pasting (`Enter` / click / `⌘1`–`⌘9` when pinned), or transforming a clip currently offers only a static, teleporting dark text pill (`paint_toast`) with zero press feedback on the card, zero visual confirmation on the card itself, and zero tactile haptic feedback on macOS Force Touch trackpads.

```rust
/* crates/glazeclip/src/mac/panel.rs:650-659 — current */
        // ⌘C (8) / ⇧⌘C -> Copy selected clip without pasting or closing (when search not focused or empty)
        8 if cmd && (!search_focused || search_empty) => {
            let backend = glaze_clipboard::native_backend();
            with_controller(|ctrl| {
                let idx = ctrl.selected_index;
                let _ = ctrl.copy_clip_by_index(idx, shift, backend.as_ref());
            });
            refresh_strip();
            true
        }
```

```rust
/* crates/glazeclip/src/mac/panel.rs:2727-2759 — current */
fn paint_toast(ctx: &CGContext, ctrl: &AppController, palette: &ThemePalette, size: NSSize) {
    let Some(ref msg) = ctrl.toast_message else {
        return;
    };
    if msg.is_empty() {
        return;
    }
    let tw = (msg.chars().count() as f64 * 6.8 + 26.0).clamp(110.0, (size.width - 40.0).max(110.0));
    let th = 26.0;
    let rect = CGRect::new(
        CGPoint::new((size.width - tw) * 0.5, size.height - th - 8.0),
        CGSize::new(tw, th),
    );
    // ...
    fill_rounded_rect(ctx, rect, th * 0.5, bg);
    stroke_rounded_rect(ctx, rect, th * 0.5, (1.0, 1.0, 1.0, 0.14), 1.0);
    draw_text_styled(msg, ...);
}
```

Why it feels wrong:
- Pressing or copying a card gives zero tactile compression (`scale(0.975)`), violating physical press feedback (`0.95–0.98`, `100–160 ms`).
- A bottom-of-panel `paint_toast` decouples visual confirmation from the acted card and forces the horizontal dock to reserve a `38 pt` empty glass void beneath the card strip (eliminated in v0.4.1 per ADR-034).
- Copying, pasting, or enqueueing a clip is a crisp confirmation moment where an inside-card frosted pill stamp, subtle prism shimmer, accent border pulse, and native macOS Trackpad Haptic tap reinforce completion right where the user is looking without blocking the next keystroke.

## Target

Deliver a fast, non-blocking, Reduce-Motion-aware **Joyful Feedback** confirmation sequence on copy/paste/transform/queue actions using the **Inside-Card Prism Glass Pill Stamp** geometry (ADR-035):

1. **Card tactile compression (`scale(0.975)`)**:
   - Triggered on `copy_clip_by_index`, card click (`SelectAndPasteCard`), `apply_transform_by_index`, or queue enqueue (`⌘⇧Q`).
   - Compresses the active card around its center to `scale = 0.975` (`100 ms` `SNAPPY` spring down, `140 ms` `STANDARD` spring release back to `1.0` — asymmetric tactile release).
   - Interruptible: repeated presses retarget cleanly without resetting scale to `1.0`.
2. **Prism shimmer sweep (`260 ms`) & accent border pulse**:
   - Clips to the card's `rounded_rect_path(rect, palette.card_radius)` and sweeps a subtle diagonal specular sheen (`24°` angled linear gradient, peak alpha `0.22` dark / `0.30` light, band width `38%` of card width) left-to-right across the card over `260 ms` using `ease-out` (`cubic-bezier(0.23, 1, 0.32, 1)` approximated in Rust as `1.0 - (1.0 - t).powi(3)` / smooth cubic Hermite).
   - Pulses the acted card's `14 pt` rounded contour with a crisp accent border highlight synchronized with the celebration envelope.
   - Never blocks interaction or delays Direct Auto-Paste when unpinned (`should_hide_after_paste()` still hides promptly without waiting `260 ms`).
3. **Inside-Card Prism Glass Pill Stamp (ADR-035)**:
   - Renders directly inside the **lower-center** of the acted card (`[✓] Copied` / `[✓] Pasted` / `[✓] Queued`) so zero bottom dock space is wasted (enabling ADR-034's tight `12 pt` bottom dock and `266 pt` horizontal height).
   - Enters with `SpringConfig::STANDARD` (`160 ms`), starting from `scale = 0.92`, `translateY = +6.0 pt`, `opacity = 0.0` (never `scale(0)`!) and holds for `1.4 s`, then exits with `SpringConfig::SNAPPY` (`120 ms`) to `opacity = 0.0`, `translateY = +4.0 pt`, `scale = 0.96`.
   - Draws a compact frosted Liquid Glass pill (`height = 28 pt`, `radius = 14 pt`, `1 pt` specular rim) with a leading circular emerald accent badge (`#30D158`) whose animated stroke checkmark draws cleanly in sync with the pill entrance.
   - Re-triggering while visible smoothly interrupts/extends the hold timer and retargets label width without restarting from zero.
4. **Compact Chrome-Bar Pill for Non-Card Feedback**:
   - Global or non-card feedback (e.g., `Undo delete`, queue drained, or background status messages where `card_idx` is `None`) renders as a compact frosted pill inline in the top chrome bar instead of reserving a bottom-of-panel toast lane.
5. **Native macOS Trackpad Haptic tap**:
   - Call `NSHapticFeedbackManager::defaultPerformer().performFeedbackPattern_performanceTime(NSHapticFeedbackPattern::Generic, NSHapticFeedbackPerformanceTime::Now)` on copy/paste/transform/queue confirmation (wrapped safely so unsupported hardware is a silent no-op).
6. **Reduce Motion gating (opacity-only fallback)**:
   - When `system_reduce_motion() == true`: skip card `scale(0.975)` compression, skip the `260 ms` diagonal shimmer sweep, drop pill stamp `translateY` and `scale` motion, and keep a gentle `120 ms` opacity-only fade on the Inside-Card Prism Glass Pill Stamp (or compact chrome-bar pill) + subtle static accent border highlight + Trackpad Haptic tap so confirmation remains unmistakable.

```rust
/* crates/glazeclip/src/mac/panel.rs — target (ADR-035) */
struct JoyfulFeedbackState {
    card_idx: Option<usize>,       // Some(idx) -> inside-card lower-center pill; None -> chrome-bar pill
    press_scale: SpringState,      // 1.0 -> 0.975 -> 1.0
    shimmer_elapsed_ms: f32,       // 0.0..=260.0
    shimmer_active: bool,
    stamp_t: SpringState,          // 0.0 <-> 1.0 (160ms enter / 120ms exit)
    stamp_hold_remaining_ms: f32,  // 1400.0 ms hold before auto-dismiss
}
```

## Repo conventions to follow

- Vector icons (`GlazeIcon::Check` or animated checkmark stroke path) are drawn via `draw_icon` / Core Graphics paths (`crates/glazeclip/src/mac/icons.rs`).
- All animation progression runs through the unified 120 Hz driver (`plans/002-interruptible-120hz-spring-driver.md`) and parks at `0%` CPU once `shimmer_active == false` and all springs settle.
- Horizontal dock height stays a tight `266 pt` with `12 pt` bottom padding and an inset auto-hiding `3 pt` scrollbar capsule (ADR-034); no bottom-of-panel toast lane is reserved.

## Steps

1. **Add `JoyfulFeedbackState` to `PanelMotionState` in `crates/glazeclip/src/mac/panel.rs`**:
   - Add `trigger_copy_celebration(card_idx: Option<usize>, label: &str)` which:
     - Fires macOS `NSHapticFeedbackManager::defaultPerformer()` (`Generic`, `Now`).
     - Sets `press_scale` target to `0.975` (rebounding to `1.0` after `85 ms`), starts `shimmer_elapsed_ms = 0.0` (`shimmer_active = !reduce_motion`), sets `stamp_t.set_target(1.0)` with `stamp_hold_remaining_ms = 1400.0`, and calls `wake_animation_driver()`.
2. **Invoke `trigger_copy_celebration` from copy, paste (pinned), queue, and transform call sites (`crates/glazeclip/src/mac/panel.rs`)**:
   - `⌘C` / `⇧⌘C`, `copy_context_card`, `transform_context_card`, `⌘⇧Q` queue enqueue, and `SelectAndPasteCard` / `Return` / `⌘1–⌘9` (fires haptic immediately; plays visual inside-card pill stamp + shimmer when panel remains visible/pinned).
3. **Apply card scale, `260 ms` prism shimmer, accent border pulse, and lower-center Inside-Card Prism Glass Pill Stamp in `paint_card` (`crates/glazeclip/src/mac/panel.rs`)**:
   - When `card_idx == Some(idx)` and `!reduce_motion`: wrap card drawing in `CGContext::save_g_state` / center-pivot `CGContext::scale_ctm(s, s)` / `restore_g_state`.
   - After card content draws, if `shimmer_active`, clip to `rounded_rect_path(rect, radius)` and paint the diagonal prism highlight sweeping from `-0.4 * w` to `+1.4 * w` as `t = (shimmer_elapsed_ms / 260.0).clamp(0.0, 1.0)` eases out, alongside the accent border pulse.
   - Paint the Inside-Card Prism Glass Pill Stamp (`[✓] Copied` / `[✓] Pasted` / `[✓] Queued`) centered horizontally in the lower-center of the card rect (`stamp_t` driving opacity, `+6 pt` translateY, `0.92 → 1.0` scale, and animated `#30D158` checkmark stroke; locked to opacity-only `120 ms` under Reduce Motion).
4. **Render compact chrome-bar pill for non-card feedback (`card_idx == None`)**:
   - Replace the old bottom-of-panel `paint_toast` placement with a compact frosted pill in the top chrome bar when `card_idx` is `None`; auto-clear `ctrl.toast_message` once exit settles (`stamp_t.value <= 0.01 && stamp_t.target == 0.0`).
5. **Mirror Inside-Card Prism Glass Pill Stamp & chrome-bar fallback in `crates/glazeclip/src/win/render.rs`**:
   - Render the matching inside-card pill stamp, accent border pulse, and compact chrome-bar pill in Direct2D without breaking `cargo wcheck`.

## Boundaries

- Do NOT reserve bottom-of-panel toast margin below the card strip (preserve ADR-034's `12 pt` bottom dock / `266 pt` horizontal height).
- Do NOT delay unpinned Direct Auto-Paste (`hide_panel()` + `CGEvent` `Cmd+V`) waiting for the `260 ms` shimmer — auto-paste latency must remain instant.
- Do NOT fire haptics on hover or arrow key navigation — ONLY on explicit copy, paste, queue, transform, or Vault save confirmations.
- Do NOT add new Cargo dependencies (`objc2-app-kit` already exposes `NSHapticFeedbackManager` / `NSHapticFeedbackPerformer`).

## Verification

- **Mechanical**:
  - `cargo test --workspace` passes.
  - `cargo clippy --workspace --all-targets -- -D warnings` exits `0`.
  - `cargo wcheck` exits `0`.
- **Feel check**: run GlazeClip on macOS with a Force Touch trackpad and confirm:
  - Pressing `⌘C` on a card triggers a crisp single haptic tap, compresses the card subtly (`0.975×`) with snappy rebound, sweeps a clean `260 ms` prism shimmer + accent border pulse clipped cleanly inside the card's `14 pt` corners, and springs the `[✓] Copied` Inside-Card Prism Glass Pill Stamp (with animated emerald checkmark stroke) into the lower-center of that card.
  - Rapidly pressing `⌘C` 3× restarts the shimmer cleanly and keeps the inside-card pill alive without jumping back to `opacity = 0`.
  - Non-card notices (e.g. Undo) appear cleanly as a compact chrome-bar pill with zero bottom dock void.
  - Pill stamp auto-dismisses smoothly after `~1.4 s` and CPU returns to `0%`.
  - At 10× slowed `dt`, confirm the shimmer stays clipped to the card corner radius and the inside-card pill scales from `0.92` (never `0`).
  - With **Reduce Motion** enabled, confirm card scale, shimmer sweep, and pill translation/scale are skipped while the inside-card (or chrome-bar) pill still fades opacity smoothly over `120 ms` with a subtle static accent border flash and haptics.
- **Done when**: Copy/paste/queue/transform delivers tactile `scale(0.975)` press feedback, `260 ms` clipped prism shimmer, accent border pulse, lower-center Inside-Card Prism Glass Pill Stamp (plus compact chrome-bar pill for non-card feedback), and macOS Trackpad Haptic confirmation with full Reduce Motion opacity-only gating (ADR-035).
