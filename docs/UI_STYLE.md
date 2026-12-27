# UI Style

This page is the contract for the launcher graphical interface. It describes
the stack, design tokens, typography, layout rules, components and verification
expectations. The code is the source of truth; a statement here that does not
match the code is a bug, and a UI change that contradicts this page must update
it in the same pull request.

## Stack

- GUI: `iced` HEAD (`0.15.0-dev`, git pin `82c1e9e`) with `vello-cpu` as
  the only renderer: `wgpu`/`tiny-skia` are not built, no GPU adapter is
  required, and `ICED_BACKEND` defaults to `vello-cpu` at boot (an
  explicitly set value is respected). The idle UI does no GPU work.
  Builds depend on git pins until iced 0.15 ships. Page-level (full-page)
  smooth scrolling is off; bounded scroll areas stay smooth.
- Components and tokens: `shadcn-iced` (0.15-dev fork port; shadcn/ui philosophy: semantic
  tokens, variants, focus rings, Lucide icons, Geist fonts), registered via
  `.shadcn_iced()`.
- Window: default 1120×760; layouts must stay usable at narrow widths without
  clipping controls.
- Themes: dark (default) and light, `zinc` palette, persisted in
  `ui_settings.toml`; switching changes tokens only, never the layout.

## Design tokens

- Colors come exclusively from the active theme's shadcn tokens
  (`background`, `foreground`, `card`, `primary`, `secondary`, `muted`,
  `accent`, `destructive`, `border`, `input`, `ring`). Never hardcode hex
  colors in screens; read them from `ui/theme.rs` helpers.
- Radius: card surfaces 12 px, code blocks 6 px, hairline borders 1 px.
- Spacing scale (actual values in `ui/tokens.rs`):

| Token | Value |
|---|---|
| `PAGE_PADDING` | 16 |
| `GAP_2XS` | 4 |
| `GAP_XS` | 6 |
| `GAP_SM` | 8 |
| `GAP_MD` | 10 |
| `GAP_LG` | 12 |
| `GAP_XL` | 16 |
| `RAIL_W` / `SIDEBAR_W` | 176 / 220 |
| `LABEL_W` | 120 |
| `TOAST_MAX_W` / `TOAST_VISIBLE` / `TOAST_GAP` | 384 / 3 / 12 |
| `TOAST_PADDING` / `TOAST_EDGE_PADDING` | 17 / 24 |
| `SCROLL_GUTTER` | 14 |
| `FLOATING_CARD_W` / `FLOATING_CARD_PADDING` | 320 / 16 |
| `RAIL_RTL_EXTRA_W` / `RTL_ROW_INSET` | 28 / 16 |

- Typography: Geist (sans) for UI text, Geist Mono for code. Sizes in
  `ui/theme.rs`: body 14, muted/secondary 13, code 12, and 11 for compact
  icon-fallback labels. No weight hacks; the bundled fonts carry real weights.
- Focus: every interactive control shows a `ring`-colored focus indication;
  keyboard traversal must reach every control.

## Layout rules

- The root element fills the window and paints the `background` token; no
  unpainted window area is ever visible.
- Each screen has fixed chrome (header, nav/footer) and exactly one flexible
  child: a ScrollArea with `height(Fill)`. The scrollbar appears only when the
  content overflows; navigation and status stay outside the scroll region.
- Avoid nested scroll areas and fixed pixel heights for content regions.
- Icon-only controls always carry a tooltip (`bg-foreground`/
  `text-background`), so captions follow the active theme and actions stay
  readable without repeating label text.

## Components and feedback

- Use the shadcn-iced inventory: Button (variants), Card, Badge, Separator,
  ScrollArea, Input, Checkbox, Progress, Empty, Alert, Tooltip, Skeleton, Kbd,
  Spinner, Toast. Icons come from `lucide` via `Icon::from_name`.
- Status is modelled by `Tone` (`Info`, `Success`, `Warning`, `Error`) in
  `ui/theme.rs`; findings and notices map to badge variants rather than raw
  colors.
- Every completed action shows a stable badge: `done in N ms` / `failed in N
  ms` in the footer line. Async work runs off the UI thread, progress is real
  (bytes or fractions), never a fake percentage.
- The only local widget wrapper is `ui/toast.rs`, needed because the stock toast
  fades text forever under the software renderer's damage tracking. All other composition
  uses the plain helpers in `ui/theme.rs`, `ui/widgets.rs` and
  `ui/telemetry.rs`.

## Architecture

- Every screen is a pure function `fn(&Studio, &Theme) -> Element<'_, Message,
  Theme>`; there is no per-screen state and no `update` inside the UI. All
  mutable state lives in `Studio`, grouped into named domain sub-states in
  `state.rs` (`form`, `vm`, `snapshots`, `suspend`, `preview`, `installer`,
  `engine_install`, `bridge`, `gpu`, `doctor`, `metrics`, `theme`, `update`,
  `engine_update`, `tray`, `autoinstall`, `data_migrate`, `host_integration`,
  `shortcuts`, `apps`, `launch_app`)
  under a small set of
  shell-level fields — screens read the group they render, not loose flags.
  Newer surfaces follow the same rule: the Configure step's storage-folder
  field, network-mode tabs, raw-disk picker, autoinstall toggle/SLA and provision fields render
  from `form`; the dashboard's bridge/TAP traffic line and guest-DNS badges
  (with copyable apply/disable commands) render from the network report;
  the unattended-install panel is a view over `autoinstall` (worker
  registry + checkpoint snapshot), the Settings data-folder card over
  `data_migrate`, and the Settings Host integration card over
  `host_integration` (plan, confirmation, running/report), with cleanup
  running off the UI thread — none of them grows loose `Studio` fields.
  The Apps screen (`ui/screens/apps/mod.rs` + `tiles.rs` + `modals.rs`)
  renders the Stream status card, the shared three-way view control and gate
  cards from `Studio.apps` and the active Stream session, plus the live app
  library (icon tiles, install/uninstall dialogs through
  `screens::apps::overlay_modal`, progress banners and inline errors); the
  Settings App windows (including the package helper) and Power cards live in
  `ui/screens/settings/stream.rs`, the Shortcuts and file types card in
  `ui/screens/settings/shortcuts.rs` (backed by `Studio.shortcuts`, confirm
  overlay `screens::settings::shortcuts_overlay`), and the display-profile
  restart confirmation is `Modal::ViewSwitchRestart`. The
  `--launch-app`/`--install-app` flow keeps its active request, bounded queue,
  dedup memory and tray attention flag in `Studio.launch_app`. `update` maps
  `Message` to state plus a `Task`, which keeps the reducer testable without a
  window.
- Module layout: `ui/mod.rs` (shell, theme wiring, view dispatch),
  `ui/screens/**` (one module per screen; the Apps screen is
  `ui/screens/apps/`, the Settings Stream cards are
  `ui/screens/settings/stream.rs`, the Settings shortcuts card is
  `ui/screens/settings/shortcuts.rs`, and the Settings Host integration card
  is `ui/screens/settings/host_integration.rs`), `ui/widgets.rs`,
  `ui/theme.rs`, `ui/tokens.rs`, `ui/telemetry.rs`, `ui/toast.rs`.

## Verification

- CI gates compile and test the workspace headlessly; `reims-studio --check`
  and `--e2e` validate a portable folder without a display.
- Visual acceptance: every screen renders without unpainted background at
  1120×760 and at the minimum width, in both themes, with AA text contrast and
  no layout shift when switching themes.
- Reviewer-facing evidence for user-visible UI changes: screenshots in both
  themes attached to the pull request.
- Automated offscreen screenshot tests (rendering screens to software-renderer
  pixmaps in tests, with PNG artifacts and golden comparison) are planned;
  until they land, manual screenshot review is required.
