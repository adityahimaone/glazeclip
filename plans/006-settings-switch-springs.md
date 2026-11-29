# 006 — Animate Oyenza capsule switches in Advanced settings with 120ms SNAPPY springs

- **Status**: TODO
- **Commit**: a623eac
- **Severity**: LOW
- **Category**: Interruptibility & Missed Opportunities
- **Estimated scope**: 2 files (`crates/glazeclip/src/mac/settings_window.rs`, `crates/glazeclip/src/win/settings_window.rs`), ~110 LOC

## Problem

Every Apple-style capsule toggle switch (`36×20 pt` track, `16×16 pt` white knob) in `Advanced settings` teleports its knob instantaneously between `left` (`off`) and `right` (`on`) and snaps its track fill directly between neutral gray and `#0A84FF` / `#007AFF` blue.

```rust
/* crates/glazeclip/src/mac/settings_window.rs:1938-1967 — current */
    let sw = CGRect::new(
        CGPoint::new(
            row.origin.x + row.size.width - ROW_PAD - SWITCH_W,
            row.origin.y + (row.size.height - SWITCH_H) * 0.5,
        ),
        CGSize::new(SWITCH_W, SWITCH_H),
    );
    let track = if on {
        rgba_tuple(sf.blue)
    } else if is_light {
        (0.0, 0.0, 0.0, 0.16)
    } else {
        (1.0, 1.0, 1.0, 0.18)
    };
    fill_rounded_rect(ctx, sw, SWITCH_H * 0.5, track);

    let inset = (SWITCH_H - SWITCH_KNOB) * 0.5;
    let knob_x = if on {
        sw.origin.x + sw.size.width - inset - SWITCH_KNOB
    } else {
        sw.origin.x + inset
    };
    let knob = CGRect::new(
        CGPoint::new(knob_x, sw.origin.y + inset),
        CGSize::new(SWITCH_KNOB, SWITCH_KNOB),
    );
    fill_rounded_rect(ctx, knob, SWITCH_KNOB * 0.5, (1.0, 1.0, 1.0, 1.0));
```

Why it feels wrong:
- Toggling a switch in an Oyenza-grade native macOS settings window (`ADR-019`) is a classic tactile state change where an instant teleport reads as a static canvas rather than a real physical control.
- Clicking the same switch twice rapidly must reverse mid-slide without jumping.

## Target

Drive every Oyenza capsule switch knob and track color blend with a per-switch `glaze_core::spring::SpringState` using `SpringConfig::SNAPPY` (`duration_ms: 120.0`, `epsilon: 0.001`) on a lazy, self-stopping `120 Hz` settings animation timer (freed on `windowWillClose:` to uphold ADR-016's zero-idle guarantee):

- **Knob interpolation**:
  - `t = spring.value.clamp(0.0, 1.0) as f64` (`0.0` = OFF, `1.0` = ON).
  - `knob_x = (sw.origin.x + inset) + (sw.size.width - inset * 2.0 - SWITCH_KNOB) * t`.
  - Subtle `1 px` soft drop shadow / dark hairline (`alpha 0.14`) under the white knob for tactile depth in Light mode.
- **Track color crossfade**:
  - Linearly interpolate `RGBA` between `off_track` and `rgba_tuple(sf.blue)` by `t`.
- **Zero-idle timer lifecycle**:
  - `SETTINGS_ANIM_TIMER` starts ONLY when a switch toggles, steps every active switch spring at `1.0 / 120.0` s (`dt` clamped to `0.001..=0.033 s`), calls `content_view.setNeedsDisplay(true)`, and invalidates itself the instant every switch spring settles — and is unconditionally invalidated + cleared in `SettingsWindowDelegate::window_will_close` (`crates/glazeclip/src/mac/settings_window.rs:236-248`).
- **Reduce Motion**:
  - When `system_reduce_motion() == true`: `SpringState::step(dt, SpringConfig::SNAPPY, true)` snaps `knob_x` immediately (`0 pt` slide) while preserving the color state update cleanly.

```rust
/* crates/glazeclip/src/mac/settings_window.rs — target */
thread_local! {
    static SWITCH_SPRINGS: RefCell<HashMap<&'static str, SpringState>> = RefCell::new(HashMap::new());
    static SETTINGS_ANIM_TIMER: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };
    static SETTINGS_LAST_TICK: Cell<Option<Instant>> = const { Cell::new(None) };
}
```

## Repo conventions to follow

- Settings window state and cleanup on close live in `crates/glazeclip/src/mac/settings_window.rs:92-99,235-249` (ADR-016 zero-idle lifecycle: all handles and timers cleared on `windowWillClose:`).
- Spring constants live in `crates/glaze-core/src/spring.rs:15-19` (`SpringConfig::SNAPPY`, `120.0 ms`, `epsilon: 0.001`).
- Reduce Motion check uses `crate::mac::glass::system_reduce_motion()`.

## Steps

1. **Add `SWITCH_SPRINGS`, `SETTINGS_ANIM_TIMER`, and `wake_settings_anim_driver()` to `crates/glazeclip/src/mac/settings_window.rs`**:
   - Key each switch by a stable `&'static str` ID (e.g. `"launch_at_login"`, `"plain_text"`, `"auto_strip"`, `"panel_pinned"`, `"always_show_badges"`, `"link_previews"`).
   - On first draw of a switch ID, initialize `SpringState::new(if on { 1.0 } else { 0.0 })` so opening the Settings window never spuriously animates already-enabled switches.
   - When `on` differs from `spring.target`, call `spring.set_target(if on { 1.0 } else { 0.0 })` and `wake_settings_anim_driver()`.
2. **Update `draw_switch_row` (`crates/glazeclip/src/mac/settings_window.rs:1916-1967`)**:
   - Accept `switch_id: &'static str`, query `t = switch_spring_value(switch_id, on)`, lerp `track` RGBA between `off_track` and `rgba_tuple(sf.blue)`, and position `knob_x` continuously across `[left, right]` using `t`.
3. **Guarantee zero-idle cleanup in `SettingsWindowDelegate::window_will_close` (`crates/glazeclip/src/mac/settings_window.rs:236-248`)**:
   - Invalidate and take `SETTINGS_ANIM_TIMER`, clear `SWITCH_SPRINGS`, and reset `SETTINGS_LAST_TICK = None`.
4. **Mirror `SpringState` switch tracking in `crates/glazeclip/src/win/settings_window.rs`**:
   - Ensure the Windows Settings switches share the same `SpringConfig::SNAPPY` (`120 ms`) knob interpolation when toggled and pass `cargo wcheck`.

## Boundaries

- Do NOT animate switches when first opening `Advanced settings` or switching sidebar sections — initialize each spring directly at its persisted boolean value (`0.0` or `1.0`).
- Do NOT leave `SETTINGS_ANIM_TIMER` running once all switch springs report `moving == false` or after the window closes.
- Do NOT change `SETTINGS_W` (`840`), `SETTINGS_H` (`580`), `SWITCH_W` (`36`), `SWITCH_H` (`20`), or `SWITCH_KNOB` (`16`).
- If a step doesn't match the code you find (drift since commit `a623eac`), STOP and report instead of improvising.

## Verification

- **Mechanical**:
  - `cargo test --workspace` passes.
  - `cargo clippy --workspace --all-targets -- -D warnings` exits `0`.
  - `cargo wcheck` exits `0`.
- **Feel check**: open `Advanced settings` (`⌘,`) on macOS and confirm:
  - Opening the window renders all switches settled with zero unwanted entrance slide.
  - Clicking any toggle row slides the white `16×16` knob across the `36×20` capsule in `120 ms` (`SNAPPY`) while crossfading the track color smoothly to `#0A84FF` / `#007AFF`.
  - Rapidly double-clicking a toggle smoothly reverses the knob mid-slide without jumping to an endpoint.
  - Closing the Settings window invalidates the timer and drops idle CPU to `0%`.
  - With **Reduce Motion** enabled, toggling switches snaps the knob cleanly without slide motion.
- **Done when**: Every Oyenza capsule switch in `Advanced settings` animates with a `120 ms` `SNAPPY` interruptible spring, respects Reduce Motion, and cleanly tears down its timer on settle and window close.
