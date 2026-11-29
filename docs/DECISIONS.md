# GlazeClip Architectural Decision Records (ADRs)

This document records the settled architectural decisions for GlazeClip MVP v0.1 (v2.2 plan). All 11 ADRs are accepted and binding across all crates in the workspace.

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
