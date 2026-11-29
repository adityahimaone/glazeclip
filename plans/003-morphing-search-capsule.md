# 003 — Build morphing frosted search capsule with borderless input, match-count pill, and clear button

- **Status**: TODO
- **Commit**: a623eac
- **Severity**: HIGH
- **Category**: Physicality & Origin, Missed Opportunities
- **Estimated scope**: 2 files (`crates/glazeclip/src/mac/panel.rs`, `crates/glazeclip/src/win/render.rs`), ~230 LOC

## Problem

Triggering search (`⌘F` or clicking the `🔍` chrome icon) currently pops a raw AppKit bezeled `NSTextField` into existence at a fixed rectangle with zero spatial connection to the `🔍` trigger, harsh native bezel borders that clash with the borderless vector chrome bar, no match-count feedback, and no inline clear (`×`) button.

```rust
/* crates/glazeclip/src/mac/panel.rs:1363-1374 — current */
        let search_frame = compute_search_field_rect(PanelEdge::Bottom, content_rect.size);
        let search_field = NSTextField::initWithFrame(NSTextField::alloc(mtm), search_frame);
        search_field.setPlaceholderString(Some(&NSString::from_str("Search clips…")));
        search_field.setBezeled(true);
        search_field.setDrawsBackground(false);
        search_field.setFont(Some(&NSFont::systemFontOfSize(12.5)));
        search_field.setHidden(true);
        let search_delegate = SearchFieldDelegate::new(mtm);
        unsafe {
            search_field.setDelegate(Some(ProtocolObject::from_ref(&*search_delegate)));
        }
        glass_view.addSubview(&search_field);
```

```rust
/* crates/glazeclip/src/mac/panel.rs:464-480 — current */
pub fn expand_and_focus_search() {
    let edge = with_controller(|ctrl| {
        ctrl.search_expanded = true;
        ctrl.settings.panel_edge
    })
    .unwrap_or(PanelEdge::Bottom);
    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            let rect = compute_search_field_rect(edge, ui.glass_view.bounds().size);
            ui.search_field.setFrame(rect);
            ui.search_field.setHidden(false);
            ui.panel.makeKeyWindow();
            ui.panel.makeFirstResponder(Some(&ui.search_field));
            ui.strip_view.setNeedsDisplay(true);
        }
    });
}
```

Why it feels wrong:
- `setBezeled(true)` draws an opaque gray rectangular AppKit bezel that fights the translucent Liquid Glass chrome bar.
- Toggling search teleports `setHidden(false)`/`setHidden(true)` instead of expanding from the `🔍` trigger's right-anchored origin.
- Users typing a query cannot tell at a glance how many clips matched (e.g., `12`) or clear the query with a single pointer click without hunting for `Esc`.

## Target

Transform search into a frosted **Morphing Search Capsule** anchored right-to-left from the `🔍` trigger icon:

- **Borderless `NSTextField`**:
  - `setBezeled(false)`, `setBordered(false)`, `setDrawsBackground(false)`, `setFocusRingType(NSFocusRingType::None)` so the custom Core Graphics frosted capsule owns 100% of the visual container and focus ring.
- **Morphing geometry (`28 pt → 248 pt`, height `28 pt`, corner radius `14 pt`)**:
  - Driven by `search_width_t: SpringState` (`0.0` collapsed ↔ `1.0` expanded) on the unified 120 Hz driver (`plans/002-interruptible-120hz-spring-driver.md`).
  - Spring config: critically damped `SpringConfig { duration_ms: 180.0, epsilon: 0.001 }` (within the `125–250 ms` UI popover/control budget).
  - Anchored to the `🔍` button's right edge (`origin_x = trigger_right - current_w`) so the capsule expands leftward from the trigger icon, never from center.
  - Vertical edge (`Left`/`Right` docked panels): expands across row 2 (`28 pt → (panel_w - 24 pt).min(248.0)`).
- **Capsule anatomy** (drawn in `paint_chrome_bar` whenever `search_width_t.value > 0.02`):
  - Frosted fill: dark mode `(1.0, 1.0, 1.0, 0.11)`, light mode `(0.0, 0.0, 0.0, 0.065)` with `1 pt` specular border (`active_blue` at `0.75` alpha while focused, hairline `white 14%` / `black 10%` when unfocused).
  - Leading `14×14` `GlazeIcon::Search` glyph (`x = capsule.x + 9.0`) — stays spatially continuous with the collapsed trigger icon.
  - Borderless `NSTextField` positioned at `[capsule.x + 28.0 .. capsule.right - trailing_reserve]`, vertically centered (`h = 18.0`), revealed when `search_width_t.value >= 0.45` (and focused immediately on `⌘F` so zero keystrokes are dropped during the `180 ms` expand!).
  - **Match-count pill** (when `!ctrl.search_query.is_empty()`): tabular-numeral pill (e.g. `14` or `0`) in `10.5 pt` semibold inside a `18 pt`-tall translucent capsule just left of the clear button (`background = active_blue @ 0.18`, text = `active_blue`).
  - **Clear `×` button** (when `!ctrl.search_query.is_empty()` or expanded): `20×20` circular hit target (`GlazeIcon::Close`, `11×11` glyph) at `capsule.right - 24.0`; clicking clears the query, resets `ScrollPhysics` to `0.0`, and collapses the capsule smoothly back to `28 pt`.
- **Reduce Motion**: `search_width_t` snaps immediately to `248 pt` / `28 pt` while fading capsule opacity over `120 ms`.

```rust
/* crates/glazeclip/src/mac/panel.rs — target */
const SEARCH_COLLAPSED_W: f64 = 28.0;
const SEARCH_EXPANDED_W: f64 = 248.0;
const SEARCH_CAPSULE_H: f64 = 28.0;
const SEARCH_SPRING: SpringConfig = SpringConfig {
    duration_ms: 180.0,
    epsilon: 0.001,
};
```

## Repo conventions to follow

- Borderless vector icon rendering and hover washes live in `draw_borderless_icon_button` (`crates/glazeclip/src/mac/panel.rs:1943-1971`) and `paint_chrome_bar` (`crates/glazeclip/src/mac/panel.rs:2054-2302`).
- Tabular numeral text drawing uses `draw_text_styled(..., tabular: true, ...)` (`crates/glazeclip/src/mac/panel.rs:3011-3041`).
- Hit-testing registers actions via `register_hit(rect, ChromeAction::...)` (`crates/glazeclip/src/mac/panel.rs:2972-2974`).

## Steps

1. **Convert `NSTextField` to borderless in `GlazePanel::create_with_parts` (`crates/glazeclip/src/mac/panel.rs:1363-1374`)**:
   - Call `search_field.setBezeled(false)`, `search_field.setBordered(false)`, `search_field.setDrawsBackground(false)`, and `search_field.setFocusRingType(NSFocusRingType::None)`.
   - Set placeholder `"Search clips…"` with muted palette color and font size `12.5 pt`.
2. **Add `ChromeAction::ClearSearch` and `search_width_t: SpringState` in `crates/glazeclip/src/mac/panel.rs`**:
   - On `expand_and_focus_search()` (`⌘F` or `ToggleSearch` open): set `ctrl.search_expanded = true`, `search_width_t.set_target(1.0)`, immediately unhide and focus `search_field` (so fast typists never lose the first character), and call `wake_animation_driver()`.
   - On collapse (`Esc` when query empty, `ToggleSearch` close, or `ChromeAction::ClearSearch`): clear query, resign first responder back to `strip_view`, set `search_width_t.set_target(0.0)`, hide `search_field` once `search_width_t.value < 0.25`, and call `wake_animation_driver()`.
3. **Render the frosted capsule in `paint_chrome_bar` (`crates/glazeclip/src/mac/panel.rs:2289-2302`)**:
   - Anchor `capsule_right = srch_r.origin.x + srch_r.size.width`.
   - Compute `capsule_w = SEARCH_COLLAPSED_W + (target_expanded_w - SEARCH_COLLAPSED_W) * t` where `t = search_width_t.value.clamp(0.0, 1.0) as f64`.
   - When `t > 0.02`: draw the `14 pt`-radius frosted capsule, focus border, leading `GlazeIcon::Search`, match-count pill (`ctrl.visible_clips.len()` when query non-empty), and `ClearSearch` `×` button (`register_hit(clear_rect, ChromeAction::ClearSearch)`).
   - Synchronize `ui.search_field.setFrame(...)` on each animation tick inside the inner text rect `[capsule.x + 28.0 .. capsule.right - trailing_reserve]`.
   - Reserve `left_limit` in `paint_chrome_bar` (`crates/glazeclip/src/mac/panel.rs:2068-2072`) dynamically against `capsule_x - 8.0` so Pinboard pills never collide with the expanding capsule.
4. **Mirror frosted capsule styling & match-count pill in `crates/glazeclip/src/win/render.rs`**:
   - Draw the matching frosted rounded capsule (`radius = 14 px`), leading `GlazeIcon::Search`, match-count pill, and `×` clear hit target around the Win32 `EDIT` control in `crates/glazeclip/src/win/render.rs`.

## Boundaries

- Do NOT break instant typing or `Esc` cascade order (`Quick Look → clear query → collapse search → hide panel` in `crates/glazeclip/src/mac/panel.rs:724-755`).
- Do NOT animate on keystrokes inside the search field — only the capsule width/opacity animates on open/close.
- Do NOT add new Cargo dependencies.
- If a step doesn't match the code you find (drift since commit `a623eac`), STOP and report instead of improvising.

## Verification

- **Mechanical**:
  - `cargo test --workspace` passes.
  - `cargo clippy --workspace --all-targets -- -D warnings` exits `0`.
  - `cargo wcheck` exits `0`.
- **Feel check**: run GlazeClip on macOS and confirm:
  - Clicking `🔍` or pressing `⌘F` smoothly morphs the icon leftward into a `248 pt` frosted capsule over `180 ms` with zero native gray bezel or focus ring artifact.
  - Typing immediately after `⌘F` captures the very first keystroke with zero dropped characters and updates the tabular match-count pill live.
  - Clicking `×` clears the query and collapses the capsule smoothly back into the `28 pt` `🔍` icon; toggling `⌘F` / `Esc` rapidly mid-morph smoothly reverses from the current width without restarting.
  - At 10× slowed `dt`, confirm the leading `🔍` icon glides leftward smoothly with the capsule edge and never overlaps the text field or Pinboard pills.
  - With **Reduce Motion** enabled, confirm width jumps cleanly to `248 pt` / `28 pt` with a `120 ms` opacity fade.
- **Done when**: Search renders as a borderless frosted capsule anchored to `🔍`, morphing `28 pt → 248 pt` in `180 ms` with live match count and working clear `×`.
