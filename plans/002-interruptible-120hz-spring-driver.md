# 002 — Unify motion onto an on-demand 120Hz spring driver with interruptible enter/exit

- **Status**: TODO
- **Commit**: a623eac
- **Severity**: HIGH
- **Category**: Interruptibility, Performance & Accessibility
- **Estimated scope**: 3 files (`crates/glazeclip/src/mac/panel.rs`, `crates/glazeclip/src/win/panel.rs`, `crates/glaze-core/src/spring.rs`), ~210 LOC

## Problem

Panel open/close animation currently runs on a one-off `60 Hz` cubic-ease `NSTimer` (`SLIDE_TIMER`) that ignores `glaze_core::spring::SpringState`, cannot interrupt mid-flight, teleports on dismiss, and nukes all visual fade feedback under Reduce Motion.

1. **Non-interruptible timer & wrong curve**: `show_panel` in `crates/glazeclip/src/mac/panel.rs:348-404` hardcodes a `0.016 s` (`60 Hz`) `NSTimer` with `1.0 - (1.0 - raw_t).powi(3)` over `140 ms`. Rapidly toggling `⌘⇧V` invalidates the timer and restarts from `alpha = 0.0` at full `24 pt` offset instead of carrying velocity from the current visual frame.
2. **Teleporting exit**: `hide_panel` in `crates/glazeclip/src/mac/panel.rs:408-432` calls `ui.panel.orderOut(None)` immediately with no exit transition, while `show_panel` slides in — creating a jarring spatial snap on dismissal.
3. **All-or-nothing Reduce Motion**: `crates/glazeclip/src/mac/panel.rs:335-346` jumps straight to `setAlphaValue(1.0)` when `reduce_motion` is `true`, stripping even gentle opacity feedback (violating the accessibility rule: drop position movement, keep opacity feedback).
4. **No unified 120 Hz driver**: Future springs (`ScrollPhysics`, morphing search capsule, `⌘` badge reveal, copy celebration shimmer) would each spawn separate `NSTimer`s unless consolidated into a single on-demand `120 Hz` (`~8.33 ms`) driver that parks completely at `0%` idle CPU the instant every active spring settles.

```rust
/* crates/glazeclip/src/mac/panel.rs:335-404 — current */
    if reduce_motion {
        PANEL_UI.with(|slot| {
            if let Some(ui) = slot.borrow().as_ref() {
                ui.panel.setAlphaValue(1.0);
                ui.panel.setFrame_display(target, true);
                ui.panel.orderFrontRegardless();
                ui.panel.makeKeyWindow();
                ui.strip_view.setNeedsDisplay(true);
            }
        });
        return;
    }
    // ...
    let start_time = Instant::now();
    let block = RcBlock::new(move |timer: NonNull<NSTimer>| {
        let elapsed = start_time.elapsed().as_secs_f64();
        let raw_t = (elapsed / 0.14).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - raw_t).powi(3);
        // ...
        if raw_t >= 1.0 {
            unsafe { timer.as_ref().invalidate() };
            SLIDE_TIMER.with(|slot| { *slot.borrow_mut() = None; });
        }
    });
    let timer =
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.016, true, &block) };
```

```rust
/* crates/glazeclip/src/mac/panel.rs:421-431 — current */
    SLIDE_TIMER.with(|slot| {
        if let Some(old) = slot.borrow_mut().take() {
            old.invalidate();
        }
    });

    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            ui.panel.orderOut(None);
        }
    });
```

## Target

Replace `SLIDE_TIMER` with a single unified `PanelAnimator` backed by `glaze_core::spring::SpringState` and an on-demand `120 Hz` (`1.0 / 120.0 = 0.008333 s`) main-thread display timer (ProMotion-ready) that invalidates itself immediately whenever all springs settle (`0%` idle CPU):

- **Panel reveal spring (`panel_progress: SpringState`)**:
  - Range `0.0` (hidden) ↔ `1.0` (visible).
  - Enter: `SpringConfig::STANDARD` (`duration_ms: 160.0`, `epsilon: 0.001`), sliding along `edge.slide_vector(24.0) * (1.0 - value)` with `alpha = value.clamp(0.0, 1.0)`.
  - Exit: `SpringConfig::SNAPPY` (`duration_ms: 120.0`, `epsilon: 0.001`) — asymmetric exit is snappier than enter; calls `orderOut(None)` only once `panel_progress.value <= 0.01 && panel_progress.target == 0.0`.
  - **Interruptibility**: Toggling `⌘⇧V` mid-enter or mid-exit only flips `panel_progress.set_target(0.0 | 1.0)` while preserving current `value` and `velocity` — zero restart from zero, zero frame jump.
- **Reduce Motion (`opacity-only` preservation)**:
  - When `system_reduce_motion() == true`, keep frame fixed at `target` (zero `24 pt` slide movement) while animating `panel_opacity: SpringState` over `120 ms` (`0.0 ↔ 1.0`) so comprehension and state continuity remain intact without vestibular motion.
- **Single-driver hub**: `ensure_anim_driver_running()` starts one `0.008333 s` timer (clamping per-tick `dt` to `0.001..=0.033 s` using `Instant::now()`) and steps all active panel springs (`panel_progress`, `scroll_physics`, `search_capsule`, `cmd_badge_reveal`, `copy_celebration`) in one coalesced frame; if none return `true`, it invalidates and drops the timer immediately.
- **Windows parity**: Update `ParkedFrameClock` in `crates/glazeclip/src/win/panel.rs:166-168` to sleep `Duration::from_millis(8)` (`~120 Hz`) while active and remain parked on `Condvar::wait` at `0%` CPU whenever no spring is active.

```rust
/* crates/glazeclip/src/mac/panel.rs — target */
struct PanelMotionState {
    panel_progress: SpringState,
    panel_hiding: bool,
    scroll: ScrollPhysics,
    search_width_t: SpringState,
    cmd_reveal_t: SpringState,
    last_tick: Option<Instant>,
}
```

## Repo conventions to follow

- Spring configurations and closed-form math live in `crates/glaze-core/src/spring.rs:15-31` (`SpringConfig::SNAPPY = 120.0 ms`, `SpringConfig::STANDARD = 160.0 ms`, `SpringConfig::SMOOTH = 200.0 ms`).
- Reduce Motion detection already exists at `crates/glazeclip/src/mac/glass.rs` via `system_reduce_motion()` (imported in `crates/glazeclip/src/mac/panel.rs:40`).
- Zero-idle discipline (ADR-003): no background timer may run when all springs are settled or the panel is hidden.

## Steps

1. **Introduce `PanelMotionState` and `ANIM_TIMER` in `crates/glazeclip/src/mac/panel.rs`**:
   - Replace `SLIDE_TIMER` (`crates/glazeclip/src/mac/panel.rs:98`) with `static MOTION: RefCell<PanelMotionState>` and `static ANIM_TIMER: RefCell<Option<Retained<NSTimer>>>`.
   - Implement `wake_animation_driver()` which spawns the `1.0 / 120.0` s `NSTimer` only if `ANIM_TIMER` is `None`, records `last_tick = Some(Instant::now())`, and on each tick computes `dt = last_tick.elapsed().as_secs_f32().clamp(0.001, 0.033)`.
2. **Refactor `show_panel()` and `hide_panel()` (`crates/glazeclip/src/mac/panel.rs:314-432`)**:
   - In `show_panel()`: set `panel_hiding = false`, `panel_progress.set_target(1.0)`, show the panel at its current interpolated frame/alpha (never resetting `value = 0.0` if already mid-exit!), and call `wake_animation_driver()`.
   - In `hide_panel()`: set `panel_hiding = true`, `panel_progress.set_target(0.0)`, keep the panel visible until `panel_progress` settles (`<= 0.01`), then call `ui.panel.orderOut(None)` and reset `panel_hiding = false`.
   - When `reduce_motion == true`, lock the window frame at `target` (zero translation) and drive `alpha` with `panel_progress` (`120 ms` `SNAPPY`).
3. **Auto-park at 0% idle CPU**:
   - At the end of each animation tick, if every spring (`panel_progress`, `scroll`, `search_width_t`, `cmd_reveal_t`, and any active celebration state) returns `moving == false`, invalidate `ANIM_TIMER`, set it to `None`, and clear `last_tick = None`.
4. **Update Windows `ParkedFrameClock` (`crates/glazeclip/src/win/panel.rs:166-168`)**:
   - Change the active frame sleep from `Duration::from_millis(16)` to `Duration::from_millis(8)` (`120 Hz` ceiling) and drive panel reveal/scroll transitions through `SpringState` before re-parking on `Condvar::wait`.

## Boundaries

- Do NOT modify `crates/glazeclip/src/mac/app.rs`'s `0.5 s` clipboard polling timer.
- Do NOT introduce `CVDisplayLink` deprecated C callbacks or new crates; `NSTimer` at `1.0/120.0` s on the main run loop with `Instant`-measured `dt` is zero-dependency and clean under `objc2`.
- Do NOT animate `show_panel` when `panel_visible` is already `true` and `panel_progress.value == 1.0`.
- If a step doesn't match the code you find (drift since commit `a623eac`), STOP and report instead of improvising.

## Verification

- **Mechanical**:
  - `cargo test --workspace` passes.
  - `cargo clippy --workspace --all-targets -- -D warnings` exits `0`.
  - `cargo wcheck` exits `0`.
  - `./target/release/glazeclip --self-test` passes (`panel_open < 100 ms`).
- **Feel check**: run GlazeClip on macOS and confirm:
  - Pressing `⌘⇧V` slides and fades the panel in smoothly from the active `PanelEdge` in `160 ms` (`120 Hz` on ProMotion displays); dismissing with `Esc` exits smoothly in `120 ms` (snappier than enter).
  - Spamming `⌘⇧V` 5× rapidly reverses direction mid-flight from the exact current position and opacity without ever snapping or restarting from zero.
  - Waiting 1 second after any animation settles shows `0.0%` CPU in Activity Monitor (timer completely invalidated).
  - At 10× slowed `dt`, confirm smooth critically damped deceleration with zero bounce on panel enter/exit.
  - With macOS **Reduce Motion** enabled, confirm the panel does not slide (`0 pt` translation) while still fading opacity smoothly over `120 ms`.
- **Done when**: One unified on-demand 120 Hz driver powers all panel springs, enter/exit is seamlessly interruptible, Reduce Motion preserves opacity feedback, and idle CPU is `0%`.
