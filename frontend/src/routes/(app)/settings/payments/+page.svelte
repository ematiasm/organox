<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import {
		api,
		ApiError,
		type Expense,
		type PaymentMethod,
		type Wallet,
		type WalletMovement,
		type WalletMovementKind
	} from '$lib/api/client';
	import WalletQuickExpenseDialog from '$lib/components/expenses/wallet-quick-expense-dialog.svelte';
	import MovementDocumentDetail from '$lib/components/movement-document-detail.svelte';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import {
		Dialog,
		DialogContent,
		DialogDescription,
		DialogHeader,
		DialogTitle
	} from '$lib/components/ui/dialog';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Select from '$lib/components/ui/select';
	import {
		Sheet,
		SheetContent,
		SheetDescription,
		SheetHeader,
		SheetTitle
	} from '$lib/components/ui/sheet';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { activeMethodsForWallet, walletMovementExpenseSource } from '$lib/expenses';
	import type { MessagesKey } from '$lib/i18n/en.ts';
	import { activeLabelKey } from '$lib/i18n/enums.ts';
	import {
		formatDateTime,
		formatDocNumber,
		formatMoney,
		formatNumber,
		t,
		tp
	} from '$lib/i18n/index.svelte.ts';
	import { normalizeDecimalInput } from '$lib/money';
	import {
		isPayrollWalletMovement,
		isPayrollWalletMovementRedacted,
		resolveWalletMovementDocument,
		resolveWalletMovementPayrollSource,
		walletMovementKindLabelKey
	} from '$lib/operational-payments';
	import { cn } from '$lib/utils';
	import {
		MOVEMENT_LIMIT,
		buildWalletLedger,
		computeWalletDistribution
	} from '$lib/wallet-ledger';
	import WalletIcon from '@lucide/svelte/icons/wallet';

	let { data } = $props();

	const role = $derived(data.user.role);

	type InspectSource = { kind: 'expense'; id: string } | { kind: 'payroll_settlement'; id: string };

	// `sale_payment`, `sale_refund`, and `expense` are deliberately absent:
	// that money moves by charging a sale, returning one, or recording an
	// expense in the Expenses module. The server rejects them here, and the
	// form does not offer them.
	type ManualKind = Exclude<
		WalletMovementKind,
		| 'sale_payment'
		| 'sale_refund'
		| 'account_payment'
		| 'account_payment_refund'
		| 'purchase_payment'
		| 'purchase_refund'
		| 'supplier_account_payment'
		| 'supplier_account_refund'
		| 'payroll_payment'
		| 'expense'
		| 'reversal_in'
		| 'reversal_out'
	>;
	const MANUAL_KINDS: { value: ManualKind; labelKey: MessagesKey }[] = [
		{ value: 'adjustment_in', labelKey: 'enums.walletMovementKind.adjustmentIn' },
		{ value: 'adjustment_out', labelKey: 'enums.walletMovementKind.adjustmentOut' }
	];
	// Exhaustive over the wire enum on purpose: a new kind fails `svelte-check`
	// here instead of rendering a blank badge.
	const KIND_LABELS: Record<WalletMovementKind, MessagesKey> = {
		sale_payment: 'enums.walletMovementKind.salePayment',
		sale_refund: 'enums.walletMovementKind.saleRefund',
		account_payment: 'enums.walletMovementKind.accountPayment',
		account_payment_refund: 'enums.walletMovementKind.creditRefund',
		purchase_payment: 'enums.walletMovementKind.purchasePayment',
		purchase_refund: 'enums.walletMovementKind.purchaseRefund',
		supplier_account_payment: 'enums.walletMovementKind.supplierAccountPayment',
		supplier_account_refund: 'enums.walletMovementKind.supplierCreditRefund',
		payroll_payment: 'enums.walletMovementKind.payrollPayment',
		expense: 'enums.walletMovementKind.expense',
		adjustment_in: 'enums.walletMovementKind.adjustmentIn',
		adjustment_out: 'enums.walletMovementKind.adjustmentOut',
		reversal_in: 'enums.walletMovementKind.reversalIn',
		reversal_out: 'enums.walletMovementKind.reversalOut'
	};

	/** The server is the only validator: its `detail` is the error message. */
	function failure(error: unknown, fallback: MessagesKey): string {
		if (error instanceof ApiError) {
			return error.problem?.detail ?? t('common.serverRejected', { status: error.status });
		}
		return t(fallback);
	}

	function walletLabel(wallet: Wallet): string {
		return wallet.is_active ? wallet.name : t('payments.inactiveWallet', { name: wallet.name });
	}

	/** The kind picker shows the label of the selected wire value. */
	function manualKindLabel(): string {
		return t(
			MANUAL_KINDS.find((kind) => kind.value === movementKind)?.labelKey ??
				'enums.walletMovementKind.adjustmentOut'
		);
	}

	/** Exhaustive kind labels, swapping to the redacted payroll label for managers. */
	function movementKindLabel(movement: WalletMovement, redacted: boolean): MessagesKey {
		if (redacted) return walletMovementKindLabelKey(movement.kind, true);
		return KIND_LABELS[movement.kind];
	}

	/** `signed_amount` comes from the server; the client only colors negatives. */
	function isNegative(amount: string): boolean {
		return amount.trim().startsWith('-');
	}

	async function run(
		action: () => Promise<void>,
		setError: (message: string | null) => void,
		fallback: MessagesKey
	) {
		if (busy) return;
		busy = true;
		setError(null);
		try {
			await action();
		} catch (error) {
			setError(failure(error, fallback));
		} finally {
			busy = false;
		}
	}

	// --- Wallet state ---
	let busy = $state(false);
	let createWalletName = $state('');
	let walletError = $state<string | null>(null);
	let walletActionError = $state<string | null>(null);
	let editing = $state(false);
	let editWalletName = $state('');
	let editError = $state<string | null>(null);
	let editErrorTarget = $state<EditErrorTarget>({ kind: 'form' });
	let deactivateWalletId = $state<string | null>(null);
	let openWalletId = $state<string | null>(null);
	let movements = $state<Record<string, WalletMovement[]>>({});
	let movementsLoading = $state(false);
	let movementsError = $state<string | null>(null);
	let movementOpen = $state(false);
	let quickExpenseOpen = $state(false);
	let inspectSource = $state<InspectSource | null>(null);
	let movementKind = $state<ManualKind>('adjustment_out');
	let movementAmount = $state('');
	let movementNote = $state('');
	let movementError = $state<string | null>(null);
	let movementLoadSeq = 0;

	// --- Payment method edit drafts ---
	type MethodDraft = {
		id: string;
		name: string;
		walletId: string;
		isActive: boolean;
	};
	type NewMethodDraft = {
		key: number;
		name: string;
		walletId: string;
	};
	/**
	 * Where the last save failure belongs in the edit form: the whole form, the
	 * wallet name field, an existing method draft, or a new method draft.
	 */
	type EditErrorTarget =
		| { kind: 'form' }
		| { kind: 'wallet' }
		| { kind: 'method'; id: string }
		| { kind: 'newMethod'; key: number };
	let methodDrafts = $state<MethodDraft[]>([]);
	let newMethodDrafts = $state<NewMethodDraft[]>([]);
	let draftSeq = 0;

	let activeWallets = $derived(data.wallets.filter((wallet) => wallet.is_active));
	let inactiveWallets = $derived(data.wallets.filter((wallet) => !wallet.is_active));
	let activeMethods = $derived(data.methods.filter((method) => method.is_active));
	let distribution = $derived(computeWalletDistribution(activeWallets));
	let distributionSummary = $derived(
		distribution.slices
			.map(
				(slice) =>
					`${slice.name} ${t('payments.percentValue', {
						percent: formatNumber(slice.roundedPercent)
					})}`
			)
			.join(', ')
	);
	let openWallet = $derived(data.wallets.find((wallet) => wallet.id === openWalletId) ?? null);
	let openWalletMethods = $derived(
		openWallet ? data.methods.filter((method) => method.wallet_id === openWallet.id) : []
	);
	let openWalletActiveMethods = $derived(
		openWallet ? activeMethodsForWallet(data.methods, openWallet.id) : []
	);

	function methodsForWallet(walletId: string): PaymentMethod[] {
		return data.methods.filter((method) => method.wallet_id === walletId);
	}

	function startWalletEdit(wallet: Wallet) {
		deactivateWalletId = null;
		movementError = null;
		movementOpen = false;
		editError = null;
		editErrorTarget = { kind: 'form' };
		walletActionError = null;
		editWalletName = wallet.name;
		methodDrafts = methodsForWallet(wallet.id).map((method) => ({
			id: method.id,
			name: method.name,
			walletId: method.wallet_id,
			isActive: method.is_active
		}));
		newMethodDrafts = [];
		editing = true;
	}

	function cancelEdit() {
		if (!openWallet) return;
		editing = false;
		editWalletName = openWallet.name;
		methodDrafts = [];
		newMethodDrafts = [];
		deactivateWalletId = null;
		walletActionError = null;
		editError = null;
		editErrorTarget = { kind: 'form' };
		movementError = null;
	}

	function addNewMethodDraft(walletId: string) {
		newMethodDrafts = [...newMethodDrafts, { key: ++draftSeq, name: '', walletId }];
	}

	function removeNewMethodDraft(key: number) {
		newMethodDrafts = newMethodDrafts.filter((draft) => draft.key !== key);
	}

	async function createWallet(event: SubmitEvent) {
		event.preventDefault();
		await run(async () => {
			await api.createWallet(createWalletName);
			createWalletName = '';
			await invalidateAll();
		}, (message) => (walletError = message), 'payments.walletCreateFailed');
	}

	async function saveWalletEdit(wallet: Wallet, event: SubmitEvent) {
		event.preventDefault();
		if (busy) return;
		busy = true;
		editError = null;
		editErrorTarget = { kind: 'form' };
		let target: EditErrorTarget = { kind: 'form' };
		try {
			const currentWallet = data.wallets.find((item) => item.id === wallet.id);
			if (newMethodDrafts.some((draft) => draft.name.trim() === '')) {
				editError = t('payments.methodNameRequired');
				return;
			}
			if (currentWallet && editWalletName !== currentWallet.name) {
				target = { kind: 'wallet' };
				await api.updateWallet(wallet.id, { name: editWalletName });
			}
			for (const draft of methodDrafts) {
				const original = data.methods.find((method) => method.id === draft.id);
				if (!original) continue;
				if (
					draft.name !== original.name ||
					draft.walletId !== original.wallet_id ||
					draft.isActive !== original.is_active
				) {
					target = { kind: 'method', id: draft.id };
					await api.updatePaymentMethod(draft.id, {
						name: draft.name,
						wallet_id: draft.walletId,
						is_active: draft.isActive
					});
				}
			}
			for (const draft of [...newMethodDrafts]) {
				target = { kind: 'newMethod', key: draft.key };
				const created = await api.createPaymentMethod({
					name: draft.name,
					wallet_id: draft.walletId
				});
				// The method now exists: drop its draft and keep it as an existing one so a
				// retry after a later failure never creates it twice.
				newMethodDrafts = newMethodDrafts.filter((item) => item.key !== draft.key);
				methodDrafts = [
					...methodDrafts,
					{
						id: created.id,
						name: draft.name,
						walletId: draft.walletId,
						isActive: true
					}
				];
			}
			await invalidateAll();
			editing = false;
			methodDrafts = [];
			newMethodDrafts = [];
		} catch (error) {
			editError = failure(error, 'payments.walletSaveFailed');
			editErrorTarget = target;
			try {
				await invalidateAll();
			} catch {
				// Keep the reported save error; the drafts already reflect what was saved.
			}
		} finally {
			busy = false;
		}
	}

	async function setWalletActive(wallet: Wallet, isActive: boolean) {
		await run(async () => {
			await api.updateWallet(wallet.id, { is_active: isActive });
			deactivateWalletId = null;
			await invalidateAll();
		}, (message) => {
			if (openWalletId === wallet.id) walletActionError = message;
		}, 'payments.walletStatusFailed');
	}

	async function loadMovements(walletId: string) {
		const seq = ++movementLoadSeq;
		movementsLoading = true;
		movementsError = null;
		try {
			const loaded = await api.listWalletMovements(walletId, MOVEMENT_LIMIT);
			if (seq !== movementLoadSeq) return;
			movements[walletId] = loaded;
		} catch (error) {
			if (seq !== movementLoadSeq) return;
			movementsError = failure(error, 'payments.movementsLoadFailed');
		} finally {
			if (seq === movementLoadSeq) movementsLoading = false;
		}
	}

	function openWalletDrawer(wallet: Wallet) {
		openWalletId = wallet.id;
		editing = false;
		editWalletName = wallet.name;
		methodDrafts = [];
		newMethodDrafts = [];
		deactivateWalletId = null;
		walletError = null;
		walletActionError = null;
		editError = null;
		editErrorTarget = { kind: 'form' };
		movementError = null;
		movementOpen = false;
		quickExpenseOpen = false;
		inspectSource = null;
		movementAmount = '';
		movementNote = '';
		movementKind = 'adjustment_out';
		void loadMovements(wallet.id);
	}

	function closeWalletDrawer() {
		openWalletId = null;
		editing = false;
		editWalletName = '';
		methodDrafts = [];
		newMethodDrafts = [];
		deactivateWalletId = null;
		walletError = null;
		walletActionError = null;
		editError = null;
		editErrorTarget = { kind: 'form' };
		movementError = null;
		movementOpen = false;
		quickExpenseOpen = false;
		inspectSource = null;
		movementsError = null;
	}

	async function recordMovement(wallet: Wallet, event: SubmitEvent) {
		event.preventDefault();
		movementError = null;
		// A comma is a decimal separator in `es` (S8): canonicalize it before the
		// request, and state the rule instead of letting the server reject it.
		const amount = normalizeDecimalInput(movementAmount, 2);
		if (amount === null) {
			movementError = t('validation.decimal', { decimals: 2 });
			return;
		}
		await run(async () => {
			await api.recordWalletMovement(wallet.id, {
				kind: movementKind,
				amount,
				note: movementNote.trim() || undefined
			});
			// The movement is recorded: close the form so a failed refresh cannot invite a
			// duplicate retry, and report the refresh failure on the ledger instead.
			movementAmount = '';
			movementNote = '';
			movementOpen = false;
			try {
				// Refresh the panel from the API: the movement list is the evidence
				// behind the balance the table shows after `invalidateAll()`.
				movements[wallet.id] = await api.listWalletMovements(wallet.id, MOVEMENT_LIMIT);
				await invalidateAll();
			} catch (error) {
				movementsError = failure(error, 'payments.movementsLoadFailed');
			}
		}, (message) => (movementError = message), 'payments.movementRecordFailed');
	}

	async function onQuickExpenseCreated(_expense: Expense) {
		const walletId = openWallet?.id ?? null;
		try {
			await invalidateAll();
		} catch (error) {
			movementsError = failure(error, 'payments.movementsLoadFailed');
		}
		if (walletId) await loadMovements(walletId);
	}

</script>

<div class="mb-4">
	<h1 class="text-xl font-semibold tracking-tight">{t('payments.title')}</h1>
	<p class="mt-1 text-sm text-muted-foreground">
		{t('payments.description')}
	</p>
</div>

<section
	class="mb-6 rounded-xl border border-border bg-card p-5 text-card-foreground shadow-xs"
	role="group"
	aria-label={t('payments.totalActive')}
>
	<div class="grid gap-5 lg:grid-cols-[minmax(0,0.9fr)_minmax(0,1.1fr)] lg:items-center">
		<div class="flex flex-col gap-1">
			<span class="text-xs font-semibold tracking-[0.06em] text-muted-foreground uppercase">
				{t('payments.totalActive')}
			</span>
			<span
				class={cn(
					'text-3xl leading-tight font-semibold tracking-tight tabular-nums',
					isNegative(distribution.total) && 'text-destructive'
				)}
			>
				{formatMoney(distribution.total)}
			</span>
			<span class="mt-1 flex flex-wrap items-center gap-x-1.5 text-xs text-muted-foreground tabular-nums">
				<span>{tp('payments.heroActiveWallets', activeWallets.length)}</span>
				<span aria-hidden="true">·</span>
				<span>{tp('payments.heroInactiveWallets', inactiveWallets.length)}</span>
				<span aria-hidden="true">·</span>
				<span>{tp('payments.heroActiveMethods', activeMethods.length)}</span>
			</span>
		</div>

		{#if distribution.slices.length > 0}
			<div class="flex flex-col gap-2.5">
				<div
					class="flex h-2.5 gap-0.5 overflow-hidden rounded-full border border-border bg-muted"
					role="img"
					aria-label={t('payments.distributionAria', { summary: distributionSummary })}
				>
					{#each distribution.slices as slice (slice.id)}
						<span
							class={cn('block h-full', slice.tone)}
							style={`width: ${slice.roundedPercent}%`}
						></span>
					{/each}
				</div>
				<ul class="flex flex-wrap gap-x-4 gap-y-1.5">
					{#each distribution.slices as slice (slice.id)}
						<li class="flex items-center gap-1.5 text-xs text-muted-foreground">
							<span
								class={cn('size-2.5 flex-none rounded-xs', slice.tone)}
								aria-hidden="true"
							></span>
							<span class="text-foreground">{slice.name}</span>
							<strong class="font-semibold text-foreground tabular-nums">
								{t('payments.percentValue', {
									percent: formatNumber(slice.roundedPercent)
								})}
							</strong>
						</li>
					{/each}
				</ul>
			</div>
		{/if}
	</div>
</section>

<section aria-labelledby="wallets-h">
	<div class="mb-3 flex items-baseline justify-between gap-4">
		<h2 id="wallets-h" class="text-lg font-semibold">{t('payments.wallets')}</h2>
		<span class="text-sm text-muted-foreground tabular-nums">
			{tp('payments.walletTotal', data.wallets.length)}
		</span>
	</div>

	{#if data.wallets.length === 0}
		<div class="mb-4 rounded-lg border border-border p-8 text-center text-sm text-muted-foreground">
			{t('payments.walletsEmpty')}
		</div>
	{/if}

	<div class="grid grid-cols-1 gap-4 sm:grid-cols-[repeat(auto-fill,minmax(240px,1fr))]">
		{#each data.wallets as wallet (wallet.id)}
			{@const selected = openWalletId === wallet.id}
			<button
				type="button"
				class={cn(
					'group relative flex w-full flex-col gap-3 rounded-xl border border-border bg-card p-4 text-left text-card-foreground shadow-xs transition-all duration-200 hover:-translate-y-1 hover:border-primary/45 hover:ring-1 hover:ring-primary/30 hover:shadow-lg focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none motion-reduce:transition-none motion-reduce:hover:translate-y-0',
					wallet.is_active &&
						'bg-[radial-gradient(120%_160%_at_100%_0%,color-mix(in_oklab,var(--primary)_18%,transparent)_0%,transparent_60%),linear-gradient(140deg,color-mix(in_oklab,var(--primary)_10%,var(--card))_0%,var(--card)_58%)]',
					selected && 'border-primary shadow-lg ring-1 ring-primary -translate-y-1 motion-reduce:translate-y-0',
					!wallet.is_active &&
						'border-dashed border-input bg-card/60 text-muted-foreground shadow-none hover:translate-y-0 hover:border-input hover:ring-0 hover:shadow-none'
				)}
				aria-pressed={selected}
				onclick={() => openWalletDrawer(wallet)}
			>
				<span class="flex items-start gap-2.5">
					<span
						class={cn(
							'grid size-8 flex-none place-items-center rounded-md',
							wallet.is_active ? 'bg-primary/15 text-primary' : 'bg-muted text-muted-foreground'
						)}
						aria-hidden="true"
					>
						<WalletIcon class="size-4" />
					</span>
					<span class="min-w-0 flex-1 text-sm leading-tight font-semibold tracking-tight [overflow-wrap:anywhere]">
						{wallet.name}
					</span>
					<Badge
						variant={wallet.is_active ? 'outline' : 'secondary'}
						class={cn(
							'ml-auto flex-none',
							wallet.is_active && 'border-primary/40 bg-primary/10 text-primary'
						)}
					>
						{t(activeLabelKey(wallet.is_active))}
					</Badge>
				</span>

				<span class="flex flex-col gap-0.5">
					<span class="text-[0.65rem] font-semibold tracking-[0.07em] text-muted-foreground uppercase">
						{t('common.balance')}
					</span>
					<span
						class={cn(
							'text-2xl leading-tight font-semibold tracking-tight tabular-nums',
							isNegative(wallet.balance) && 'text-destructive'
						)}
					>
						{formatMoney(wallet.balance)}
					</span>
				</span>

				<span class="mt-auto flex flex-wrap items-center gap-1.5 border-t border-border pt-2.5 text-[11.5px] text-muted-foreground">
					{#if methodsForWallet(wallet.id).length === 0}
						<span>{t('payments.noMethodsChip')}</span>
					{:else}
						{#each methodsForWallet(wallet.id) as method (method.id)}
							<span
								class={cn(
									'inline-flex h-5 items-center rounded-sm border border-border bg-muted/50 px-2 text-[11px] text-foreground',
									!method.is_active && 'text-muted-foreground'
								)}
							>
								{method.name}
							</span>
						{/each}
					{/if}
				</span>

				<span class="flex items-center justify-end gap-1 text-[11.5px] font-semibold text-primary">
					{t('payments.openLedger')}
					<span aria-hidden="true">→</span>
				</span>
			</button>
		{/each}

		<div class="flex flex-col gap-2.5 rounded-xl border border-dashed border-input p-4">
			<h3 class="text-sm font-semibold">{t('payments.newWallet')}</h3>
			<form class="mt-auto flex flex-col gap-2" onsubmit={createWallet}>
				<Label for="new-wallet" class="sr-only">{t('payments.walletName')}</Label>
				<div class="flex gap-2">
					<Input
						id="new-wallet"
						bind:value={createWalletName}
						placeholder={t('payments.walletPlaceholder')}
						maxlength={120}
						class="min-w-0 flex-1"
					/>
					<Button type="submit" size="sm" disabled={busy}>{t('payments.createWallet')}</Button>
				</div>
				{#if walletError && openWalletId === null}
					<p class="text-sm text-destructive" role="alert">{walletError}</p>
				{/if}
			</form>
		</div>
	</div>
</section>

<Sheet
	open={openWalletId !== null}
	onOpenChange={(open) => {
		if (!open) closeWalletDrawer();
	}}
>
	<SheetContent
		side="right"
		class="gap-0 overflow-y-auto p-0 sm:max-w-[860px]"
		data-slot="wallet-drawer"
	>
		{#if openWallet}
			{@const wallet = openWallet}
			{@const ledger = buildWalletLedger(wallet.balance, movements[wallet.id] ?? [])}
			{#if editing}
				<SheetHeader class="gap-0 border-b border-border px-5 py-4 pr-12">
					<div class="min-w-0">
						<SheetTitle class="text-base font-semibold">
							{t('payments.editWallet')}
						</SheetTitle>
						<SheetDescription>{wallet.name}</SheetDescription>
					</div>
				</SheetHeader>

				<form
					class="grid gap-6 px-5 py-4"
					onsubmit={(event) => saveWalletEdit(wallet, event)}
				>
					{#if editError && editErrorTarget.kind === 'form'}
						<p class="text-sm text-destructive" role="alert">{editError}</p>
					{/if}

					<div class="grid gap-1">
						<Label for={`wallet-name-${wallet.id}`}>{t('payments.walletName')}</Label>
						<Input
							id={`wallet-name-${wallet.id}`}
							bind:value={editWalletName}
							maxlength={120}
						/>
						{#if editError && editErrorTarget.kind === 'wallet'}
							<p class="text-sm text-destructive" role="alert">{editError}</p>
						{/if}
					</div>

					<section aria-labelledby="wallet-methods-heading">
						<div class="mb-2 flex items-baseline justify-between gap-3">
							<h3 id="wallet-methods-heading" class="text-sm font-semibold">
								{t('payments.methods')}
							</h3>
							<span class="text-xs whitespace-nowrap text-muted-foreground tabular-nums">
								{tp('payments.methodTotal', methodDrafts.length + newMethodDrafts.length)}
							</span>
						</div>

						{#if methodDrafts.length === 0 && newMethodDrafts.length === 0}
							<p class="rounded-lg border border-border p-4 text-center text-xs text-muted-foreground">
								{t('payments.methodsEmpty')}
							</p>
						{:else}
							<ul class="divide-y divide-border overflow-hidden rounded-lg border border-border">
								{#each methodDrafts as draft (draft.id)}
									<li
										class="grid gap-2 px-3 py-3"
										data-method-id={draft.id}
										data-method-name={draft.name}
									>
										<div class="grid min-w-0 gap-1">
											<Label for={`method-name-${draft.id}`}>{t('payments.methodName')}</Label>
											<Input
												id={`method-name-${draft.id}`}
												bind:value={draft.name}
												maxlength={120}
											/>
										</div>
										<div class="flex flex-wrap items-end gap-3">
											<div class="grid gap-1">
												<Label for={`method-wallet-${draft.id}`}>
													{t('payments.paysInto')}
												</Label>
												<Select.Root type="single" bind:value={draft.walletId}>
													<Select.Trigger id={`method-wallet-${draft.id}`} class="w-48">
														{data.wallets.find((item) => item.id === draft.walletId)?.name ??
															t('payments.selectWallet')}
													</Select.Trigger>
													<Select.Content>
														{#each data.wallets as item (item.id)}
															<Select.Item value={item.id} label={walletLabel(item)} />
														{/each}
													</Select.Content>
												</Select.Root>
											</div>
											<label class="flex h-9 items-center gap-2 text-sm">
												<input
													id={`method-active-${draft.id}`}
													type="checkbox"
													class="size-4 accent-primary"
													bind:checked={draft.isActive}
												/>
												<span>{t(activeLabelKey(draft.isActive))}</span>
											</label>
										</div>
										{#if editError && editErrorTarget.kind === 'method' && editErrorTarget.id === draft.id}
											<p class="text-sm text-destructive" role="alert">{editError}</p>
										{/if}
									</li>
								{/each}
								{#each newMethodDrafts as draft (draft.key)}
									<li class="grid gap-2 px-3 py-3" data-new-method-draft={draft.key}>
										<div class="grid min-w-0 gap-1">
											<Label for={`new-method-name-${draft.key}`}>
												{t('payments.methodName')}
											</Label>
											<Input
												id={`new-method-name-${draft.key}`}
												bind:value={draft.name}
												placeholder={t('payments.methodPlaceholder')}
												maxlength={120}
											/>
										</div>
										<div class="flex flex-wrap items-end gap-3">
											<div class="grid gap-1">
												<Label for={`new-method-wallet-${draft.key}`}>
													{t('payments.paysInto')}
												</Label>
												<Select.Root type="single" bind:value={draft.walletId}>
													<Select.Trigger id={`new-method-wallet-${draft.key}`} class="w-48">
														{data.wallets.find((item) => item.id === draft.walletId)?.name ??
															t('payments.selectWallet')}
													</Select.Trigger>
													<Select.Content>
														{#each data.wallets as item (item.id)}
															<Select.Item value={item.id} label={walletLabel(item)} />
														{/each}
													</Select.Content>
												</Select.Root>
											</div>
											<Button
												type="button"
												size="sm"
												variant="ghost"
												disabled={busy}
												onclick={() => removeNewMethodDraft(draft.key)}
											>
												{t('common.remove')}
											</Button>
										</div>
										{#if editError && editErrorTarget.kind === 'newMethod' && editErrorTarget.key === draft.key}
											<p class="text-sm text-destructive" role="alert">{editError}</p>
										{/if}
									</li>
								{/each}
							</ul>
						{/if}

						<Button
							type="button"
							size="sm"
							variant="outline"
							class="mt-3"
							disabled={busy}
							onclick={() => addNewMethodDraft(wallet.id)}
						>
							{t('payments.addMethod')}
						</Button>
						<p class="mt-2 text-xs text-muted-foreground">{t('payments.methodsNote')}</p>
					</section>

					<div class="flex flex-wrap items-center justify-end gap-2 border-t border-border pt-4">
						<Button type="button" variant="ghost" disabled={busy} onclick={cancelEdit}>
							{t('common.cancel')}
						</Button>
						<Button type="submit" disabled={busy}>{t('common.save')}</Button>
					</div>
				</form>
			{:else}
				<SheetHeader class="gap-0 border-b border-border px-5 py-4 pr-12">
					<div class="flex items-start justify-between gap-4">
						<div class="flex min-w-0 flex-wrap items-center gap-2">
							<SheetTitle class="text-base font-semibold [overflow-wrap:anywhere]">
								{wallet.name}
							</SheetTitle>
							<Badge
								variant={wallet.is_active ? 'outline' : 'secondary'}
								class={cn(
									wallet.is_active && 'border-primary/40 bg-primary/10 text-primary'
								)}
							>
								{t(activeLabelKey(wallet.is_active))}
							</Badge>
						</div>
						<div class="flex-none text-right">
							<div class="text-[0.68rem] tracking-[0.05em] text-muted-foreground uppercase">
								{t('common.balance')}
							</div>
							<div
								class={cn(
									'text-lg font-semibold tabular-nums',
									isNegative(wallet.balance) && 'text-destructive'
								)}
							>
								{formatMoney(wallet.balance)}
							</div>
						</div>
					</div>

					<div class="mt-3 flex flex-wrap items-center gap-2">
						<Button size="sm" variant="outline" onclick={() => startWalletEdit(wallet)}>
							{t('common.edit')}
						</Button>
						<Button
							size="sm"
							variant="outline"
							disabled={busy}
							onclick={() => (movementOpen = !movementOpen)}
						>
							{movementOpen ? t('common.cancel') : t('payments.recordMovement')}
						</Button>
						{#if wallet.is_active && openWalletActiveMethods.length > 0}
							<Button
								size="sm"
								variant="outline"
								disabled={busy}
								onclick={() => (quickExpenseOpen = true)}
								data-testid="wallet-quick-expense-btn"
							>
								{t('payments.quickExpense')}
							</Button>
						{/if}
						{#if wallet.is_active}
							{#if deactivateWalletId === wallet.id}
								<Button
									size="sm"
									variant="destructive"
									disabled={busy}
									onclick={() => setWalletActive(wallet, false)}
								>
									{t('common.confirmDeactivation')}
								</Button>
								<Button
									size="sm"
									variant="ghost"
									onclick={() => (deactivateWalletId = null)}
								>
									{t('common.cancel')}
								</Button>
							{:else}
								<Button
									size="sm"
									variant="destructive"
									onclick={() => (deactivateWalletId = wallet.id)}
								>
									{t('common.deactivate')}
								</Button>
							{/if}
						{:else}
							<Button
								size="sm"
								variant="outline"
								disabled={busy}
								onclick={() => setWalletActive(wallet, true)}
							>
								{t('common.activate')}
							</Button>
						{/if}
					</div>

					{#if walletActionError}
						<p class="mt-2 text-sm text-destructive" role="alert">{walletActionError}</p>
					{/if}

					<section class="mt-4 border-t border-border pt-3" aria-labelledby="wallet-methods-heading">
						<div class="mb-2 flex items-baseline justify-between gap-3">
							<h3 id="wallet-methods-heading" class="text-sm font-semibold">
								{t('payments.methods')}
							</h3>
							<span class="text-xs whitespace-nowrap text-muted-foreground tabular-nums">
								{tp('payments.methodTotal', openWalletMethods.length)}
							</span>
						</div>

						{#if openWalletMethods.length === 0}
							<p class="rounded-lg border border-border p-4 text-center text-xs text-muted-foreground">
								{t('payments.methodsEmpty')}
							</p>
						{:else}
							<ul class="divide-y divide-border overflow-hidden rounded-lg border border-border">
								{#each openWalletMethods as method (method.id)}
									<li
										class={cn('px-3 py-2', !method.is_active && 'bg-muted/20')}
										data-method-id={method.id}
									>
										<div class="flex flex-wrap items-center gap-2">
											<span class="min-w-0 flex-1 text-sm font-medium [overflow-wrap:anywhere]">
												{method.name}
											</span>
											<Badge
												variant={method.is_active ? 'outline' : 'secondary'}
												class={cn(
													'flex-none',
													method.is_active && 'border-primary/40 bg-primary/10 text-primary'
												)}
											>
												{t(activeLabelKey(method.is_active))}
											</Badge>
										</div>
									</li>
								{/each}
							</ul>
						{/if}

						<p class="mt-2 text-xs text-muted-foreground">{t('payments.methodsNote')}</p>
					</section>
				</SheetHeader>

				{#if movementOpen}
					<div class="border-b border-border px-5 py-4">
						<form
							class="flex flex-wrap items-end gap-3"
							onsubmit={(event) => recordMovement(wallet, event)}
						>
							<div class="grid gap-1">
								<Label for={`movement-kind-${wallet.id}`}>{t('payments.kind')}</Label>
								<Select.Root type="single" bind:value={movementKind}>
									<Select.Trigger id={`movement-kind-${wallet.id}`} class="w-44">
										{manualKindLabel()}
									</Select.Trigger>
									<Select.Content>
										{#each MANUAL_KINDS as kind (kind.value)}
											<Select.Item value={kind.value} label={t(kind.labelKey)} />
										{/each}
									</Select.Content>
								</Select.Root>
							</div>
							<div class="grid gap-1">
								<Label for={`movement-amount-${wallet.id}`}>{t('payments.amount')}</Label>
								<Input
									id={`movement-amount-${wallet.id}`}
									bind:value={movementAmount}
									inputmode="decimal"
									placeholder="0.00"
									class="w-32"
								/>
							</div>
							<div class="grid min-w-0 flex-1 gap-1">
								<Label for={`movement-note-${wallet.id}`}>{t('payments.noteOptional')}</Label>
								<Input
									id={`movement-note-${wallet.id}`}
									bind:value={movementNote}
									maxlength={200}
									placeholder={t('common.optional')}
								/>
							</div>
							<Button type="submit" size="sm" disabled={busy}>
								{t('payments.recordMovement')}
							</Button>
							<Button
								type="button"
								size="sm"
								variant="ghost"
								disabled={busy}
								onclick={() => {
									movementOpen = false;
									movementError = null;
							}}
							>
								{t('common.cancel')}
							</Button>
							{#if movementError}
								<p class="w-full text-sm text-destructive" role="alert">{movementError}</p>
							{/if}
						</form>
						<p class="mt-2 text-xs text-muted-foreground">{t('payments.saleOnly')}</p>
					</div>
				{/if}

				<div class="px-5 py-4">
					<section aria-labelledby="wallet-ledger-heading">
						<div class="mb-2 flex flex-wrap items-baseline justify-between gap-2">
							<div>
								<h3 id="wallet-ledger-heading" class="text-sm font-semibold">
									{t('payments.recentMovements')}
								</h3>
								<p class="text-xs text-muted-foreground">
									{t('payments.newestFirstUpTo', { limit: MOVEMENT_LIMIT })}
								</p>
							</div>
						</div>

						{#if movementsLoading}
							<p class="text-sm text-muted-foreground">{t('payments.loadingMovements')}</p>
						{:else if movementsError}
							<p class="text-sm text-destructive" role="alert">{movementsError}</p>
						{:else if ledger.rows.length === 0}
							<p class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
								{t('payments.noMovements')}
							</p>
						{:else}
							<div class="overflow-x-auto rounded-lg border border-border bg-background">
								<Table>
									<TableHeader>
										<TableRow>
											<TableHead>{t('common.when')}</TableHead>
											<TableHead>{t('payments.concept')}</TableHead>
											<TableHead>{t('common.type')}</TableHead>
											<TableHead class="text-right">{t('payments.amount')}</TableHead>
											<TableHead class="text-right">{t('common.balance')}</TableHead>
										</TableRow>
									</TableHeader>
									<TableBody>
										{#each ledger.rows as row (row.movement.id)}
											{@const movement = row.movement}
											{@const payrollRedacted = isPayrollWalletMovementRedacted(movement, role)}
											{@const movementDoc = resolveWalletMovementDocument(movement, role)}
											{@const movementDocNumber = movementDoc
												? formatDocNumber(movementDoc.kind, movementDoc.docNumber)
												: null}
											{@const payrollSource = resolveWalletMovementPayrollSource(movement, role)}
											{@const expenseSource = walletMovementExpenseSource(movement)}
											{@const negative = isNegative(movement.signed_amount)}
											<TableRow>
												<TableCell class="align-top text-xs whitespace-nowrap text-muted-foreground tabular-nums">
													<div>{formatDateTime(movement.created_at)}</div>
													{#if movement.operator}
														<div class="text-[10px]">{movement.operator.display_name}</div>
													{/if}
												</TableCell>
												<TableCell class="min-w-[13rem] align-top whitespace-normal">
													<div class="flex flex-wrap items-center gap-1.5">
														{#if movementDocNumber}
															{#if payrollSource}
																<button
																	type="button"
																	class="rounded-sm font-mono text-[10px] font-medium tabular-nums text-primary underline-offset-2 hover:underline focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
																	onclick={() => (inspectSource = payrollSource)}
																	aria-label={`${t('payroll.openDetail')}: ${movementDocNumber}`}
																	title={t('payroll.openDetail')}
																	data-testid="wallet-movement-payroll-doc"
																>
																	{movementDocNumber}
																</button>
															{:else}
																<Badge
																	variant="secondary"
																	class="font-mono text-[10px] tabular-nums"
																>
																	{movementDocNumber}
																</Badge>
															{/if}
														{/if}
														{#if movement.reference_number}
															<span class="font-mono text-[11px] text-muted-foreground">
																{t('common.reference')}: {movement.reference_number}
															</span>
														{/if}
														{#if expenseSource}
															<button
																type="button"
																class="rounded-sm text-[11px] font-medium text-primary underline-offset-2 hover:underline focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
																title={t('payments.viewExpense')}
																aria-label={t('payments.viewExpense')}
																onclick={() => (inspectSource = expenseSource)}
															>
																{t('payments.viewExpense')}
															</button>
														{/if}
													</div>
													<p class="mt-0.5 text-xs text-muted-foreground">
														{#if role === 'owner' && isPayrollWalletMovement(movement) && movement.employee_name}
															<span class="font-medium text-foreground">
																{movement.employee_name}
															</span>
															<span> · </span>
														{/if}
														{movement.note ?? t('common.none')}
													</p>
												</TableCell>
												<TableCell class="align-top">
													<Badge
														variant="outline"
														class={cn(
															'text-[10px] uppercase',
															negative
																? 'border-destructive/40 bg-destructive/10 text-destructive'
																: 'border-primary/40 bg-primary/10 text-primary'
														)}
													>
														{t(movementKindLabel(movement, payrollRedacted))}
													</Badge>
												</TableCell>
												<TableCell
													class={cn(
														'text-right align-top font-medium whitespace-nowrap tabular-nums',
														negative && 'text-destructive'
													)}
												>
													{formatMoney(movement.signed_amount)}
												</TableCell>
												<TableCell
													class={cn(
														'text-right align-top font-semibold whitespace-nowrap tabular-nums',
														isNegative(row.runningBalance) && 'text-destructive'
													)}
												>
													{formatMoney(row.runningBalance)}
												</TableCell>
											</TableRow>
										{/each}
									</TableBody>
								</Table>
							</div>
							{#if ledger.truncated}
								<p class="mt-2 text-xs text-muted-foreground">
									{t('payments.movementsTruncated', { limit: MOVEMENT_LIMIT })}
								</p>
							{/if}
						{/if}
					</section>
					<p class="mt-1 text-xs text-muted-foreground">{t('payments.ledgerNote')}</p>
				</div>
			{/if}
		{/if}
	</SheetContent>
</Sheet>

<Dialog
	open={inspectSource !== null}
	onOpenChange={(next) => !next && (inspectSource = null)}
>
	<DialogContent
		class="max-h-[90vh] overflow-y-auto gap-0 p-0 sm:max-w-[640px]"
		data-slot="wallet-expense-detail-dialog"
	>
		<DialogHeader class="sr-only">
			<DialogTitle>
				{inspectSource?.kind === 'payroll_settlement'
					? t('payroll.detail.title')
					: t('expenses.detail.title')}
			</DialogTitle>
			<DialogDescription>
				{inspectSource?.kind === 'payroll_settlement'
					? t('payroll.openDetail')
					: t('payments.viewExpense')}
			</DialogDescription>
		</DialogHeader>
		{#if inspectSource}
			<MovementDocumentDetail source={inspectSource} role={role} />
		{/if}
	</DialogContent>
</Dialog>

<WalletQuickExpenseDialog
	open={quickExpenseOpen}
	wallet={openWallet}
	activeMethods={openWalletActiveMethods}
	onClose={() => (quickExpenseOpen = false)}
	onCreated={onQuickExpenseCreated}
/>
