# 001 — Implement bounded rubber-band scroller, capsule scrollbar, and dynamic edge fades

- **Status**: TODO
- **Commit**: a623eac
- **Severity**: HIGH
- **Category**: Interruptibility & Physicality
- **Estimated scope**: 3 files (`crates/glaze-core/src/spring.rs`, `crates/glazeclip/src/mac/panel.rs`, `crates/glazeclip/src/win/render.rs`), ~240 LOC

## Problem

Scrolling the clip card strip has no upper bound on trackpad/wheel input, teleports abruptly on keyboard arrow navigation, and gives zero visual cues at either edge of the strip.

1. **Unbounded scroll past the last card**: `scroll_wheel` in `crates/glazeclip/src/mac/panel.rs:1444-1458` only clamps at `0.0` (`max(0.0)`), allowing users to scroll endlessly into empty glass past the final clip card. The Windows renderer has the same defect in `crates/glazeclip/src/win/render.rs:172-178`.
2. **Teleporting arrow auto-scroll**: `ensure_selected_visible` in `crates/glazeclip/src/mac/panel.rs:524-594` writes directly to `SCROLL_OFFSET.set(scroll)` with zero interpolation, causing jarring horizontal/vertical jumps when stepping through cards with `←`/`→` or `↑`/`↓`.
3. **Missing physical boundary feedback & scroll affordances**: There is no rising-friction rubber-band overscroll when dragging past `0.0` or `max_scroll`, no floating capsule scrollbar thumb to communicate strip length/position, and no dynamic edge fade masks indicating more cards off-screen.

```rust
/* crates/glazeclip/src/mac/panel.rs:1444-1458 — current */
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
            let next = (SCROLL_OFFSET.get() - delta).max(0.0);
            SCROLL_OFFSET.set(next);
            self.setNeedsDisplay(true);
        }
```

```rust
/* crates/glazeclip/src/mac/panel.rs:562-593 — current */
        let max_scroll = (14.0 + count as f64 * step + 14.0 - vw).max(0.0);

        if card_left - scroll < AUTO_SCROLL_MARGIN {
            scroll = (card_left - AUTO_SCROLL_MARGIN).max(0.0);
        } else if card_right - scroll > vw - AUTO_SCROLL_MARGIN {
            scroll = (card_right - (vw - AUTO_SCROLL_MARGIN)).min(max_scroll);
        }
        scroll = scroll.clamp(0.0, max_scroll);
    // ...
    SCROLL_OFFSET.set(scroll);
```

```rust
/* crates/glazeclip/src/win/render.rs:172-178 — current */
    pub fn scroll_by(&mut self, edge: PanelEdge, delta: f32) {
        if edge.is_horizontal() {
            self.scroll_x = (self.scroll_x + delta).max(0.0);
        } else {
            self.scroll_y = (self.scroll_y + delta).max(0.0);
        }
    }
```

## Target

Every scroll interaction — wheel, trackpad momentum, and keyboard auto-scroll — runs through a pure-Rust `ScrollPhysics` controller in `crates/glaze-core/src/spring.rs`:

- **Exact `max_scroll`**: `max_scroll = (content_length - viewport_length).max(0.0)` recomputed on every layout/count/density/edge change.
- **0.35× rubber-band resistance**: When `offset < 0.0` or `offset > max_scroll` during active wheel/trackpad scrolling, multiply incoming deltas pushing further out of bounds by `0.35` and cap overscroll excursion to `±72.0 pt`.
- **Critically damped spring-back**: On scroll end (`NSEventPhase::Ended` / `Cancelled` or after `90 ms` inactivity for discrete scroll wheels), `release_overscroll()` clamps `target` into `[0.0, max_scroll]` and springs back using `SpringConfig::STANDARD` (`duration_ms: 160.0`, `epsilon: 0.001`).
- **Interruptible arrow auto-scroll**: `ensure_visible(item_start, item_len, viewport, margin)` updates `target` (never teleports `offset` unless `reduce_motion == true`), advancing with `SpringConfig::STANDARD` (`160 ms`) on the unified 120 Hz on-demand driver (`plans/002-interruptible-120hz-spring-driver.md`).
- **Capsule scrollbar**: When `content > viewport`, `thumb_fraction(viewport, content)` returns `Some((start_frac, len_frac))` (minimum thumb length `28 pt`). Draw a `4 pt` tall (`4 pt` wide on vertical edges) rounded capsule (`radius = 2 pt`) inset `4 pt` from the outer edge (`alpha = 0.28` idle, `0.48` while scrolling, fading out after `600 ms` idle).
- **Dynamic edge scroll fades**: Render a `28 pt` gradient scrim along the leading edge when `can_scroll_start()` (`offset > 2.0`) and along the trailing edge when `can_scroll_end()` (`max_scroll > 2.0 && offset < max_scroll - 2.0`), smoothly interpolating fade alpha over `0.0..=24.0 pt` of remaining scroll.
- **Reduce Motion**: `ScrollPhysics::step(dt, true)` snaps `offset = target.clamp(0.0, max_scroll)` with zero velocity and disables rubber-band excursion while preserving the capsule scrollbar and dynamic edge fades.

```rust
/* crates/glaze-core/src/spring.rs — target */
pub const RUBBER_BAND_RESISTANCE: f32 = 0.35;
pub const RUBBER_BAND_MAX_OVERSCROLL: f32 = 72.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollPhysics {
    pub offset: f32,
    pub target: f32,
    pub velocity: f32,
    pub max_scroll: f32,
}
```

## Repo conventions to follow

- All animation and spring math lives in `crates/glaze-core/src/spring.rs` with zero OS dependencies so `cargo test -p glaze-core` verifies physics deterministically on every platform.
- Exemplar: `SpringConfig` and `SpringState` in `crates/glaze-core/src/spring.rs:6-102` (closed-form critically damped solution, `SNAPPY = 120.0 ms`, `STANDARD = 160.0 ms`, `SMOOTH = 200.0 ms`, `reduce_motion` snap-to-target behavior).
- macOS panel state uses `thread_local!` `Cell`/`RefCell` slots in `crates/glazeclip/src/mac/panel.rs:89-104` and Core Graphics helpers (`fill_rounded_rect`, `rounded_rect_path`) in `crates/glazeclip/src/mac/panel.rs:3067-3143`.

## Steps

1. **Add `ScrollPhysics` to `crates/glaze-core/src/spring.rs`**:
   - Define `RUBBER_BAND_RESISTANCE: f32 = 0.35` and `RUBBER_BAND_MAX_OVERSCROLL: f32 = 72.0`.
   - Implement `ScrollPhysics` with:
     - `new() -> Self`
     - `set_bounds(&mut self, max_scroll: f32)` (updates `max_scroll = max_scroll.max(0.0)` and clamps `target`)
     - `apply_wheel_delta(&mut self, delta: f32, reduce_motion: bool)` (applies `0.35` resistance when overscrolling past `0.0` or `max_scroll`, clamped to `[-72.0, max_scroll + 72.0]`; when `reduce_motion == true`, clamps directly to `[0.0, max_scroll]`)
     - `release_overscroll(&mut self)` (clamps `target` back into `[0.0, max_scroll]` so the spring returns cleanly without overshoot)
     - `scroll_to(&mut self, pos: f32)` (sets clamped `target`)
     - `ensure_visible(&mut self, item_start: f32, item_len: f32, viewport: f32, margin: f32)` (updates `target` within `[0.0, max_scroll]` without teleporting `offset`)
     - `step(&mut self, dt_secs: f32, reduce_motion: bool) -> bool` (steps with `SpringConfig::STANDARD` (`160 ms`) when moving; snaps and returns `false` when settled or `reduce_motion == true`)
     - `can_scroll_start(&self) -> bool` (`self.offset > 2.0`)
     - `can_scroll_end(&self) -> bool` (`self.max_scroll > 2.0 && self.offset < self.max_scroll - 2.0`)
     - `thumb_fraction(&self, viewport: f32, content: f32) -> Option<(f32, f32)>`
   - Add unit tests in `crates/glaze-core/src/spring.rs` covering exact clamping, `0.35×` rubber-band attenuation, spring-back convergence without overshoot, `ensure_visible`, `thumb_fraction`, and `reduce_motion` snapping.
2. **Wire `ScrollPhysics` into `crates/glazeclip/src/mac/panel.rs`**:
   - Replace `static SCROLL_OFFSET: Cell<f64>` (`crates/glazeclip/src/mac/panel.rs:92`) with `static SCROLL_PHYSICS: RefCell<ScrollPhysics>`.
   - Compute exact `content_len` and `viewport_len` in both horizontal (`Bottom`/`Top`) and vertical (`Left`/`Right`) layouts and call `set_bounds((content_len - viewport_len).max(0.0))`.
   - Update `scroll_wheel` (`crates/glazeclip/src/mac/panel.rs:1444-1458`) to feed `-delta as f32` into `apply_wheel_delta`, call `release_overscroll()` on `NSEventPhase::Ended`/`Cancelled` (or momentum end / 90 ms idle debounce), and wake the unified 120 Hz animation driver (`plans/002-interruptible-120hz-spring-driver.md`).
   - Update `ensure_selected_visible` (`crates/glazeclip/src/mac/panel.rs:524-594`) and `Home` / `⌘←` / tab-switch resets (`crates/glazeclip/src/mac/panel.rs:674,683,696,703,709,833,1541,1577,1591`) to call `ensure_visible(...)` or `scroll_to(0.0)` and wake the animation driver.
   - In `CardStripView::paint_all` (`crates/glazeclip/src/mac/panel.rs:1850-1911`), render:
     - Dynamic `28 pt` leading/trailing Core Graphics gradient fades (`CGGradient`) whenever `can_scroll_start()` / `can_scroll_end()` is `true`.
     - Floating `4 pt` capsule scrollbar using `thumb_fraction(viewport, content)` along the bottom edge (horizontal) or right edge (vertical).
3. **Mirror bounded clamping and capsule scrollbar in `crates/glazeclip/src/win/render.rs`**:
   - Replace bare `scroll_x: f32` / `scroll_y: f32` clamping (`crates/glazeclip/src/win/render.rs:82-83,172-184,248-275`) with `ScrollPhysics` so Windows never scrolls past `max_scroll` and renders the matching `4 px` capsule scrollbar and edge fade scrims in Direct2D.

## Boundaries

- Do NOT touch `crates/glaze-storage/**`, `crates/glaze-crypto/**`, `crates/glaze-sync/**`, or `crates/glaze-updater/**`.
- Do NOT change card dimensions, card gap (`12 pt`), or chrome bar layout heights (`CHROME_H_HORIZ = 46.0`, `CHROME_H_VERT = 76.0`).
- Do NOT add new Cargo dependencies.
- If a step doesn't match the code you find (drift since commit `a623eac`), STOP and report instead of improvising.

## Verification

- **Mechanical**:
  - `cargo test -p glaze-core -- spring` passes all `ScrollPhysics` unit tests.
  - `cargo clippy --workspace --all-targets -- -D warnings` exits `0` with 0 warnings.
  - `cargo wcheck` exits `0`.
  - `./target/release/glazeclip --self-test` prints `SELF_TEST_OK`.
- **Feel check**: run GlazeClip with 15+ clips on macOS (`Bottom` and `Left` edges) and confirm:
  - Scrolling past the first or last card meets `0.35×` rising resistance (max `72 pt`), never scrolls into infinite blank space, and springs back smoothly in `160 ms` on release with zero oscillation.
  - Holding `→` or tapping `→` rapidly glides the strip smoothly via `ScrollPhysics` and seamlessly retargets mid-flight when reversing to `←` without jumping back to zero.
  - Edge fades appear only on sides with off-screen cards and disappear cleanly once `offset <= 2.0` or `offset >= max_scroll - 2.0`.
  - Capsule scrollbar thumb accurately tracks scroll position and disappears when all clips fit inside the viewport.
  - Slow down `dt` by 10× in a debug check (10% playback speed) and confirm spring-back decelerates monotonically with zero overshoot.
  - Enable macOS **System Settings → Accessibility → Display → Reduce Motion** and confirm scroll and arrow navigation snap cleanly within `[0.0, max_scroll]` with zero rubber-band bounce while edge fades and capsule scrollbar remain visible.
- **Done when**: `ScrollPhysics` owns 100% of strip scroll state on macOS and Windows, `max_scroll` is strictly enforced, overscroll springs back smoothly, and CPU returns to `0%` once `step()` returns `false`.
