<script lang="ts">
	import type { Snippet } from 'svelte';
	import { page } from '$app/state';
	import { MediaQuery } from 'svelte/reactivity';
	import { api, type SessionUser } from '$lib/api/client';
	import { t } from '$lib/i18n/index.svelte.ts';
	import { ROLE_LABEL, labelKey } from '$lib/i18n/enums.ts';
	import type { MessagesKey } from '$lib/i18n/en.ts';
	import { systemTabFromParam, type SystemTab } from '$lib/system-tabs.ts';
	import { BUSINESS_LOGO_CHANGED_EVENT, BUSINESS_LOGO_PATH } from '$lib/business-logo.ts';
	import { Button } from '$lib/components/ui/button';
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuItem,
		DropdownMenuLabel,
		DropdownMenuSeparator,
		DropdownMenuTrigger
	} from '$lib/components/ui/dropdown-menu';
	import LogoMark from '$lib/components/logo-mark.svelte';
	import ThemeToggle from '$lib/components/theme-toggle.svelte';
	import LocaleToggle from '$lib/components/locale-toggle.svelte';
	import ChangePasswordDialog from './change-password-dialog.svelte';
	import CartIcon from '@lucide/svelte/icons/shopping-cart';
	import ReceiptIcon from '@lucide/svelte/icons/receipt';
	import PackagePlusIcon from '@lucide/svelte/icons/package-plus';
	import BanknoteIcon from '@lucide/svelte/icons/banknote';
	import ListIcon from '@lucide/svelte/icons/list';
	import ContactIcon from '@lucide/svelte/icons/contact';
	import TruckIcon from '@lucide/svelte/icons/truck';
	import ScaleIcon from '@lucide/svelte/icons/scale';
	import BanknoteArrowUpIcon from '@lucide/svelte/icons/banknote-arrow-up';
	import ArrowLeftRightIcon from '@lucide/svelte/icons/arrow-left-right';
	import SettingsIcon from '@lucide/svelte/icons/settings';
	import StoreIcon from '@lucide/svelte/icons/store';
	import WalletIcon from '@lucide/svelte/icons/wallet';
	import BoxesIcon from '@lucide/svelte/icons/boxes';
	import ClipboardListIcon from '@lucide/svelte/icons/clipboard-list';
	import ClipboardPenLineIcon from '@lucide/svelte/icons/clipboard-pen-line';
	import ReceiptTextIcon from '@lucide/svelte/icons/receipt-text';
	import HandCoinsIcon from '@lucide/svelte/icons/hand-coins';
	import ChevronLeftIcon from '@lucide/svelte/icons/chevron-left';
	import ChevronUpIcon from '@lucide/svelte/icons/chevron-up';
	import LogOutIcon from '@lucide/svelte/icons/log-out';
	import KeyRoundIcon from '@lucide/svelte/icons/key-round';

	/**
	 * Shell for private screens with a single navigation system. Session data is
	 * loaded once, preserving the rail across navigation. The active item is
	 * derived from the URL, so it stays in sync when using Back.
	 */
	let { user, children }: { user: SessionUser; children?: Snippet } = $props();

	type Item = {
		href: string;
		// A key, not a translated string: the label must follow a live language
		// change, so translation happens at render time in one place.
		labelKey: MessagesKey;
		icon: typeof CartIcon;
		current?: (path: string, tab: SystemTab) => boolean;
		// Only `owner` sees Users. Hiding the link is cosmetic; the backend enforces
		// the 403. See docs/auth.md and S11 in odd/tasks/ui-admin.md.
		ownerOnly?: boolean;
	};

	type Group = { labelKey: MessagesKey; items: Item[] };

	// Starting a sale is the primary action, requested from the rail, not the page.
	const groups: Group[] = [
		{
			labelKey: 'nav.groups.operations',
			items: [
				{ href: '/operations/pos', labelKey: 'nav.items.sale', icon: CartIcon },
				{
					href: '/operations/sales',
					labelKey: 'nav.items.sales',
					icon: ReceiptIcon,
					current: (path) => path.startsWith('/operations/sales')
				},
				{
					href: '/operations/purchases',
					labelKey: 'nav.items.purchases',
					icon: PackagePlusIcon,
					current: (path) => path.startsWith('/operations/purchases')
				},
				{
					href: '/operations/orders',
					labelKey: 'nav.items.purchaseOrders',
					icon: ClipboardListIcon,
					current: (path) => path.startsWith('/operations/orders')
				},
				{
					href: '/operations/payments',
					labelKey: 'nav.items.operationalPayments',
					icon: BanknoteIcon,
					current: (path) => path.startsWith('/operations/payments')
				},
				{
					href: '/operations/expenses',
					labelKey: 'nav.items.expenses',
					icon: ReceiptTextIcon,
					current: (path) => path.startsWith('/operations/expenses')
				},
				{
					href: '/operations/adjustments',
					labelKey: 'nav.items.stockAdjustments',
					icon: ClipboardPenLineIcon,
					ownerOnly: false,
					current: (path) => path.startsWith('/operations/adjustments')
				},
				{
					href: '/operations/payroll',
					labelKey: 'nav.items.payroll',
					icon: HandCoinsIcon,
					ownerOnly: true,
					current: (path) => path.startsWith('/operations/payroll')
				}
			]
		},
		{
			labelKey: 'nav.groups.catalog',
			items: [
				// The `/products` prefix also matches future detail pages, which
				// should mark Products as current.
				{
					href: '/products',
					labelKey: 'nav.items.products',
					icon: ListIcon,
					current: (path) => path.startsWith('/products')
				},
				{
					// Customers is registry work, like products: the sale points at it.
					href: '/customers',
					labelKey: 'nav.items.customers',
					icon: ContactIcon,
					current: (path) => path.startsWith('/customers')
				},
				{
					// Suppliers is registry work: purchases point at it.
					href: '/suppliers',
					labelKey: 'nav.items.suppliers',
					icon: TruckIcon,
					current: (path) => path.startsWith('/suppliers')
				},
				{
					href: '/receivables',
					labelKey: 'nav.items.receivables',
					icon: ScaleIcon,
					current: (path) => path.startsWith('/receivables')
				},
				{
					href: '/payables',
					labelKey: 'nav.items.payables',
					icon: BanknoteArrowUpIcon,
					current: (path) => path.startsWith('/payables')
				},
				{
					href: '/operations/movements',
					labelKey: 'nav.items.movements',
					icon: ArrowLeftRightIcon,
					current: (path) => path.startsWith('/operations/movements')
				}
			]
		},
		{
			labelKey: 'nav.groups.settings',
			items: [
				{
					href: '/settings/payments',
					labelKey: 'nav.items.payments',
					icon: WalletIcon,
					current: (path) => path.startsWith('/settings/payments')
				},
				{
					// The sales policy lives in the owner-only store settings, so
					// only the owner sees the page that edits it; the backend enforces it.
					href: '/settings/sales',
					labelKey: 'nav.items.salesSettings',
					icon: BoxesIcon,
					ownerOnly: true,
					current: (path) => path.startsWith('/settings/sales')
				},
				{
					// The purchase-order fallback is owner-only store settings too.
					href: '/settings/orders',
					labelKey: 'nav.items.ordersSettings',
					icon: ClipboardListIcon,
					ownerOnly: true,
					current: (path) => path.startsWith('/settings/orders')
				}
			]
		},
		{
			labelKey: 'nav.groups.system',
			items: [
				{
					href: '/system',
					labelKey: 'nav.items.system',
					icon: SettingsIcon,
					ownerOnly: true,
					current: (path, tab) =>
						(path.startsWith('/system') || path.startsWith('/users')) && tab !== 'business'
				},
				{
					// The business profile is owner-only, bank data included; the backend
					// enforces it and this link is only hidden from managers.
					href: '/system?tab=business',
					labelKey: 'nav.items.business',
					icon: StoreIcon,
					ownerOnly: true,
					current: (path, tab) => path.startsWith('/system') && tab === 'business'
				}
			]
		}
	];

	const path = $derived(page.url.pathname);
	const tab = $derived(page.url.searchParams.get('tab'));
	const systemTab = $derived(systemTabFromParam(tab));

	const visibleGroups = $derived(
		groups
			.map((group) => ({
				labelKey: group.labelKey,
				items: group.items.filter((item) => !item.ownerOnly || user.role === 'owner')
			}))
			.filter((group) => group.items.length > 0)
	);

	const isCurrent = (item: Item) =>
		item.current ? item.current(path, systemTab) : path === item.href;

	const initials = $derived.by(() => {
		const source = (user.display_name || user.username).trim();
		const words = source.split(/\s+/).filter(Boolean);
		const first = words[0];
		const second = words[1];
		if (first && second) {
			return (first.charAt(0) + second.charAt(0)).toUpperCase();
		}
		return source.slice(0, 2).toUpperCase();
	});

	// `user.role` is a wire value. It is shown only until the catalog has a label
	// for it, so a role added on the backend never renders as an empty span.
	const roleKey = $derived(labelKey(ROLE_LABEL, user.role));

	// Rail preference, not server data: read on mount and written on change.
	// Without `localStorage` (SSR), the rail starts collapsed.
	const EXPANDED_KEY = 'organox:rail-expanded';
	let expanded = $state(false);
	let changePasswordOpen = $state(false);

	// Stored business logo for the rail head. A `fetch` probe (not a bare
	// `<img>`) decides visibility, so a store without a logo gets no 404
	// resource error and no broken-image flash: the letter tile shows until
	// the probe confirms a logo exists. The Business tab bumps `logoVersion`
	// via a window event after an upload/remove, so the shell re-probes and
	// refreshes without a reload.
	let logoVersion = $state(0);
	let logoReady = $state(false);
	const logoSrc = $derived(`${BUSINESS_LOGO_PATH}?v=${logoVersion}`);

	$effect(() => {
		const bump = () => {
			logoVersion += 1;
		};
		window.addEventListener(BUSINESS_LOGO_CHANGED_EVENT, bump);
		return () => window.removeEventListener(BUSINESS_LOGO_CHANGED_EVENT, bump);
	});

	$effect(() => {
		void logoVersion;
		let cancelled = false;
		void (async () => {
			try {
				const response = await fetch(logoSrc, { credentials: 'same-origin' });
				// 200 = a logo is stored; 204 = none (the silent empty answer).
				if (!cancelled) logoReady = response.status === 200;
			} catch {
				if (!cancelled) logoReady = false;
			}
		})();
		return () => {
			cancelled = true;
		};
	});

	$effect(() => {
		try {
			expanded = localStorage.getItem(EXPANDED_KEY) === '1';
		} catch {
			expanded = false;
		}
	});

	// Without horizontal room the rail leaves the side and loads on top as a
	// horizontal reel (see the 980px media query in the styles). Keep this
	// breakpoint in sync with that query.
	const topRail = new MediaQuery('(max-width: 980px)');
	let navEl = $state<HTMLElement | null>(null);

	$effect(() => {
		if (!topRail.current || !navEl) return;
		// Re-run per navigation so the new current item is revealed in the reel.
		void path;
		void systemTab;
		const active = navEl.querySelector<HTMLElement>('a.on');
		if (!active) return;
		// Instant on purpose: navigation mounts a fresh page, so there is no
		// travel to animate — and a smooth chase can still be mid-flight (or
		// snapped back) when the item should already be visible.
		const navBox = navEl.getBoundingClientRect();
		const itemBox = active.getBoundingClientRect();
		const delta = itemBox.left - navBox.left - (navEl.clientWidth - itemBox.width) / 2;
		navEl.scrollTo({ left: Math.max(0, navEl.scrollLeft + delta) });
	});

	function toggleRail() {
		expanded = !expanded;
		try {
			localStorage.setItem(EXPANDED_KEY, expanded ? '1' : '0');
		} catch {
			// Private mode or full storage: this cosmetic preference must not
			// interrupt the session if it cannot be saved.
		}
	}

	async function logout() {
		await api.logout().catch(() => {});
		window.location.href = '/login';
	}
</script>

<div class="shell" class:rail-expanded={expanded}>
	<aside class="rail" class:expanded aria-label={t('nav.main')}>
		<div class="rail-head">
			{#if logoReady}
				<img
					class="logo-img"
					src={logoSrc}
					alt=""
					aria-hidden="true"
					onerror={() => (logoReady = false)}
				/>
			{:else}
				<span class="logo-mark" aria-hidden="true"><LogoMark /></span>
			{/if}
			<div class="brand-text">
				<span class="brand">organox</span>
			</div>
		</div>

		<button
			class="rail-toggle"
			type="button"
			aria-expanded={expanded}
			aria-controls="sidenav"
			aria-label={t(expanded ? 'nav.collapseMenu' : 'nav.expandMenu')}
			onclick={toggleRail}
		>
			<ChevronLeftIcon class="chev" />
			<span class="label t-closed">{t('nav.expand')}</span>
			<span class="label t-open">{t('nav.collapse')}</span>
		</button>

		<nav id="sidenav" bind:this={navEl}>
			{#each visibleGroups as group (group.labelKey)}
				<div class="group"><span class="glabel">{t(group.labelKey)}</span></div>
				{#each group.items as item (item.href)}
					{@const Icon = item.icon}
					<a
						href={item.href}
						title={t(item.labelKey)}
						class:on={isCurrent(item)}
						aria-current={isCurrent(item) ? 'page' : undefined}
					>
						<Icon />
						<span class="label">{t(item.labelKey)}</span>
					</a>
				{/each}
			{/each}
		</nav>

		<div class="rail-foot">
			<DropdownMenu>
				<DropdownMenuTrigger>
					{#snippet child({ props })}
						<button {...props} class="user" title={t('nav.account')}>
							<span class="avatar" aria-hidden="true">{initials}</span>
							<span class="user-text">
								<span class="u-email">{user.display_name}</span>
								<span class="u-role">{roleKey ? t(roleKey) : user.role}</span>
							</span>
							<ChevronUpIcon class="caret" />
						</button>
					{/snippet}
				</DropdownMenuTrigger>
				<DropdownMenuContent
						side={topRail.current ? 'bottom' : 'top'}
						align={topRail.current ? 'end' : 'start'}
						class="w-60"
					>
					<DropdownMenuLabel class="flex flex-col gap-0.5 py-2">
						<span class="truncate text-xs font-medium" title={user.display_name}
							>{user.display_name}</span
						>
						<span class="truncate text-[11px] font-normal text-muted-foreground"
							>@{user.username}</span
						>
						<span class="text-[11px] font-normal uppercase tracking-wider text-muted-foreground">
							{roleKey ? t(roleKey) : user.role}
						</span>
					</DropdownMenuLabel>
					<DropdownMenuSeparator />
					<div class="py-1"><ThemeToggle class="justify-start" /></div>
					<div class="py-1"><LocaleToggle class="justify-start" /></div>
					<DropdownMenuSeparator />
					<DropdownMenuItem onSelect={() => (changePasswordOpen = true)}>
						<KeyRoundIcon />
						{t('nav.changePassword')}
					</DropdownMenuItem>
					<DropdownMenuItem variant="destructive" onSelect={logout}>
						<LogOutIcon />
						{t('nav.signOut')}
					</DropdownMenuItem>
				</DropdownMenuContent>
			</DropdownMenu>
		</div>
	</aside>

	<main class="main">
		{@render children?.()}
	</main>
</div>

<ChangePasswordDialog open={changePasswordOpen} onClose={() => (changePasswordOpen = false)} />


<style>
	.shell {
		display: grid;
		grid-template-columns: 64px 1fr;
		min-height: 100vh;
	}

	.shell.rail-expanded {
		grid-template-columns: 236px 1fr;
	}

	/* ---------- rail ---------- */
	.rail {
		background: var(--sidebar);
		border-right: 1px solid var(--sidebar-border);
		color: var(--sidebar-foreground);
		display: flex;
		flex-direction: column;
		gap: 0.3rem;
		padding: 0.85rem 0.6rem;
		transition: width 160ms ease;
		min-width: 0;
		/* Bounded by the viewport, not by the page: a long listing must never
		   stretch the rail past the screen. Sticky keeps it visible while the
		   document scrolls instead of scrolling away with the content. */
		position: sticky;
		top: 0;
		align-self: start;
		height: 100vh;
		height: 100dvh;
		overflow: hidden;
	}

	/* The fixed parts keep their size; the nav takes the remaining height. */
	.rail-head,
	.rail-toggle,
	.rail-foot {
		flex: none;
	}

	.rail-head {
		display: flex;
		align-items: center;
		gap: 0.65rem;
		padding: 0 0.35rem 0.15rem;
	}

	.logo-mark {
		flex: none;
		width: 34px;
		height: 34px;
		display: grid;
		place-items: center;
		color: var(--sidebar-foreground);
	}

	.logo-mark :global(svg) {
		width: 100%;
		height: 100%;
		display: block;
	}

	.logo-img {
		flex: none;
		width: 34px;
		height: 34px;
		border-radius: 9px;
		object-fit: cover;
	}

	.brand-text {
		display: flex;
		flex-direction: column;
		line-height: 1.25;
		overflow: hidden;
	}

	.brand-text .brand {
		font-size: 0.92rem;
		font-weight: 700;
		letter-spacing: -0.01em;
		white-space: nowrap;
	}


	.rail-toggle {
		display: flex;
		align-items: center;
		gap: 0.65rem;
		width: 100%;
		height: 32px;
		padding: 0 0.7rem;
		margin-bottom: 0.25rem;
		border: none;
		border-radius: 7px;
		background: transparent;
		color: var(--muted-foreground);
		font: inherit;
		font-size: 0.8rem;
		cursor: pointer;
	}

	.rail-toggle:hover {
		background: var(--sidebar-accent);
		color: var(--sidebar-accent-foreground);
	}

	.chev {
		width: 16px;
		height: 16px;
		flex: none;
		transition: transform 160ms ease;
	}

	.rail.expanded .chev {
		transform: rotate(180deg);
	}

	.rail-toggle .t-open {
		display: none;
	}

	.rail.expanded .rail-toggle .t-open {
		display: inline;
	}

	.rail.expanded .rail-toggle .t-closed {
		display: none;
	}

	nav {
		display: flex;
		flex-direction: column;
		gap: 0.15rem;
		/* A long item list scrolls inside the rail: `min-height: 0` lets this
		   flex item shrink below its content instead of stretching the rail. */
		min-height: 0;
		overflow-y: auto;
		overscroll-behavior: contain;
		scrollbar-width: thin;
	}

	/* Rows keep their height: without this they would absorb the overflow by
	   compressing (40px rows down to ~19px) instead of the nav scrolling. */
	nav a,
	.group {
		flex: none;
	}

	.group {
		padding: 0.75rem 0.6rem 0.3rem;
	}

	.glabel {
		font-size: 0.7rem;
		text-transform: uppercase;
		letter-spacing: 0.08em;
		color: var(--muted-foreground);
		white-space: nowrap;
	}

	nav a {
		display: flex;
		align-items: center;
		gap: 0.7rem;
		height: 40px;
		padding: 0 0.7rem;
		border-radius: 9px;
		color: var(--muted-foreground);
		text-decoration: none;
		font-size: 0.92rem;
	}

	nav a:hover {
		background: var(--sidebar-accent);
		color: var(--sidebar-accent-foreground);
	}

	nav a.on {
		background: color-mix(in srgb, var(--primary) 18%, transparent);
		color: var(--primary);
		font-weight: 600;
	}

	nav a :global(svg) {
		width: 19px;
		height: 19px;
		flex: none;
	}

	.rail-toggle:focus-visible,
	nav a:focus-visible,
	.user:focus-visible {
		outline: 2px solid var(--primary);
		outline-offset: 2px;
	}

	/* ---------- compact rail: icons only ---------- */
	.rail:not(.expanded) .rail-toggle,
	.rail:not(.expanded) nav a {
		justify-content: center;
		padding: 0;
	}

	.rail:not(.expanded) .group {
		display: block;
		height: 1px;
		margin: 0.5rem 0.7rem;
		padding: 0;
		background: var(--sidebar-border);
	}

	.rail:not(.expanded) .brand-text,
	.rail:not(.expanded) .label,
	.rail:not(.expanded) .glabel,
	.rail:not(.expanded) .user-text,
	.rail:not(.expanded) .caret {
		position: absolute;
		width: 1px;
		height: 1px;
		overflow: hidden;
		clip-path: inset(50%);
		white-space: nowrap;
	}

	/* ---------- footer: user ---------- */
	.rail-foot {
		margin-top: auto;
		padding-top: 0.6rem;
	}

	.user {
		display: flex;
		align-items: center;
		gap: 0.65rem;
		width: 100%;
		padding: 0.35rem;
		border: 1px solid transparent;
		border-radius: 9px;
		background: transparent;
		color: var(--sidebar-foreground);
		font: inherit;
		cursor: pointer;
		text-align: left;
	}

	.user:hover,
	.user[aria-expanded='true'] {
		background: var(--sidebar-accent);
		border-color: var(--sidebar-border);
	}

	.rail:not(.expanded) .user {
		justify-content: center;
		padding: 0.35rem 0;
	}

	.avatar {
		flex: none;
		width: 34px;
		height: 34px;
		border-radius: 50%;
		background: var(--sidebar-accent);
		color: var(--sidebar-accent-foreground);
		display: grid;
		place-items: center;
		font-size: 0.75rem;
		font-weight: 600;
		border: 1px solid var(--sidebar-border);
	}

	.user-text {
		display: flex;
		flex-direction: column;
		line-height: 1.2;
		overflow: hidden;
		min-width: 0;
	}

	.u-email {
		font-size: 0.78rem;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.u-role {
		font-size: 0.66rem;
		text-transform: uppercase;
		letter-spacing: 0.06em;
		color: var(--primary);
	}

	.caret {
		width: 15px;
		height: 15px;
		margin-left: auto;
		color: var(--muted-foreground);
		transition: transform 160ms ease;
	}

	:global(.user[aria-expanded='true'] .caret) {
		transform: rotate(180deg);
	}

	/* ---------- content ---------- */
	.main {
		min-width: 0;
		padding: 1.15rem 1.5rem 1.5rem;
	}

	/* Full-screen pages (sale, purchases master-detail) manage their own height and padding. */
	:global(.main:has(> .pos)),
	:global(.main:has(> .purchases-workspace)) {
		padding: 0;
		min-height: 100vh;
	}

	/* ---------- top rail: horizontal reel when there is no room ----------
	   Below 980px the side rail gives way: the shell stacks, the rail loads
	   on top at full width (sticky, like the side rail), and the nav scrolls
	   sideways as a reel. The rail-toggle and the group titles do not fit a
	   reel: the toggle hides and the titles become plain separators. */
	@media (max-width: 980px) {
		.shell,
		.shell.rail-expanded {
			display: flex;
			flex-direction: column;
		}

		.rail {
			position: sticky;
			top: 0;
			z-index: 30;
			flex-direction: row;
			align-items: center;
			width: 100%;
			height: auto;
			border-right: none;
			border-bottom: 1px solid var(--sidebar-border);
			padding: 0.5rem 0.6rem;
			gap: 0.5rem;
			overflow: visible;
		}

		.rail-head {
			padding: 0;
		}

		.rail-toggle {
			display: none;
		}

		.brand-text,
		.user-text,
		.caret {
			display: none;
		}

		nav {
			flex-direction: row;
			flex: 1;
			min-width: 0;
			gap: 0.4rem;
			overflow-x: auto;
			overflow-y: hidden;
			scroll-snap-type: x proximity;
		}

		nav a {
			position: relative;
			height: 36px;
			padding: 0 0.75rem;
			border-radius: 999px;
			scroll-snap-align: start;
		}

		/* A whisper-quiet tick between consecutive items reads better than
		   pills running into each other; group boundaries keep the stronger
		   separator above, so the hierarchy stays legible. */
		nav a + a::before {
			content: '';
			position: absolute;
			left: -0.23rem;
			top: 50%;
			transform: translateY(-50%);
			width: 1px;
			height: 14px;
			background: color-mix(in srgb, var(--sidebar-border) 70%, transparent);
		}

		.rail:not(.expanded) nav a {
			justify-content: flex-start;
			padding: 0 0.75rem;
		}

		/* Icon-only rails hide the labels; the reel shows every label. */
		.rail:not(.expanded) .label {
			position: static;
			width: auto;
			height: auto;
			overflow: visible;
			clip-path: none;
		}

		.group {
			width: 1px;
			height: 22px;
			margin: 0 0.3rem;
			padding: 0;
			align-self: center;
			background: var(--sidebar-border);
		}

		.group .glabel {
			display: none;
		}

		.rail-foot {
			margin-top: 0;
			padding-top: 0;
		}

		.user {
			width: auto;
		}

		.main {
			flex: 1;
			padding: 1rem 1rem 1.25rem;
		}
	}

	@media (prefers-reduced-motion: reduce) {
		.rail,
		.chev,
		.caret {
			transition: none;
		}
	}
</style>
