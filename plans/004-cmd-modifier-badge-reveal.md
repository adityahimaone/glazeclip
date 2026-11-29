# 004 — Clean app-icon-only card header with dynamic ⌘ modifier badge reveal

- **Status**: TODO
- **Commit**: a623eac
- **Severity**: HIGH
- **Category**: Purpose & Frequency, Cohesion & Tokens
- **Estimated scope**: 4 files (`crates/glazeclip/src/settings.rs`, `crates/glazeclip/src/mac/app.rs`, `crates/glazeclip/src/mac/panel.rs`, `crates/glazeclip/src/mac/settings_window.rs`), ~190 LOC

## Problem

Every clip card currently crowds its header row with four competing elements at once — source app icon, permanent blue `⌘1`..`⌘9` badge, source app name, and relative timestamp — creating horizontal clutter and truncating source app names on compact cards.

```rust
/* crates/glazeclip/src/mac/panel.rs:2411-2473 — current */
    // Blue shortcut badge ⌘1..⌘9 on cards 0..9
    if idx < 9 {
        let badge = format!("⌘{}", idx + 1);
        draw_text_styled(
            &badge,
            NSRect::new(NSPoint::new(cur_x, hy + 1.5), NSSize::new(26.0, 16.0)),
            11.5,
            true,
            true,
            NSTextAlignment::Left,
            blue_ns.clone(),
        );
        cur_x += 25.0;
    }
    // ...
    // Source app name (if space remains between shortcut badge and timestamp)
    let app_name = stored
        .clip
        .source_app
        .as_deref()
        .unwrap_or(stored.clip.kind.as_str());
    let name_w = right_edge - cur_x - 2.0;
    if name_w >= 26.0 {
        draw_text_styled(app_name, ...);
    }
```

And `install_event_monitors` in `crates/glazeclip/src/mac/app.rs:421-423` only listens to `NSEventMask::KeyDown`, never `NSEventMask::FlagsChanged`, so the UI cannot react when the user holds down `⌘`:

```rust
/* crates/glazeclip/src/mac/app.rs:421-423 — current */
    let local_key = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &key_block)
    };
```

Why it feels wrong:
- Showing both the source app icon AND its text name alongside a permanent `⌘1`..`⌘9` label repeats information the icon already communicates and crowds the top of every card.
- Users only need `⌘1`–`⌘9` slot indices at the exact moment they hold `⌘` to choose a quick-paste target (or opt into always-visible badges via Settings).

## Target

Adopt a **1:1 clean app-icon-only card header** paired with an on-demand **`⌘` modifier badge reveal**:

- **Clean card header**:
  - Left: `18×18` source app icon (or `16×16` vector `ClipKind` fallback icon) only — remove the redundant text `source_app` string from the header row.
  - Right: crisp tabular relative timestamp (`"4 min ago"`) + optional `GlazeIcon::PinFill` lock indicator.
- **Dynamic `⌘` modifier reveal (`NSEventMask::FlagsChanged`)**:
  - Listen for `NSEventMask::KeyDown | NSEventMask::FlagsChanged` in `crates/glazeclip/src/mac/app.rs:422`.
  - When the panel is visible and `event.modifierFlags().contains(NSEventModifierFlags::Command)` flips `false → true`, trigger `set_cmd_modifier_held(true)`; when released (or on panel hide), trigger `set_cmd_modifier_held(false)`.
  - Cards `0..9` animate crisp frosted/blue `⌘1`–`⌘9` pill badges (`26×18 pt`, `radius = 6 pt`, tabular semibold `11 pt` white text on `active_blue` pill) in the top-left badge slot beside the app icon using:
    - Spring: `SpringConfig::SNAPPY` (`duration_ms: 120.0`, `epsilon: 0.001`).
    - Stagger: **`15 ms` per card index** (`delay_ms = (idx as f32) * 15.0`, total cascade `120 ms` across 9 cards — decorative only, never blocking `⌘1`–`⌘9` input!).
    - Physicality: scale from `0.90 → 1.0` (never `scale(0)`!) + translate `y: -3.0 → 0.0 pt` + opacity `0.0 → 1.0`.
    - Release: all visible badges animate out together (zero stagger on exit) over `120 ms` `SNAPPY`.
- **Settings toggle (`always_show_shortcut_badges: bool`, default `false`)**:
  - Persist `#[serde(default)] pub always_show_shortcut_badges: bool` in `AppSettings` (`crates/glazeclip/src/settings.rs:101`).
  - Expose a capsule toggle row `"Always show ⌘1–⌘9 badges"` in `Advanced settings → General` (`crates/glazeclip/src/mac/settings_window.rs`). When `true`, badges remain steadily visible at `t = 1.0` without waiting for `⌘`.
- **Reduce Motion**: Drop scale (`1.0`) and `y` translation (`0.0 pt`), drop per-card stagger (`0 ms`), and preserve opacity fade (`0.0 ↔ 1.0` over `120 ms`).

```rust
/* crates/glazeclip/src/mac/panel.rs — target */
const CMD_BADGE_STAGGER_SECS: f32 = 0.015; // 15ms per card (0..9)
const CMD_BADGE_MIN_SCALE: f32 = 0.90;     // never scale(0)
```

## Repo conventions to follow

- `AppSettings` uses `#[serde(default)]` under `APP_SETTINGS_KV_KEY = "app_settings_v2"` in `crates/glazeclip/src/settings.rs:99-115` so new boolean toggles migrate backward-compatibly with zero data loss.
- Event monitors are installed in `install_event_monitors()` (`crates/glazeclip/src/mac/app.rs:395-426`).
- Card header rendering lives in `paint_card` (`crates/glazeclip/src/mac/panel.rs:2381-2473`).

## Steps

1. **Add `always_show_shortcut_badges: bool` to `AppSettings` (`crates/glazeclip/src/settings.rs:99-135`)**:
   - Default to `false` so new installs ship with the clean app-icon-only header and dynamic `⌘` reveal.
   - Add a setter on `AppController` and a roundtrip assertion in `crates/glazeclip/src/settings.rs`'s tests.
2. **Monitor `NSEventMask::FlagsChanged` in `crates/glazeclip/src/mac/app.rs:413-425`**:
   - Expand the local monitor mask from `NSEventMask::KeyDown` to `NSEventMask::KeyDown | NSEventMask::FlagsChanged`.
   - When `ev.r#type() == NSEventType::FlagsChanged`, call `handle_panel_flags_changed(ev)` (and return `event.as_ptr()` so flags continue propagating normally).
3. **Implement staggered `120 ms` `SNAPPY` badge springs in `crates/glazeclip/src/mac/panel.rs`**:
   - Maintain per-slot `[SpringState; 9]` plus `cmd_held_since: Option<Instant>` in `PanelMotionState`.
   - On `cmd_held = true`: start `cmd_held_since = Some(Instant::now())`, wake the 120 Hz driver (`plans/002-interruptible-120hz-spring-driver.md`), and set `badge_springs[i].set_target(1.0)` once `elapsed >= i * 15 ms` (or immediately for all 9 when `reduce_motion == true`).
   - On `cmd_held = false`: immediately set `badge_springs[i].set_target(0.0)` for all `i` (no exit stagger) and wake the driver.
   - Reset `cmd_held = false` on `hide_panel()`.
4. **Clean up `paint_card` header (`crates/glazeclip/src/mac/panel.rs:2381-2473`)**:
   - Remove the `source_app` text drawing block (`lines 2456-2473`), keeping the `18×18` app icon on the left and pin icon + tabular timestamp on the right.
   - For `idx < 9`, read `t = if always_show { 1.0 } else { badge_springs[idx].value }`; when `t > 0.02`, draw the `⌘{idx + 1}` pill badge scaled from `0.90 + 0.10 * t`, offset `y` by `-3.0 * (1.0 - t)` (skipped under Reduce Motion), with alpha `t`.
5. **Add Settings toggle in `crates/glazeclip/src/mac/settings_window.rs:735-785`**:
   - Add `SettingsAction::ToggleAlwaysShowBadges` and a `draw_switch_row` labeled `"Always show ⌘1–⌘9 badges"` / `"Keep quick-paste shortcut numbers visible without holding ⌘"`.

## Boundaries

- Do NOT alter `⌘1`–`⌘9` or `⇧⌘1`–`⇧⌘9` keycode dispatch (`DIGIT_KEYCODES` at `crates/glazeclip/src/mac/panel.rs:57,610-628`) — pressing `⌘1` immediately must still paste with zero delay even before the `120 ms` reveal finishes.
- Do NOT remove the app icon or relative timestamp from the card header.
- Do NOT add new Cargo dependencies.
- If a step doesn't match the code you find (drift since commit `a623eac`), STOP and report instead of improvising.

## Verification

- **Mechanical**:
  - `cargo test --workspace` passes (including `AppSettings` backward-compat test).
  - `cargo clippy --workspace --all-targets -- -D warnings` exits `0`.
  - `cargo wcheck` exits `0`.
- **Feel check**: run GlazeClip on macOS and confirm:
  - Default card headers show only the `18×18` source app icon on the left and timestamp (+ optional pin icon) on the right — zero text clutter.
  - Holding `⌘` cascades `⌘1`..`⌘9` badges in cleanly left-to-right (`15 ms` stagger, `120 ms` `SNAPPY` spring, subtle `0.90 → 1.0` scale); releasing `⌘` dismisses all badges crisply in `120 ms`.
  - Tapping `⌘` rapidly mid-cascade interrupts and reverses smoothly without popping from `0`.
  - Toggling `"Always show ⌘1–⌘9 badges"` ON in `Advanced settings` pins all badges permanently visible.
  - With **Reduce Motion** enabled, holding `⌘` fades `⌘1`–`⌘9` opacity in over `120 ms` with zero scale/translate/stagger.
- **Done when**: Card headers are clean and app-icon-only by default, holding `⌘` triggers the staggered `120 ms` `SNAPPY` badge reveal via `FlagsChanged`, and the Settings override persists across restarts.
