# 005 — Add tactile copy/paste celebration, prism shimmer, morphing checkmark toast, and trackpad haptics

- **Status**: TODO
- **Commit**: a623eac
- **Severity**: MEDIUM
- **Category**: Physicality & Origin, Missed Opportunities, Accessibility
- **Estimated scope**: 2 files (`crates/glazeclip/src/mac/panel.rs`, `crates/glazeclip/src/win/render.rs`), ~220 LOC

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
- `paint_toast` appears and disappears instantaneously at full opacity with no entrance/exit motion, no success checkmark glyph, and no timed auto-dismiss.
- Copying a clip is a crisp confirmation moment where a subtle prism shimmer + native macOS Trackpad Haptic tap reinforces completion without blocking the next keystroke.

## Target

Deliver a fast, non-blocking, Reduce-Motion-aware **Joyful Feedback** confirmation sequence on copy/paste/transform actions:

1. **Card tactile compression (`scale(0.975)`)**:
   - Triggered on `copy_clip_by_index`, card click (`SelectAndPasteCard`), or `apply_transform_by_index`.
   - Compresses the active card around its center to `scale = 0.975` (`100 ms` `SNAPPY` spring down, `140 ms` `STANDARD` spring release back to `1.0` — asymmetric tactile release).
   - Interruptible: repeated presses retarget cleanly without resetting scale to `1.0`.
2. **Prism shimmer sweep (`260 ms`)**:
   - Clips to the card's `rounded_rect_path(rect, palette.card_radius)` and sweeps a subtle diagonal specular sheen (`24°` angled linear gradient, peak alpha `0.22` dark / `0.30` light, band width `38%` of card width) left-to-right across the card over `260 ms` using `ease-out` (`cubic-bezier(0.23, 1, 0.32, 1)` approximated in Rust as `1.0 - (1.0 - t).powi(3)` / smooth cubic Hermite).
   - Never blocks interaction or delays Direct Auto-Paste when unpinned (`should_hide_after_paste()` still hides promptly without waiting `260 ms`).
3. **Morphing Checkmark Liquid Glass pill toast**:
   - Enters with `SpringConfig::STANDARD` (`160 ms`), starting from `scale = 0.92`, `translateY = +8.0 pt`, `opacity = 0.0` (never `scale(0)`!) and holds for `1.4 s`, then exits with `SpringConfig::SNAPPY` (`120 ms`) to `opacity = 0.0`, `translateY = +4.0 pt`, `scale = 0.96`.
   - Draws a frosted Liquid Glass pill (`height = 30 pt`, `radius = 15 pt`, `1 pt` specular rim) with a leading circular emerald accent badge (`#30D158`, `18×18 pt`) whose vector checkmark (`GlazeIcon::Check`) scales/draws cleanly in sync with the toast entrance (`0.90 → 1.0`).
   - Re-triggering while visible smoothly interrupts/extends the hold timer and retargets width without restarting from zero.
4. **Native macOS Trackpad Haptic tap**:
   - Call `NSHapticFeedbackManager::defaultPerformer().performFeedbackPattern_performanceTime(NSHapticFeedbackPattern::Generic, NSHapticFeedbackPerformanceTime::Now)` on copy/paste confirmation (wrapped safely so unsupported hardware is a silent no-op).
5. **Reduce Motion gating**:
   - When `system_reduce_motion() == true`: skip card `scale(0.975)` compression, skip the `260 ms` diagonal shimmer sweep, drop toast `translateY` and `scale` motion, and keep a gentle `120 ms` opacity fade on the Checkmark Liquid Glass pill toast + subtle border flash (`alpha 0.25`) + Trackpad Haptic tap so confirmation remains unmistakable.

```rust
/* crates/glazeclip/src/mac/panel.rs — target */
struct JoyfulFeedbackState {
    card_idx: Option<usize>,
    press_scale: SpringState,     // 1.0 -> 0.975 -> 1.0
    shimmer_elapsed_ms: f32,      // 0.0..=260.0
    shimmer_active: bool,
    toast_t: SpringState,         // 0.0 <-> 1.0 (160ms enter / 120ms exit)
    toast_hold_remaining_ms: f32, // 1400.0 ms hold before auto-dismiss
}
```

## Repo conventions to follow

- Vector icons (`GlazeIcon::Check` or checkmark path) are drawn via `draw_icon` (`crates/glazeclip/src/mac/icons.rs`).
- All animation progression runs through the unified 120 Hz driver (`plans/002-interruptible-120hz-spring-driver.md`) and parks at `0%` CPU once `shimmer_active == false` and all springs settle.
- Existing toast placement & styling live in `paint_toast` (`crates/glazeclip/src/mac/panel.rs:2727-2759`).

## Steps

1. **Add `JoyfulFeedbackState` to `PanelMotionState` in `crates/glazeclip/src/mac/panel.rs`**:
   - Add `trigger_copy_celebration(card_idx: Option<usize>, toast: &str)` which:
     - Fires macOS `NSHapticFeedbackManager::defaultPerformer()` (`Generic`, `Now`).
     - Sets `press_scale` target to `0.975` (rebounding to `1.0` after `85 ms`), starts `shimmer_elapsed_ms = 0.0` (`shimmer_active = !reduce_motion`), sets `toast_t.set_target(1.0)` with `toast_hold_remaining_ms = 1400.0`, and calls `wake_animation_driver()`.
2. **Invoke `trigger_copy_celebration` from copy, paste (pinned), and transform call sites (`crates/glazeclip/src/mac/panel.rs`)**:
   - `⌘C` / `⇧⌘C` (`lines 651-659`), `copy_context_card` (`lines 996-1006`), `transform_context_card` (`lines 1028-1037`), `ChromeAction::CleanCardUrl` (`lines 1619-1625`), and `SelectAndPasteCard` / `Return` / `⌘1–⌘9` (fires haptic immediately; plays visual shimmer/toast when panel remains visible/pinned).
3. **Apply card scale & `260 ms` prism shimmer in `paint_card` (`crates/glazeclip/src/mac/panel.rs:2305-2725`)**:
   - When `card_idx == Some(idx)` and `!reduce_motion`: wrap card drawing in `CGContext::save_g_state` / center-pivot `CGContext::scale_ctm(s, s)` / `restore_g_state`.
   - After card content draws, if `shimmer_active`, clip to `rounded_rect_path(rect, radius)` and paint the diagonal prism highlight sweeping from `-0.4 * w` to `+1.4 * w` as `t = (shimmer_elapsed_ms / 260.0).clamp(0.0, 1.0)` eases out.
4. **Upgrade `paint_toast` (`crates/glazeclip/src/mac/panel.rs:2727-2759`)**:
   - Animate opacity (`toast_t`), `translateY` (`+8.0 * (1.0 - toast_t)`), and scale (`0.92 + 0.08 * toast_t`, locked to `1.0` / `0 pt` under Reduce Motion).
   - Render the Liquid Glass pill with `#30D158` leading badge + crisp white vector checkmark + bold message text; auto-clear `ctrl.toast_message` once exit settles (`toast_t.value <= 0.01 && toast_t.target == 0.0`).
5. **Mirror checkmark toast & card pulse in `crates/glazeclip/src/win/render.rs`**:
   - Render the matching checkmark pill toast and subtle card pulse in Direct2D without breaking `cargo wcheck`.

## Boundaries

- Do NOT delay unpinned Direct Auto-Paste (`hide_panel()` + `CGEvent` `Cmd+V`) waiting for the `260 ms` shimmer — auto-paste latency must remain instant.
- Do NOT fire haptics on hover or arrow key navigation — ONLY on explicit copy, paste, transform, or Vault save confirmations.
- Do NOT add new Cargo dependencies (`objc2-app-kit` already exposes `NSHapticFeedbackManager` / `NSHapticFeedbackPerformer`).
- If a step doesn't match the code you find (drift since commit `a623eac`), STOP and report instead of improvising.

## Verification

- **Mechanical**:
  - `cargo test --workspace` passes.
  - `cargo clippy --workspace --all-targets -- -D warnings` exits `0`.
  - `cargo wcheck` exits `0`.
- **Feel check**: run GlazeClip on macOS with a Force Touch trackpad and confirm:
  - Pressing `⌘C` on a card triggers a crisp single haptic tap, compresses the card subtly (`0.975`) with snappy rebound, sweeps a clean `260 ms` prism shimmer clipped cleanly inside the card's `14 pt` corners, and springs in the Checkmark Liquid Glass pill toast.
  - Rapidly pressing `⌘C` 3× restarts the shimmer cleanly and keeps the toast alive without jumping back to `opacity = 0`.
  - Toast auto-dismisses smoothly after `~1.4 s` and CPU returns to `0%`.
  - At 10× slowed `dt`, confirm the shimmer stays clipped to the card corner radius and the checkmark toast scales from `0.92` (never `0`).
  - With **Reduce Motion** enabled, confirm card scale and shimmer sweep are skipped while the Checkmark toast still fades opacity smoothly over `120 ms` and haptics still fire.
- **Done when**: Copy/paste/transform delivers tactile `scale(0.975)` press feedback, `260 ms` clipped prism shimmer, auto-dismissing Checkmark Liquid Glass toast, and macOS Trackpad Haptic confirmation with proper Reduce Motion gating.
