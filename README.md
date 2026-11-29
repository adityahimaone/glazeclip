# GlazeClip

**GlazeClip** is a 100% native Rust clipboard manager for **macOS** and **Windows** featuring native **Liquid Glass**, focus-preserving **Direct Auto-Paste**, a two-tier **Secret Guard**, an **Argon2id + XChaCha20-Poly1305 Vault**, and zero-cloud **LAN/Tailscale Sync**.

- **Lean & Fast:** Zero Electron, zero WebView, zero `tokio`/`reqwest`/`rustls`/`syntect`. Targets **2–5 MB** binary size (<10 MB hard ceiling) and **~0% idle CPU**.
- **Privacy-First:** Zero telemetry. Silent drop for OS concealed/transient markers and Excluded Apps; RAM-only masked card (120s TTL) for regex-caught secrets.
- **Native Liquid Glass:** `NSGlassEffectView` (macOS 26+) / `NSVisualEffectView` (macOS 14–15), Windows 11 DWM Transient Acrylic + Direct2D Smoked Glass fallback.

---

## Workspace Structure

```text
crates/
├── glaze-core/        # Pure Rust: models, classifier, heuristic code lexer, Secret Guard, transforms, glass/spring math
├── glaze-storage/     # Pure Rust: SQLite history.db + vault.db, FTS5, LWW+tombstone sync, external BlobStore
├── glaze-crypto/      # Pure Rust: Argon2id, XChaCha20-Poly1305, X25519+HKDF, Ed25519, Zeroize, OsSecretStore trait
├── glaze-clipboard/   # Pure Rust: ClipboardBackend trait, SHA-256 dedup, anti-self-record guard
├── glaze-sync/        # Pure Rust: TCP Noise-style framing, LWW delta sync, hybrid PIN/QR pairing
├── glaze-updater/     # Pure Rust: Ed25519 signed latest.json envelope (active + spare keys), HttpTransport trait
└── glazeclip/         # Native desktop binary (macOS AppKit/CG + Windows Win32/D2D)
```

---

## Building & Testing

```bash
# Run all unit & integration tests across the workspace
cargo test --workspace

# Format & lint
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# Release build (macOS)
cargo build --release -p glazeclip

# Release build (Windows with bundled SQLite)
cargo build --release -p glazeclip --features bundled-sqlite
```

---

## Documentation

- [docs/DECISIONS.md](docs/DECISIONS.md) — Accepted Architectural Decision Records (`ADR-001`..`ADR-011`)
- [docs/GLOSSARY.md](docs/GLOSSARY.md) — Canonical domain terms → Rust types/traits & SQLite schema
- [docs/plan.md](docs/plan.md) — Finalized MVP v2.2 Plan (Bahasa Indonesia)
- [docs/RESEARCH.md](docs/RESEARCH.md) — Phase 0 research & ADR traceability matrix
- [docs/SECURITY.md](docs/SECURITY.md) — Threat model, cryptography, Secret Guard, Sync & Updater security
- [docs/PRIVACY.md](docs/PRIVACY.md) — Zero-telemetry guarantees & local data paths
