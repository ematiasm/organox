# Design system — organox

Captured from `frontend/src/app.css` (the project's CSS token source),
`frontend/src/routes/+layout.svelte`, `frontend/src/lib/components/app-shell.svelte`,
and shadcn-svelte components under `frontend/src/lib/components/ui/`.
No values are invented: every token below exists verbatim in those files.

Stack: **Tailwind v4** via `@tailwindcss/vite`, shadcn-svelte **vega** preset
with **olive** base color. Both themes use the **yerba mate fresca** identity
palette (hue 124°): light primary is step 600 `oklch(0.550 0.110 124)`
(`#647c2c`), dark primary is step 400 `oklch(0.740 0.105 124)` (`#9db66a`), and
neutrals in both are tinted with the same hue.
Raw tokens live in `:root` (light) and `.dark`;
`@theme inline` exposes them as utilities (`bg-card`, `text-muted-foreground`,
`rounded-lg`, `text-warn`, etc.). **Inter Variable** is self-hosted via
`@fontsource-variable/inter` in `frontend/src/routes/+layout.svelte`.

Project convention: use shadcn semantic tokens and do **not** invent custom
variables. The only project-specific color token is `--warn`.

## Color

| Token | Light | Dark | Usage | Source |
|---|---|---|---|---|
| `--background` | `oklch(0.987 0.014 124)` | `oklch(0.165 0.014 124)` | App background (`bg-background`) | `frontend/src/app.css` |
| `--foreground` | `oklch(0.245 0.022 124)` | `oklch(0.965 0.014 124)` | Primary text (`text-foreground`) | `frontend/src/app.css` |
| `--card` | `oklch(0.997 0.006 124)` | `oklch(0.225 0.020 124)` | Cards, tables, drawers, elevated panels (`bg-card`) | `frontend/src/app.css` |
| `--card-foreground` | `oklch(0.245 0.022 124)` | `oklch(0.965 0.014 124)` | Text on cards (`text-card-foreground`) | `frontend/src/app.css` |
| `--popover` | `oklch(0.997 0.006 124)` | `oklch(0.225 0.020 124)` | Menus, dialogs, sheets (`bg-popover`) | `frontend/src/app.css` |
| `--popover-foreground` | `oklch(0.245 0.022 124)` | `oklch(0.965 0.014 124)` | Text on popovers and sheets (`text-popover-foreground`) | `frontend/src/app.css` |
| `--primary` | `oklch(0.550 0.110 124)` | `oklch(0.740 0.105 124)` | Primary actions, active accents (`bg-primary`) | `frontend/src/app.css` |
| `--primary-foreground` | `oklch(0.997 0.004 124)` | `oklch(0.200 0.030 124)` | Text on primary surfaces (`text-primary-foreground`) | `frontend/src/app.css` |
| `--secondary` | `oklch(0.945 0.028 124)` | `oklch(0.285 0.024 124)` | Secondary buttons and badges (`bg-secondary`) | `frontend/src/app.css` |
| `--secondary-foreground` | `oklch(0.245 0.022 124)` | `oklch(0.965 0.014 124)` | Text on secondary surfaces (`text-secondary-foreground`) | `frontend/src/app.css` |
| `--muted` | `oklch(0.955 0.018 124)` | `oklch(0.270 0.020 124)` | Soft backgrounds, tab tracks, subtle fills (`bg-muted`) | `frontend/src/app.css` |
| `--muted-foreground` | `oklch(0.490 0.033 124)` | `oklch(0.760 0.032 124)` | Secondary text, labels, metadata, SKUs (`text-muted-foreground`) | `frontend/src/app.css` |
| `--accent` | `oklch(0.945 0.024 124)` | `oklch(0.290 0.028 124)` | Hover and active focus fill (`bg-accent`) | `frontend/src/app.css` |
| `--accent-foreground` | `oklch(0.245 0.022 124)` | `oklch(0.965 0.014 124)` | Text on accent fill (`text-accent-foreground`) | `frontend/src/app.css` |
| `--destructive` | `oklch(0.577 0.245 27.325)` | `oklch(0.680 0.135 28)` | Errors, over-limit warnings, destructive actions (`text-destructive`) | `frontend/src/app.css` |
| `--border` | `oklch(0.905 0.022 124)` | `oklch(0.950 0.030 124 / 12%)` | 1px structural borders (`border-border`) | `frontend/src/app.css` |
| `--input` | `oklch(0.905 0.022 124)` | `oklch(0.950 0.030 124 / 18%)` | Input borders and dark input fill (`border-input`, `dark:bg-input/30`) | `frontend/src/app.css` |
| `--ring` | `oklch(0.550 0.110 124)` | `oklch(0.740 0.105 124)` | Keyboard focus ring (`ring-ring`) | `frontend/src/app.css` |
| `--warn` | `oklch(0.68 0.15 70)` | `oklch(0.750 0.105 76)` | Project-specific warning token (`text-warn`) | `frontend/src/app.css` |
| `--brand` | `oklch(0.53 0.065 132)` | `oklch(0.63 0.07 132)` | Brand olive for the logo mark (the olive X in `LogoMark`); lightened on dark (`text-brand`, `bg-brand`) | `frontend/src/app.css` |
| `--sidebar` | `oklch(0.972 0.018 124)` | `oklch(0.195 0.018 124)` | Navigation rail surface (`bg-sidebar`) | `frontend/src/app.css` |
| `--sidebar-foreground` | `oklch(0.245 0.022 124)` | `oklch(0.965 0.014 124)` | Navigation rail text (`text-sidebar-foreground`) | `frontend/src/app.css` |
| `--sidebar-primary` | `oklch(0.550 0.110 124)` | `oklch(0.740 0.105 124)` | Sidebar primary accent (`bg-sidebar-primary`) | `frontend/src/app.css` |
| `--sidebar-primary-foreground` | `oklch(0.997 0.004 124)` | `oklch(0.200 0.030 124)` | Text on sidebar primary (`text-sidebar-primary-foreground`) | `frontend/src/app.css` |
| `--sidebar-accent` | `oklch(0.945 0.020 124)` | `oklch(0.285 0.024 124)` | Sidebar hover fill (`bg-sidebar-accent`) | `frontend/src/app.css` |
| `--sidebar-accent-foreground` | `oklch(0.245 0.022 124)` | `oklch(0.965 0.014 124)` | Sidebar hover text (`text-sidebar-accent-foreground`) | `frontend/src/app.css` |
| `--sidebar-border` | `oklch(0.905 0.022 124)` | `oklch(0.950 0.030 124 / 12%)` | Sidebar divider (`border-sidebar-border`) | `frontend/src/app.css` |
| `--sidebar-ring` | `oklch(0.550 0.110 124)` | `oklch(0.740 0.105 124)` | Sidebar focus ring (`ring-sidebar-ring`) | `frontend/src/app.css` |
| `--chart-1` | `oklch(0.87 0 0)` | `oklch(0.87 0 0)` | Grayscale chart series 1 | `frontend/src/app.css` |
| `--chart-2` | `oklch(0.556 0 0)` | `oklch(0.556 0 0)` | Grayscale chart series 2 | `frontend/src/app.css` |
| `--chart-3` | `oklch(0.439 0 0)` | `oklch(0.439 0 0)` | Grayscale chart series 3 | `frontend/src/app.css` |
| `--chart-4` | `oklch(0.371 0 0)` | `oklch(0.371 0 0)` | Grayscale chart series 4 | `frontend/src/app.css` |
| `--chart-5` | `oklch(0.269 0 0)` | `oklch(0.269 0 0)` | Grayscale chart series 5 | `frontend/src/app.css` |

### Verified contrast notes (WCAG AA)

- `--foreground` on `--background`: **15.6:1** (light) / **17.4:1** (dark).
- `--primary-foreground` on `--primary`: **4.67:1** (light) / **8.0:1** (dark).
- `--primary` on `--background`: **4.55:1** (light) / **8.6:1** (dark) — AA for brand-green text and icons.
- `--destructive` on `--background`: **4.72:1** (light) / **6.3:1** (dark).
- `--muted-foreground` on `--card`: **6.15:1** (light) / **8.0:1** (dark); on `--background` **5.99:1** (light) / **9.0:1** (dark).
- `--warn` in light mode (`oklch(0.68 0.15 70)`) yields **2.87:1** on `--background`: use it for borders, dots, or soft fills in light mode rather than standalone small text; in dark mode (`oklch(0.75 0.105 76)`) it reaches **8.6:1** on `--background` and **7.6:1** on `--card`.

## Typography

| Token / Property | Value | Usage | Source |
|---|---|---|---|
| `--font-sans` | `'Inter Variable', ui-sans-serif, system-ui, sans-serif` | Default UI font (`font-sans`) | `frontend/src/app.css`, `frontend/src/routes/+layout.svelte` |
| `body` size & leading | `15px / 1.5` | Base document body | `frontend/src/app.css` |
| Page `h1` | `text-xl font-semibold tracking-tight` | Screen title (`1.25rem`) | `frontend/src/routes/(app)/operations/purchases/+page.svelte` |
| Section `h2` | `text-base font-semibold` | Major workspace sections (`1rem`) | `frontend/src/routes/(app)/operations/purchases/+page.svelte` |
| Subsection `h3` | `text-sm font-semibold` | Payment/detail subsections (`0.875rem`) | `frontend/src/routes/(app)/operations/purchases/+page.svelte` |
| Numeric alignment | `tabular-nums` | Money, quantities, counts, totals | `frontend/src/routes/(app)/operations/purchases/+page.svelte` |
| Monospace | `font-mono text-xs` | Short purchase IDs, SKUs, shortcuts | `frontend/src/routes/(app)/operations/purchases/+page.svelte` |

## Spacing

No custom spacing tokens are defined in `frontend/src/app.css`; screens use Tailwind v4's default `0.25rem` scale (`gap-1.5`, `gap-2`, `gap-3`, `gap-4`, `p-3`, `p-4`, `p-6`, `px-4`, `py-3`). `Card` uses `--card-spacing: --spacing(6)` (`1.5rem`) by default and `--spacing(4)` (`1rem`) on `size="sm"` (`frontend/src/lib/components/ui/card/card.svelte`).

## Radius

| Token | Value | Usage | Source |
|---|---|---|---|
| `--radius` | `0.625rem` | Base radius (`10px`) | `frontend/src/app.css` |
| `--radius-sm` | `calc(var(--radius) - 4px)` | Menu items (`6px`) | `frontend/src/app.css` |
| `--radius-md` | `calc(var(--radius) - 2px)` | Buttons, inputs, alerts, inner containers (`8px`) | `frontend/src/app.css` |
| `--radius-lg` | `var(--radius)` | Tables, sections, sheets, tab lists (`10px`) | `frontend/src/app.css` |
| `--radius-xl` | `calc(var(--radius) + 4px)` | Cards and dialogs (`14px`) | `frontend/src/app.css` |

## Shadows and elevation

- Surfaces rely primarily on **1px `--border` + surface contrast** (`--card` vs `--background`, `bg-muted/20` for subtle sub-panels).
- `Button` (`outline`), `Input`, and `Card` add subtle `shadow-xs` (`Card` also uses `ring-1 ring-foreground/10`).
- `DropdownMenu` uses `shadow-md ring-1 ring-foreground/10`; `Sheet` uses `bg-popover shadow-lg` inset `0.5rem` from the viewport edge with `rounded-lg`.

## Component rules

| Component | Rules | Source |
|---|---|---|
| `Button` | Variants: `default` (`bg-primary text-primary-foreground`), `outline` (`border-border bg-background dark:bg-input/30 dark:border-input shadow-xs`), `secondary`, `ghost`, `destructive` (`bg-destructive/10 dark:bg-destructive/20 text-destructive`), `link`. Sizes: `xs` (`h-6`), `sm` (`h-8`), `default` (`h-9`), `lg` (`h-10`), `icon` (`size-9`). Focus: `focus-visible:ring-3 ring-ring/50`. | `frontend/src/lib/components/ui/button/button.svelte` |
| `Badge` | `h-5 rounded-4xl px-2 py-0.5 text-xs font-medium`. Variants: `default`, `secondary`, `destructive`, `outline`, `ghost`, `link`. | `frontend/src/lib/components/ui/badge/badge.svelte` |
| `Input` | `h-9 rounded-md border border-input bg-transparent dark:bg-input/30 px-2.5 py-1 text-sm shadow-xs focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50`. | `frontend/src/lib/components/ui/input/input.svelte` |
| `Card` | `rounded-xl bg-card text-card-foreground shadow-xs ring-1 ring-foreground/10`, default `1.5rem` spacing, `size="sm"` `1rem` spacing. | `frontend/src/lib/components/ui/card/card.svelte` |
| `Tabs` | Default list: `h-9 rounded-lg bg-muted p-[3px]`; active trigger: `bg-background text-foreground shadow-sm dark:border-input dark:bg-input/30`. Line variant: transparent track with 2px `bg-foreground` bottom bar. | `frontend/src/lib/components/ui/tabs/tabs-list.svelte`, `tabs-trigger.svelte` |
| `Table` | Wrapped in `rounded-lg border border-border` (or `rounded-md` inline), `border-b` rows, `bg-muted/50` hover, numeric columns right-aligned with `tabular-nums`. | `frontend/src/lib/components/ui/table/` |
| `Alert` | `rounded-lg border px-4 py-3 text-sm bg-card`; `destructive` uses `text-destructive`. | `frontend/src/lib/components/ui/alert/alert.svelte` |
| `Sheet` | Floating side drawer (`inset-y-2 right-2 rounded-lg bg-popover text-popover-foreground shadow-lg border-l`, `sm:max-w-sm` or `sm:max-w-xl`). | `frontend/src/lib/components/ui/sheet/sheet-content.svelte` |
| `AppShell` | Single left navigation rail (`--sidebar`, 64px compact / 236px expanded) with grouped items (`Operations`, `Catalog`, `Settings`, `System`), user menu footer with ThemeToggle & LocaleToggle. | `frontend/src/lib/components/app-shell.svelte` |

## Usage rules

- Never invent hex colors on screens: use token utilities (`bg-background`, `bg-card`, `bg-muted`, `text-foreground`, `text-muted-foreground`, `border-border`, `text-destructive`, `text-warn`).
- Use `tabular-nums` on every monetary amount, quantity, and count.
- Keep one primary action per workspace region; pair secondary or destructive actions with `outline`, `ghost`, or `destructive`.
