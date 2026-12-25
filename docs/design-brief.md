# Estus UI Redesign — Design Brief

> **Direction:** A calm, dense, instrument-grade Windows desktop SSD monitor inspired by classic system utilities and restrained dark software craft — NOT a generic dark-mode SaaS dashboard. Quiet charcoal surfaces, bone-white typography, 1px hairline rules, and a single desaturated ember/amber accent inspired by Estus (Dark Souls).

---

## 1. Reference Designs

These 10 real desktop utilities, productivity tools, and design systems ground Estus's layout, typography, density, and restraint. **None are copied pixel-for-pixel**; we borrow structural principles that make software feel hand-designed, dense, purposeful, and durable.

| # | Reference | Verified URL | What Makes It Feel Hand-Designed & Non-Generic |
| :--- | :--- | :--- | :--- |
| 1 | **Windows 11 Task Manager (Performance tab)** | [microsoft.com / Task Manager](https://learn.microsoft.com/en-us/windows/) *(see Fluent 2 below for specs)* | Left-rail resource selector with tiny inline sparklines beside each device name, single detail pane on the right, hairline-framed graphs, and calm key/value spec blocks instead of boxy KPI cards. |
| 2 | **HWiNFO (Sensors-Only view)** | [https://www.hwinfo.com/](https://www.hwinfo.com/) | Unapologetic data density: tabular Current / Min / Max / Average columns aligned to the pixel, hierarchical hardware grouping, zero decorative chrome, and instant scannability for engineers. |
| 3 | **System Informer** | [https://systeminformer.com/](https://systeminformer.com/) · [GitHub](https://github.com/winsiderss/systeminformer) | Crisp sortable process tables, restrained semantic row tints, subtle inline bars, tight row heights, and zero visual fluff — built to stay open all day without fatiguing the eye. |
| 4 | **CrystalDiskInfo** | [https://crystalmark.info/](https://crystalmark.info/) | Direct SMART-first honesty: drive selector across the top/rail, unmistakable health status, exact temperature/TBW/power-on figures in fixed-width alignment, and clear semantic colors (good / caution / bad). |
| 5 | **btop** | [https://github.com/aristocratos/btop](https://github.com/aristocratos/btop) | High-craft information packing inside crisp 1px rectangular frames with corner titles, clear visual hierarchy between primary live charts and secondary process lists, and strong keyboard ergonomics. |
| 6 | **iStat Menus (Bjango)** | [https://bjango.com/mac/istatmenus/](https://bjango.com/mac/istatmenus/) | Compact, high-signal micro-visualizations (tiny history bars and sparklines) that communicate trend direction in a few pixels without turning the UI into a glowing control room. |
| 7 | **Stats (`exelban/stats`)** | [https://github.com/exelban/stats](https://github.com/exelban/stats) | Open-source native utility restraint: clean segmented views, honest numeric typography, and lightweight popover/panel layouts that feel like part of the OS. |
| 8 | **Linear** | [https://linear.app/](https://linear.app/) | Strict multi-step neutral surface ladder separated by 1px hairlines instead of drop shadows, one restrained accent color, tight deliberate spacing, and first-class keyboard navigation. |
| 9 | **Things 3 (Cultured Code)** | [https://culturedcode.com/things/](https://culturedcode.com/things/) | Quiet editorial calm: hierarchy comes from typography weight, alignment, and negative space rather than nested borders or heavy cards; controls stay out of the way until needed. |
| 10 | **Fluent 2 & Apple HIG** | [https://fluent2.microsoft.design/](https://fluent2.microsoft.design/) · [https://developer.apple.com/design/human-interface-guidelines/](https://developer.apple.com/design/human-interface-guidelines/) | Industry-standard 4 px spacing grid (Fluent 2: `4/8/12/16/20/24/32`), optical text hierarchy, predictable sidebar-plus-detail split views, and DPI-independent sizing rules. |

**Additional Visual Moodboards (Dribbble tags):**
- [dribbble.com/tags/system-monitor](https://dribbble.com/tags/system-monitor) — used only to contrast real utility restraint against trendy glassmorphic concepts (we explicitly reject blur/glow/neon shots).
- [dribbble.com/tags/hardware-monitor](https://dribbble.com/tags/hardware-monitor) — reference for compact sparkline pairing and monospace numeric alignment.

---

## 2. Design Rules & Constraints

### 2.1 Hard Aesthetic Bans
- **NO gradients** — all fills (bars, buttons, sidebar selection, charts, backgrounds) are strictly flat solid colors.
- **NO glow, neon, or bloom effects** — never use cyan/magenta/electric-blue highlights or radial halos.
- **NO glassmorphism or translucency** — opaque, solid charcoal surfaces only.
- **NO drop shadows** beyond 1px hairline borders (`border_subtle` / `border_strong`).
- **NO emoji anywhere in the UI** — remove all Unicode emojis (including the globe emoji from `"All drives"`, gear, wrench, folder, lightning, floppy disk, warning triangle, checkmark, cross, refresh). Replace sparingly with `egui-phosphor` glyphs or plain text.
- **NO four identical KPI cards** — key metrics on the Dashboard use a clean open horizontal label/value strip with small uppercase labels and large monospace values, separated by whitespace or thin vertical hairlines.
- **NO zebra striping** in tables — use subtle row hover highlight and 1px horizontal rules only.

### 2.2 Color Palette

Color is used **sparingly and always means something**: neutral charcoal + bone-white carries 95% of the screen; amber marks active state / today / life remaining; rust red marks real warnings/errors only; sage green marks confirmed healthy states only.

| Role / Token | Hex | RGB | Usage |
| :--- | :--- | :--- | :--- |
| `bg_sidebar` | `#131417` | `(19, 20, 23)` | Left navigation & drive sidebar (one step darker than base) |
| `bg_base` | `#16171A` | `(22, 23, 26)` | Main app canvas background |
| `bg_surface` | `#1E2023` | `(30, 32, 35)` | Elevated panes, inputs, table headers, subtle row hover, segmented control track |
| `border_subtle` | `#2B2E33` | `(43, 46, 51)` | 1px hairline dividers, table row separators, panel splits, chart gridlines |
| `border_strong` | `#3A3E45` | `(58, 62, 69)` | Focused inputs, active outline, life-bar 1px outer frame, buttons |
| `text_primary` | `#E6E1D6` | `(230, 225, 214)` | Bone-white headings, primary numeric figures, active drive names |
| `text_secondary` | `#9B9890` | `(155, 152, 144)` | Subtitles, drive models, table secondary columns, descriptions |
| `text_muted` *(recommended AA)* | `#8A8780` | `(138, 135, 128)` | Uppercase 11px labels, table headers, axis ticks (**AA-compliant floor**) |
| `text_tertiary` *(non-essential)* | `#7E7B74` | `(126, 123, 116)` | Disabled text, decorative tick labels, inactive captions only *(see §5.3)* |
| `accent` | `#C9822B` | `(201, 130, 43)` | **Single accent:** desaturated ember/amber — active indicator, life bar fill, today's bar |
| `accent_hover` | `#D89238` | `(216, 146, 56)` | Hover state for primary amber controls and interactive highlights |
| `accent_muted` | `#2E2214` | `(46, 34, 20)` | Subtle dark amber tint for selected sidebar row fill or active segmented pill |
| `danger_fill` | `#B84A3E` | `(184, 74, 62)` | Rust red **graphical only**: critical wear bar, error banner left rule, dashed alert line |
| `danger_text` | `#D46659` | `(212, 102, 89)` | Rust red **text variant**: error messages, threshold-exceeded figures (AA-compliant) |
| `healthy_fill` | `#5E8B63` | `(94, 139, 99)` | Sage green **graphical only**: healthy status dot / OK bar indicator |
| `healthy_text` | `#7BA880` | `(123, 168, 128)` | Sage green **text variant**: `"Healthy"`, `"Enabled"`, `"OK"` text (AA-compliant) |

### 2.3 Spacing Grid (4 px Base)
Only use values from the 4 px grid (matching Fluent 2's rhythm):

| Token | Value | Typical Use |
| :--- | :--- | :--- |
| `SPACE_4` | `4 px` | Icon-to-label gap, label-to-value tight stack, sparkline bar gap |
| `SPACE_8` | `8 px` | Compact control gaps, table cell vertical padding, inline badge padding |
| `SPACE_12` | `12 px` | Sidebar row horizontal padding, button padding, compact group gaps |
| `SPACE_16` | `16 px` | Standard pane inner padding, row-to-row gaps, section dividers |
| `SPACE_20` | `20 px` | Major block separation inside detail panes (e.g., metrics strip → chart) |
| `SPACE_24` | `24 px` | Outer content padding on Dashboard / Settings / Diagnostics |
| `SPACE_32` | `32 px` | Top-level vertical separation between major screen sections |

### 2.4 Corner Radius
Restrained, architectural geometry — **`2` to `4` px max**:
- **`2 px`**: Inputs, progress/life bars, inline share bars, chart bars, status badges, tick indicators.
- **`4 px`**: Buttons, containers, sidebar rows, segmented control wrapper, tooltip frames.
- **No pills (`999 px`)** except tiny 6×6 status dots if circular (or use 2 px square status ticks for an even sharper instrument look).

### 2.5 Type Scale (`11 / 13 / 15 / 28 px`)
Strict four-step type ramp:

| Step | Size | Weight | Family | Tracking / Case | Usage |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `Label` | `11 px` | Medium / Semibold | UI Sans | Uppercase, slight tracking (`+0.04em`) | Section kickers, metric labels, table headers, axis labels, badges |
| `Body` | `13 px` | Regular (Medium for active) | UI Sans (or Mono for paths/nums) | Normal | Drive names, table rows, settings descriptions, buttons, diagnostic labels |
| `Heading` | `15 px` | Semibold | UI Sans | Tight (`-0.01em`) | Pane section headers (`30-Day Writes`, `Top Writing Processes`, `Autostart`) |
| `Figure / Title` | `28 px` | Medium / Semibold | Monospace (figures) / UI Sans (title) | Tabular, tight | Hero drive name/title and key numeric figures (`96%`, `18.4 TB`, `42.1 GB`, `~7.2 yr`) |

### 2.6 Fonts & Binary Size Budget
- **License:** SIL Open Font License 1.1 (**OFL-1.1**), safe for commercial and open-source embedding.
- **Recommended pair (choose one sans + one mono):**
  - **UI Sans:** [Inter](https://github.com/rsms/inter) (Regular `400` + Medium `500` or Semibold `600`) **or** [IBM Plex Sans](https://github.com/IBM/plex) (Regular `400` + Medium `500`).
  - **Monospace (numbers, paths, raw SMART output, timestamps):** [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) (Regular `400` + Medium `500`) **or** [IBM Plex Mono](https://github.com/IBM/plex) (Regular `400` + Medium `500`).
- **Embedding strategy:** Use `include_bytes!` directly into `egui::FontDefinitions` so rendering is identical on every Windows machine without relying on OS font availability.
- **Size budget:** Embed **only 2 weights per family** (Regular + Medium/Semibold, static TTFs — no Italics, no Variable bloat, no full weight suite) so total exe growth stays **under ~1.5 MB**.

### 2.7 Icons
- **Crate:** [`egui-phosphor`](https://crates.io/crates/egui-phosphor) (MIT/Phosphor icons packed as a font with compile-time subsetting support to keep binary size tiny).
- **Variant:** Regular weight only (matches 1px hairline aesthetic).
- **Usage rule:** **Used sparingly** — only where an icon speeds scanning:
  - Sidebar navigation entries (`All drives`, individual drive row glyph if needed, `Diagnostics`, `Settings`).
  - Action buttons (`Refresh`, `Browse`, `Open folder`, `Export CSV`, `Repair`).
  - Never decorate every label, metric, or table header with an icon.

---

## 3. Layout & Wireframes (Default `1000×680` Window)

Default window: **`1000×680`** (minimum `800×520`).  
Persistent left sidebar: **resizable** (`210 px` min, `240 px` default, `320 px` max) separated from the right canvas by a single `1px` `border_subtle` hairline.

### 3.1 Screen 1 — Main Dashboard / Drive Detail Pane

Design highlights:
- **Left sidebar (`#131417`)**:
  - `"All drives"` at the top (no globe emoji — optional minimal Phosphor `HardDrives` icon).
  - Scrollable drive list: each row shows **nickname** (primary bone-white), **model** (muted 11px), small **wear figure** (right-aligned mono, e.g. `4%`), and a tiny **inline sparkline** of recent daily writes (flat muted bars, last bar amber).
  - `Settings` and `Diagnostics` pinned cleanly to the bottom above a 1px divider.
- **Right detail pane (`#16171A`)**:
  - **Drive Header**: 28px drive title (nickname or model), quiet mono subtitle (model, device path, serial, temperature if present), and compact `Refresh` action button right-aligned.
  - **Dark Souls-style "Life Remaining" Bar**: Thin (`10–12 px` tall) horizontal segmented bar with a crisp `1px` `border_strong` outline, **10 vertical tick marks** dividing it at every 10% (`0%…100%`), and a **flat amber (`#C9822B`) fill** representing *remaining* endurance (turns rust `#B84A3E` only when critical/threshold breached). Right-aligned mono readout (`96% life remaining · 4% used`).
  - **Plain Label/Value Metrics Row** (NOT four identical cards): Open horizontal strip of key figures with small 11px uppercase labels and large 28px monospace values separated by whitespace and optional 1px vertical hairlines.
  - **Flat 30-Day Bar Chart**: Amber bar for *today* (`#C9822B`), muted grey bars for earlier days (`#4B4E54` or `#3A3E45`), subtle 1px dashed horizontal alert threshold line (`#B84A3E`), minimal horizontal gridlines (`#2B2E33`), axis ticks in 11px mono.
  - **Dense Sortable Process Table**: Segmented `Today | 7d | 30d` control on the right of the header. Columns: `PROCESS`, `WRITES`, `SHARE` (inline flat 2px-radius share bar + percentage), `RATE / PEAK`. No zebra striping — 1px bottom hairline per row and subtle `#1E2023` hover highlight.

```text
+------------------------------------------------------------------------------------------------------+
| ESTUS                      | OS Drive                                              [  Refresh  ]     |
|                            | Samsung SSD 980 PRO 1TB · \\.\PhysicalDrive0 · 38 C                     |
| [H] All drives        12%  |                                                                         |
|     +----------------  ||  | LIFE REMAINING                                            96% (4% used) |
|                            | +-------+-------+-------+-------+-------+-------+-------+-------+-----+ |
| DRIVES                     | |#######|#######|#######|#######|#######|#######|#######|#######|###  | |
| > OS Drive             4%  | +-------+-------+-------+-------+-------+-------+-------+-------+-----+ |
|   980 PRO 1TB   ..|.|.|#   | 0      10      20      30      40      50      60      70      80    100|
|                            |                                                                         |
|   Games NVMe           1%  | TOTAL WRITES      | WRITES TODAY      | AVG / DAY (30D) | EST. LIFESPAN |
|   WD Black SN850  ...|.#   | 18.4 TB           | 42.1 GB           | 31.8 GB         | ~7.2 yr       |
|                            | ----------------------------------------------------------------------- |
|   Scratch SSD          7%  | 30-DAY HOST WRITES                                     [Today: 42.1 GB] |
|   Crucial MX500   ..||.|#  | 100 GB - - - - - - - - - - - - - - - - - - - - - - - - - alert limit -- |
|                            |  75 GB |                 |                                              |
|                            |  50 GB |     |     |   | |       |             |   |     |     |   #    |
|                            |  25 GB | | | | | | | | | | | | | | | | | | | | | | | | | | | | | | #    |
|                            |   0 GB +-----------------------------------------------------------+    |
|                            |        -29d                -20d                -10d              Today  |
|                            | ----------------------------------------------------------------------- |
|                            | TOP WRITING PROCESSES                              [ Today | 7d | 30d ] |
|                            | PROCESS                  v WRITES      SHARE                    RATE    |
|                            | ----------------------------------------------------------------------- |
|                            | chrome.exe                 11.4 GB     [######        ]  27.1%  4.2M  |
|                            | ----------------------------------------------------------------------- |
|                            | Code.exe                    8.2 GB     [####          ]  19.5%  2.9M  |
|                            | ----------------------------------------------------------------------- |
|                            | steam.exe                   6.1 GB     [###           ]  14.5%  1.8M  |
|                            | ----------------------------------------------------------------------- |
|                            | System                      4.8 GB     [##            ]  11.4%  1.1M  |
|                            | ----------------------------------------------------------------------- |
|                            | rust-analyzer.exe           3.9 GB     [##            ]   9.3%  0.9M  |
| -------------------------- | ----------------------------------------------------------------------- |
| [:] Diagnostics            | ----------------------------------------------------------------------- |
| [*] Settings               | ----------------------------------------------------------------------- |
+------------------------------------------------------------------------------------------------------+
  ^ 240 px resizable (min 210, max 320)          ^ ~760 px flexible detail canvas (at 1000x680)
```

> **Note on `"All drives"` view:** Reuses the exact same layout structure — aggregated life remaining / total writes strip, combined 30-day bar chart, and system-wide process table.

---

### 3.2 Screen 2 — Diagnostics

Accessible from the bottom of the left sidebar. Focuses on troubleshooting `smartctl`, raw output inspection, log file access, and inspecting/exporting raw 24-hour intervals.

```text
+------------------------------------------------------------------------------------------------------+
| ESTUS                      | Diagnostics                                                             |
|                            | smartctl resolution, raw telemetry output, logs & 24h interval export   |
| [H] All drives        12%  |                                                                         |
|     +----------------  ||  | SMARTCTL BINARY                                                         |
|                            | Resolved path   C:\Program Files\smartmontools\bin\smartctl.exe         |
| DRIVES                     | Version         smartctl 7.4 (build 2023-08-01)                         |
|   OS Drive             4%  | Status          OK (last poll 2m ago)                                   |
|   980 PRO 1TB   ..|.|.|#   |                                     [  Browse...  ]  [  Re-detect  ]    |
|                            | ----------------------------------------------------------------------- |
|   Games NVMe           1%  | LAST ERROR                                                              |
|   WD Black SN850  ...|.#   | None                                                                    |
|                            | ----------------------------------------------------------------------- |
|   Scratch SSD          7%  | LOG FILE                                                                |
|   Crucial MX500   ..||.|#  | Location        C:\Users\name\AppData\Roaming\Estus\logs\estus.log      |
|                            |                                                  [  Open log folder  ]  |
|                            | ----------------------------------------------------------------------- |
|                            | RAW SMARTCTL OUTPUT (OS Drive)                           [  Copy raw  ] |
|                            | +---------------------------------------------------------------------+ |
|                            | | {                                                                   | |
|                            | |   "json_format_version": [1, 0],                                    | |
|                            | |   "model_name": "Samsung SSD 980 PRO 1TB",                          | |
|                            | |   "nvme_smart_health_information_log": {                            | |
|                            | |     "percentage_used": 4, "temperature": 38, ...                    | |
|                            | |   }                                                                 | |
|                            | | }                                                                   | |
|                            | +---------------------------------------------------------------------+ |
|                            | ----------------------------------------------------------------------- |
|                            | 24H INTERVALS (LAST 24 HOURS)                         [  Export CSV  ]  |
|                            | TIMESTAMP             DRIVE             DELTA WRITES   STATUS           |
|                            | ----------------------------------------------------------------------- |
|                            | 2026-12-25 18:55      PhysicalDrive0    1.42 GB        active           |
|                            | 2026-12-25 18:50      PhysicalDrive0    0.88 GB        active           |
| -------------------------- | 2026-12-25 18:45      PhysicalDrive0    0.00 GB        idle             |
| [:] Diagnostics  (active)  | ----------------------------------------------------------------------- |
| [*] Settings               | ----------------------------------------------------------------------- |
+------------------------------------------------------------------------------------------------------+
```

---

### 3.3 Screen 3 — Settings

Accessible from the bottom of the left sidebar. Clean single-column key/value form with generous row spacing (`16 px`) and aligned controls. No heavy card wrapping.

```text
+------------------------------------------------------------------------------------------------------+
| ESTUS                      | Settings                                                                |
|                            | Alert thresholds, drive labels & Windows autostart configuration        |
| [H] All drives        12%  |                                                                         |
|     +----------------  ||  | ALERTS                                                                  |
|                            | Daily write threshold        [ 100  ] GB / day                          |
| DRIVES                     |   Draws dashed alert line on the 30-day chart and triggers toast alert. |
|   OS Drive             4%  |                                                                         |
|   980 PRO 1TB   ..|.|.|#   | ----------------------------------------------------------------------- |
|                            | DRIVES                                                                  |
|   Games NVMe           1%  | DEVICE             MODEL                  NICKNAME           ENABLED    |
|   WD Black SN850  ...|.#   | ----------------------------------------------------------------------- |
|                            | PhysicalDrive0     Samsung 980 PRO 1TB    [ OS Drive     ]   [x] On     |
|   Scratch SSD          7%  | PhysicalDrive1     WD Black SN850         [ Games NVMe   ]   [x] On     |
|   Crucial MX500   ..||.|#  | PhysicalDrive2     Crucial MX500          [ Scratch SSD  ]   [ ] Off    |
|                            |                                                                         |
|                            | ----------------------------------------------------------------------- |
|                            | STARTUP                                                                 |
|                            | Start with Windows           [x] Enabled   (via autostart::is_enabled)  |
|                            |   Launches Estus minimized to the system tray on user logon.            |
|                            |                                                                         |
|                            | ----------------------------------------------------------------------- |
|                            | AUTOSTART DIAGNOSTICS                                                   |
|                            | Task / Entry exists          Yes                                        |
|                            | Stored exe path              C:\Program Files\Estus\estus.exe          |
|                            | Last run time                2026-12-25 09:12:04                        |
|                            | Last run result              0 (Success)                                |
|                            | Self-heal error              None                                       |
|                            |                                                                         |
|                            |                                                 [  Repair autostart  ]  |
|                            |                                                                         |
| -------------------------- |                                                                         |
| [:] Diagnostics            |                                                                         |
| [*] Settings     (active)  |                                                                         |
+------------------------------------------------------------------------------------------------------+
```

---

## 4. Interaction, Keyboard & State Design

### 4.1 Keyboard Navigation
- **Sidebar drive switching:**
  - `ArrowDown` / `ArrowUp` cycles cleanly through `All drives` and every enabled drive in the sidebar (wrapping optional; clamping preferred to avoid disorientation).
  - Switching drives immediately updates the detail pane without requiring an extra `Enter` press.
  - Only respond to `ArrowUp` / `ArrowDown` when no text input (e.g., Settings nickname field or threshold input) currently has keyboard focus.
- **General focus & controls:**
  - Visible `1px` `border_strong` or `#C9822B` focus outline on keyboard-focused buttons, inputs, and segmented controls.
  - `Tab` / `Shift+Tab` traverses logical reading order: sidebar → header actions → segmented timeframe control → sortable table headers → form controls.
  - `Enter` / `Space` activates the focused button or toggles checkboxes/switches.

### 4.2 High-DPI Rendering (100% / 125% / 150%+)
- Respect `egui::Context::pixels_per_point()` everywhere — **never** round layout heights/widths to physical integers in a way that causes asymmetric 1px gaps.
- Stroke hairline borders (`1.0` logical px) consistently with `egui::Stroke::new(1.0, color)` or snap custom `Painter` rect edges to the pixel grid (`round_to_pixel`) for razor-sharp life-bar ticks, chart bars, and table dividers at `1.25` and `1.5` DPI.
- `egui-phosphor` glyphs and embedded TTF fonts rasterize cleanly at `125%` and `150%` DPI without blurry bitmap scaling.
- Default `1000×680` logical window fits comfortably on a `1920×1080` monitor at `125%` (`1536×864` logical) and `150%` (`1280×720` logical) without clipping.

### 4.3 Idle CPU Contract
- Do **not** schedule unconditional `request_repaint_after(1s)` in view code.
- Only repaint on user interaction, active transitions, or explicit `ctx.request_repaint()` calls from background pollers when new SMART or process data arrives.

---

## 5. WCAG AA Contrast Verification

All contrast ratios below are **computed mathematically** using the WCAG 2.1 relative luminance formula:

$$
CR = \frac{L_1 + 0.05}{L_2 + 0.05}
$$

Target: **≥ 4.5:1** for normal text (`11–15 px`), **≥ 3.0:1** for large text (`≥ 24 px` / `18.66 px` bold) and meaningful non-text graphical UI elements (bars, status ticks).

| Foreground | Hex | Background | Hex | Ratio | WCAG Status | Rule / Usage |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| Bone-white primary | `#E6E1D6` | Sidebar | `#131417` | **14.13:1** | PASS AAA | Primary sidebar text |
| Bone-white primary | `#E6E1D6` | App base | `#16171A` | **13.75:1** | PASS AAA | Headings, hero metrics, values |
| Bone-white primary | `#E6E1D6` | Surface | `#1E2023` | **12.52:1** | PASS AAA | Inputs, hover rows, headers |
| Bone-white primary | `#E6E1D6` | Amber muted tint | `#2E2214` | **11.89:1** | PASS AAA | Selected sidebar/pill label |
| Muted grey secondary | `#9B9890` | Sidebar | `#131417` | **6.39:1** | PASS AA | Drive models in sidebar |
| Muted grey secondary | `#9B9890` | App base | `#16171A` | **6.22:1** | PASS AA | Subtitles, secondary cells |
| Muted grey secondary | `#9B9890` | Surface | `#1E2023` | **5.67:1** | PASS AA | Secondary text inside surface |
| Muted grey secondary | `#9B9890` | Amber muted tint | `#2E2214` | **5.38:1** | PASS AA | Secondary text on selected row |
| **AA tertiary label** | `#8A8780` | App base | `#16171A` | **5.00:1** | **PASS AA** | **Recommended for 11px labels/headers** |
| **AA tertiary label** | `#8A8780` | Surface | `#1E2023` | **4.55:1** | **PASS AA** | **Recommended for surface table headers** |
| Tertiary muted *(spec)* | `#7E7B74` | Sidebar | `#131417` | **4.36:1** | AA Large/UI only | Fails 4.5:1 normal text — decorative/disabled only |
| Tertiary muted *(spec)* | `#7E7B74` | App base | `#16171A` | **4.24:1** | AA Large/UI only | Fails 4.5:1 normal text — decorative/disabled only |
| Tertiary muted *(spec)* | `#7E7B74` | Surface | `#1E2023` | **3.87:1** | AA Large/UI only | Fails 4.5:1 normal text — decorative/disabled only |
| Ember amber accent | `#C9822B` | Sidebar | `#131417` | **5.89:1** | PASS AA | Active indicator, icon, text |
| Ember amber accent | `#C9822B` | App base | `#16171A` | **5.73:1** | PASS AA | Accent text, chart today bar |
| Ember amber accent | `#C9822B` | Surface | `#1E2023` | **5.22:1** | PASS AA | Accent text on surface |
| Ember amber accent | `#C9822B` | Amber muted tint | `#2E2214` | **4.95:1** | PASS AA | Active text on selected row |
| Ember amber hover | `#D89238` | App base | `#16171A` | **6.90:1** | PASS AA | Hovered accent link/button |
| Ember amber hover | `#D89238` | Surface | `#1E2023` | **6.29:1** | PASS AA | Hovered accent on surface |
| Dark text on amber | `#16171A` | Ember amber fill | `#C9822B` | **5.73:1** | PASS AA | Solid primary button label |
| Dark text on amber | `#16171A` | Ember hover fill | `#D89238` | **6.90:1** | PASS AA | Solid primary button hover |
| Rust red *(fill)* | `#B84A3E` | App base | `#16171A` | **3.49:1** | AA UI/Graphics | **Bars, borders, alert line ONLY** |
| Rust red *(text)* | `#D46659` | Sidebar | `#131417` | **5.13:1** | PASS AA | Error/warning text in sidebar |
| Rust red *(text)* | `#D46659` | App base | `#16171A` | **4.99:1** | PASS AA | Error/warning text on canvas |
| Rust red *(text)* | `#D46659` | Surface | `#1E2023` | **4.54:1** | PASS AA | Error/warning text on surface |
| Sage green *(fill)* | `#5E8B63` | App base | `#16171A` | **4.57:1** | PASS AA | Healthy status dot/bar |
| Sage green *(text)* | `#7BA880` | Sidebar | `#131417` | **6.80:1** | PASS AA | Healthy text in sidebar |
| Sage green *(text)* | `#7BA880` | App base | `#16171A` | **6.62:1** | PASS AA | Healthy text on canvas |
| Sage green *(text)* | `#7BA880` | Surface | `#1E2023` | **6.03:1** | PASS AA | Healthy text on surface |

> **Key Accessibility Decision:** The raw `#7E7B74` tertiary muted token falls just short of WCAG AA (`3.87–4.36:1`). Implementation (`src/theme.rs`) should expose `#8A8780` as the `text_label` / `text_muted` token for any readable `11px` label or table header (`4.55:1` on `#1E2023`, `5.00:1` on `#16171A`), keeping `#7E7B74` strictly for disabled controls and non-essential decorative ticks.

---

## 6. Component Ownership Map (Tasks 5–10)

| Task | Primary Files Owned | Scope / Deliverables |
| :--- | :--- | :--- |
| **Task 5 — Theme, Fonts & Shared Primitives** | `src/theme.rs`, `assets/fonts/*`, `Cargo.toml` (if adding `egui-phosphor`) | Charcoal + bone-white + desaturated amber palette, 4 px spacing tokens, `2/4 px` radii, `11/13/15/28 px` type scale, embedded OFL fonts (`include_bytes!`, < ~1.5 MB growth), `egui-phosphor` setup, reusable primitives (flat buttons, segmented control, 1px bordered inputs, life bar, sparkline, hairline divider). |
| **Task 6 — Sidebar & Keyboard Navigation** | `src/ui/sidebar.rs` | Resizable `#131417` left rail, `"All drives"` (no emoji), drive rows with nickname + model + mono wear figure + tiny daily-writes sparkline, pinned `Diagnostics` & `Settings` footer, `ArrowUp`/`ArrowDown` drive selection when no input is focused. |
| **Task 7 — Main Dashboard & Life Bar** | `src/ui/dashboard.rs` | Drive header with `Refresh`, Dark Souls-style thin segmented `"life remaining"` bar (1px outline, 10% ticks, flat amber fill), open label/value key metrics strip (not 4 identical cards), flat 30-day host writes bar chart (amber today bar, muted grey earlier days, dashed alert line, minimal gridlines). |
| **Task 8 — Dense Process Table** | `src/ui/processes.rs` | Sortable top writing processes table with `Today | 7d | 30d` segmented control, inline flat share bars, tabular monospace numerals, no zebra striping, subtle `#1E2023` row hover and 1px horizontal hairlines. |
| **Task 9 — Diagnostics & Settings Screens** | `src/ui/diagnostics.rs`, `src/ui/settings.rs` | Diagnostics: smartctl path/version, last error, raw JSON output, Browse/Re-detect, log file location + Open log folder, 24h intervals table + Export CSV. Settings: alert threshold, per-drive nicknames & enable/disable, `Start with Windows` toggle bound to `autostart::is_enabled()`, autostart diagnostics (exists, stored exe path, last run time, last run result, self-heal error) + `Repair autostart` button. |
| **Task 10 — Integration, Window Defaults & Verification** | `src/ui/mod.rs`, `src/main.rs` | Wire new views & default window size (`1000×680`), verify zero emojis & zero raw inline colors across views, verify idle CPU repaint contract, test at `125%` / `150%` DPI, run `cargo clippy --release --all-targets -- -D warnings` and `cargo test --release`. |
