<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import {
		api,
		ApiError,
		type PaymentMethod,
		type Wallet,
		type WalletMovement,
		type WalletMovementKind
	} from '$lib/api/client';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Select from '$lib/components/ui/select';
	import type { MessagesKey } from '$lib/i18n/en.ts';
	import { activeLabelKey } from '$lib/i18n/enums.ts';
	import {
		formatDateTime,
		formatDocNumber,
		formatMoney,
		t,
		tp
	} from '$lib/i18n/index.svelte.ts';
	import { normalizeDecimalInput } from '$lib/money';
	import { cn } from '$lib/utils';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';

	let { data } = $props();

	// `sale_payment` and `sale_refund` are deliberately absent: that money only
	// moves by charging a sale or returning one. The server rejects them here,
	// and the form does not offer them.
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
		| 'reversal_in'
		| 'reversal_out'
	>;
	const MANUAL_KINDS: { value: ManualKind; labelKey: MessagesKey }[] = [
		{ value: 'expense', labelKey: 'enums.walletMovementKind.expense' },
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
		expense: 'enums.walletMovementKind.expense',
		adjustment_in: 'enums.walletMovementKind.adjustmentIn',
		adjustment_out: 'enums.walletMovementKind.adjustmentOut',
		reversal_in: 'enums.walletMovementKind.reversalIn',
		reversal_out: 'enums.walletMovementKind.reversalOut'
	};
	// The endpoint caps at 200; 50 is the same recent-history window the product
	// drawer shows. A full page is disclosed as possibly incomplete.
	const MOVEMENT_LIMIT = 50;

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
				'enums.walletMovementKind.expense'
		);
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
	let editWalletId = $state<string | null>(null);
	let editWalletName = $state('');
	let deactivateWalletId = $state<string | null>(null);
	let openWalletId = $state<string | null>(null);
	let movements = $state<Record<string, WalletMovement[]>>({});
	let movementsLoading = $state(false);
	let movementsError = $state<string | null>(null);
	let movementKind = $state<ManualKind>('expense');
	let movementAmount = $state('');
	let movementNote = $state('');
	let movementError = $state<string | null>(null);

	// --- Payment method state ---
	let createMethodName = $state('');
	let createMethodWalletId = $state('');
	let methodError = $state<string | null>(null);
	let editMethodId = $state<string | null>(null);
	let editMethodName = $state('');
	let editMethodWalletId = $state('');
	let deactivateMethodId = $state<string | null>(null);

	function startWalletEdit(wallet: Wallet) {
		editMethodId = null;
		deactivateWalletId = null;
		editWalletId = wallet.id;
		editWalletName = wallet.name;
		walletError = null;
	}

	async function createWallet(event: SubmitEvent) {
		event.preventDefault();
		await run(async () => {
			await api.createWallet(createWalletName);
			createWalletName = '';
			await invalidateAll();
		}, (message) => (walletError = message), 'payments.walletCreateFailed');
	}

	async function saveWallet(wallet: Wallet, event: SubmitEvent) {
		event.preventDefault();
		await run(async () => {
			await api.updateWallet(wallet.id, { name: editWalletName });
			editWalletId = null;
			await invalidateAll();
		}, (message) => (walletError = message), 'payments.walletRenameFailed');
	}

	async function setWalletActive(wallet: Wallet, isActive: boolean) {
		await run(async () => {
			await api.updateWallet(wallet.id, { is_active: isActive });
			deactivateWalletId = null;
			await invalidateAll();
		}, (message) => (walletError = message), 'payments.walletStatusFailed');
	}

	async function toggleMovements(wallet: Wallet) {
		if (openWalletId === wallet.id) {
			openWalletId = null;
			return;
		}
		openWalletId = wallet.id;
		movementsError = null;
		movementError = null;
		movementAmount = '';
		movementNote = '';
		movementKind = 'expense';
		movementsLoading = true;
		try {
			movements[wallet.id] = await api.listWalletMovements(wallet.id, MOVEMENT_LIMIT);
		} catch (error) {
			movementsError = failure(error, 'payments.movementsLoadFailed');
		} finally {
			movementsLoading = false;
		}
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
			movementAmount = '';
			movementNote = '';
			// Refresh the panel from the API: the movement list is the evidence
			// behind the balance the table shows after `invalidateAll()`.
			movements[wallet.id] = await api.listWalletMovements(wallet.id, MOVEMENT_LIMIT);
			await invalidateAll();
		}, (message) => (movementError = message), 'payments.movementRecordFailed');
	}

	function startMethodEdit(method: PaymentMethod) {
		editWalletId = null;
		deactivateMethodId = null;
		editMethodId = method.id;
		editMethodName = method.name;
		editMethodWalletId = method.wallet_id;
		methodError = null;
	}

	async function createMethod(event: SubmitEvent) {
		event.preventDefault();
		await run(async () => {
			await api.createPaymentMethod({
				name: createMethodName,
				wallet_id: createMethodWalletId
			});
			createMethodName = '';
			await invalidateAll();
		}, (message) => (methodError = message), 'payments.methodCreateFailed');
	}

	async function saveMethod(method: PaymentMethod, event: SubmitEvent) {
		event.preventDefault();
		await run(async () => {
			await api.updatePaymentMethod(method.id, {
				name: editMethodName,
				wallet_id: editMethodWalletId
			});
			editMethodId = null;
			await invalidateAll();
		}, (message) => (methodError = message), 'payments.methodUpdateFailed');
	}

	async function setMethodActive(method: PaymentMethod, isActive: boolean) {
		await run(async () => {
			await api.updatePaymentMethod(method.id, { is_active: isActive });
			deactivateMethodId = null;
			await invalidateAll();
		}, (message) => (methodError = message), 'payments.methodStatusFailed');
	}
</script>

<div class="mb-4">
	<h1 class="text-xl font-semibold tracking-tight">{t('payments.title')}</h1>
	<p class="mt-1 text-sm text-muted-foreground">
		{t('payments.description')}
	</p>
</div>

<section class="mb-8">
	<div class="mb-3 flex items-center justify-between gap-4">
		<h2 class="text-lg font-semibold">{t('payments.wallets')}</h2>
		<span class="text-sm text-muted-foreground">
			{tp('payments.walletTotal', data.wallets.length)}
		</span>
	</div>

	<form class="mb-4 flex flex-wrap items-end gap-3" onsubmit={createWallet}>
		<div class="grid gap-1">
			<Label for="new-wallet">{t('payments.newWallet')}</Label>
			<Input
				id="new-wallet"
				bind:value={createWalletName}
				placeholder={t('payments.walletPlaceholder')}
				maxlength={120}
			/>
		</div>
		<Button type="submit" size="sm" disabled={busy}>{t('payments.createWallet')}</Button>
	</form>

	{#if walletError}
		<p class="mb-3 text-sm text-destructive" role="alert">{walletError}</p>
	{/if}

	{#if data.wallets.length === 0}
		<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
			{t('payments.walletsEmpty')}
		</div>
	{:else}
		<div class="overflow-hidden rounded-lg border border-border">
			<Table>
				<TableHeader>
					<TableRow>
						<TableHead>{t('common.name')}</TableHead>
						<TableHead class="text-right">{t('common.balance')}</TableHead>
						<TableHead>{t('common.status')}</TableHead>
						<TableHead class="text-right">{t('common.actions')}</TableHead>
					</TableRow>
				</TableHeader>
				<TableBody>
					{#each data.wallets as wallet (wallet.id)}
						<TableRow>
							<TableCell class="font-medium">{wallet.name}</TableCell>
							<TableCell
								class={cn(
									'text-right tabular-nums',
									isNegative(wallet.balance) && 'text-destructive'
								)}
							>
								{formatMoney(wallet.balance)}
							</TableCell>
							<TableCell>
								<Badge variant={wallet.is_active ? 'outline' : 'secondary'}>
									{t(activeLabelKey(wallet.is_active))}
								</Badge>
							</TableCell>
							<TableCell class="text-right">
								<div class="flex flex-wrap justify-end gap-1">
									{#if editWalletId === wallet.id}
										<Button
											type="button"
											size="sm"
											variant="ghost"
											onclick={() => (editWalletId = null)}>{t('common.cancel')}</Button>
										>
									{:else}
										<Button size="sm" variant="outline" onclick={() => startWalletEdit(wallet)}>
											{t('payments.rename')}
										</Button>
									{/if}
									<Button
										size="sm"
										variant="outline"
										disabled={busy || movementsLoading}
										onclick={() => toggleMovements(wallet)}
									>
										{openWalletId === wallet.id ? t('payments.hideMovements') : t('payments.movements')}
									</Button>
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
												onclick={() => (deactivateWalletId = null)}>{t('common.cancel')}</Button>
											>
										{:else}
											<Button
												size="sm"
												variant="destructive"
												onclick={() => (deactivateWalletId = wallet.id)}>{t('common.deactivate')}</Button>
											>
										{/if}
									{:else}
										<Button
											size="sm"
											variant="outline"
											disabled={busy}
											onclick={() => setWalletActive(wallet, true)}>{t('common.activate')}</Button>
										>
									{/if}
								</div>
							</TableCell>
						</TableRow>

						{#if editWalletId === wallet.id}
							<TableRow>
								<TableCell colspan={4} class="whitespace-normal">
									<form
										class="flex flex-wrap items-end gap-3 py-2"
										onsubmit={(event) => saveWallet(wallet, event)}
									>
										<div class="grid gap-1">
											<Label for={`wallet-name-${wallet.id}`}>{t('payments.walletName')}</Label>
											<Input
												id={`wallet-name-${wallet.id}`}
												bind:value={editWalletName}
												maxlength={120}
											/>
										</div>
										<Button type="submit" size="sm" disabled={busy}>{t('payments.saveName')}</Button>
									</form>
								</TableCell>
							</TableRow>
						{/if}

						{#if openWalletId === wallet.id}
							<TableRow>
								<TableCell colspan={4} class="whitespace-normal">
									<div class="space-y-3 py-3">
										<div class="flex flex-wrap items-center justify-between gap-2">
											<h3 class="text-sm font-medium">{t('payments.recentMovements')}</h3>
											<span class="text-xs text-muted-foreground">
												{t('payments.newestFirstUpTo', { limit: MOVEMENT_LIMIT })}
											</span>
										</div>

										{#if movementsLoading}
											<p class="text-sm text-muted-foreground">{t('payments.loadingMovements')}</p>
										{:else if movementsError}
											<p class="text-sm text-destructive" role="alert">{movementsError}</p>
										{:else if (movements[wallet.id]?.length ?? 0) === 0}
											<p class="text-sm text-muted-foreground">{t('payments.noMovements')}</p>
										{:else}
											<ul class="space-y-2">
												{#each movements[wallet.id] ?? [] as movement (movement.id)}
													{@const paymentDocNumber = formatDocNumber(
														'payment',
														movement.payment_doc_number
													)}
													<li
														class="flex flex-wrap items-start justify-between gap-2 border-b pb-2 last:border-b-0"
													>
														<div class="min-w-0">
															<div class="flex flex-wrap items-center gap-1.5">
																<Badge variant="outline" class="text-[10px] uppercase">
																	{t(KIND_LABELS[movement.kind])}
																</Badge>
																{#if paymentDocNumber}
																	<Badge
																		variant="secondary"
																		class="font-mono text-[10px] tabular-nums"
																	>
																		{paymentDocNumber}
																	</Badge>
																{/if}
																{#if movement.reference_number}
																	<span class="font-mono text-[11px] text-muted-foreground">
																		{t('common.reference')}: {movement.reference_number}
																	</span>
																{/if}
															</div>
															<p class="mt-1 text-xs text-muted-foreground">
																{movement.note ?? t('common.none')}
															</p>
															<p class="text-[10px] text-muted-foreground">
																{formatDateTime(movement.created_at)}{#if movement.operator} · {movement.operator.display_name}{/if}
															</p>
														</div>
														<div class="text-right">
															<p
																class="tabular-nums text-sm font-medium"
																class:text-destructive={isNegative(movement.signed_amount)}
															>
																{formatMoney(movement.signed_amount)}
															</p>
															<p class="text-[10px] text-muted-foreground tabular-nums">
																{formatMoney(movement.amount)}
															</p>
														</div>
													</li>
												{/each}
											</ul>
											{#if (movements[wallet.id]?.length ?? 0) >= MOVEMENT_LIMIT}
												<p class="text-xs text-muted-foreground">
													{t('payments.movementsTruncated', { limit: MOVEMENT_LIMIT })}
												</p>
											{/if}
										{/if}

										<form
											class="flex flex-wrap items-end gap-3 border-t pt-3"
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
											<div class="grid gap-1">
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
											{#if movementError}
												<p class="w-full text-sm text-destructive" role="alert">
													{movementError}
												</p>
											{/if}
										</form>
										<p class="text-xs text-muted-foreground">
											{t('payments.saleOnly')}
										</p>
									</div>
								</TableCell>
							</TableRow>
						{/if}
					{/each}
				</TableBody>
			</Table>
		</div>
	{/if}
</section>

<section>
	<div class="mb-3 flex items-center justify-between gap-4">
		<h2 class="text-lg font-semibold">{t('payments.methods')}</h2>
		<span class="text-sm text-muted-foreground">
			{tp('payments.methodTotal', data.methods.length)}
		</span>
	</div>

	<form class="mb-4 flex flex-wrap items-end gap-3" onsubmit={createMethod}>
		<div class="grid gap-1">
			<Label for="new-method">{t('payments.newMethod')}</Label>
			<Input
				id="new-method"
				bind:value={createMethodName}
				placeholder={t('payments.methodPlaceholder')}
				maxlength={120}
			/>
		</div>
		<div class="grid gap-1">
			<Label for="new-method-wallet">{t('payments.paysInto')}</Label>
			<Select.Root type="single" bind:value={createMethodWalletId}>
				<Select.Trigger id="new-method-wallet" class="w-56">
					{data.wallets.find((wallet) => wallet.id === createMethodWalletId)?.name ??
						t('payments.selectWallet')}
				</Select.Trigger>
				<Select.Content>
					{#each data.wallets as wallet (wallet.id)}
						<Select.Item value={wallet.id} label={walletLabel(wallet)} />
					{/each}
				</Select.Content>
			</Select.Root>
		</div>
		<Button type="submit" size="sm" disabled={busy}>{t('payments.createMethod')}</Button>
	</form>

	{#if methodError}
		<p class="mb-3 text-sm text-destructive" role="alert">{methodError}</p>
	{/if}

	{#if data.methods.length === 0}
		<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
			{t('payments.methodsEmpty')}
		</div>
	{:else}
		<div class="overflow-hidden rounded-lg border border-border">
			<Table>
				<TableHeader>
					<TableRow>
						<TableHead>{t('common.name')}</TableHead>
						<TableHead>{t('payments.paysInto')}</TableHead>
						<TableHead>{t('common.status')}</TableHead>
						<TableHead class="text-right">{t('common.actions')}</TableHead>
					</TableRow>
				</TableHeader>
				<TableBody>
					{#each data.methods as method (method.id)}
						<TableRow>
							<TableCell class="font-medium">{method.name}</TableCell>
							<TableCell class="text-muted-foreground">{method.wallet_name}</TableCell>
							<TableCell>
								<Badge variant={method.is_active ? 'outline' : 'secondary'}>
									{t(activeLabelKey(method.is_active))}
								</Badge>
							</TableCell>
							<TableCell class="text-right">
								<div class="flex flex-wrap justify-end gap-1">
									{#if editMethodId === method.id}
										<Button
											type="button"
											size="sm"
											variant="ghost"
											onclick={() => (editMethodId = null)}>{t('common.cancel')}</Button>
										>
									{:else}
										<Button size="sm" variant="outline" onclick={() => startMethodEdit(method)}>
											{t('common.edit')}
										</Button>
									{/if}
									{#if method.is_active}
										{#if deactivateMethodId === method.id}
											<Button
												size="sm"
												variant="destructive"
												disabled={busy}
												onclick={() => setMethodActive(method, false)}
											>
												{t('common.confirmDeactivation')}
											</Button>
											<Button
												size="sm"
												variant="ghost"
												onclick={() => (deactivateMethodId = null)}>{t('common.cancel')}</Button>
											>
										{:else}
											<Button
												size="sm"
												variant="destructive"
												onclick={() => (deactivateMethodId = method.id)}>{t('common.deactivate')}</Button>
											>
										{/if}
									{:else}
										<Button
											size="sm"
											variant="outline"
											disabled={busy}
											onclick={() => setMethodActive(method, true)}>{t('common.activate')}</Button>
										>
									{/if}
								</div>
							</TableCell>
						</TableRow>

						{#if editMethodId === method.id}
							<TableRow>
								<TableCell colspan={4} class="whitespace-normal">
									<form
										class="flex flex-wrap items-end gap-3 py-2"
										onsubmit={(event) => saveMethod(method, event)}
									>
										<div class="grid gap-1">
											<Label for={`method-name-${method.id}`}>{t('payments.methodName')}</Label>
											<Input
												id={`method-name-${method.id}`}
												bind:value={editMethodName}
												maxlength={120}
											/>
										</div>
										<div class="grid gap-1">
											<Label for={`method-wallet-${method.id}`}>{t('payments.paysInto')}</Label>
											<Select.Root type="single" bind:value={editMethodWalletId}>
												<Select.Trigger id={`method-wallet-${method.id}`} class="w-56">
													{data.wallets.find((wallet) => wallet.id === editMethodWalletId)
														?.name ?? t('payments.selectWallet')}
												</Select.Trigger>
												<Select.Content>
													{#each data.wallets as wallet (wallet.id)}
														<Select.Item value={wallet.id} label={walletLabel(wallet)} />
													{/each}
												</Select.Content>
											</Select.Root>
										</div>
										<Button type="submit" size="sm" disabled={busy}>{t('common.save')}</Button>
									</form>
								</TableCell>
							</TableRow>
						{/if}
					{/each}
				</TableBody>
			</Table>
		</div>
	{/if}

	<p class="mt-3 text-sm text-muted-foreground">
		{t('payments.methodsNote')}
	</p>
</section>
