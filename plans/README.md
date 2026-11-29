# GlazeClip v0.4 ("Kinetic Prism") — Animation & Motion Plans

Self-contained motion implementation plans audited at commit **`a623eac`** against the Emil Kowalski design-engineering playbook (`AUDIT.md`), tailored to GlazeClip's zero-idle native Rust architecture (AppKit / Core Graphics on macOS, Win32 / Direct2D on Windows, pure-Rust `glaze-core::spring` physics).

## Plan Index

| # | Plan | Severity | Category | Depends on | Target Outcome |
|---|---|---|---|---|---|
| 002 | [002-interruptible-120hz-spring-driver.md](002-interruptible-120hz-spring-driver.md) | **HIGH** | Interruptibility, Performance & Accessibility | — | Single on-demand 120 Hz driver (`0%` idle CPU), interruptible `160 ms` enter / `120 ms` exit panel springs, opacity-only Reduce Motion |
| 001 | [001-bounded-rubberband-scroller.md](001-bounded-rubberband-scroller.md) | **HIGH** | Interruptibility & Physicality | `002` | Pure-Rust `ScrollPhysics` with exact `max_scroll`, `0.35×` rubber-band overscroll (`±72 pt`), `160 ms` spring-back & arrow auto-scroll, `4 pt` capsule scrollbar, `28 pt` dynamic edge fades |
| 003 | [003-morphing-search-capsule.md](003-morphing-search-capsule.md) | **HIGH** | Physicality & Origin, Missed Opportunities | `002` | Borderless `NSTextField` inside frosted capsule morphing `28 pt → 248 pt` from `🔍` trigger over `180 ms` spring, leading icon, tabular match-count pill, clear `×` |
| 004 | [004-cmd-modifier-badge-reveal.md](004-cmd-modifier-badge-reveal.md) | **HIGH** | Purpose & Frequency, Cohesion & Tokens | `002` | Clean app-icon-only card header + `NSEventMask::FlagsChanged` holding `⌘` reveals `⌘1–⌘9` pills in `120 ms` `SNAPPY` spring with `15 ms` stagger + Settings toggle |
| 005 | [005-joyful-copy-celebration-haptics.md](005-joyful-copy-celebration-haptics.md) | **MEDIUM** | Physicality & Origin, Missed Opportunities, Accessibility | `002` | Tactile `scale(0.975)` card press, `260 ms` clipped prism shimmer sweep, morphing Checkmark Liquid Glass pill toast (`1.4 s` hold), macOS Trackpad Haptic tap, Reduce Motion gating |
| 006 | [006-settings-switch-springs.md](006-settings-switch-springs.md) | **LOW** | Interruptibility & Missed Opportunities | — | `120 ms` `SNAPPY` spring knob slide + track color crossfade on every Oyenza capsule switch in `Advanced settings` with zero-idle cleanup on close |

## Recommended Execution Order

1. **`002-interruptible-120hz-spring-driver.md` (Foundation)** — Establishes the single unified on-demand 120 Hz driver (`PanelMotionState` + auto-pausing `ANIM_TIMER`) and opacity-only Reduce Motion discipline that plans `001`, `003`, `004`, and `005` hook into.
2. **`001-bounded-rubberband-scroller.md` (HIGH)** — Fixes the unbounded scroll defect and adds `ScrollPhysics` in `glaze-core::spring`, rubber-band spring-back, smooth arrow auto-scroll, capsule scrollbar, and dynamic edge fades.
3. **`003-morphing-search-capsule.md` (HIGH)** — Replaces the bezeled AppKit search box with the frosted `28 pt → 248 pt` morphing search capsule anchored to `🔍`.
4. **`004-cmd-modifier-badge-reveal.md` (HIGH)** — Cleans card headers to app-icon-only and wires `NSEventMask::FlagsChanged` staggered `⌘1–⌘9` reveals + Settings toggle.
5. **`005-joyful-copy-celebration-haptics.md` (MEDIUM)** — Adds `scale(0.975)` compression, `260 ms` prism shimmer, Checkmark Liquid Glass toast, and Trackpad Haptics.
6. **`006-settings-switch-springs.md` (LOW)** — Independent of panel motion; can execute in parallel with any step after `002` or last.

## Cross-Plan Invariants

- **Zero-Idle Budget (ADR-003):** Every timer invalidates itself and parks at `0%` CPU the frame after all active springs return `false` from `step()`.
- **No `scale(0)`:** Every scaled entrance starts at `0.90–0.92` + `opacity: 0.0`.
- **Reduce Motion Discipline:** Never nuke all feedback; drop spatial movement, scale, stagger, and shimmer while keeping `120 ms` opacity fades and state indicators.
- **Zero New Dependencies:** All physics live in pure-Rust `glaze-core::spring` using existing `objc2-app-kit` / `windows-rs` APIs.
