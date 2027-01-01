# GlazeClip Architectural Decision Records (ADRs)

This document records the settled architectural decisions for GlazeClip MVP v0.1 (`ADR-001`–`ADR-011`), v0.2 "Obsidian & Prism" (`ADR-012`–`ADR-018`), v0.3 "Oyenza Craft × PastePal Flow" (`ADR-019`–`ADR-024`), v0.4 "Kinetic Prism" (`ADR-025`–`ADR-031`), and v0.4.1 "Crystal Media & Zero-Waste Dock" (`ADR-032`–`ADR-035`). All ADRs are accepted and binding across all crates in the workspace.

---

## ADR-001: End-to-End Scope & macOS-First Native Strategy

- **Status:** accepted (2026-11-29)
- **Context:** GlazeClip targets both macOS (Apple Silicon & Intel) and Windows (x64) as a 100% native Rust desktop clipboard manager with zero Electron/WebView overhead. Developing on a macOS 26.5.2 `arm64` host requires delivering a complete, runnable macOS MVP while ensuring the Windows Win32/Direct2D layer stays compile-verified from day one.
- **Decision:** Build all 7 workspace crates end-to-end. Deliver a fully runnable, tested macOS native MVP on macOS 26.5.2 `arm64` (AppKit `NSPanel`, Core Graphics/Core Text, `NSGlassEffectView`/`NSVisualEffectView`, `NSPasteboard`, `CGEvent` Direct Auto-Paste, macOS Keychain, `NSURLSession`). Implement the Windows Win32/Direct2D/DirectComposition/DPAPI/WinRT layer behind mirrored `#[cfg(windows)]` modules and cross-check compilation using the `x86_64-pc-windows-gnu` target.
- **Consequences:**
  - macOS users and CI get a complete, interactively testable native app immediately.
  - Windows platform code cannot drift into broken syntax or mismatched trait signatures because cross-target checks catch API mismatches early.
  - Runtime verification on Windows hardware remains a post-cross-compile CI/QA gate (`windows-latest` runner).

---

## ADR-002: 7-Crate Workspace & Pure-Rust Decoupling

- **Status:** accepted (2026-11-29)
- **Context:** Mixing OS FFI (`objc2`, `windows`) with business logic, crypto, SQLite persistence, and sync protocols makes unit testing slow, platform-locked, and fragile.
- **Decision:** Structure the repository as a 7-crate Cargo workspace:
  1. `crates/glaze-core` — Pure-Rust domain models, classifier, heuristic code lexer, URL tracker-stripper, Secret Guard regex/entropy scanner, Liquid Glass math, and vblank/spring animation math.
  2. `crates/glaze-storage` — SQLite `history.db` and `vault.db` repositories, FTS5 search, LWW+tombstone sync metadata, and external blob/thumbnail store.
  3. `crates/glaze-crypto` — Argon2id KDF, XChaCha20-Poly1305 AEAD, X25519 + HKDF-SHA256, Ed25519 verification, and `Zeroize` key wrappers.
  4. `crates/glaze-clipboard` — Platform-agnostic clipboard orchestration, deduplication, anti-self-record guard, and `ClipboardBackend` trait.
  5. `crates/glaze-sync` — LAN/Tailscale TCP framing, Noise-style authenticated handshake, LWW delta sync, and hybrid PIN/QR pairing protocol.
  6. `crates/glaze-updater` — Signed `latest.json` envelope parser, Ed25519 verifier, SHA-256 staging, and `HttpTransport` trait.
  7. `crates/glazeclip` — Native desktop binary implementing OS FFI traits (`OsSecretStore`, `HttpTransport`, `ClipboardBackend`) and native UI (`mac/` and `win/`).
  All 6 library crates are 100% pure Rust with zero OS GUI/FFI dependencies, decoupled via explicit traits (`OsSecretStore`, `HttpTransport`, `ClipboardBackend`).
- **Consequences:**
  - `cargo test --workspace` exercises core, storage, crypto, clipboard, sync, and updater logic deterministically on any host OS using in-memory mocks.
  - Binary size and compile times benefit from per-crate optimization profiles (see ADR-003).

---

## ADR-003: Lean Oyenza Stack & Zero-Idle Budget

- **Status:** accepted (2026-11-29)
- **Context:** Clipboard managers run all day in the background. Heavy async runtimes (`tokio`), bundled TLS/HTTP stacks (`reqwest`, `rustls`), and large syntax-highlighting packs (`syntect` ~2.5 MB) inflate binary size, memory footprint, and idle wakeups.
- **Decision:** Adopt the lean Oyenza engineering stack targeting **2–5 MB ideal binary size (<10 MB hard ceiling)** and **~0% idle CPU**:
  - **Zero `tokio`, zero `reqwest`, zero `rustls`, zero `syntect`**.
  - Use OS worker threads + `std::sync::Condvar` for background tasks; park Windows `FrameClock` on a `Condvar` and pause macOS `CADisplayLink` when the panel is hidden or animations settle.
  - Use OS-native HTTPS (`NSURLSession` on macOS, WinRT `HttpClient` on Windows) behind `HttpTransport`.
  - Use system `libsqlite3` on macOS (macOS 26 ships SQLite 3.51.0 with FTS5) and `winsqlite3` by default on Windows, with an opt-in `bundled-sqlite` Cargo feature for standalone Windows release builds.
  - Implement a lightweight heuristic code lexer in `glaze-core` instead of `syntect`.
  - Apply `opt-level = 3`, `lto = true`, `codegen-units = 1`, `strip = true` in `[profile.release]`, and `opt-level = "s"` on non-frame-critical crates.
- **Consequences:**
  - Fast startup, minimal RSS, negligible battery impact, and small downloadable installers.
  - Network and SQLite code relies on thin OS adapters instead of cross-platform mega-crates.

---

## ADR-004: Unified Curve25519 Crypto & Oyenza Envelope Updater

- **Status:** accepted (2026-11-29)
- **Context:** GlazeClip needs both signed self-updates and end-to-end encrypted LAN/Tailscale sync without pulling multiple elliptic-curve stacks (e.g., P-256 + WebRTC DTLS).
- **Decision:** Standardize on the Curve25519 ecosystem across updater and sync:
  - **Self-Updater:** Adopt Oyenza's exact-bytes JSON envelope (`{"payload": "<escaped JSON string>", "signature": "<base64>", "key": "<key_id>"}`), signed with **Ed25519** (`ed25519-dalek`) over exact UTF-8 `payload.as_bytes()`. Embed **1 active + 1 offline spare** public key in the binary for zero-downtime key rotation.
  - **LAN/Tailscale Sync:** Use **X25519** ephemeral/static Diffie-Hellman + **HKDF-SHA256** + **XChaCha20-Poly1305** Noise-style authenticated framing directly over TCP (no WebRTC/STUN/TURN relay in MVP).
- **Consequences:**
  - Single, audited cryptographic family (`curve25519` + `chacha20poly1305` + `sha2` + `argon2`) minimizes binary bloat and attack surface.
  - Signing the exact escaped `payload` string avoids JSON canonicalization bugs.

---

## ADR-005: SQLite `history.db` Schema Fixes & FTS5 Triggers

- **Status:** accepted (2026-11-29)
- **Context:** Early drafts used a single `collection_id` foreign key on `clips`, lacked external blob/thumbnail/image-dimension columns, risked losing re-copied tombstoned clips on `hash` conflicts, and risked surfacing soft-deleted clips in FTS5 search results.
- **Decision:** Finalize the `history.db` schema with:
  - Many-to-many `collection_items (collection_id, clip_id, display_order, added_at, updated_at, device_id, deleted_at)` join table plus `collections (id, name, icon, color, display_order, created_at, updated_at, device_id, deleted_at)` for LWW+tombstone sync.
  - `clips` extended with `thumb_path`, `raw_blob_path`, `raw_mime`, `width`, `height`, `byte_size` so heavy images/blobs live on disk outside SQLite pages.
  - **Tombstone-reviving re-copy upsert** on `hash`: re-copying a previously soft-deleted clip clears `deleted_at = NULL`, refreshes `updated_at`/`copied_at`/`device_id`, and bumps it to the top.
  - **External-content FTS5** (`clips_fts`) kept in sync via SQLite `AFTER INSERT`/`AFTER UPDATE`/`AFTER DELETE` triggers that explicitly exclude rows where `deleted_at IS NOT NULL`.
- **Consequences:**
  - One clip can belong to multiple Collections/Pinboards without duplication.
  - Full-text search stays sub-millisecond and never leaks soft-deleted items.
  - Sync merges remain deterministic via `(updated_at, device_id)` LWW + tombstones.

---

## ADR-006: Focus-Preserving Secret Guard

- **Status:** accepted (2026-11-29)
- **Context:** Users routinely copy passwords, API keys, and tokens. Silently dropping OS-marked secrets is essential, but when a user copies an unmarked API key (e.g., `sk-...`, AWS key, JWT) from a terminal or browser, modal popups steal focus and disrupt flow, while persisting it to `history.db` leaks credentials.
- **Decision:** Implement a two-tier, focus-preserving Secret Guard:
  1. **Silent Drop:** Immediately discard clipboard items carrying OS privacy markers (`org.nspasteboard.ConcealedType`, `org.nspasteboard.TransientType`, `org.nspasteboard.AutoGeneratedType`, Windows `ExcludeClipboardContentFromMonitorProcessing` / `CanIncludeInClipboardHistory = 0`) or originating from Excluded Apps (e.g., 1Password, Keychain Access, Bitwarden, KeePassXC).
  2. **RAM-Only Masked Card:** Items caught by `glaze-core`'s regex/entropy secret scanner are NEVER written to `history.db`, disk blobs, or Sync. They live exclusively in `Zeroizing<String>` RAM with a **120-second TTL**, surfaced as a masked top card (e.g., `sk-••••9a2f`) in the panel with a one-click **"Simpan ke Vault"** action.
- **Consequences:**
  - Zero focus theft during copy workflows.
  - Zero accidental plaintext secret persistence on disk or over LAN Sync.
  - Users can still promote a caught secret into the encrypted Vault with one click before the 120s TTL expires.

---

## ADR-007: Direct Non-Sandboxed Distribution & Accessibility Fallback

- **Status:** accepted (2026-11-29)
- **Context:** macOS App Sandbox (Mac App Store App Review 2.4.5) forbids synthetic `CGEvent` `Cmd+V` injection (`DirectPaste`) and in-app self-updaters.
- **Decision:** Distribute GlazeClip directly outside app-store sandboxes:
  - **macOS:** Hardened, notarized Universal `.dmg` (no `com.apple.security.app-sandbox`), enabling `CGEvent` Direct Auto-Paste and atomic `renamex_np` self-updates.
  - **Windows:** User-scope silent installer (`%LOCALAPPDATA%\Programs\GlazeClip`) enabling `SendInput` `Ctrl+V` Direct Auto-Paste and `/S /reopen` self-updates.
  - **Graceful Fallback:** On macOS, if `AXIsProcessTrusted()` is `false`, GlazeClip operates in **Copy-Only** mode (writes to clipboard and hides panel) and displays a non-blocking onboarding banner to grant Accessibility permission.
- **Consequences:**
  - Direct Auto-Paste works reliably into the frontmost target app without stealing focus.
  - First-run UX stays functional even before Accessibility is granted.

---

## ADR-008: Optional Biometric Key Wrapping, Idle Zeroize & Safe Vault Auto-Clear

- **Status:** accepted (2026-11-29)
- **Context:** Re-typing a strong Vault Master Password on every unlock creates friction, while leaving the 32-byte Master Key in RAM indefinitely or blindly clearing the OS clipboard after pasting a secret risks data loss or exposure.
- **Decision:**
  - Derive the 32-byte Vault Master Key from the user's Master Password via **Argon2id** (`m = 64 MiB`, `t = 3`, `p = 4`).
  - Optionally wrap/store the 32-byte Master Key in hardware-backed OS secret storage behind `OsSecretStore`: macOS Keychain with `SecAccessControl` `.biometryCurrentSet` (Touch ID) and Windows Hello / DPAPI.
  - Always `Zeroize` the in-memory Master Key after **3 minutes of idle** or immediately on OS sleep/screen-lock notifications.
  - After copying a Vault secret to the OS clipboard, schedule a **20-second auto-clear** that computes the current clipboard's **SHA-256** and clears the clipboard **only if the hash still matches** the pasted secret.
- **Consequences:**
  - Fast Touch ID / Windows Hello unlocks without weakening at-rest encryption.
  - Auto-clear never wipes something else the user copied within those 20 seconds.

---

## ADR-009: Hybrid Desktop-Friendly LAN & Tailscale Pairing

- **Status:** accepted (2026-11-29)
- **Context:** Multicast DNS (`_glazeclip._tcp.local.`) works on local Wi-Fi/Ethernet but does not cross Tailscale's `utun` L3 tunnel interface, and desktop-to-desktop pairing without a camera needs a fast keyboard-friendly flow.
- **Decision:** Support hybrid pairing in `glaze-sync`:
  - **Code String:** `<lan_or_tailscale_ip>:<port>#<6-digit-PIN>` using PAKE/HMAC key binding to authenticate the X25519 handshake, enforced with a **3-try rate limit** before rotating the ephemeral PIN.
  - **QR Code:** Rendered via `qrcodegen` encoding both detected LAN IPv4 and Tailscale (`100.64.0.0/10`) endpoints plus port and pairing token, so peers try LAN first and fall back to Tailscale automatically.
- **Consequences:**
  - Works seamlessly across both local Wi-Fi and Tailscale mesh VPNs without any cloud relay server.
  - Desktop-to-desktop pairing takes seconds via copy/type of the short IP+PIN string.

---

## ADR-010: Platform Liquid Glass Without Per-Frame DXGI Capture

- **Status:** accepted (2026-11-29)
- **Context:** Capturing the desktop every frame via DXGI Desktop Duplication on Windows adds GPU/VRAM overhead, fails in RDP/protected sessions, and complicates MVP delivery. macOS 26 introduces native `NSGlassEffectView` while macOS 14–15 rely on `NSVisualEffectView`.
- **Decision:** Use native OS glass surfaces with zero per-frame screen capture in MVP:
  - **macOS:** Runtime lookup `AnyClass::get(c"NSGlassEffectView")` on macOS 26+ (dark aqua appearance + subtle tint), falling back automatically to `NSVisualEffectView` (`HUDWindow`, `BehindWindow`, `Active`) on macOS 14–15, and flat smoked fill when Reduce Transparency is enabled.
  - **Windows:** Windows 11 DWM System Transient Acrylic (`DWMWA_SYSTEMBACKDROP_TYPE = DWMSBT_TRANSIENTWINDOW`), falling back on Windows 10 or when Reduce Transparency is enabled to Direct2D **Smoked Glass** (`opacity = 0.82` + 1px highlight border).
- **Consequences:**
  - Authentic OS-native Liquid Glass on macOS 26+ and Windows 11 with zero Screen Recording permission prompts and zero DXGI capture overhead.
  - Crisp, readable fallback on older OS versions and accessibility modes.

---

## ADR-011: Safe Minimal Transforms

- **Status:** accepted (2026-11-29)
- **Context:** Aggressive automatic clipboard mutation (e.g., silently stripping URL parameters on every copy) can break OAuth callbacks (`code`, `state`, `token`) or surprise users.
- **Decision:** Keep MVP transforms minimal, predictable, and safe:
  - **Plain-Text Paste:** Resolved via `always_plain_text ^ shift_held` (XOR between the user's default plain-text setting and whether `Shift` is held during paste/click/Enter).
  - **Strip Tracking URL:** Strips known tracking parameters (`utm_*`, `fbclid`, `gclid`, `mc_cid`, `mc_eid`, `igshid`, etc.) while **explicitly preserving** OAuth and auth parameters (`code`, `state`, `token`, `access_token`, `id_token`, `nonce`, `redirect_uri`). Exposed as an explicit per-Link-card action, plus an opt-in auto-strip setting (**default OFF**).
- **Consequences:**
  - Users get instant plain-text override with `Shift` and one-click clean links without ever breaking login/OAuth flows.

---

## ADR-012: 4-Edge Dockable Deck

- **Status:** accepted (2026-11-29)
- **Context:** A fixed bottom strip works well on widescreen monitors, but users on vertical displays, ultrawides, or notch-free top bars often prefer docking their clipboard shelf to the Top, Left, or Right edge, and choosing between a floating deck or a flush screen-edge dock.
- **Decision:** Introduce a 4-edge dockable deck layout in `glaze-core::theme` / `glaze-core::layout` and native panel controllers:
  - **`PanelEdge`:** `Bottom` (default), `Top`, `Left`, `Right`.
  - **`PanelFrameMode`:** `FloatingDeck` (12 px inset margin from screen edges, rounded 18 px outer frame) or `FlushDocked` (0 px edge margin, flat docked edge).
  - **`ShelfDensity`:** `Compact`, `Comfortable` (default), `Spacious` — scaling card dimensions, spacing, and typography cleanly.
  - **Adaptive Orientation:** `Bottom`/`Top` render a horizontal scrollable card strip with a single-row top chrome bar; `Left`/`Right` adapt to a 2-row compact header + vertical scrollable card stack.
  - **Spring Slide-In:** The panel animates from the active `PanelEdge` using critically-damped spring math, pausing `CADisplayLink` / `FrameClock` as soon as settled.
- **Consequences:**
  - Users can dock GlazeClip to any screen edge without losing ergonomic density or zero-idle performance.
  - Layout math stays pure Rust and deterministic across macOS and Windows.

---

## ADR-013: Keep-Panel-Pinned Mode

- **Status:** accepted (2026-11-29)
- **Context:** By default, a non-activating clipboard panel dismisses on outside click and immediately after pasting. When comparing, organizing, or pasting multiple clips in sequence, repeatedly reopening the panel adds friction.
- **Decision:** Add a `panel_pinned` toggle (`PinnedMode`) accessible via a pushpin button in the top chrome bar and keyboard shortcut **`⌘P`** (macOS) / **`Ctrl+P`** (Windows):
  - When pinned, the panel stays open across outside clicks and after pasting a clip (while still preserving non-activating focus so Direct Auto-Paste targets the active app).
  - Pressing `Esc` or toggling `⌘P`/`Ctrl+P` again unpins/dismisses the panel.
- **Consequences:**
  - Multi-clip workflows and Pinboard curation become effortless without sacrificing the fast single-paste default.

---

## ADR-014: Signature Glaze Theme Engine

- **Status:** accepted (2026-11-29)
- **Context:** A single dark-glass preset does not suit every workspace, ambient lighting condition, or accessibility preference.
- **Decision:** Implement a pure-Rust `ThemePalette` engine in `glaze-core::theme` shared by both AppKit/CoreGraphics and Win32/Direct2D:
  - **4 `GlazeTheme` presets:** `LiquidGlaze` (translucent native glass), `ObsidianCeramic` (deep matte obsidian with crisp hairline specular borders), `AlabasterStudio` (high-legibility warm studio light), and `TokyoDusk` (twilight indigo-slate with luminous accents).
  - **`ColorMode`:** `System`, `Dark`, `Light` — resolving automatically against OS appearance when set to `System`.
  - **7 `AccentPreset`s:** Curated high-contrast accent hues for selection rings, active tabs, and interactive pills.
  - **Concentric Radii Geometry:** Strict `18 px` outer deck / `14 px` card / `8 px` inner pill & badge radius hierarchy for optical harmony.
- **Consequences:**
  - Visual polish and contrast remain consistent across macOS and Windows with zero runtime CSS/WebView overhead.

---

## ADR-015: Unified Top Chrome Bar, Interactive Pinboards & Tactile Card Anatomy

- **Status:** accepted (2026-11-29)
- **Context:** Early MVP cards displayed plain text badges and minimal Pinboard management, making it harder to scan visual clips, inspect colors/code, or organize collections directly from the deck.
- **Decision:** Upgrade the deck chrome and card anatomy:
  - **Unified Top Chrome Bar:** Houses instant search, interactive Pinboard tabs with color dots, a **`+`** quick Pinboard creator, Keep-Pinned pushpin toggle, and Settings gear (`⚙️`). Right-clicking a Pinboard tab or card opens a native context menu (rename, recolor, delete, assign to Pinboard).
  - **Tactile Card Anatomy:** Render real OS source-app icons, real external PNG thumbnails for Image clips, per-token syntax-colored Code previews using `glaze-core::lexer`, Color cards with automatic WCAG contrast pills, Link cards with a clean-URL / strip-tracking badge, and tabular-numeral (`tnum`) timestamps and byte/character metrics.
- **Consequences:**
  - Clips are visually distinguishable at a glance while keeping rendering 100% native (Core Graphics / Direct2D) and under frame budget.

---

## ADR-016: Zero-Idle Native Settings Window

- **Status:** accepted (2026-11-29)
- **Context:** Exposing themes, docking, Pinboards, Privacy/Vault, and Sync/Updates configuration requires a dedicated Settings UI without violating the zero-idle RAM/CPU budget.
- **Decision:** Build a native Settings window opened via **`⌘,`** (macOS) / **`Ctrl+,`** (Windows) or the **`⚙️`** chrome button:
  - **6 `SettingsSection` sidebar panes:** `General`, `Appearance & Themes`, `Panel & Docking`, `Pinboards`, `Privacy & Vault`, and `Sync & Updates`.
  - **Zero-Idle Lifecycle:** Window views and controls are allocated lazily on open and completely freed on close, leaving zero idle memory or timer overhead when dismissed.
  - **Persistence:** All preferences are stored in SQLite `settings_kv` inside `history.db` and applied live to the running panel.
- **Consequences:**
  - Full power-user configurability with zero background resource penalty.

---

## ADR-017: Gemini-Generated Refractive App Icon & Vector Template Menu Bar Icon

- **Status:** accepted (2026-11-29)
- **Context:** Placeholder `"GC"` text in the macOS menu bar and a missing `.icns`/`.ico` bundle icon make the app look unfinished in Finder, Spotlight, Dock, and Windows Explorer.
- **Decision:**
  - Ship a Gemini-generated refractive prism/glass app icon packaged into `crates/glazeclip/assets/AppIcon.icns` (macOS), `crates/glazeclip/assets/app.ico` (Windows), and `docs/brand/app-icon.png` (documentation/README).
  - Replace the `"GC"` menu bar string with a crisp **18×18 pt vector template icon** (`setTemplate(true)` on macOS `NSStatusItem`) so it adapts automatically to light/dark menu bars and vibrancy.
- **Consequences:**
  - Native macOS and Windows OS integration across Finder, Spotlight, Taskbar, and Menu Bar.

---

## ADR-018: Local macOS `.app` Bundle Packaging & `v0.2.0` GitHub Release Pipeline

- **Status:** accepted (2026-11-29)
- **Context:** Running a bare `target/release/glazeclip` binary does not load `Info.plist` (`LSUIElement`, `CFBundleIconFile`, `NSAccessibilityUsageDescription`) or display the app icon in macOS System Settings and Finder.
- **Decision:**
  - Provide an executable `scripts/bundle-macos.sh` script that assembles `dist/GlazeClip.app/Contents/{MacOS,Resources}` from `target/release/glazeclip`, `crates/glazeclip/Info.plist`, and `crates/glazeclip/assets/AppIcon.icns` (when present), then applies ad-hoc signing (`codesign --force --deep -s - dist/GlazeClip.app`) for clean local launches and Accessibility grants.
  - Update `.github/workflows/release.yml` so the `v0.2.0` Universal `.dmg` release pipeline copies `crates/glazeclip/assets/AppIcon.icns` into `dist/GlazeClip.app/Contents/Resources/AppIcon.icns` before `codesign` and `hdiutil`.
- **Consequences:**
  - One-command local `.app` bundling for development/testing and complete icon-bearing Universal `.dmg` artifacts on tagged GitHub Releases.

---

## ADR-019: Oyenza-Grade `Advanced settings` Visual Architecture

- **Status:** accepted (2026-11-29)
- **Context:** v0.2 introduced a zero-idle native Settings window (ADR-016), but standard form controls and generic gray panes lack the calm hierarchy, visual scannability, and native macOS polish expected of a craft desktop utility.
- **Decision:** Elevate the native Settings window (`Advanced settings`) to an Oyenza-grade visual architecture backed by shared `SettingsSurfaces` tokens in `glaze-core::theme`:
  - **Window Geometry:** Fixed ergonomic `840×580` pt split-pane layout (navigation sidebar + scrollable grouped detail canvas), preserving ADR-016's zero-idle lazy allocation/free lifecycle and SQLite `settings_kv` persistence.
  - **Exact Surface Hierarchy (`SettingsSurfaces`):**
    - **Dark:** ground `#1C1C1E`, sidebar `#242426`, grouped surface `#2C2C2E`, hover `#333336`, press `#3A3A3D`, hairline rule `white 8%`, edge `white 10%`, preview wallpaper `#3B4A7A`, accent blue `#0A84FF`.
    - **Light:** ground `#F2F2F7`, sidebar `#E6E6EB`, grouped surface `#FFFFFF`, hover `#F7F7F9`, press `#EDEDF1`, hairline rule `black 8%`, edge `black 10%`, preview wallpaper `#3B4A7A`, accent blue `#007AFF`.
  - **Sidebar Navigation:** Each section row displays a `22×22` pt rounded-square colored icon tile containing a crisp monochrome white `GlazeIcon` glyph, with **`About`** pinned cleanly to the bottom of the sidebar.
  - **Native Craft Controls:** Apple-style capsule toggle switches, 3-column mini-wallpaper theme preview cards (showing flush vs floating geometry over `#3B4A7A`), and crisp segmented pickers for edge, density, and appearance choices.
- **Consequences:**
  - Settings feel indistinguishable from a flagship native Apple/Oyenza utility in both Light and Dark appearances with zero WebView overhead.
  - macOS AppKit and Windows Direct2D/Win32 share identical surface and spacing tokens from `glaze-core::theme`.

---

## ADR-020: Zero-Emoji Vector Icon System & Borderless Chrome Toolbar Controls

- **Status:** accepted (2026-11-29)
- **Context:** Mixing Unicode emojis (`⚙️`, `📌`, `🔍`, etc.) into native desktop UI produces inconsistent cross-OS baselines, low-contrast muddy tints, and an unmistakable generic AI-generated look. Wrapping every top-bar icon inside heavy bordered boxes adds visual clutter and steals horizontal breathing room from Pinboard tabs.
- **Decision:** Replace all UI emojis and boxed toolbar icon buttons with a pure-Rust vector icon pipeline and borderless chrome controls:
  - **Pure-Rust SVG Path Engine (`glaze-core::svgpath`):** Parse standard SVG `d` strings (`M/m`, `L/l`, `H/h`, `V/v`, `C/c`, `S/s`, `Q/q`, `A/a`, `Z/z`) into normalized `Move`/`Line`/`Cubic`/`Close` commands (`SvgPath`) consumable directly by Core Graphics (`CGPath`) and Direct2D (`ID2D1PathGeometry`).
  - **24×24 Vector Icon Catalog (`glaze-core::icons::GlazeIcon`):** Define crisp, monochrome `24×24` vector icons modeled after MIT Oyenza Studio for every chrome button, settings sidebar tile, card content type, and context-menu row — **zero Unicode emojis anywhere in the UI**.
  - **Borderless Chrome Toolbar Controls:** Toolbar controls (`Search`, `Filter`, `Pin`, `Edge`, `Frame`, `Settings`) render as pure monochrome glyphs with **no outline or box frames**, revealing only a subtle translucent hover/active wash on pointer interaction or active state.
- **Consequences:**
  - Razor-sharp, Retina/HiDPI-ready vector icons across macOS and Windows with zero external icon font or PNG asset bloat.
  - The top chrome bar reads as calm, intentional native software rather than a cluttered web toolbar.

---

## ADR-021: Flush Screen-Edge Docking with Directional Corner Rounding & Oyenza Glass / Pill Themes

- **Status:** accepted (2026-11-29)
- **Context:** Floating every docked panel off the screen edge wastes edge Fitts's Law targets and looks detached when users prefer a docked shelf, whereas rounding all four corners on a flush-docked panel creates awkward dark corner wedges against the screen bezel. Furthermore, macOS `NSWindow` defaults clamp frames inside `visibleFrame` and `NSGlassEffectView` applies uniform corner curvature unless handled explicitly.
- **Decision:** Introduce directional corner rounding (`CornerMask`) for flush screen-edge docking alongside first-class Oyenza **Glass** and **Pill** themes in `glaze-core::theme`:
  - **Directional `CornerMask` (`PanelEdge::docked_corners()`):**
    - `Bottom` → top-left & top-right rounded only (`16 px`), flush (`0 px` margin) to the bottom screen pixel.
    - `Top` → bottom-left & bottom-right rounded only, flush to the top screen edge.
    - `Left` → top-right & bottom-right rounded only, flush to the left screen edge.
    - `Right` → top-left & bottom-left rounded only, flush to the right screen edge.
  - **macOS Flush Mechanics:** Override `constrainFrameRect:toScreen:` as a pass-through so the `NSPanel` reaches pixel `0` at any screen edge, and apply the **`NSGlassEffectView` edge-oversize trick** (extending the glass view past the docked edge inside a clipped container) so flat docked edges remain razor-flush without inner corner gaps.
  - **5 Signature Themes (`GlazeTheme`):**
    1. **Glass** *(default; `GlazeTheme::LiquidGlaze` retained as internal/serde migration alias)* — Oyenza frosted glass docked flush to the screen edge (`FlushDocked` default, `0 px` margin, directional `CornerMask`).
    2. **Pill** (`GlazeTheme::Pill`) — Oyenza floating pill positioned `12 px` off the screen edge with all 4 corners rounded (`CornerMask::all()`, `18 px` radius), soft shadow, and fine specular rim.
    3. **Obsidian Ceramic** (`GlazeTheme::ObsidianCeramic`) — deep matte ceramic dark surface with crisp hairline specular borders.
    4. **Alabaster Studio** (`GlazeTheme::AlabasterStudio`) — warm, high-legibility studio light surface.
    5. **Tokyo Dusk** (`GlazeTheme::TokyoDusk`) — twilight indigo-slate palette with luminous accents.
- **Consequences:**
  - Out-of-the-box `Glass` feels seamlessly fused to the display bezel on all four edges, while switching to `Pill` immediately yields a floating 4-corner pill without manual frame-mode tweaking.
  - Existing v0.2 saved `liquid_glaze` preferences migrate cleanly to `Glass`.

---

## ADR-022: PastePal 1:1 Keyboard & Auto-Scroll Flow

- **Status:** accepted (2026-11-29)
- **Context:** Power users expect single-chord paste of recent clips (`⌘1`–`⌘9`), dedicated keyboard shortcuts for switching tabs without colliding with quick-paste numbers, reliable viewport tracking when arrowing through long strips, and instant search focus.
- **Decision:** Adopt a PastePal 1:1 keyboard navigation and auto-scroll contract in `AppController` and native panel event handlers:
  - **Instant Clip Paste (`⌘1`–`⌘9` / `Ctrl+1`–`9`):** Immediately copies and Direct Auto-Pastes the 1st through 9th newest visible clips; cards 1–9 display crisp blue `⌘1`..`⌘9` shortcut badges.
  - **Instant Plain-Text Paste (`⇧⌘1`–`⇧⌘9` / `Ctrl+Shift+1`–`9`):** Immediately copies and pastes clips 1–9 as plain text.
  - **Tab Switching (`Tab` / `⇧Tab` or `⌘[` / `⌘]`):** Cycles forward and backward across History, Favorites, Vault, and Pinboards/Collections without conflicting with `⌘1`–`⌘9`.
  - **Arrow Navigation with Auto-Scroll-Into-View:** `←`/`→` (horizontal `Bottom`/`Top` deck) and `↑`/`↓` (vertical `Left`/`Right` deck) advance selection and smoothly keep the selected card fully within the visible viewport.
  - **Instant Search & Home Jump:** `⌘F` (`Ctrl+F`) focuses the search input immediately; `Home` or `⌘←` (`Ctrl+Home`) jumps selection and scroll offset back to the newest clip.
- **Consequences:**
  - Muscle memory from PastePal transfers 1:1 to GlazeClip, cutting multi-clip retrieval down to a single key chord.
  - Selected cards can never drift off-screen during rapid keyboard navigation.

---

## ADR-023: Dual-Trigger Card Action Menu

- **Status:** accepted (2026-11-29)
- **Context:** Right-click-only context menus hide secondary actions (plain-text copy, transforms, collection assignment, Vault promotion) from trackpad and keyboard users, while permanent per-card toolbars clutter compact cards.
- **Decision:** Provide a unified native card action menu reachable via **two triggers**:
  1. **Two-finger right-click** anywhere on a clip card.
  2. **Bottom-right gear icon** (`GlazeIcon::Gear`) revealed cleanly on the currently selected or hovered card.
  Every row renders a monochrome vector template icon (`GlazeIcon` with `setTemplate(true)` on macOS / tinted vector path on Windows) paired with its keyboard equivalent:
  - `Copy ⌘C`
  - `Copy as Plain Text ⇧⌘C`
  - `Paste ↵`
  - `Paste as Plain Text ⇧↵`
  - `Add to collection ▸`
  - `View Space`
  - `View as Plain Text ⇧Space`
  - `Pin / Lock ⌘L`
  - `Transform ▸` (`Strip Tracking URL`, `Trim Whitespace`, `UPPERCASE`, `lowercase` via `glaze-core::transform::TextTransform`)
  - `Save to Vault`
  - `Delete ⌫`
- **Consequences:**
  - Full clip power actions remain one click or right-click away without adding permanent visual noise to unselected cards.
  - All transforms stay explicit, pure-Rust, and deterministic across platforms.

---

## ADR-024: Anti-Slop Responsive & Visual Discipline

- **Status:** accepted (2026-11-29)
- **Context:** Rapid feature additions across multiple themes, orientations, and settings panes can easily introduce AI-slop artifacts — emojis in chrome, double-bordered icon boxes, clipped controls in narrow Left/Right docked modes, low-contrast text over glass, or cramped click targets.
- **Decision:** Enforce an explicit Anti-Slop responsive and visual contract across `glaze-core`, `crates/glazeclip/src/mac/`, and `crates/glazeclip/src/win/`:
  - **Zero Emojis:** No Unicode emojis in chrome, cards, settings sidebar tiles, or menus; use `GlazeIcon` vector geometry exclusively (ADR-020).
  - **Zero Boxed Toolbar Icon Frames:** Top chrome icon controls render borderless glyphs with subtle hover wash only (ADR-020).
  - **Adaptive Horizontal / Vertical Reflow:** Following `antislop-layoutmobile` discipline, `Bottom`/`Top` horizontal strips and `Left`/`Right` vertical stacks reflow header rows, tab strips, and card metrics cleanly with zero overflow, clipping, or overlapping labels across all 3 `ShelfDensity` tiers.
  - **WCAG 4.5:1 Contrast Floor:** Every text/background pair across all 5 `GlazeTheme` presets, Light/Dark modes, and `SettingsSurfaces` meets at least WCAG 2.2 AA `4.5:1` contrast (with `Reduce Transparency` solid fallbacks preserved).
  - **Generous Hit Areas:** Interactive toolbar icons, sidebar rows, switches, card action triggers, and menu rows maintain comfortable, non-cramped pointer targets with consistent concentric spacing.
- **Consequences:**
  - Every orientation, density, and theme ships with coherent visual craft and accessible ergonomics rather than brittle single-layout assumptions.

---

## ADR-025: Unified On-Demand 120Hz Spring Driver & Reduce Motion Opacity Preservation

- **Status:** accepted (2026-11-29)
- **Context:** v0.3 drove panel slide-in via a standalone `60 Hz` (`16 ms`) cubic-eased `NSTimer` (`SLIDE_TIMER`) that restarted from zero on rapid toggles, teleported closed on `hide_panel()`, ignored `glaze-core::spring::SpringState`, and dropped all visual fade feedback under macOS Reduce Motion. Adding kinetic scroll physics, search capsule morphing, modifier badge cascades, and copy celebrations would fragment timers and violate the zero-idle budget unless consolidated into one shared spring driver.
- **Decision:** Unify all panel motion onto a single on-demand **120 Hz** (`~8.33 ms` tick interval on macOS / `8 ms` active sleep in Windows `ParkedFrameClock`) spring driver backed by pure-Rust `glaze-core::spring::SpringState`:
  - **Interruptible Enter / Exit:** `panel_progress` runs at `SpringConfig::STANDARD` (`160 ms`) on enter and an asymmetric, snappier `SpringConfig::SNAPPY` (`120 ms`) on exit; mid-flight toggles flip `target` while carrying current position and velocity with zero jump.
  - **Zero-Idle Auto-Park:** Every tick measures real elapsed `dt` clamped to `0.001..=0.033 s`. The instant every active spring reports settled (`moving == false`), the driver invalidates/parks itself completely at **0% idle CPU** (ADR-003).
  - **Reduce Motion Opacity Preservation:** When `Reduce Motion` is enabled, drop spatial translation, scale, stagger, and shimmer motion while preserving gentle `120 ms` opacity fades so state transitions remain comprehensible without triggering vestibular discomfort.
- **Consequences:**
  - Silky ProMotion 120 Hz spring physics across every interaction with zero background wakeups at rest.
  - Rapid keyboard toggling feels continuous and physical rather than jarring or restarted.

---

## ADR-026: Bounded Rubber-Band Scroller, Capsule Scrollbar & Dynamic Edge Scroll Fades

- **Status:** accepted (2026-11-29)
- **Context:** In v0.3, `scrollWheel:` clamped only at `0.0` with no upper `max_scroll` bound, allowing users to scroll endlessly past the last clip card into blank glass, while keyboard arrow auto-scroll teleported `SCROLL_OFFSET` instantaneously with no scroll-position or overflow cues.
- **Decision:** Introduce pure-Rust `ScrollPhysics` in `glaze-core::spring` as the single source of truth for horizontal (`Bottom`/`Top`) and vertical (`Left`/`Right`) strip scrolling:
  - **Exact Bounds & `0.35×` Rubber-Band Overscroll:** Recompute exact `max_scroll = (content_len - viewport_len).max(0.0)`. Deltas pushing beyond `0.0` or `max_scroll` are attenuated by `0.35×` (capped at `±72 pt`) and spring back cleanly on scroll release via `SpringConfig::STANDARD` (`160 ms`) without oscillation.
  - **Smooth Arrow Auto-Scroll:** `ensure_visible()` updates `target` smoothly within `[0.0, max_scroll]` rather than teleporting `offset` (snapping cleanly under Reduce Motion).
  - **Capsule Scrollbar & Dynamic Edge Fades:** Render a floating `4 pt` rounded capsule thumb (`thumb_fraction()`) whenever `content > viewport` and `28 pt` leading/trailing gradient fade scrims dynamically driven by `can_scroll_start()` (`offset > 2.0`) and `can_scroll_end()` (`offset < max_scroll - 2.0`).
- **Consequences:**
  - Users can never scroll past the end of the strip, always see whether more clips exist off-screen, and experience responsive native macOS-grade scroll physics on both trackpad and keyboard.

---

## ADR-027: Morphing Frosted Search Capsule (`⌘F` / `🔍`)

- **Status:** accepted (2026-11-29)
- **Context:** A standard bezeled AppKit `NSTextField` popping into existence at a fixed rect clashes with GlazeClip's borderless Liquid Glass chrome bar, lacks spatial continuity with the `🔍` trigger, and gives no inline match count or one-click clear control.
- **Decision:** Replace the bezeled search input with a **Morphing Frosted Search Capsule** (`SearchCapsule`) anchored right-to-left from the `🔍` toolbar button:
  - **Borderless Native Input:** Configure `NSTextField` with `setBezeled(false)`, `setBordered(false)`, `setDrawsBackground(false)`, and `NSFocusRingType::None` inside a custom Core Graphics frosted capsule (`height = 28 pt`, `radius = 14 pt`, specular focus ring).
  - **Trigger-Anchored Spring Morph:** Expand smoothly from `28 pt → 248 pt` over a `180 ms` critically damped spring anchored to the `🔍` icon's right edge while focusing immediately on `⌘F` so zero leading keystrokes are lost.
  - **Inline Match-Count Pill & Clear `×`:** Display a leading `14×14` `GlazeIcon::Search` glyph, a live tabular-numeral match-count pill when a query is active, and a circular `×` (`GlazeIcon::Close`) clear button that resets search and collapses the capsule cleanly.
- **Consequences:**
  - Search feels organically anchored to the Liquid Glass chrome bar while preserving instant zero-latency FTS5 typing and the existing `Esc` cascade.

---

## ADR-028: 1:1 Clean App-Icon-Only Card Header & Dynamic `⌘` Modifier Shortcut Reveal

- **Status:** accepted (2026-11-29)
- **Context:** Displaying source app icon, source app text name, permanent blue `⌘1`–`⌘9` badges, and timestamps simultaneously crowded compact clip card headers and duplicated identity already conveyed by the OS app icon.
- **Decision:** Streamline every card header and make quick-paste shortcut badges dynamically modifier-driven (`ModifierReveal`):
  - **1:1 Clean App-Icon-Only Header:** Render only the `18×18` source app icon (or `ClipKind` vector fallback) on the left and the tabular relative timestamp (+ optional `PinFill` lock icon) on the right, removing redundant app-name text from the header.
  - **Dynamic `⌘` Modifier Reveal:** Extend the local AppKit event monitor to `NSEventMask::KeyDown | NSEventMask::FlagsChanged`. Holding `⌘` while the panel is visible reveals `⌘1`–`⌘9` pill badges across cards `0..9` using `SpringConfig::SNAPPY` (`120 ms`), `scale(0.90 → 1.0)`, and a `15 ms` per-card stagger (never blocking instant `⌘1`–`⌘9` execution); releasing `⌘` dismisses all badges together in `120 ms`.
  - **Opt-In Persistence:** Expose `always_show_shortcut_badges: bool` (default `false`) in `AppSettings` and `Advanced settings` for users who prefer permanently visible slot numbers. Under Reduce Motion, preserve a `120 ms` opacity fade with zero scale or stagger.
- **Consequences:**
  - Cards breathe with higher content-to-chrome ratio at rest while `⌘1`–`⌘9` affordances surface crisply on demand the instant the user reaches for `⌘`.

---

## ADR-029: Tactile Joyful Copy/Paste Celebration & Native Trackpad Haptics

- **Status:** accepted (2026-11-29)
- **Context:** Copying (`⌘C`), transforming, or pasting a clip in pinned mode previously flashed a static text toast with no card press physics, no visual confirmation on the card itself, and no tactile haptic feedback.
- **Decision:** Implement a non-blocking, Reduce-Motion-gated **Joyful Feedback** sequence (`JoyfulFeedback`) for explicit copy, paste, and transform confirmations:
  - **Tactile Card Compression:** Compress the acted card to `scale(0.975)` (`100 ms` down / `140 ms` rebound) via the unified 120 Hz spring driver.
  - **Clipped Prism Shimmer Sweep:** Sweep a subtle `260 ms` diagonal specular highlight strictly clipped to the card's `14 pt` rounded corners (`ease-out`), never delaying unpinned Direct Auto-Paste.
  - **Morphing Checkmark Liquid Glass Toast:** Spring in a frosted pill toast (`scale(0.92 → 1.0)`, `160 ms` enter / `1.4 s` hold / `120 ms` exit) featuring a leading `#30D158` emerald checkmark badge (`GlazeIcon::Check`).
  - **Native Trackpad Haptics:** Trigger macOS `NSHapticFeedbackManager::defaultPerformer()` (`Generic`, `Now`) on copy/paste/transform confirmation (never on hover or arrow navigation).
  - **Reduce Motion Gating:** Disable card scale and shimmer sweep while retaining the `120 ms` opacity-only Checkmark toast and subtle haptic confirmation.
- **Consequences:**
  - Every copy and paste feels crisp, physical, and unmistakably confirmed without sacrificing speed or accessibility.

---

## ADR-030: Privacy-Guarded Rich Link OpenGraph Previews

- **Status:** accepted (2026-11-29)
- **Context:** Link clips previously displayed only a bare domain and raw URL string, making it difficult to distinguish saved articles, docs, or repositories visually. However, fetching link previews naively leaks private intranet URLs, Tailscale services, or auth tokens over the network and violates GlazeClip's zero-bloat stack if done with heavy HTTP crates.
- **Decision:** Add opt-in/privacy-guarded OpenGraph metadata enrichment (`glaze-core::link_preview`) powered strictly by OS-native HTTPS (`NSURLSession` / WinRT `HttpClient`, zero `reqwest`/`rustls` per ADR-003):
  - **Strict Public-HTTPS Allowlist (`is_safe_public_preview_url`):** Allow ONLY `https://` URLs with public hosts. Automatically reject `http://`, `localhost`, `*.local`, RFC1918/loopback/link-local/CGNAT-Tailscale IPv4 (`127/8`, `10/8`, `172.16/12`, `192.168/16`, `169.254/16`, `100.64/10`), IPv6 loopback/ULA/link-local (`::1`, `fc00::/7`, `fe80::/10`), URLs containing `@` userinfo, and URLs whose query parameters contain auth/secret keys (`token`, `code`, `password`, `secret`, `key`, `auth`, `session`, `sig`, `jwt`, `api_key`, `access_token`).
  - **Pure-Rust HTML `<head>` Parser & Local Cache:** Parse `og:title`, `og:description`, `og:image`, and `<link rel="icon">` in `glaze-core::link_preview::parse_html_metadata`, store `link_title`, `link_description`, and `favicon_path` on `clips` in `history.db` (via idempotent `ALTER TABLE` migration), and cache fetched OG thumbnails/favicons locally in `BlobStore` for offline rendering.
  - **User Control:** Controlled by a toggle in `Advanced settings` so privacy-strict users can disable all link preview fetches completely.
- **Consequences:**
  - Public links render with rich titles, descriptions, favicons, and preview banners offline after initial fetch while private, local, Tailscale, and authenticated URLs are never contacted.

---

## ADR-031: Power Workflow Suite — Pinboard Management, Clip Detail Inspector (`⌘I`), Quick Inline Edit (`⌘E`), & Sequential Paste Queue (`⌘⇧Q`)

- **Status:** accepted (2026-11-29)
- **Context:** Users organizing long-lived snippets and performing multi-field data entry need richer collection customization, full clip inspection, in-place text edits without round-tripping through an external editor, and FIFO multi-clip pasting.
- **Decision:** Deliver a four-part native Power Workflow Suite across `glaze-storage`, `AppController`, and native UI panels:
  1. **Full Pinboard Management:** Support renaming, choosing custom accent color and `GlazeIcon`, and reordering Pinboards via `HistoryStore::update_collection()` with LWW sync compatibility and right-click/Settings editors.
  2. **Clip Detail Inspector (`⌘I` / `Ctrl+I`):** Open a non-blocking detail inspector overlay showing full clip text/code/image/OG metadata, source app, timestamps, byte/character counts, collection memberships, and quick transforms.
  3. **Quick Inline Text Edit (`⌘E` / `Ctrl+E`):** Edit text/code/link clips directly in place and persist via `HistoryStore::update_clip_content()`, recomputing SHA-256 hash, preview, byte size, and FTS5 index atomically.
  4. **Sequential Paste Queue (`⌘⇧Q` / `Ctrl+Shift+Q`):** Add an ordered FIFO `PasteQueue` mode where users enqueue multiple clips (`1`, `2`, `3`… numbered queue badges on cards) and each paste pops and Direct Auto-Pastes the next clip in order until the queue drains.
- **Consequences:**
  - GlazeClip graduates from a fast history shelf into a complete daily power-user clipboard workbench while staying 100% native Rust under the `< 10 MB` binary ceiling.

---

## ADR-032: Retina `640px` Area-Averaging Box-Filter Thumbnails & 1:1 Aspect-Fit Image Rendering

- **Status:** accepted (2026-11-29)
- **Context:** Capturing high-DPI desktop screenshots (e.g., `2390×1098`) and shrinking them to `320px` with a 1-tap bilinear downsampler shredded fine 1 px UI text through severe aliasing/moiré and left Retina cards noticeably blurry. In addition, stretching wide screenshots to fill a fixed card image box squished aspect ratios and distorted visual content.
- **Decision:** Upgrade GlazeClip's thumbnail pipeline in `glaze-storage::blob` and native image card renderers to Retina-grade, distortion-free quality:
  - **`640px` Retina Thumbnail Cap (`MAX_THUMB_DIM = 640`):** Double the maximum thumbnail dimension from `320 px` to `640 px` so card previews render crisp at `2×` Retina density while staying lightweight on disk.
  - **Area-Averaging Box-Filter Downsampler (`downsample_area_rgba`):** Replace 1-tap bilinear downscaling in `write_thumbnail_rgba` with a true area-averaging box filter integrating exact fractional pixel coverage across `[x0..x1] × [y0..y1]` in weighted/premultiplied space (retaining `downsample_bilinear_rgba` publicly for backward compatibility), eliminating text shredding and aliasing artifacts on large downscale ratios.
  - **Transparent On-Demand Auto-Upgrade:** Provide `thumbnail_is_low_res()` (PNG IHDR dimension check `<= 320 px`) and `ensure_retina_thumbnail_png()` so existing v0.1–v0.4 `<= 320 px` thumbnails automatically upgrade in place from `raw_blob_path` on demand with zero manual migration.
  - **1:1 Aspect-Fit Rendering & High-Quality Interpolation:** Render image cards using exact aspect-fit framing (never stretching or squishing wide screenshots) with `CGInterpolationQuality::High` on macOS and high-quality Direct2D interpolation on Windows.
- **Consequences:**
  - Screenshots, UI mockups, and text-heavy image clips render razor-sharp with accurate proportions on Retina/HiDPI displays, including previously captured clips upgraded automatically from raw blobs.

---

## ADR-033: Prefix-Capped `512 KiB` HTML Link Preview Fetcher & 1:1 PastePal Rich Link Card Anatomy

- **Status:** accepted (2026-11-29)
- **Context:** Modern web pages such as GitHub repositories (`~250 KiB`) and YouTube watch pages (`~750 KiB`) exceed strict whole-body byte caps even though their OpenGraph `<meta>` tags live inside the first few kilobytes of `<head>`. Rejecting responses larger than the cap caused rich Link previews to silently fail on the most frequently shared URLs, while relaxing `HttpTransport::get_bytes` globally would weaken strict size enforcement for signed updater manifests and binaries (ADR-004). Meanwhile, displaying a permanent `Clean URL` pill inside Link cards crowded preview layouts.
- **Decision:** Separate prefix-capped HTML fetching from strict updater downloads and standardize on a 1:1 PastePal Rich Link Card anatomy:
  - **`HttpTransport::get_bytes_prefix` (`glaze-updater::transport`):** Add a new trait method `get_bytes_prefix(url, timeout, max_bytes)` with a backward-compatible default calling `get_bytes`. Override it in `MacHttpTransport` (`NSURLSession`) and `WinHttpTransport` (WinRT `HttpClient`) with a browser-compatible `User-Agent` to read up to `max_bytes` and truncate cleanly without failing when the upstream body is larger. Keep `get_bytes` strict for signed self-updates.
  - **`512 KiB` HTML Prefix Cap & Deterministic Fallbacks:** Raise `HTML_MAX_BYTES` to `524_288` (`512 KiB`, `HTML_TIMEOUT = 6s`, `OG_IMAGE_TIMEOUT = 7s`) in `LinkPreviewFetcher`, expand `parse_html_metadata` for single/double-quoted & multi-line tags, HTML entity decoding, `og:image:secure_url`/`twitter:image`, and `/favicon.ico` fallback, and apply deterministic fallbacks for GitHub repositories (`https://opengraph.githubassets.com/1/<owner>/<repo>`) and YouTube videos (`https://i.ytimg.com/vi/<id>/hqdefault.jpg`) while preserving ADR-030's strict public-HTTPS allowlist (`is_safe_public_preview_url`).
  - **1:1 PastePal Rich Link Card Anatomy:** Render Link cards with a rounded white-backed OG preview image, bold 2-line title, muted URL line, and a bottom footer pairing the cached site favicon with the character count. Move **Clean URL** (`Strip Tracking URL`) cleanly into the dual-trigger card action menu (ADR-023) so the card surface stays calm and focused.
- **Consequences:**
  - GitHub, YouTube, documentation, and news links resolve rich previews reliably over OS-native HTTPS without breaking strict signed-updater download caps or leaking private URLs.

---

## ADR-034: Zero-Waste Tight `12pt` Bottom Dock (`266pt` Horizontal Height) & Inset Auto-Hiding `3pt` Scrollbar Capsule

- **Status:** accepted (2026-11-29)
- **Context:** Reserving a `38 pt` bottom lane beneath the horizontal card strip solely to host the floating copy/paste toast (ADR-029) left a conspicuous dead glass void whenever no toast was visible, inflating the horizontal deck height and consuming vertical screen real estate.
- **Decision:** Reclaim the `38 pt` bottom void once copy/paste feedback moves inside the acted card (ADR-035):
  - **Tight `12pt` Bottom Dock (`266pt` Horizontal Height):** Trim horizontal dock bottom padding to a tight `12 pt` (bringing horizontal deck height to `266 pt`), keeping cards balanced optically below the unified top chrome bar with zero wasted glass margin.
  - **Inset Auto-Hiding `3pt` Scrollbar Capsule:** Replace the dedicated `4 pt` bottom scrollbar lane with a refined `3 pt` rounded scrollbar capsule inset along the dock edge that surfaces smoothly while actively scrolling and auto-hides cleanly at rest (still driven by pure-Rust `ScrollPhysics` from ADR-026 and parking at `0%` idle CPU).
- **Consequences:**
  - The horizontal deck feels taut, intentional, and less intrusive over active work windows while retaining clear scroll-position feedback on demand.

---

## ADR-035: Inside-Card Prism Glass Pill Stamp Copy/Paste Celebration

- **Status:** accepted (2026-11-29)
- **Context:** Showing copy/paste/queue confirmation as a bottom-of-panel toast decoupled visual feedback from the card the user actually acted on and forced the dock to reserve `38 pt` of permanent empty space (resolved by ADR-034).
- **Decision:** Evolve ADR-029's `JoyfulFeedback` geometry into an **Inside-Card Prism Glass Pill Stamp**:
  - **Lower-Center Inside-Card Pill Stamp:** When copying, pasting (pinned), transforming, or enqueueing a specific card, spring a compact frosted Liquid Glass pill stamp (`[✓] Copied` / `[✓] Pasted` / `[✓] Queued`) featuring an animated emerald `#30D158` stroke checkmark directly into the lower-center of that card (`scale(0.92 → 1.0)` over `160 ms` `STANDARD` spring, `1.4 s` hold, `120 ms` `SNAPPY` exit).
  - **Coordinated Tactile Card Response:** Pair the inside-card pill stamp with `0.975×` center-pivoted spring compression (`100 ms` down / `140 ms` rebound), the `260 ms` clipped diagonal prism shimmer sweep, an accent border pulse around the card's `14 pt` contour, and a native macOS Force Touch Trackpad haptic tap (`NSHapticFeedbackManager::defaultPerformer()`). Never delay unpinned Direct Auto-Paste.
  - **Compact Chrome-Bar Pill for Non-Card Feedback:** Feedback not bound to a specific visible card (such as undo delete, global notices, or background status messages) renders as a compact frosted pill inline in the top chrome bar so zero bottom dock space is needed.
  - **Full `reduce_motion` Opacity-Only Fallback:** When Reduce Motion is enabled, suppress card compression, diagonal shimmer, and pill translation/scale while keeping a smooth `120 ms` opacity fade on the inside-card (or chrome-bar) pill stamp, a subtle static accent border highlight, and haptic confirmation.
- **Consequences:**
  - Visual confirmation happens directly where the user's eye is already focused, unlocking the `266 pt` zero-waste dock height (ADR-034) while keeping full accessibility and `0%` idle CPU once settled.

---

## ADR-036: Pure-Vector DMG Installer Background & Lean 32-Bit `.icns` Packaging

- **Status:** accepted (2026-11-30)
- **Context:** In v0.4.3, embedding a photographic dual-rep TIFF background (`1.06 MB`) plus two uncompressed `1.84 MB` copies of `AppIcon.icns` (one inside `.app`, one as `.VolumeIcon.icns`) inflated the universal macOS DMG to `~5.4 MB` even though the native Rust binary itself is under `1.8 MiB`.
- **Decision:** Keep the Drag-to-Applications DMG featherweight while preserving full 32-bit visual fidelity:
  - **Pure-Vector SVG Installer Background:** Author `packaging/macos/dmg-background.svg` using smooth geometric sapphire/cyan Liquid Glass vector curves, pixel-aligned frosted squircle cradles (`(175, 205)` and `(485, 205)`), directional arrow, and crisp SF Pro typography, rendered into a clean lossless `660×400` PNG (`~141 KB`, 87% smaller than the `1.06 MB` TIFF).
  - **Lean True-32-Bit `.icns`:** Pack `crates/glazeclip/assets/AppIcon.icns` (`~314 KB`, 83% smaller, zero color banding) using Apple's modern PNG-in-ICNS chunks (`16`–`512px`) and a dedicated `packaging/macos/VolumeIcon.icns` (`~77 KB`, `128`+`256px`) for the mounted DMG badge.
- **Consequences:**
  - Total installer media shrinks by ~89% (`4.74 MB → ~532 KB`), keeping the signed universal Drag-to-Applications DMG lean and fast to download.

---

## ADR-037: Native macOS LaunchAgent Login Autostart (`~/Library/LaunchAgents/com.glazeclip.app.plist`)

- **Status:** accepted (2026-11-30)
- **Context:** Toggling **Launch at Login** in `Advanced settings` previously only persisted a boolean in SQLite without registering an OS login item, so GlazeClip did not start automatically on macOS login.
- **Decision:** Implement real macOS LaunchAgent management in `crates/glazeclip/src/mac/autostart.rs`:
  - Write and manage `~/Library/LaunchAgents/com.glazeclip.app.plist` (`Label = com.glazeclip.app`, `RunAtLoad = true`, `KeepAlive = false`, `ProcessType = Interactive`, `LimitLoadToSessionType = Aqua`).
  - Resolve the launch binary cleanly, avoiding transient `/Volumes/*` mounted DMG paths by preferring `/Applications/GlazeClip.app/Contents/MacOS/glazeclip` when installed there.
  - Activate/deactivate via `launchctl bootout` / `launchctl bootstrap` (`gui/<uid>`) and synchronize the real LaunchAgent state across **Advanced settings → General**, the **Menu Bar** (`Launch at Login`), and app startup.
- **Consequences:**
  - Works reliably on both ad-hoc signed and Developer-ID notarized macOS builds without requiring privileged helper tools.

---

## ADR-038: Smart Search-Aware `⌘C` Copy & Modal Titlebar Clearance

- **Status:** accepted (2026-11-30)
- **Context:** When typing a search query (e.g., `"be ob"`), `⌘C` was gated on `(!search_focused || search_empty)`, trapping `⌘C` inside the search field even when no query text was highlighted and forcing the user to click the dock manually before copying. Meanwhile, the floating `Rename Pinboard` window drew its left-aligned header text at `x=20, y=16` directly over the macOS red traffic-light close button.
- **Decision:**
  - **Smart Selection-Aware Search Shortcuts:** While the Search Capsule is focused, inspect the active `NSText` field editor's `selectedRange().length`. When `length == 0` (no text highlighted in the search field), `⌘C` / `⇧⌘C` copies the currently selected filtered clipboard card, triggers the inside-card `[✓] Copied` celebration, and auto-closes the dock (unless Keep Pinned). When `length > 0`, `⌘C` copies the highlighted search text normally. `Enter` pastes the active filtered card and `↑`/`↓` navigates filtered cards seamlessly without leaving Search.
  - **Traffic-Light-Safe Floating Dialog Layout:** Center dialog titles cleanly in the titlebar row (`y = 10 pt`, clear of traffic lights at `x = 12..68`), give inputs generous vertical padding, and style primary/cancel buttons consistently (`Return` submits, `Esc` cancels).
- **Consequences:**
  - Users can press `⌘⇧V → ⌘F → type → ⌘C` (or `Enter`) completely hands-free in under a second, and all floating utility dialogs (`Rename Pinboard`, `Unlock Vault`, `Detail`, `Edit`) respect macOS traffic-light geometry.

---

## ADR-039: Clickable Lock Vault Unlock Flow & macOS Keychain Quick-Unlock

- **Status:** accepted (2026-11-30)
- **Context:** Clicking the Lock icon in the dock chrome bar switched to an unclickable locked empty state, and `Advanced settings → Privacy & Vault` exposed only a `Lock Vault` button with no UI to create a master passphrase or unlock the encrypted Vault.
- **Decision:** Complete the end-to-end encrypted Vault UI and Keychain flow:
  - **Floating `UnlockVaultWindow`:** Native Oyenza-styled secure passphrase window (`NSSecureTextField`, first-time `"Create Vault Passphrase"` mode vs returning `"Unlock Vault"` mode, inline error feedback on wrong password, `Return` submits / `Esc` cancels).
  - **Every Entry Point Clickable:** Clicking the chrome-bar **Lock icon** when locked, clicking the centered **"Unlock Vault"** CTA pill inside the locked Vault tab, clicking **"Unlock Vault"** in `Advanced settings → Privacy & Vault`, or choosing **"Unlock Vault…"** from the menu bar opens `UnlockVaultWindow` immediately.
  - **Optional macOS Keychain Quick-Unlock:** Upgrade `MacSecretStore` to seal/unseal the 32-byte master key in the user's macOS Login Keychain (`com.glazeclip.app.vault`) when the user opts in (`"Remember in macOS Keychain"`), enabling one-click **Quick Unlock** on subsequent sessions, plus interactive decrypted Vault cards in the Vault tab with 20-second clipboard auto-clear.
- **Consequences:**
  - The encrypted Vault (Argon2id + XChaCha20-Poly1305) is now 100% usable directly from the dock, menu bar, and Settings with zero dead controls.

---

## ADR-040: Touch ID / LocalAuthentication Biometric Unlock & Offline Recovery Passkey (`glaze-pk-…`)

- **Status:** accepted (2026-11-30)
- **Context:** Apple WebAuthn Passkeys (`ASAuthorizationPlatformPublicKeyCredentialProvider`) require a paid Developer Team ID, Associated Domains entitlement, and an online HTTPS server hosting `apple-app-site-association`, which breaks offline and ad-hoc signed local-first apps. Users still want a frictionless, passkey-grade alternative to typing their master passphrase every time, plus a cryptographic fallback if they forget their passphrase.
- **Decision:** Provide two complementary offline-native Vault unlock alternatives built on zero-bloat OS primitives and pure-Rust AEAD crypto:
  - **Native Touch ID / Apple Watch / System Passcode (`LocalAuthentication.framework`):** Link Apple's `LocalAuthentication` framework in `crates/glazeclip/build.rs` and invoke `LAContext` (`LAPolicyDeviceOwnerAuthentication`, policy `2`) before unsealing the 32-byte Vault Master Key from macOS Keychain (`MacSecretStore`). Expose dynamic biometry labeling (`Touch ID`, `Face ID`, `Optic ID`, or `System Passcode`) directly in `UnlockVaultWindow` and `Advanced settings → Privacy & Vault`.
  - **Offline Recovery Passkey (`glaze-pk-…`):** Implement `glaze_crypto::recovery` generating a 256-bit OS-random Recovery Passkey formatted in readable 4-character hex groups (`glaze-pk-XXXX-…`). Use the 256-bit Recovery Passkey as an XChaCha20-Poly1305 Key-Encryption Key (KEK) with a random 24-byte nonce and fixed AAD (`glazeclip-recovery-wrap-v1`) to wrap the Vault `MasterKey` and persist only the encrypted wrap in `vault.db` (`recovery_passkey_wrap`). Entering a `glaze-pk-…` key directly in `UnlockVaultWindow` auto-detects the prefix, AEAD-unwraps the `MasterKey`, verifies the Vault canary, and unlocks the session in `< 1 ms`.
- **Consequences:**
  - Zero cloud servers, zero domain entitlements, zero extra Rust crates, works identically on ad-hoc signed and Developer-ID signed builds, and gives users both one-tap Touch ID convenience and a 1Password/Apple Passwords–storable cryptographic recovery passkey.

---

## ADR-041: Vault Secret Masking Toggle, On-Demand Per-Card Eye Preview & One-Click Dock Lock

- **Status:** accepted (2026-11-30)
- **Context:** When the encrypted Vault was unlocked, every secret card rendered an identical `••••••••••••` mask with no option to peek at its contents, making it difficult to distinguish multiple secrets before copying. In addition, the dock only offered a `Lock Vault` button on the empty Vault state—not when Vault cards were displayed.
- **Decision:**
  - **Shoulder-Surfing-Safe Default + Settings Toggle:** Add `mask_vault_secrets: bool` (default `true`) to `AppSettings` and expose an animated toggle switch (**Mask Vault secrets by default**) in `Advanced settings → Privacy & Vault`.
  - **Per-Card Eye Reveal & Chrome-Bar Reveal Toggle (XOR Semantics):** Each unlocked Vault card displays a clickable Eye icon (`GlazeIcon::Eye`) and the chrome bar exposes a compact `Reveal` / `Mask` toggle pill on the unlocked Vault tab. Visibility follows `vault_reveal_all ^ vault_toggled_ids.contains(id)` so any individual card can be peeked or re-masked regardless of the global default.
  - **Smart Safe Preview (RAM-Only & Auto-Remasking):** Revealed cards display at most 2 lines / 36 characters (truncated with `…`) decrypted on demand into a `Zeroizing<String>` RAM-only map (never persisted to disk or logged). Locking the Vault, hiding the dock (`hide_panel()`), or hitting the idle timeout immediately clears and zeroizes all decrypted previews and resets session overrides.
  - **One-Click Dock Lock (`Lock` Pill + Second-Click + `⌘⇧L`):** Whenever the Vault is unlocked and active in the dock, show a sleek compact **Lock** pill next to the unlocked Vault icon; clicking the unlocked Vault icon a second time or pressing `⌘⇧L` (`Ctrl+Shift+L` on Windows) also locks the Vault immediately.
- **Consequences:**
  - Users can confidently identify secrets before copying without sacrificing shoulder-surfing safety, disk isolation, or instant one-click locking.

---

## ADR-042: Zero-Config Tailscale Auto-Sync, Universal Clipboard & Origin OS Badges

- **Status:** accepted (2026-12-01)
- **Context:** Users running GlazeClip on both macOS and Windows under the same Tailscale account want seamless, zero-configuration clipboard synchronization whenever both devices are online—without typing IP addresses, ports, or 6-digit PINs—plus immediate visual identification of whether each clip originated from macOS or Windows. Previously, `glazeclip` generated an ephemeral `device_id` on every launch and did not run a live TCP sync listener or Tailscale peer discovery worker.
- **Decision:**
  - **Persistent OS-Prefixed Device Identity:** Persist a stable `local_device_id` (`macos-<hex>` on macOS, `windows-<hex>` on Windows) and 32-byte X25519 static secret (`local_device_secret`) inside `history.db` (`settings_kv`). Embedding the OS prefix in `device_id` makes origin OS detection (`ClipOriginOs::MacOs` / `ClipOriginOs::Windows`) deterministic across sync with zero SQLite schema changes.
  - **Zero-Config Same-Account Tailscale Auto-Discovery & Trust (`glaze-sync::tailscale`):** Query the local Tailscale daemon (`Tailscale status --json` on macOS, `tailscale.exe status --json` with `CREATE_NO_WINDOW` on Windows) for `Self.UserID`, `Self.TailscaleIPs` (`100.64.0.0/10`), `CurrentTailnet.Name`, and online `macos`/`windows` peers sharing the exact same `UserID` (skipping Linux/server nodes so VPSes are never probed).
  - **Authenticated Tailscale Noise-Style Handshake (`tailscale_connect_server` / `tailscale_connect_client`):** Listen on fixed port `49200` and verify on BOTH ends that the remote peer's IPv4 is in `100.64.0.0/10` and belongs to the exact same Tailscale `UserID`. Run ephemeral + static X25519 ECDH (`glazeclip-ts-v1`) -> HKDF-SHA256 -> mutual `HMAC-SHA256(transcript_key, "ts:<user_id>:<tailnet>")` -> directional `XChaCha20-Poly1305` channel, automatically pinning/updating the peer in `sync_peers`. Every established TCP connection runs full **bidirectional** delta + SHA-256 verified image blob exchange so sync works even if one device's inbound firewall blocks port `49200`.
  - **Event-Driven `SyncEngine` & Universal Clipboard (`tailscale_auto_sync`, `universal_clipboard` — both default `true`):** Push local changes immediately via a parked `Condvar` worker (`0%` busy-wait CPU), with a lightweight 15-second Tailscale peer refresh only when `tailscale_auto_sync` is enabled. Sync text, code, links, images (up to `16 MiB` SHA-256 verified blobs + automatic Retina `640 px` thumbnail generation), Pinboards, and tombstones—Vault and Secret Guard items remain strictly local-only. When `universal_clipboard` is enabled, newly arrived remote clips are written directly to the OS clipboard with `SelfRecordGuard` armed so the user can immediately hit `⌘V`/`Ctrl+V` with zero echo loops.
  - **Origin OS Vector Badges (`GlazeIcon::PlatformMac`, `GlazeIcon::PlatformWindows`):** Render a crisp monochrome Apple/Mac or Windows 4-pane vector icon on every clip card header (accent-tinted for remote synced clips, subtle muted ink for local clips) on both macOS and Windows.
- **Consequences:**
  - Two devices signed into the same Tailscale account discover, authenticate, and sync clips & screenshots automatically in ~1 second with zero manual pairing, zero cloud relay servers, and instant macOS vs Windows visual clarity on every card.

---

## ADR-043: End-to-End Ed25519 Signed GitHub Releases & Cross-Platform Self-Updater

- **Status:** accepted (2026-12-01)
- **Context:** Although `glaze-updater` already defined `SignedEnvelope` (Ed25519 verification), `UpdateScheduler`, and platform command specs, `release.yml` emitted unsigned `latest.json` files (`signature: ""`, `"notes"` instead of `"notes_url"`), no real Ed25519 signing key was configured in GitHub Actions Secrets, both macOS and Windows UI `"Check now"` buttons were hardcoded stubs, and macOS lacked the runtime DMG-to-`.app` self-swap executor.
- **Decision:**
  - **Real Ed25519 Release Signing in CI:** Generate a production Ed25519 release signing keypair (plus an offline rotation spare), store the private seed exclusively in GitHub Actions Secrets (`UPDATER_ED25519_PRIVATE_KEY` and `UPDATER_KEY_ID`, never committed to git), embed only the public verifying keys in `crates/glaze-updater/data/update-keys.txt`, and sign `latest.json`'s exact UTF-8 `payload` bytes inside `.github/workflows/release.yml` on every `v*` tag release.
  - **Clean Status Verification (`verify_manifest_status`):** Add `ManifestCheckResult` (`UpdateAvailable(ReleasePayload)` vs `UpToDate { current, latest }`) alongside strict `DowngradeRejected` protection, accept both `"notes_url"` and legacy `"notes"` via `#[serde(alias = "notes")]`, and fetch from `https://github.com/adityahimaone/glazeclip/releases/latest/download/latest.json` using each OS's native zero-bloat HTTPS transport (`NSURLSession` on macOS, `WinHTTP` on Windows).
  - **Cross-Platform `UpdateManager` (Zero-Idle Background Worker):** Run an event-driven worker thread (`Condvar`-parked, 0% idle CPU) that checks silently 2 minutes after launch and hourly thereafter (respecting `update.json`'s persisted `last_check_epoch_s`), and immediately on manual **"Check now"**. Expose live `UpdateState` (`Idle`, `Checking`, `UpToDate`, `Available(ReleasePayload)`, `Downloading { version }`, `Installing { version }`, `Error(String)`) to Settings, menu bar, and tray UI on both macOS and Windows—never forcing a surprise restart.
  - **One-Click "Update & Restart" Self-Installers:**
    - **macOS (Smart In-Place `.app` Swap + DMG Fallback):** Verify downloaded Universal `.dmg` exact `size` + `sha256`, mount via `hdiutil attach -nobrowse -readonly -plist`, copy `GlazeClip.app` with `ditto`, strip `com.apple.quarantine` on the verified staged bundle, validate `codesign --verify --deep --strict`, atomically swap the running `.app` bundle via `renamex_np(..., RENAME_SWAP)` (or sibling backup swap), detach DMG, spawn detached relaunch (`open -n <app_path>`), and terminate cleanly. If the running bundle is on a read-only volume (e.g. inside a mounted DMG) or outside a `.app` bundle (dev binary), fall back gracefully to opening the verified `.dmg`.
    - **Windows (Silent NSIS In-Place Upgrade):** Verify downloaded `GlazeClip-<tag>-x64-setup.exe` exact `size` + `sha256`, spawn `<staged_setup.exe> /S /reopen`, and exit cleanly so the NSIS installer upgrades in-place (preserving `%APPDATA%\GlazeClip`) and relaunches the new version automatically.
- **Consequences:**
  - Every `v*` GitHub release is cryptographically authenticated end-to-end; users on both macOS and Windows receive non-intrusive update notifications and can upgrade in one click with verified integrity and zero manual redownloading.

---

## ADR-044: Local Control for Other Apps of the Same User

**Status:** accepted (v0.4.13).

**Context.** Orbit (the owner's control plane) reads `history.db` read-only to search clips. Changing a pin or putting an old clip back on the clipboard must go through GlazeClip, or its shelf, sync and self-write guard would disagree with the database.

**Decision.** An off-by-default listener on `127.0.0.1` (`control.rs`). Each start picks a new port and a 256-bit token and writes both to `control.json` (mode `0600`) in the data directory. One JSON line per connection: `{"token","op":"pin","id","pinned"}` or `{"token","op":"copy","id"}`. Requests run on the UI thread from the existing 500 ms poll timer and are dropped if older than 3 s.

**Limits.** It returns no clip content, never opens `vault.db`, and never synthesizes a paste keystroke: `copy` only sets the clipboard. A line protocol, not HTTP, so a web page cannot speak it.

**Rejected.** Writing to `history.db` from outside (breaks sync and the shelf), a Unix socket (no stable std support on Windows), a custom URL scheme (any web page can open one).

