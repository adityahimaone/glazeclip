<p align="center"><img src="docs/brand/app-icon.png" width="96" alt="GlazeClip app icon: a refractive Liquid Glass prism clipboard tile"></p>

<h1 align="center">GlazeClip</h1>

<h3 align="center">A native Liquid Glass clipboard manager for Mac and Windows</h3>

<p align="center">Copy on your Mac, paste on your Windows PC — fast, encrypted, and completely local. A non-activating Liquid Glass card strip that searches 10,000 clips in under a millisecond, locks secrets in an Argon2id Vault, and syncs directly over LAN or Tailscale.</p>

<p align="center">
  <a href="https://github.com/adityahimaone/glazeclip/releases/latest"><img src="https://img.shields.io/badge/Download_for_Mac-333333?style=for-the-badge&logo=apple&logoColor=white" height="34" alt="Download for Mac"></a>
  &nbsp;
  <a href="https://github.com/adityahimaone/glazeclip/releases/latest"><img src="https://img.shields.io/badge/Download_for_Windows-0078D4?style=for-the-badge&logo=data:image/svg%2Bxml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCIgZmlsbD0iI2ZmZiI%2BPHBhdGggZD0iTTIgMmg5LjJ2OS4ySDJ6bTEwLjggMEgyMnY5LjJoLTkuMnpNMiAxMi44aDkuMlYyMkgyem0xMC44IDBIMjJWMjJoLTkuMnoiLz48L3N2Zz4=" height="34" alt="Download for Windows"></a>
</p>

<p align="center">
  <a href="#features"><b>Features</b></a>
  &nbsp;·&nbsp;
  <a href="#install">Install</a>
  &nbsp;·&nbsp;
  <a href="#your-data-stays-on-your-computer">Privacy &amp; Security</a>
  &nbsp;·&nbsp;
  <a href="#faq">FAQ</a>
  &nbsp;·&nbsp;
  <a href="#guides">Guides</a>
  &nbsp;·&nbsp;
  <a href="#build">Build</a>
</p>

<p align="center">
  <a href="https://github.com/adityahimaone/glazeclip/releases/latest"><img src="https://img.shields.io/github/v/release/adityahimaone/glazeclip?label=latest&color=38BDF8" height="20" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-555555" height="20" alt="MIT license"></a>
  <img src="https://img.shields.io/badge/built_with-Rust-555555?logo=rust" height="20" alt="Built with Rust">
  <img src="https://img.shields.io/badge/macOS_14%2B_%7C_Windows_10%2F11-555555" height="20" alt="macOS 14+ and Windows 10/11">
</p>

<p align="center"><sub>Free and open source &nbsp;·&nbsp; macOS 14 or later (Apple Silicon &amp; Intel) &nbsp;·&nbsp; Windows 10 and 11 (x64) &nbsp;·&nbsp; No account needed</sub></p>

## Features

### Kinetic 120Hz Springs, Morphing Search, Clean Cards & Power Workflows

Press **⌘⇧V** on macOS or **Ctrl+Shift+V** on Windows and a non-activating deck glides in on a unified on-demand **120 Hz critically-damped spring driver** (`0%` idle CPU the instant springs settle) without stealing focus from the app you are typing in. Hold **⌘** to cascade **⌘1–⌘9** quick-paste badges across clean app-icon-only card headers (or hit **⌘1–⌘9** / **Ctrl+1–9** directly to Direct Auto-Paste, **⇧⌘1–⇧⌘9** for plain text), press **⌘F** to morph the frosted search capsule, **⌘I** to open the **Clip Detail Inspector**, **⌘E** for **Quick Inline Text Edit**, **⌘⇧Q** for the **Sequential Paste Queue**, **⌘P / Ctrl+P** to **Keep Pinned**, **⌘, / Ctrl+,** for **Advanced settings**, and **Esc** to dismiss.

- **Kinetic 120 Hz Motion, Zero-Waste Dock & Bounded Rubber-Band Scroller** — tight `12 pt` bottom dock (`266 pt` horizontal height, eliminating bottom void), interruptible `160 ms` enter / `120 ms` exit panel springs, `ScrollPhysics` with exact `max_scroll` clamping, `0.35×` rubber-band overscroll spring-back, smooth arrow auto-scroll, inset auto-hiding `3 pt` scrollbar capsule, and `28 pt` dynamic edge scroll fades. Respects **Reduce Motion** by preserving gentle `120 ms` opacity feedback while dropping spatial movement.
- **Morphing Frosted Search Capsule (`⌘F` / `🔍`)** — borderless native search input inside a frosted capsule that morphs `28 pt → 248 pt` from the `🔍` trigger over a `180 ms` spring, complete with leading search icon, live tabular match-count pill, and inline clear `×`.
- **Clean App-Icon-Only Card Header & Dynamic `⌘` Reveal** — distraction-free card headers showing only the OS app icon and tabular timestamp; holding **⌘** reveals `⌘1`–`⌘9` badges in a `120 ms` `SNAPPY` spring with `15 ms` stagger (plus an `"Always show ⌘1–⌘9 badges"` toggle in Settings).
- **Inside-Card Prism Glass Pill Stamp & Trackpad Haptics** — `scale(0.975)` card press feedback, `260 ms` clipped prism shimmer sweep, accent border pulse, a lower-center frosted `[✓] Copied` / `[✓] Pasted` / `[✓] Queued` pill stamp with animated emerald stroke checkmark (plus a compact chrome-bar pill for non-card feedback), and native macOS Force Touch Trackpad haptic confirmation.
- **Flush Screen-Edge Docking & 5 Signature Themes** — dock flush (`0 px` margin) to **Bottom**, **Top**, **Left**, or **Right** with directional `CornerMask` rounding, adaptive horizontal/vertical reflow, and **Glass** (default), **Pill** (`12 px` floating), **Obsidian Ceramic**, **Alabaster Studio**, and **Tokyo Dusk** themes paired with `System`/`Dark`/`Light` modes and 7 curated accent presets.
- **Zero-Emoji Vector Icon System & Dual-Trigger Card Action Menu** — pure-Rust `24×24` SVG path icons (`glaze-core::svgpath` + `glaze-core::icons`), borderless chrome toolbar controls, and a dual-trigger monochrome-icon card menu via right-click or the bottom-right card gear icon (`Copy`, `Paste`, `Inspect`, `Edit`, `Add to Paste Queue`, `Add to collection`, `View`, `Pin / Lock`, `Transform`, `Save to Vault`, `Delete`).
- **Oyenza-Grade Native Settings (`⌘,` / `Ctrl+,`)** — `840×580` zero-idle native window with `22×22` colored vector sidebar tiles, `About` pinned at the bottom, `120 ms` spring-animated Apple-style capsule switches, 3-column mini-wallpaper theme preview cards, and full Pinboard management (rename, color, icon, reorder).
- **Refractive App Icon & Vector Menu Bar Icon** — ships with a refractive prism app icon (`AppIcon.icns` / `app.ico`) and a crisp 18×18 pt vector template menu bar icon.

### Six smart card types, rich Link OG previews, searchable in 0.3 ms

Every clip is classified automatically on capture and stored in SQLite with external-content FTS5 indexing and fuzzy reranking across content, custom titles, and source apps:

- **Text** — clean preview with character count and **Quick Inline Text Edit** (`⌘E` / `Ctrl+E`); raw RTF and HTML are preserved alongside plain text for one-keystroke plain-text pasting.
- **Code** — heuristic language detection (Rust, TypeScript, JavaScript, Python, Go, Swift, C/C++, SQL, JSON, Shell, HTML, CSS), monospace typography, language badge, and lightweight token highlighting shared across both OSes.
- **Image** — external content-addressed blob storage on disk with crisp **Retina `640 px` area-averaged box-filter PNG thumbnails** (automatically upgrading legacy `<= 320 px` thumbnails on demand from raw blobs), distortion-free **1:1 aspect-fit** rendering (`CGInterpolationQuality::High`), and `W×H` dimensions.
- **Link** — privacy-guarded **Rich OpenGraph Previews** powered by a **prefix-capped `512 KiB` OS-native HTTPS fetcher** (`HttpTransport::get_bytes_prefix`) so large pages like GitHub and YouTube resolve reliably alongside deterministic GitHub OpenGraph & YouTube thumbnail fallbacks — rendered in a **1:1 PastePal rich link card anatomy** (rounded white-backed OG image, bold 2-line title, muted URL, cached favicon + char count footer) for public `https://` URLs only (automatically skipping `http://`, `localhost`, LAN/Tailscale IPs, and auth/token query strings), with **Strip Tracking URL** (`utm_*`, `fbclid`, `gclid`, `mc_cid`, `igshid`, preserving OAuth `code`/`state`/`token` parameters) neatly placed in the card action menu.
- **File** — native file representation with byte size.
- **Color** — full color swatch normalized to sRGB with `#HEX`, `RGB`, and WCAG contrast pills.

Organize and act on clips with **Pin / Lock** (`⌘L` / `Ctrl+L`), full **Pinboard (Collection) Management** (rename, custom color & icon, reorder, `Tab` / `⇧Tab` or `⌘[` / `⌘]`), **Clip Detail Inspector** (`⌘I` / `Ctrl+I`), **Quick Inline Text Edit** (`⌘E` / `Ctrl+E`), **Sequential Paste Queue** (`⌘⇧Q` / `Ctrl+Shift+Q`), type/app/date filters, and **Undo Delete** (`⌘Z` / `Ctrl+Z`).

### Secret Guard & Encrypted Vault

Password managers (1Password, Bitwarden, KeePassXC, Keychain Access, and custom excluded apps) and OS privacy markers (`org.nspasteboard.ConcealedType`, `TransientType`, `AutoGeneratedType`, and Win32 `ExcludeClipboardContentFromMonitorProcessing`) are ignored silently.

When you copy an API key, JWT, PEM private key, or Luhn-valid card number from a regular app, **Secret Guard** keeps it out of `history.db` and out of Sync. Instead, it holds the secret only in `Zeroizing` RAM for 2 minutes as a masked top card (`sk-••••9a2f`) with a one-click **Save to Vault** button — no focus-stealing popup.

The **Encrypted Vault** lives in a completely separate database (`vault.db`) encrypted with **Argon2id** (`m=64 MiB, t=3, p=4`) and per-record **XChaCha20-Poly1305** with authenticated associated data (`AAD`). Unlock with your Master Password or optional hardware-wrapped **Touch ID / Windows Hello**. Vault auto-locks after 3 minutes idle or OS sleep/lock (zeroizing keys from RAM), includes an unbiased CSPRNG **Password Generator**, and automatically clears copied Vault secrets from the OS clipboard after **20 seconds** (verifying the SHA-256 hash first so newer copies are never wiped).

### Direct Mac ↔ Windows sync over LAN & Tailscale

Sync your clipboard history and Collections directly between your Mac and Windows PC with zero cloud servers and zero accounts:

- **Hybrid desktop pairing** — pair by typing a compact `<IP>:<Port>#<6-digit-PIN>` code or scanning a QR code carrying both LAN and Tailscale (`100.64.0.0/10`) endpoints.
- **End-to-end encrypted transport** — X25519 + HKDF-SHA256 + `XChaCha20-Poly1305` Noise-style framed TCP (zero `rustls`/X.509 bloat) with 3-attempt PIN rate limiting and pinned peer keys.
- **Fast & conflict-safe** — lazy mDNS discovery on local Wi-Fi plus direct Tailscale IP reconnect, Last-Write-Wins (`(updated_at, device_id)`) with delete tombstones, SHA-256 deduplication, and anti-loop guards. Text and metadata sync in under a second; blobs transfer lazily on demand. **Vault is never synced.**

### Zero-trust self-updates

GlazeClip checks a signed `latest.json` envelope 2 minutes after launch and once an hour using the OS's own HTTPS stack (`NSURLSession` on macOS, WinRT `HttpClient` on Windows). Every manifest is verified against embedded **Ed25519** public keys (1 active + 1 offline spare) over the exact payload bytes before downloading into `.part`, checking exact byte size and SHA-256, and swapping atomically (`renamex_np` on macOS, silent user-scope install on Windows) while keeping your data untouched.

## Light by design

<table>
<tr>
<td align="center" width="25%"><h3>1.1 MB</h3>stripped release binary on macOS</td>
<td align="center" width="25%"><h3>Rust</h3>native AppKit &amp; Win32/Direct2D, no WebView</td>
<td align="center" width="25%"><h3>0.30 ms</h3>FTS5 search across 10,000 clips (13.4 MB RSS)</td>
<td align="center" width="25%"><h3>0</h3>accounts, cloud relays, or analytics</td>
</tr>
</table>

GlazeClip is built on the same weight discipline as [Oyenza Studio](https://github.com/lucacadalora/oyenza-studio): zero Electron, zero WebView, zero `tokio` runtime overhead at rest, zero bundled TLS stack, and zero 2.5 MB syntax packs. Native `CADisplayLink` (macOS) and the Win32 `Condvar` frame clock park completely when the panel is closed, and mDNS discovery starts lazily only when at least one peer is paired or pairing is open.

## Your data stays on your computer

- **No account, no telemetry.** History (`history.db`), external blobs/thumbnails, and settings stay in your local user folder. There are no ads, no analytics, and no crash uploads.
- **Vault is strictly isolated.** `vault.db` is a separate SQLite file that never shares a connection with `history.db`, never appears in history search or exports, and never crosses Sync.
- **Minimal network surface.** GlazeClip only talks to your own paired LAN/Tailscale peers (when paired) and fetches the signed update manifest (`latest.json`). See [docs/PRIVACY.md](docs/PRIVACY.md) and [docs/SECURITY.md](docs/SECURITY.md) for the full threat model and network inventory.

## Install

### Mac

macOS 14 or later (Apple Silicon and Intel): download the latest `.dmg` from [Releases](https://github.com/adityahimaone/glazeclip/releases) (or [build from source](#build) below), drag **GlazeClip** into **Applications**, and launch it from the menu bar.

- To enable **Direct Auto-Paste** (`Enter` pastes straight into the active app), grant Accessibility permission in **System Settings → Privacy & Security → Accessibility**. Without it, GlazeClip still works cleanly in Copy-Only mode.
- Your data lives in `~/Library/Application Support/GlazeClip/`.

### Windows

Windows 10 or 11 (x64): download `GlazeClip-<version>-x64-setup.exe` from [Releases](https://github.com/adityahimaone/glazeclip/releases) (or grab `GlazeClip-<version>-x64-portable.zip` for portable use, or [build from source](#build) below). The standard Windows installer installs per-user in `%LOCALAPPDATA%\Programs\GlazeClip` with no admin rights required, registers Start Menu/Desktop shortcuts and optional Windows startup, and integrates with **Installed Apps** (*Add or Remove Programs*).

- Your data lives in `%APPDATA%\GlazeClip\`. Updating or uninstalling preserves your history and Vault by default (with an optional unchecked checkbox in the uninstaller if you want a full wipe).

## FAQ

<details>
<summary><b>Is it free?</b></summary>
<br>

Yes. GlazeClip is free and open source under the [MIT license](LICENSE), with no account, subscription, or cloud lock-in.

</details>

<details>
<summary><b>Will it slow my computer down?</b></summary>
<br>

No. The stripped macOS release binary is **1.1 MB**, cold startup measures **~24 ms**, searching 10,000 clips takes **~0.30 ms**, and process memory measures **~13.4 MB RSS**. When the panel is hidden, rendering clocks park completely so idle CPU stays near 0%.

</details>

<details>
<summary><b>Why does macOS ask for Accessibility permission?</b></summary>
<br>

macOS requires Accessibility (`AXIsProcessTrusted`) for a non-activating panel to send a synthetic `⌘V` keystroke into the frontmost app after copying your selected clip. If you prefer not to grant it, GlazeClip falls back cleanly to Copy-Only mode so you can press `⌘V` manually.

</details>

<details>
<summary><b>Does my Encrypted Vault sync between Mac and Windows?</b></summary>
<br>

Not in v0.1. By design, `vault.db` is strictly local-only and excluded from the sync protocol. Sync covers clipboard history, Pins/Favorites, and Collections (Pinboards).

</details>

<details>
<summary><b>Does it work on Windows 10?</b></summary>
<br>

Yes. Windows 11 renders DWM System Transient Acrylic on the non-activating panel; Windows 10 (and any system with **Reduce Transparency** enabled) automatically falls back to lightweight Direct2D Smoked Glass (`0.82` opacity with a 1 px highlight border) without per-frame screen capture.

</details>

<details>
<summary><b>Where are my files and settings stored?</b></summary>
<br>

- **macOS:** `~/Library/Application Support/GlazeClip/` (`history.db`, `vault.db`, `blobs/`, `thumbs/`)
- **Windows:** `%APPDATA%\GlazeClip\`

</details>

## Guides

### Keyboard workflow

| Shortcut | Action |
|---|---|
| `⌘⇧V` / `Ctrl+Shift+V` | Toggle the non-activating Liquid Glass panel (interruptible 120 Hz spring) |
| Hold `⌘` | Dynamically reveal `⌘1`–`⌘9` badges on cards 1–9 (`120 ms` spring, `15 ms` stagger) |
| `⌘1`–`⌘9` / `Ctrl+1`–`9` | Instant copy & Direct Auto-Paste for 1st–9th newest clips |
| `⇧⌘1`–`⇧⌘9` / `Ctrl+Shift+1`–`9` | Instant copy & paste 1st–9th newest clips as plain text |
| `⌘F` / `Ctrl+F` (or click `🔍`) | Expand & focus the morphing frosted Search Capsule (`28 pt → 248 pt`) |
| `←` / `→` or `↑` / `↓` | Navigate cards with spring-animated auto-scroll-into-view |
| `Home` / `⌘←` / `Ctrl+Home` | Smoothly scroll back to the newest clip |
| `Tab` / `⇧Tab` or `⌘[` / `⌘]` (`Ctrl+[` / `Ctrl+]`) | Switch between History, Favorites, Vault, and Pinboard tabs |
| `Enter` / Click | Copy selected clip, hide panel, and Direct Auto-Paste (with haptic feedback) |
| `Shift+Enter` | Paste selected clip as plain text (`always_plain_text ^ Shift`) |
| `⌘C` / `Ctrl+C` | Copy selected clip with tactile card compression, prism shimmer, accent pulse, inside-card `[✓] Copied` pill stamp & haptic |
| `⇧⌘C` / `Ctrl+Shift+C` | Copy selected clip as plain text |
| `⌘I` / `Ctrl+I` | Open **Clip Detail Inspector** (full preview, metadata, OG link info, transforms) |
| `⌘E` / `Ctrl+E` | **Quick Inline Text Edit** (updates clip content & FTS5 index in place) |
| `⌘⇧Q` / `Ctrl+Shift+Q` | Toggle / enqueue into **Sequential Paste Queue** (FIFO multi-clip paste) |
| `⌘L` / `Ctrl+L` | Pin / Lock selected clip |
| `Space` / `⇧Space` | Quick Look (`View` / `View as Plain Text`) |
| Right-click / Card gear icon | Open dual-trigger vector-icon card action menu (`Copy`, `Paste`, `Inspect`, `Edit`, `Add to Paste Queue`, `Add to collection`, `View`, `Pin / Lock`, `Transform`, `Save to Vault`, `Delete`) |
| `⌘P` / `Ctrl+P` | Toggle **Keep Pinned** mode (stay open on outside click & paste) |
| `⌘,` / `Ctrl+,` | Open native **Advanced settings** window (`840×580`, spring-animated switches & Pinboard manager) |
| `⌫` / `Delete` & `⌘Z` / `Ctrl+Z` | Delete selected clip / Undo last deleted clip |
| `Esc` | Cascade close (Inspector / Inline Edit / Quick Look → clear search → collapse capsule → hide panel) |

### Architecture & design docs

Every technical decision from the Phase 0 research and architectural review is documented in-repo:

- [docs/DECISIONS.md](docs/DECISIONS.md) — Architectural Decision Records (`ADR-001`–`ADR-035`)
- [docs/GLOSSARY.md](docs/GLOSSARY.md) — Canonical domain glossary mapped to Rust types and SQLite schema
- [docs/plan.md](docs/plan.md) — Finalized GlazeClip Plan & Milestones v0.1–v0.4.1 (Bahasa Indonesia)
- [plans/README.md](plans/README.md) — Self-contained v0.4 / v0.4.1 kinetic animation & motion plans (`plans/001`–`006`)
- [docs/RESEARCH.md](docs/RESEARCH.md) — Phase 0 REA research findings and ADR traceability
- [docs/SECURITY.md](docs/SECURITY.md) — Cryptography, Vault isolation, Secret Guard, Sync & Updater security
- [docs/PRIVACY.md](docs/PRIVACY.md) — Zero-telemetry guarantees and local storage layout

## Build

GlazeClip is a 7-crate Cargo workspace where all core libraries stay 100% pure Rust (decoupled from OS GUI/FFI via traits) and only the desktop binary binds native platform APIs:

| Crate | What |
|---|---|
| `crates/glaze-core` | Pure Rust models, 6-type smart classifier, heuristic code language detector & token lexer, Secret Guard (`Zeroizing` RAM + Luhn), `TextTransform` & Strip-Tracking-URL transforms, privacy-guarded `link_preview` OpenGraph HTML parser, `svgpath` parser & 24×24 `GlazeIcon` catalog, 5-theme `ThemePalette` (`CornerMask`, `SettingsSurfaces`), fuzzy reranker, Liquid Glass, `SpringState`, & `ScrollPhysics` rubber-band math. |
| `crates/glaze-storage` | `HistoryStore` (`history.db` WAL + FTS5 triggers + many-to-many `collection_items` + Pinboard rename/color/icon/reorder + inline content edits + cached Link OG metadata + LWW delta sync + `BlobManager` Retina `640 px` area-averaged PNG thumbnails with legacy auto-upgrade) and isolated `VaultStore` (`vault.db`). |
| `crates/glaze-crypto` | Pure Rust Argon2id (`m=64 MiB, t=3, p=4`), `XChaCha20-Poly1305` per-record AEAD + AAD, `VaultSession` 3-minute auto-lock + `ZeroizeOnDrop`, CSPRNG `PasswordGenerator`, and `OsSecretStore` trait. |
| `crates/glaze-clipboard` | `SelfRecordGuard` (2s suppress window + `skip_next_change`), `ExcludedApps`, OS privacy marker filters, 20s hash-verified `VaultAutoClear`, and native macOS (`NSPasteboard`/`CGEvent`) & Windows (Win32 Clipboard/`SendInput`) backends. |
| `crates/glaze-sync` | Hybrid `<IP>:<Port>#<PIN>` + QR (`qrcodegen`) pairing, X25519 + HKDF-SHA256 + `XChaCha20-Poly1305` Noise-style TCP framing, lazy mDNS (`_glazeclip._tcp.local.`) + Tailscale IP reconnect, LWW + tombstone delta engine. |
| `crates/glaze-updater` | Oyenza-style Ed25519 signed `latest.json` envelope verifier (active + offline spare key), `HttpTransport` trait (`get_bytes` strict + `get_bytes_prefix` for prefix-capped HTML previews), 120s/3600s scheduler, `.part` SHA-256 verification, and atomic macOS/Windows staging helpers. |
| `crates/glazeclip` | Native desktop app: shared `AppController`, macOS AppKit + Core Graphics + Core Text (`src/mac/` via `objc2`), Windows Win32 + Direct2D + DirectWrite (`src/win/` via `windows-rs`), and `--self-test` verification harness. |

### On macOS (Rust stable)

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p glazeclip
./scripts/bundle-macos.sh                 # assemble & ad-hoc sign dist/GlazeClip.app
./target/release/glazeclip --self-test
```

### Cross-checking Windows & Intel Mac from macOS

```bash
rustup target add x86_64-pc-windows-gnu x86_64-apple-darwin
cargo wcheck                              # type-check Windows Win32/Direct2D layer
cargo wclippy -- -D warnings              # lint Windows layer with 0 warnings
cargo check --workspace --target x86_64-apple-darwin
```

### On Windows (Rust stable + MSVC)

```powershell
cargo test --workspace
cargo build --release -p glazeclip --features bundled-sqlite
.\scripts\build-windows-installer.ps1 -PortableZip   # build NSIS setup.exe & portable.zip (requires NSIS)
```

### Automated self-test (`--self-test`)

Running `./target/release/glazeclip --self-test` executes an end-to-end smoke and performance benchmark suite in an isolated temporary directory — checking cold startup (`< 300 ms`), macOS `NSGlassEffectView` runtime detection and panel open time (`< 100 ms`), 10,000-clip FTS5 search latency (`< 50 ms`), Secret Guard RAM-only isolation, Vault Argon2id/XChaCha20 roundtrip and wrong-password rejection, 2-peer localhost Noise TCP sync (`< 500 ms`), Ed25519 updater verification, and process RSS (`< 30 MB`).

## Status

GlazeClip **v0.4.2** ships the new blue Liquid Glass + `⌘` app icon and auto-closes the dock after any copy action (unless Keep Pinned is on). **v0.4.1 ("Crystal Media & Zero-Waste Dock")** polished v0.4 ("Kinetic Prism") with Retina `640 px` area-averaging box-filter thumbnails (`downsample_area_rgba` + on-demand auto-upgrade of legacy `<= 320 px` thumbnails + 1:1 aspect-fit `CGInterpolationQuality::High` rendering), a prefix-capped `512 KiB` HTML link preview fetcher (`HttpTransport::get_bytes_prefix`) with deterministic GitHub OpenGraph & YouTube thumbnail fallbacks and a 1:1 PastePal rich link card anatomy, a zero-waste tight `12 pt` bottom dock (`266 pt` horizontal height) with an inset auto-hiding `3 pt` scrollbar capsule, and an Inside-Card Prism Glass Pill Stamp (`[✓] Copied` / `[✓] Pasted` / `[✓] Queued` with animated stroke checkmark, `0.975×` compression, `260 ms` prism shimmer, accent border pulse, trackpad haptics, compact chrome-bar pill for non-card feedback, and full `reduce_motion` opacity-only fallback) — building on v0.1–v0.4's unified 120 Hz spring driver (`0%` idle CPU), bounded `ScrollPhysics`, morphing frosted Search Capsule, dynamic `⌘` modifier reveals, native Settings, and Power Workflow Suite (`⌘I`, `⌘E`, `⌘⇧Q`). Issues and pull requests are welcome.

## Credits

- Architectural inspiration, native Liquid Glass discipline, binary weight budgets, and signed update envelope pattern from [Oyenza Studio](https://github.com/lucacadalora/oyenza-studio) (MIT).
- Bottom Card Strip and Pinboards UX informed by Clipbara (behavioral UX reference only; zero GPL-3.0 source code copied) and PastePal.
- Built with [objc2](https://github.com/madsmtm/objc2), [windows-rs](https://github.com/microsoft/windows-rs), [RustCrypto](https://github.com/RustCrypto), [dalek-cryptography](https://github.com/dalek-cryptography), [rusqlite](https://github.com/rusqlite/rusqlite), [qrcodegen](https://github.com/nayuki/QR-Code-generator), and [mdns-sd](https://github.com/keepsimple1/mdns-sd).

## License

GlazeClip is open source under the [MIT License](LICENSE).
