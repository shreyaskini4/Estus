---
name: egui-modern-ui
description: Design tokens, layout/spacing rules, vector icon policy, idle-CPU repaint contract, and Rust/clippy hygiene for the Estus egui UI redesign.
---

# Estus `egui` Modern UI Guidelines

All agents implementing or modifying Estus UI modules MUST follow these rules. `docs/design-brief.md` is the authoritative source of truth.

## 1. Aesthetic Restraint & Hard Bans
- **NO gradients, glow, neon, bloom, glassmorphism, or translucency** — strictly opaque flat charcoal surfaces.
- **NO drop shadows** beyond 1px hairline borders (`Shadow::NONE`).
- **NO cyan/electric-blue accents** — desaturated ember/amber (`#C9822B`) is the single accent.
- **NO emojis anywhere in the UI** — replace with `theme::AppIcon` or plain text.
- **NO zebra striping** in tables — use 1px bottom hairlines and subtle `#1E2023` row hover only.
- **NO four identical KPI cards** on the Dashboard — use an open horizontal label/value strip with uppercase `11px` labels and `28px` monospace figures.

## 2. Design Tokens (Always Use `crate::theme::Theme`)
- **Never hardcode raw `Color32::from_rgb(...)`** in view files (`dashboard.rs`, `sidebar.rs`, `processes.rs`, `settings.rs`, `diagnostics.rs`, `onboarding.rs`). Always read colors from `theme: &Theme`.
- **Dark charcoal palette (`Theme::dark()`)**:
  - `bg_sidebar`: `#131417` (`(19, 20, 23)`)
  - `bg_base`: `#16171A` (`(22, 23, 26)`)
  - `bg_surface`: `#1E2023` (`(30, 32, 35)`)
  - `bg_elevated`: `#24272B` (`(36, 39, 43)`)
  - `border_subtle`: `#2B2E33` (`(43, 46, 51)`)
  - `border_strong`: `#3A3E45` (`(58, 62, 69)`)
  - `text_primary`: `#E6E1D6` (bone-white)
  - `text_secondary`: `#9B9890` (muted grey)
  - `text_muted`: `#8A8780` (WCAG AA >= 4.5:1 on `#1E2023`)
  - `accent`: `#C9822B`, `accent_text`: `#D89238`, `accent_muted`: `#2E2214`, `accent_on_fill`: `#131417`
  - `health_green`: `#7BA880` (text) / `health_green_fill`: `#5E8B63` (fill)
  - `health_amber`: `#C9822B`
  - `health_red`: `#D46659` (text) / `health_red_fill`: `#B84A3E` (fill)
- **Light theme (`Theme::light()`)**: muted warm off-white paper palette (`#F5F2EC` base, `#EFECE5` sidebar, `#FBFAF7` surface, `#A6681B` amber accent).
- **Spacing scale (4px grid)**: `SPACE_XS = 4.0`, `SPACE_SM = 8.0`, `SPACE_MD = 12.0`, `SPACE_LG = 16.0`, `SPACE_XL = 20.0`, `SPACE_2XL = 24.0`, `SPACE_3XL = 32.0`.
- **Corner radii (2–4 px max)**: `RADIUS_XS = 2.0`, `RADIUS_SM = 2.0`, `RADIUS_MD = 4.0`, `RADIUS_LG = 4.0`, `RADIUS_PILL = 4.0`. No `999px` pills.
- **Typography (embedded OFL fonts via `include_bytes!`)**:
  - UI Sans: `IBM Plex Sans` (`Regular` default `Proportional`, `Medium` via `theme::ui_medium(size)`).
  - Monospace: `JetBrains Mono` (`Regular` default `Monospace`, `Medium` via `theme::mono_medium(size)`).
  - Type scale: `FONT_LABEL = 11.0`, `FONT_BODY = 13.0`, `FONT_HEADING = 15.0`, `FONT_METRIC = 28.0`, `FONT_HERO = 28.0`, `FONT_MONO = 12.0`.
  - Use monospace / tabular alignment for numbers in tables, byte counts, and percentages so columns never jitter.

## 3. Icon Policy (Zero Emojis)
- **NEVER use Unicode emojis** anywhere in UI strings, labels, or buttons.
- Always use `theme::AppIcon` rendered via `theme::paint_icon(...)`, `theme::icon_button(...)`, or `theme::pill_button(...)`. Use icons sparingly (navigation entries and key actions only).
- Note: `egui-phosphor` skips `egui 0.37` (`0.15` requires `^0.38`, `0.14` requires `^0.36`); vector `AppIcon` painting is used until upgrading `egui`.

## 4. Layout & High-DPI Responsiveness
- **Default window**: `1000×680` (minimum `800×520`), resizable left sidebar (`210px` min, `240px` default, `320px` max).
- **Use shared primitives** from `src/theme.rs`: `card()`, `stat_tile()`, `pill_button()`, `segmented_control()`, `section_header()`, `badge()`, `icon_button()`, `toggle_switch()`.
- **High-DPI**: Do not override `pixels_per_point()`; keep crisp 1px strokes and responsive widths across `100% / 125% / 150%+` scaling.

## 5. Idle CPU & Repaint Contract
- **NEVER** add unconditional `ctx.request_repaint()` or `ctx.request_repaint_after(Duration::from_secs(1))` in view code.
- Only repaint on user interaction, active transitions, or explicit `ctx.request_repaint()` from background pollers.

## 6. Rust & Clippy Hygiene
- Always run Cargo commands with **`--release`**:
  - `cargo check --release`
  - `cargo clippy --release --all-targets -- -D warnings`
  - `cargo test --release`
- Keep `src/ui/*` functions small, single-purpose, and free of `#[allow(clippy::too_many_arguments)]`.
- Preserve all existing unit tests and add unit tests for pure formatting/state logic.
