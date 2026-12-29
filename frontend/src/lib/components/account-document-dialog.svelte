<script lang="ts">
	import {
		api,
		ApiError,
		type AccountStatementEntry,
		type CreditNote,
		type DebitNote,
		type OutstandingPurchase,
		type OutstandingSale,
		type PaymentMethod,
		type Purchase,
		type PurchaseReturn,
		type ReceiptLog,
		type Role,
		type Sale,
		type SupplierAccountStatementEntry,
		type SupplierPaymentLog
	} from '$lib/api/client';
	import ReversalDialog from '$lib/components/reversal-dialog.svelte';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import {
		Dialog,
		DialogContent,
		DialogDescription,
		DialogFooter,
		DialogHeader,
		DialogTitle
	} from '$lib/components/ui/dialog';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import {
		currentLocale,
		formatDateTime,
		formatDocNumber,
		formatMoney,
		formatNumber,
		t
	} from '$lib/i18n/index.svelte.ts';
	import PdfActions from '$lib/components/pdf-actions.svelte';
	import { formatIsoDate, isOverdueDate, todayInTimezone } from '$lib/dates';
	import {
		commercialPdfPath,
		customerDebitNotePdfPath,
		customerReceiptPdfPath,
		isCommercialPdfAvailable,
		salePdfPath,
		supplierPaymentPdfPath
	} from '$lib/pdf';
	import { formatUnpaidPercent } from '$lib/price-updates';
	import { currentTimezone } from '$lib/settings.svelte.ts';
	import type { MessagesKey } from '$lib/i18n/en.ts';

	const todayIso = $derived(todayInTimezone(currentTimezone()));

	export type AccountDocumentTarget =
		| {
				party: 'customer';
				customerId: string;
				entry: AccountStatementEntry;
				openSale: OutstandingSale | null;
		  }
		| {
				party: 'supplier';
				supplierId: string;
				entry: SupplierAccountStatementEntry;
				openPurchase: OutstandingPurchase | null;
		  };

	type LoadedDocument =
		| { kind: 'sale'; sale: Sale; openSale: OutstandingSale | null }
		| { kind: 'credit_note'; note: CreditNote | null; saleId: string; saleDocNumber: number | null }
		| { kind: 'debit_note'; note: DebitNote | null }
		| { kind: 'receipt'; receipt: ReceiptLog | null; methodName: string | null; walletName: string | null }
		| { kind: 'purchase'; purchase: Purchase; openPurchase: OutstandingPurchase | null }
		| {
				kind: 'purchase_return';
				ret: PurchaseReturn | null;
				purchaseId: string;
				purchaseDocNumber: number | null;
		  }
		| {
				kind: 'supplier_payment';
				payment: SupplierPaymentLog | null;
				methodName: string | null;
				walletName: string | null;
		  }
		| { kind: 'entry_only' };

	let {
		target,
		role = null,
		onClose,
		onMutated
	}: {
		target: AccountDocumentTarget | null;
		role?: Role | null;
		onClose: () => void;
		onMutated?: () => void | Promise<void>;
	} = $props();

	let loading = $state(false);
	let loadError = $state<string | null>(null);
	let loaded = $state<LoadedDocument | null>(null);
	let loadSeq = 0;
	let reverseKind = $state<'credit_note' | 'purchase_return' | 'debit_note' | null>(null);

	const headerReversed = $derived.by(() => {
		if (!target) return false;
		if (target.entry.is_reversed) return true;
		if (loaded?.kind === 'credit_note' && loaded.note?.is_reversed) return true;
		if (loaded?.kind === 'debit_note' && loaded.note?.is_reversed) return true;
		if (loaded?.kind === 'purchase_return' && loaded.ret?.is_reversed) return true;
		if (loaded?.kind === 'receipt' && loaded.receipt?.is_reversed) return true;
		if (loaded?.kind === 'supplier_payment' && loaded.payment?.is_reversed) return true;
		return false;
	});

	function reversalFailure(error: unknown): string {
		if (error instanceof ApiError) {
			if (error.problem?.detail) return error.problem.detail;
			if (error.status === 404) return t('reversal.notFound');
			if (error.status === 409) return t('reversal.conflict');
			return t('reversal.failed', { status: error.status });
		}
		return t('reversal.networkFailed');
	}

	async function confirmReverse(reason: string) {
		if (reverseKind === 'credit_note' && loaded?.kind === 'credit_note' && loaded.note) {
			let updated: CreditNote;
			try {
				updated = await api.reverseCreditNote(loaded.note.id, { reason });
			} catch (error) {
				throw new Error(reversalFailure(error));
			}
			loaded = { ...loaded, note: updated };
		} else if (
			reverseKind === 'purchase_return' &&
			loaded?.kind === 'purchase_return' &&
			loaded.ret
		) {
			let updated: PurchaseReturn;
			try {
				updated = await api.reversePurchaseReturn(loaded.ret.id, { reason });
			} catch (error) {
				throw new Error(reversalFailure(error));
			}
			loaded = { ...loaded, ret: updated };
		} else if (
			reverseKind === 'debit_note' &&
			loaded?.kind === 'debit_note' &&
			loaded.note &&
			target !== null &&
			target.party === 'customer'
		) {
			let updated: DebitNote;
			try {
				updated = await api.reverseCustomerDebitNote(target.customerId, loaded.note.id, {
					reason
				});
			} catch (error) {
				throw new Error(reversalFailure(error));
			}
			loaded = { ...loaded, note: updated };
		} else {
			return;
		}
		reverseKind = null;
		try {
			await onMutated?.();
		} catch {
			// The dialog shows the reversed document; a panel refresh failure is non-fatal.
		}
	}

	function failure(error: unknown, fallback: MessagesKey): string {
		if (error instanceof ApiError) {
			return error.problem?.detail ?? t('account.serverRejected', { status: error.status });
		}
		return t(fallback);
	}

	/** A money amount for display; inputs and the API keep the canonical form. */
	function signedMoney(value: string): string {
		const formatted = formatMoney(value);
		return formatted.startsWith('-') || formatted.startsWith('+') ? formatted : `+${formatted}`;
	}

	/** A quantity keeps up to three decimals and is never padded like money. */
	function quantityLabel(raw: string): string {
		const value = Number(raw);
		return Number.isFinite(value) ? formatNumber(value, { maximumFractionDigits: 3 }) : raw;
	}

	function resolveMethodAndWallet(
		methods: PaymentMethod[],
		paymentMethodId: string | null | undefined,
		walletId: string
	): { methodName: string | null; walletName: string | null } {
		const byMethod = paymentMethodId ? methods.find((m) => m.id === paymentMethodId) : undefined;
		if (byMethod) {
			return { methodName: byMethod.name, walletName: byMethod.wallet_name };
		}
		const byWallet = methods.find((m) => m.wallet_id === walletId);
		return { methodName: null, walletName: byWallet?.wallet_name ?? null };
	}

	function dialogHeading(
		current: AccountDocumentTarget,
		doc: LoadedDocument | null
	): { title: string; subtitle: string; docNumber: string | null } {
		if (current.party === 'customer') {
			const e = current.entry;
			switch (e.kind) {
				case 'sale_charge':
					return {
						title: t('account.document.saleTitle'),
						subtitle: t('account.document.saleSubtitle', {
							when: formatDateTime(e.created_at)
						}),
						docNumber: formatDocNumber(
							'sale',
							doc?.kind === 'sale' ? doc.sale.doc_number : e.doc_number
						)
					};
				case 'debit_note':
					return {
						title: t('account.document.debitNoteTitle'),
						subtitle: t('account.document.debitNoteSubtitle', {
							when: formatDateTime(e.created_at)
						}),
						docNumber: formatDocNumber(
							'debit_note',
							e.debit_note_doc_number ?? e.doc_number
						)
					};
				case 'price_credit':
					return {
						title: t('account.document.priceCreditTitle'),
						subtitle: t('account.document.priceCreditSubtitle', {
							when: formatDateTime(e.created_at)
						}),
						docNumber: formatDocNumber(
							'debit_note',
							e.debit_note_doc_number ?? e.doc_number
						)
					};
				case 'credit_note':
					return {
						title: t('account.document.creditNoteTitle'),
						subtitle: t('account.document.creditNoteSubtitle', {
							when: formatDateTime(e.created_at)
						}),
						docNumber: formatDocNumber(
							'credit_note',
							doc?.kind === 'credit_note' && doc.note ? doc.note.doc_number : e.doc_number
						)
					};
				case 'return_refund':
					return {
						title: t('account.document.returnRefundTitle'),
						subtitle: t('account.document.returnRefundCustomerSubtitle', {
							when: formatDateTime(e.created_at)
						}),
						docNumber: formatDocNumber(
							'credit_note',
							doc?.kind === 'credit_note' && doc.note ? doc.note.doc_number : e.doc_number
						)
					};
				case 'receipt':
					return {
						title: t('account.document.receiptTitle'),
						subtitle: t('account.document.receiptSubtitle', {
							when: formatDateTime(e.created_at)
						}),
						docNumber: formatDocNumber(
							'payment',
							doc?.kind === 'receipt' && doc.receipt
								? (doc.receipt.doc_number ?? e.doc_number)
								: e.doc_number
						)
					};
				case 'credit_refund':
					return {
						title: t('account.document.creditRefundTitle'),
						subtitle: t('account.document.creditRefundCustomerSubtitle', {
							when: formatDateTime(e.created_at)
						}),
						docNumber: formatDocNumber('payment', e.doc_number)
					};
				case 'reversal':
					return {
						title: t('account.document.reversalTitle'),
						subtitle: t('account.document.reversalSubtitle', {
							when: formatDateTime(e.created_at)
						}),
						docNumber: formatDocNumber(
							e.credit_note_id
								? 'credit_note'
								: e.debit_note_id
									? 'debit_note'
									: 'payment',
							e.doc_number
						)
					};
			}
		} else {
			const e = current.entry;
			switch (e.kind) {
				case 'purchase_charge':
					return {
						title: t('account.document.purchaseTitle'),
						subtitle: t('account.document.purchaseSubtitle', {
							when: formatDateTime(e.created_at)
						}),
						docNumber: formatDocNumber(
							'purchase',
							doc?.kind === 'purchase' ? doc.purchase.doc_number : e.doc_number
						)
					};
				case 'purchase_return':
					return {
						title: t('account.document.purchaseReturnTitle'),
						subtitle: t('account.document.purchaseReturnSubtitle', {
							when: formatDateTime(e.created_at)
						}),
						docNumber: formatDocNumber(
							'purchase_return',
							doc?.kind === 'purchase_return' && doc.ret ? doc.ret.doc_number : e.doc_number
						)
					};
				case 'return_refund':
					return {
						title: t('account.document.returnRefundTitle'),
						subtitle: t('account.document.returnRefundSupplierSubtitle', {
							when: formatDateTime(e.created_at)
						}),
						docNumber: formatDocNumber(
							'purchase_return',
							doc?.kind === 'purchase_return' && doc.ret ? doc.ret.doc_number : e.doc_number
						)
					};
				case 'payment':
					return {
						title: t('account.document.paymentTitle'),
						subtitle: t('account.document.paymentSubtitle', {
							when: formatDateTime(e.created_at)
						}),
						docNumber: formatDocNumber(
							'payment',
							doc?.kind === 'supplier_payment' && doc.payment
								? (doc.payment.doc_number ?? e.doc_number)
								: e.doc_number
						)
					};
				case 'credit_refund':
					return {
						title: t('account.document.creditRefundTitle'),
						subtitle: t('account.document.creditRefundSupplierSubtitle', {
							when: formatDateTime(e.created_at)
						}),
						docNumber: formatDocNumber('payment', e.doc_number)
					};
				case 'reversal':
					return {
						title: t('account.document.reversalTitle'),
						subtitle: t('account.document.reversalSubtitle', {
							when: formatDateTime(e.created_at)
						}),
						docNumber: formatDocNumber(
							e.purchase_return_id ? 'purchase_return' : 'payment',
							e.doc_number
						)
					};
			}
		}
	}

	async function loadTarget(current: AccountDocumentTarget) {
		const seq = ++loadSeq;
		loading = true;
		loadError = null;
		loaded = null;
		reverseKind = null;

		try {
			if (current.party === 'customer') {
				const e = current.entry;
				if (e.kind === 'sale_charge' && e.sale_id) {
					const sale = await api.getSale(e.sale_id);
					if (seq !== loadSeq) return;
					loaded = { kind: 'sale', sale, openSale: current.openSale };
				} else if ((e.kind === 'credit_note' || e.kind === 'return_refund') && e.sale_id) {
					const summary = await api.saleCreditNotes(e.sale_id);
					if (seq !== loadSeq) return;
					const note = summary.credit_notes.find((n) => n.id === e.credit_note_id) ?? null;
					loaded = {
						kind: 'credit_note',
						note,
						saleId: e.sale_id,
						saleDocNumber: summary.sale_doc_number ?? null
					};
				} else if ((e.kind === 'debit_note' || e.kind === 'price_credit') && e.debit_note_id) {
					const note = await api.getCustomerDebitNote(current.customerId, e.debit_note_id);
					if (seq !== loadSeq) return;
					loaded = { kind: 'debit_note', note };
				} else if (e.kind === 'receipt') {
					// One lookup by id: the log is bounded, so a receipt older than the
					// newest page is not in the collection at all.
					const [receipt, methods] = await Promise.all([
						api.getCustomerReceipt(current.customerId, e.id),
						api.listPaymentMethods(true)
					]);
					if (seq !== loadSeq) return;
					const resolved = resolveMethodAndWallet(
						methods,
						receipt.payment_method_id,
						receipt.wallet_id
					);
					loaded = { kind: 'receipt', receipt, ...resolved };
				} else {
					loaded = { kind: 'entry_only' };
				}
			} else {
				const e = current.entry;
				if (e.kind === 'purchase_charge' && e.purchase_id) {
					const purchase = await api.getPurchase(e.purchase_id);
					if (seq !== loadSeq) return;
					loaded = { kind: 'purchase', purchase, openPurchase: current.openPurchase };
				} else if ((e.kind === 'purchase_return' || e.kind === 'return_refund') && e.purchase_id) {
					const summary = await api.purchaseReturns(e.purchase_id);
					if (seq !== loadSeq) return;
					const ret = summary.returns.find((r) => r.id === e.purchase_return_id) ?? null;
					loaded = {
						kind: 'purchase_return',
						ret,
						purchaseId: e.purchase_id,
						purchaseDocNumber: summary.purchase_doc_number ?? null
					};
				} else if (e.kind === 'payment') {
					// One lookup by id, for the same reason the receipt uses one.
					const [payment, methods] = await Promise.all([
						api.getSupplierPayment(current.supplierId, e.id),
						api.listPaymentMethods(true)
					]);
					if (seq !== loadSeq) return;
					const resolved = resolveMethodAndWallet(
						methods,
						payment.payment_method_id,
						payment.wallet_id
					);
					loaded = { kind: 'supplier_payment', payment, ...resolved };
				} else {
					loaded = { kind: 'entry_only' };
				}
			}
		} catch (error) {
			if (seq !== loadSeq) return;
			loadError = failure(error, 'account.document.loadFailed');
		} finally {
			if (seq === loadSeq) loading = false;
		}
	}

	$effect(() => {
		const current = target;
		if (!current) {
			++loadSeq;
			loading = false;
			loadError = null;
			loaded = null;
			reverseKind = null;
			return;
		}
		void loadTarget(current);
	});
</script>

<Dialog open={target !== null} onOpenChange={(o) => !o && onClose()}>
	<DialogContent class="max-h-[85vh] overflow-y-auto sm:max-w-xl" data-slot="account-document-dialog">
		{#if target}
			{@const heading = dialogHeading(target, loaded)}
			<DialogHeader>
				<DialogTitle class="flex flex-wrap items-center gap-2 text-base">
					<span>{heading.title}</span>
					{#if heading.docNumber}
						<Badge variant="secondary" class="font-mono text-xs tabular-nums">
							{heading.docNumber}
						</Badge>
					{/if}
					{#if headerReversed}
						<Badge variant="destructive" class="text-xs">{t('reversal.reversed')}</Badge>
					{/if}
				</DialogTitle>
				<DialogDescription>{heading.subtitle}</DialogDescription>
			</DialogHeader>

			{#if loading}
				<p class="py-6 text-center text-sm text-muted-foreground">{t('account.document.loading')}</p>
			{:else if loadError}
				<p class="text-sm text-destructive" role="alert">{loadError}</p>
			{:else if loaded?.kind === 'sale'}
				<dl class="grid grid-cols-2 gap-x-4 gap-y-2 rounded-lg border border-border bg-muted/30 p-3 text-xs sm:grid-cols-3">
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.document.saleTotal')}</dt>
						<dd class="font-semibold tabular-nums">{formatMoney(loaded.sale.total)}</dd>
					</div>
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.document.chargedOnAccount')}</dt>
						<dd class="font-medium tabular-nums">{signedMoney(target.entry.amount)}</dd>
					</div>
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.document.runningBalance')}</dt>
						<dd class="font-medium tabular-nums">{formatMoney(target.entry.running_balance)}</dd>
					</div>
					{#if loaded.openSale}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.outstanding')}</dt>
							<dd class="font-semibold tabular-nums">{formatMoney(loaded.openSale.outstanding)}</dd>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.paid')}</dt>
							<dd class="tabular-nums">{formatMoney(loaded.openSale.allocated)}</dd>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.credited')}</dt>
							<dd class="tabular-nums">{formatMoney(loaded.openSale.cancelled)}</dd>
						</div>
					{:else}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.accountStatus')}</dt>
							<dd><Badge variant="outline" class="text-[11px]">{t('account.settled')}</Badge></dd>
						</div>
					{/if}
					{#if loaded.sale.due_date}
						<div class="min-w-0">
							<dt class="text-[11px] text-muted-foreground">{t('common.dueDate')}</dt>
							<dd class="flex flex-wrap items-center gap-1.5 font-medium tabular-nums">
								<span>{formatIsoDate(loaded.sale.due_date, currentLocale())}</span>
								{#if loaded.openSale && isOverdueDate(loaded.sale.due_date, todayIso)}
									<Badge variant="destructive" class="text-[11px]">{t('common.overdue')}</Badge>
								{/if}
							</dd>
						</div>
					{/if}
					{#if loaded.sale.payment_doc_number}
						{@const salePayDoc = formatDocNumber('payment', loaded.sale.payment_doc_number)}
						{#if salePayDoc}
							<div>
								<dt class="text-[11px] text-muted-foreground">{t('account.document.paymentNumber')}</dt>
								<dd class="font-mono font-medium tabular-nums">{salePayDoc}</dd>
							</div>
						{/if}
					{/if}
					{#if loaded.sale.operator ?? target.entry.operator}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('common.operator')}</dt>
							<dd>{(loaded.sale.operator ?? target.entry.operator)?.display_name}</dd>
						</div>
					{/if}
				</dl>

				{#if loaded.sale.items.length > 0}
					<div class="overflow-x-auto rounded-md border border-border">
						<Table>
							<TableHeader>
								<TableRow>
									<TableHead>{t('common.product')}</TableHead>
									<TableHead class="text-right">{t('account.document.qty')}</TableHead>
									<TableHead class="text-right">{t('account.document.price')}</TableHead>
									<TableHead class="text-right">{t('common.subtotal')}</TableHead>
								</TableRow>
							</TableHeader>
							<TableBody>
								{#each loaded.sale.items as line (line.product_id)}
									<TableRow>
										<TableCell class="text-xs">{line.product_name}</TableCell>
										<TableCell class="text-right text-xs tabular-nums"
											>{quantityLabel(line.quantity)}</TableCell
										>
										<TableCell class="text-right text-xs tabular-nums"
											>{formatMoney(line.unit_price)}</TableCell
										>
										<TableCell class="text-right text-xs font-medium tabular-nums">
											{formatMoney(line.subtotal)}
										</TableCell>
									</TableRow>
								{/each}
							</TableBody>
						</Table>
					</div>
				{/if}

				<DialogFooter class="flex-wrap items-center gap-2 sm:justify-between">
					{#if loaded.sale.status === 'completed'}
						<PdfActions
							path={salePdfPath(loaded.sale.id)}
							filename={formatDocNumber('sale', loaded.sale.doc_number) ?? undefined}
							supportsTicket80
							defaultFormat="a4"
						/>
					{/if}
					<div class="flex flex-wrap items-center gap-2">
						<Button
							variant="outline"
							size="sm"
							href={`/operations/sales/${loaded.sale.id}/credit-note`}
						>
							{t('account.document.issueCreditNote')}
						</Button>
						<Button variant="secondary" size="sm" onclick={onClose}>{t('common.close')}</Button>
					</div>
				</DialogFooter>
			{:else if loaded?.kind === 'credit_note'}
				{#if loaded.note}
					<dl class="grid grid-cols-2 gap-x-4 gap-y-2 rounded-lg border border-border bg-muted/30 p-3 text-xs sm:grid-cols-3">
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.creditNoteTotal')}</dt>
							<dd class="font-semibold tabular-nums">{formatMoney(loaded.note.total)}</dd>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.ledgerEffect')}</dt>
							<dd class="font-medium text-primary tabular-nums">{formatMoney(target.entry.amount)}</dd>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.runningBalance')}</dt>
							<dd class="font-medium tabular-nums">{formatMoney(target.entry.running_balance)}</dd>
						</div>
						{#if loaded.saleDocNumber}
							{@const originSale = formatDocNumber('sale', loaded.saleDocNumber)}
							{#if originSale}
								<div>
									<dt class="text-[11px] text-muted-foreground">{t('sales.sale')}</dt>
									<dd class="font-mono font-medium tabular-nums">{originSale}</dd>
								</div>
							{/if}
						{/if}
						{#if loaded.note.operator ?? target.entry.operator}
							<div>
								<dt class="text-[11px] text-muted-foreground">{t('common.operator')}</dt>
								<dd>{(loaded.note.operator ?? target.entry.operator)?.display_name}</dd>
							</div>
						{/if}
						<div class="col-span-2 sm:col-span-3">
							<dt class="text-[11px] text-muted-foreground">{t('common.reason')}</dt>
							<dd>{loaded.note.reason ?? t('common.none')}</dd>
						</div>
						{#if loaded.note.is_reversed}
							<div>
								<dt class="text-[11px] text-muted-foreground">{t('reversal.reversedAt')}</dt>
								<dd class="font-medium tabular-nums">
									{loaded.note.reversed_at
										? formatDateTime(loaded.note.reversed_at)
										: t('common.none')}
								</dd>
							</div>
							<div class="col-span-2 sm:col-span-2">
								<dt class="text-[11px] text-muted-foreground">{t('reversal.reversalReason')}</dt>
								<dd>{loaded.note.reversal_reason ?? t('common.none')}</dd>
							</div>
						{/if}
					</dl>

					{#if loaded.note.items.length > 0}
						<div class="overflow-x-auto rounded-md border border-border">
							<Table>
								<TableHeader>
									<TableRow>
										<TableHead>{t('account.document.returnedProduct')}</TableHead>
										<TableHead class="text-right">{t('account.document.qty')}</TableHead>
										<TableHead class="text-right">{t('account.document.price')}</TableHead>
										<TableHead class="text-right">{t('common.subtotal')}</TableHead>
									</TableRow>
								</TableHeader>
								<TableBody>
									{#each loaded.note.items as line (line.product_id)}
										<TableRow>
											<TableCell class="text-xs">{line.product_name}</TableCell>
											<TableCell class="text-right text-xs tabular-nums"
												>{quantityLabel(line.quantity)}</TableCell
											>
											<TableCell class="text-right text-xs tabular-nums"
												>{formatMoney(line.unit_price)}</TableCell
											>
											<TableCell class="text-right text-xs font-medium tabular-nums">
												{formatMoney(line.subtotal)}
											</TableCell>
										</TableRow>
									{/each}
								</TableBody>
							</Table>
						</div>
					{/if}

					{#if loaded.note.refunds.length > 0}
						{@const cnPayDoc = formatDocNumber('payment', loaded.note.payment_doc_number)}
						<div class="grid gap-1.5 text-xs">
							<div class="flex flex-wrap items-center justify-between gap-2">
								<span class="text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
									{t('account.document.walletRefunds')}
								</span>
								{#if cnPayDoc}
									<Badge variant="secondary" class="font-mono text-[11px] tabular-nums">
										{cnPayDoc}
									</Badge>
								{/if}
							</div>
							<div class="grid gap-1 rounded-md border border-border p-2.5">
								{#each loaded.note.refunds as refund, idx (idx)}
									<div class="flex items-center justify-between gap-2">
										<span>
											{refund.payment_method_name}
											<span class="text-muted-foreground">← {refund.wallet_name}</span>
										</span>
										<span class="font-medium tabular-nums">{formatMoney(refund.amount)}</span>
									</div>
								{/each}
							</div>
						</div>
					{/if}
				{:else}
					<p class="text-xs text-muted-foreground">
						{t('account.document.creditNoteMissing')}
					</p>
				{/if}

				<DialogFooter>
					{#if loaded.note && isCommercialPdfAvailable('credit_note')}
						<PdfActions
							class="sm:mr-auto"
							path={commercialPdfPath('credit_note', loaded.note.id)}
							filename={formatDocNumber('credit_note', loaded.note.doc_number) ?? undefined}
						/>
					{/if}
					{#if loaded.note && !loaded.note.is_reversed}
						<Button
							type="button"
							variant="destructive"
							size="sm"
							onclick={() => (reverseKind = 'credit_note')}
						>
							{t('reversal.action')}
						</Button>
					{/if}
					<Button
						variant="outline"
						size="sm"
						href={`/operations/sales/${loaded.saleId}/credit-note`}
					>
						{t('account.document.openSaleReturns')}
					</Button>
					<Button variant="secondary" size="sm" onclick={onClose}>{t('common.close')}</Button>
				</DialogFooter>
			{:else if loaded?.kind === 'debit_note'}
				{#if loaded.note}
					<dl class="grid grid-cols-2 gap-x-4 gap-y-2 rounded-lg border border-border bg-muted/30 p-3 text-xs sm:grid-cols-3">
						<div>
							<dt class="text-[11px] text-muted-foreground">
								{t('account.document.debitNoteTotal')}
							</dt>
							<dd class="font-semibold tabular-nums">{formatMoney(loaded.note.total)}</dd>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.ledgerEffect')}</dt>
							<dd class="font-medium tabular-nums">{signedMoney(target.entry.amount)}</dd>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">
								{t('account.document.runningBalance')}
							</dt>
							<dd class="font-medium tabular-nums">
								{formatMoney(target.entry.running_balance)}
							</dd>
						</div>
						{#if loaded.note.sale_doc_number}
							{@const originSale = formatDocNumber('sale', loaded.note.sale_doc_number)}
							{#if originSale}
								<div>
									<dt class="text-[11px] text-muted-foreground">
										{t('account.document.saleDocNumber')}
									</dt>
									<dd>
										<a
											href={salePdfPath(loaded.note.sale_id)}
											target="_blank"
											rel="noopener"
											class="font-mono font-medium underline-offset-2 hover:underline"
										>
											{originSale}
										</a>
									</dd>
								</div>
							{/if}
						{/if}
						<div>
							<dt class="text-[11px] text-muted-foreground">
								{t('account.document.unpaidPercent')}
							</dt>
							<dd class="font-medium tabular-nums">
								{formatUnpaidPercent(loaded.note.unpaid_ratio)}%
							</dd>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">
								{t('account.document.baselineBasketTotal')}
							</dt>
							<dd class="font-medium tabular-nums">
								{formatMoney(loaded.note.baseline_basket_total)}
							</dd>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">
								{t('account.document.newBasketTotal')}
							</dt>
							<dd class="font-medium tabular-nums">
								{formatMoney(loaded.note.new_basket_total)}
							</dd>
						</div>
						{#if loaded.note.operator ?? target.entry.operator}
							<div>
								<dt class="text-[11px] text-muted-foreground">{t('common.operator')}</dt>
								<dd>{(loaded.note.operator ?? target.entry.operator)?.display_name}</dd>
							</div>
						{/if}
						{#if loaded.note.note}
							<div class="col-span-2 sm:col-span-3">
								<dt class="text-[11px] text-muted-foreground">{t('common.note')}</dt>
								<dd>{loaded.note.note}</dd>
							</div>
						{/if}
						{#if loaded.note.is_reversed}
							<div>
								<dt class="text-[11px] text-muted-foreground">{t('reversal.reversedAt')}</dt>
								<dd class="font-medium tabular-nums">
									{loaded.note.reversed_at
										? formatDateTime(loaded.note.reversed_at)
										: t('common.none')}
								</dd>
							</div>
							<div class="col-span-2">
								<dt class="text-[11px] text-muted-foreground">
									{t('reversal.reversalReason')}
								</dt>
								<dd>{loaded.note.reversal_reason ?? t('common.none')}</dd>
							</div>
						{/if}
					</dl>

					{#if loaded.note.items.length > 0}
						<div class="overflow-x-auto rounded-md border border-border">
							<Table>
								<TableHeader>
									<TableRow>
										<TableHead>{t('common.product')}</TableHead>
										<TableHead class="text-right">
											{t('account.document.netQuantity')}
										</TableHead>
										<TableHead class="text-right">
											{t('account.document.previousPrice')}
										</TableHead>
										<TableHead class="text-right">
											{t('account.document.newPrice')}
										</TableHead>
										<TableHead class="text-right">
											{t('account.document.delta')}
										</TableHead>
									</TableRow>
								</TableHeader>
								<TableBody>
									{#each loaded.note.items as item (item.sale_item_id)}
										<TableRow>
											<TableCell class="text-xs">{item.product_name}</TableCell>
											<TableCell class="text-right text-xs tabular-nums">
												{quantityLabel(item.net_quantity)}
											</TableCell>
											<TableCell class="text-right text-xs tabular-nums">
												{formatMoney(item.previous_unit_price)}
											</TableCell>
											<TableCell class="text-right text-xs tabular-nums">
												{formatMoney(item.new_unit_price)}
											</TableCell>
											<TableCell class="text-right text-xs font-medium tabular-nums">
												{signedMoney(item.delta_amount)}
											</TableCell>
										</TableRow>
									{/each}
								</TableBody>
							</Table>
						</div>
					{/if}

					<DialogFooter class="flex-wrap items-center gap-2 sm:justify-between">
						{#if target.party === 'customer' && loaded.note}
							<PdfActions
								path={customerDebitNotePdfPath(target.customerId, loaded.note.id)}
								filename={formatDocNumber('debit_note', loaded.note.doc_number) ?? undefined}
								supportsTicket80
								defaultFormat="a4"
							/>
						{/if}
						<div class="flex flex-wrap items-center gap-2">
							{#if role === 'owner' && !loaded.note.is_reversed}
								<Button
									type="button"
									variant="destructive"
									size="sm"
									onclick={() => (reverseKind = 'debit_note')}
								>
									{t('account.document.reverseDebitNote')}
								</Button>
							{/if}
							<Button variant="secondary" size="sm" onclick={onClose}>
								{t('common.close')}
							</Button>
						</div>
					</DialogFooter>
				{:else}
					<p class="text-xs text-muted-foreground">{t('account.document.debitNoteMissing')}</p>
					<DialogFooter>
						<Button variant="secondary" size="sm" onclick={onClose}>
							{t('common.close')}
						</Button>
					</DialogFooter>
				{/if}
			{:else if loaded?.kind === 'receipt'}
				<dl class="grid grid-cols-2 gap-x-4 gap-y-2 rounded-lg border border-border bg-muted/30 p-3 text-xs">
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.document.amountCollected')}</dt>
						<dd class="font-semibold text-primary tabular-nums">
							{formatMoney(loaded.receipt?.amount ?? target.entry.amount)}
						</dd>
					</div>
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.document.runningBalance')}</dt>
						<dd class="font-medium tabular-nums">{formatMoney(target.entry.running_balance)}</dd>
					</div>
					{#if loaded.methodName}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.paymentMethod')}</dt>
							<dd>{loaded.methodName}</dd>
						</div>
					{/if}
					{#if loaded.walletName}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.wallet')}</dt>
							<dd>{loaded.walletName}</dd>
						</div>
					{/if}
					{#if loaded.receipt}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.allocatedToSales')}</dt>
							<dd class="tabular-nums">{formatMoney(loaded.receipt.allocated_total)}</dd>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.walletMovement')}</dt>
							<dd class="font-mono text-muted-foreground" title={loaded.receipt.wallet_movement_id}>
								#{loaded.receipt.wallet_movement_id.slice(0, 8)}
							</dd>
						</div>
					{/if}
					{#if loaded.receipt?.operator ?? target.entry.operator}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('common.operator')}</dt>
							<dd>{(loaded.receipt?.operator ?? target.entry.operator)?.display_name}</dd>
						</div>
					{/if}
					{#if loaded.receipt?.reference_number ?? target.entry.reference_number}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.referenceNumber')}</dt>
							<dd class="font-mono">
								{loaded.receipt?.reference_number ?? target.entry.reference_number}
							</dd>
						</div>
					{/if}
					{#if loaded.receipt?.note ?? target.entry.note}
						<div class="col-span-2">
							<dt class="text-[11px] text-muted-foreground">{t('common.note')}</dt>
							<dd>{loaded.receipt?.note ?? target.entry.note}</dd>
						</div>
					{/if}
					{#if loaded.receipt?.is_reversed || target.entry.is_reversed}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('reversal.reversedAt')}</dt>
							<dd class="font-medium tabular-nums">
								{loaded.receipt?.reversed_at
									? formatDateTime(loaded.receipt.reversed_at)
									: t('common.none')}
							</dd>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('reversal.reversalReason')}</dt>
							<dd>{loaded.receipt?.reversal_reason ?? t('common.none')}</dd>
						</div>
					{/if}
				</dl>

				{#if loaded.receipt && loaded.receipt.allocations.length > 0}
					<div class="grid gap-1.5 text-xs">
						<span class="text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
							{t('account.document.appliedToSales')}
						</span>
						<div class="grid gap-1 rounded-md border border-border p-2.5">
							{#each loaded.receipt.allocations as alloc, index (`${alloc.sale_id}-${alloc.debit_note_id ?? index}`)}
								{@const saleDocNumber = formatDocNumber('sale', alloc.sale_doc_number)}
								{@const debitNoteDoc = alloc.debit_note_doc_number
									? formatDocNumber('debit_note', alloc.debit_note_doc_number)
									: null}
								<div class="flex items-center justify-between gap-2">
									<a
										href={`/operations/sales/${alloc.sale_id}/credit-note`}
										class="inline-flex items-center gap-1.5 underline-offset-2 hover:underline"
										aria-label={`${t('account.document.saleTitle')}${saleDocNumber ? ` ${saleDocNumber}` : ''} · ${formatMoney(alloc.amount)}`}
									>
										<span>{t('account.document.saleTitle')}</span>
										{#if saleDocNumber}
											<span class="font-mono text-muted-foreground tabular-nums">
												{saleDocNumber}
											</span>
										{/if}
									</a>
									{#if debitNoteDoc}
										<Badge variant="secondary" class="font-mono text-[10px] tabular-nums">
											{debitNoteDoc}
										</Badge>
									{/if}
									<span class="font-medium tabular-nums">{formatMoney(alloc.amount)}</span>
								</div>
							{/each}
						</div>
					</div>
				{/if}

				{#if loaded.receipt && loaded.receipt.price_adjustments.length > 0}
					<div class="grid gap-1.5 text-xs">
						<span class="text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
							{t('account.document.priceAdjustment')}
						</span>
						<div class="grid gap-2">
							{#each loaded.receipt.price_adjustments as adjustment (adjustment.id)}
								{@const dnDoc = formatDocNumber('debit_note', adjustment.doc_number)}
								{@const adjSaleDoc = formatDocNumber('sale', adjustment.sale_doc_number)}
								<div class="overflow-hidden rounded-md border border-border">
									<div
										class="flex flex-wrap items-center justify-between gap-2 border-b border-border bg-muted/30 px-2.5 py-1.5"
									>
										<span class="flex flex-wrap items-center gap-1.5">
											{#if dnDoc}
												<Badge variant="secondary" class="font-mono text-[10px] tabular-nums">
													{dnDoc}
												</Badge>
											{/if}
											{#if adjSaleDoc}
												<span class="font-mono text-[11px] text-muted-foreground tabular-nums">
													{adjSaleDoc}
												</span>
											{/if}
											<span class="text-[11px] text-muted-foreground tabular-nums">
												{t('account.document.unpaidPercent')}:
												{formatUnpaidPercent(adjustment.unpaid_ratio)}%
											</span>
										</span>
										<span class="font-semibold tabular-nums">
											{formatMoney(adjustment.total)}
										</span>
									</div>
									{#if adjustment.items.length > 0}
										<div class="overflow-x-auto">
											<Table>
												<TableHeader>
													<TableRow>
														<TableHead>{t('common.product')}</TableHead>
														<TableHead class="text-right">
															{t('account.document.netQuantity')}
														</TableHead>
														<TableHead class="text-right">
															{t('account.document.previousPrice')}
														</TableHead>
														<TableHead class="text-right">
															{t('account.document.newPrice')}
														</TableHead>
														<TableHead class="text-right">
															{t('account.document.delta')}
														</TableHead>
													</TableRow>
												</TableHeader>
												<TableBody>
													{#each adjustment.items as item, idx (`${adjustment.id}-${idx}`)}
														<TableRow>
															<TableCell class="text-xs">{item.product_name}</TableCell>
															<TableCell class="text-right text-xs tabular-nums">
																{quantityLabel(item.net_quantity)}
															</TableCell>
															<TableCell class="text-right text-xs tabular-nums">
																{formatMoney(item.previous_unit_price)}
															</TableCell>
															<TableCell class="text-right text-xs tabular-nums">
																{formatMoney(item.new_unit_price)}
															</TableCell>
															<TableCell class="text-right text-xs font-medium tabular-nums">
																{signedMoney(item.delta_amount)}
															</TableCell>
														</TableRow>
													{/each}
												</TableBody>
											</Table>
										</div>
									{/if}
								</div>
							{/each}
						</div>
					</div>
				{/if}

				<DialogFooter>
					{#if loaded.receipt && target.party === 'customer'}
						<PdfActions
							class="sm:mr-auto"
							path={customerReceiptPdfPath(target.customerId, target.entry.id)}
							filename={formatDocNumber(
								'payment',
								loaded.receipt.doc_number ?? target.entry.doc_number
							) ?? undefined}
							supportsTicket80
							defaultFormat="a4"
						/>
					{/if}
					<Button variant="secondary" size="sm" onclick={onClose}>{t('common.close')}</Button>
				</DialogFooter>
			{:else if loaded?.kind === 'purchase'}
				<dl class="grid grid-cols-2 gap-x-4 gap-y-2 rounded-lg border border-border bg-muted/30 p-3 text-xs sm:grid-cols-3">
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.document.purchaseTotal')}</dt>
						<dd class="font-semibold tabular-nums">{formatMoney(loaded.purchase.total)}</dd>
					</div>
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.document.chargedOnAccount')}</dt>
						<dd class="font-medium tabular-nums">{signedMoney(target.entry.amount)}</dd>
					</div>
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.document.runningBalance')}</dt>
						<dd class="font-medium tabular-nums">{formatMoney(target.entry.running_balance)}</dd>
					</div>
					{#if loaded.openPurchase}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.outstanding')}</dt>
							<dd class="font-semibold tabular-nums">{formatMoney(loaded.openPurchase.outstanding)}</dd>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.paid')}</dt>
							<dd class="tabular-nums">{formatMoney(loaded.openPurchase.allocated)}</dd>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.returned')}</dt>
							<dd class="tabular-nums">{formatMoney(loaded.openPurchase.cancelled)}</dd>
						</div>
					{:else}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.accountStatus')}</dt>
							<dd><Badge variant="outline" class="text-[11px]">{t('account.settled')}</Badge></dd>
						</div>
					{/if}
					{#if loaded.purchase.due_date}
						<div class="min-w-0">
							<dt class="text-[11px] text-muted-foreground">{t('common.dueDate')}</dt>
							<dd class="flex flex-wrap items-center gap-1.5 font-medium tabular-nums">
								<span>{formatIsoDate(loaded.purchase.due_date, currentLocale())}</span>
								{#if loaded.openPurchase && isOverdueDate(loaded.purchase.due_date, todayIso)}
									<Badge variant="destructive" class="text-[11px]">{t('common.overdue')}</Badge>
								{/if}
							</dd>
						</div>
					{/if}
					{#if loaded.purchase.payment_doc_number}
						{@const purchasePayDoc = formatDocNumber('payment', loaded.purchase.payment_doc_number)}
						{#if purchasePayDoc}
							<div>
								<dt class="text-[11px] text-muted-foreground">{t('account.document.paymentNumber')}</dt>
								<dd class="font-mono font-medium tabular-nums">{purchasePayDoc}</dd>
							</div>
						{/if}
					{/if}
					{#if loaded.purchase.operator ?? target.entry.operator}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('common.operator')}</dt>
							<dd>{(loaded.purchase.operator ?? target.entry.operator)?.display_name}</dd>
						</div>
					{/if}
					{#if loaded.purchase.note}
						<div class="col-span-2 sm:col-span-3">
							<dt class="text-[11px] text-muted-foreground">{t('common.note')}</dt>
							<dd>{loaded.purchase.note}</dd>
						</div>
					{/if}
				</dl>

				{#if loaded.purchase.items.length > 0}
					<div class="overflow-x-auto rounded-md border border-border">
						<Table>
							<TableHeader>
								<TableRow>
									<TableHead>{t('common.product')}</TableHead>
									<TableHead class="text-right">{t('account.document.qty')}</TableHead>
									<TableHead class="text-right">{t('common.unitCost')}</TableHead>
									<TableHead class="text-right">{t('common.subtotal')}</TableHead>
								</TableRow>
							</TableHeader>
							<TableBody>
								{#each loaded.purchase.items as line (line.product_id)}
									<TableRow>
										<TableCell class="text-xs">{line.product_name}</TableCell>
										<TableCell class="text-right text-xs tabular-nums"
											>{quantityLabel(line.quantity)}</TableCell
										>
										<TableCell class="text-right text-xs tabular-nums"
											>{formatMoney(line.unit_cost)}</TableCell
										>
										<TableCell class="text-right text-xs font-medium tabular-nums">
											{formatMoney(line.subtotal)}
										</TableCell>
									</TableRow>
								{/each}
							</TableBody>
						</Table>
					</div>
				{/if}

				<DialogFooter>
					{#if isCommercialPdfAvailable('purchase', loaded.purchase.status)}
						<PdfActions
							class="sm:mr-auto"
							path={commercialPdfPath('purchase', loaded.purchase.id)}
							filename={formatDocNumber('purchase', loaded.purchase.doc_number) ?? undefined}
						/>
					{/if}
					<Button
						variant="outline"
						size="sm"
						href={`/operations/purchases/${loaded.purchase.id}/return`}
					>
						{t('account.document.returnGoods')}
					</Button>
					<Button variant="secondary" size="sm" onclick={onClose}>{t('common.close')}</Button>
				</DialogFooter>
			{:else if loaded?.kind === 'purchase_return'}
				{#if loaded.ret}
					<dl class="grid grid-cols-2 gap-x-4 gap-y-2 rounded-lg border border-border bg-muted/30 p-3 text-xs sm:grid-cols-3">
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.returnTotal')}</dt>
							<dd class="font-semibold tabular-nums">{formatMoney(loaded.ret.total)}</dd>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.payableCancelled')}</dt>
							<dd class="font-medium text-primary tabular-nums"
								>{formatMoney(loaded.ret.debt_cancelled)}</dd
							>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.creditGranted')}</dt>
							<dd class="tabular-nums">{formatMoney(loaded.ret.credit_granted)}</dd>
						</div>
						{#if loaded.purchaseDocNumber}
							{@const originPurchase = formatDocNumber('purchase', loaded.purchaseDocNumber)}
							{#if originPurchase}
								<div>
									<dt class="text-[11px] text-muted-foreground">{t('purchases.purchase')}</dt>
									<dd class="font-mono font-medium tabular-nums">{originPurchase}</dd>
								</div>
							{/if}
						{/if}
						{#if loaded.ret.operator ?? target.entry.operator}
							<div>
								<dt class="text-[11px] text-muted-foreground">{t('common.operator')}</dt>
								<dd>{(loaded.ret.operator ?? target.entry.operator)?.display_name}</dd>
							</div>
						{/if}
						<div class="col-span-2 sm:col-span-3">
							<dt class="text-[11px] text-muted-foreground">{t('common.reason')}</dt>
							<dd>{loaded.ret.reason ?? t('common.none')}</dd>
						</div>
						{#if loaded.ret.is_reversed}
							<div>
								<dt class="text-[11px] text-muted-foreground">{t('reversal.reversedAt')}</dt>
								<dd class="font-medium tabular-nums">
									{loaded.ret.reversed_at
										? formatDateTime(loaded.ret.reversed_at)
										: t('common.none')}
								</dd>
							</div>
							<div class="col-span-2 sm:col-span-2">
								<dt class="text-[11px] text-muted-foreground">{t('reversal.reversalReason')}</dt>
								<dd>{loaded.ret.reversal_reason ?? t('common.none')}</dd>
							</div>
						{/if}
					</dl>

					{#if loaded.ret.items.length > 0}
						<div class="overflow-x-auto rounded-md border border-border">
							<Table>
								<TableHeader>
									<TableRow>
										<TableHead>{t('account.document.returnedProduct')}</TableHead>
										<TableHead class="text-right">{t('account.document.qty')}</TableHead>
										<TableHead class="text-right">{t('common.unitCost')}</TableHead>
										<TableHead class="text-right">{t('common.subtotal')}</TableHead>
									</TableRow>
								</TableHeader>
								<TableBody>
									{#each loaded.ret.items as line (line.product_id)}
										<TableRow>
											<TableCell class="text-xs">{line.product_name}</TableCell>
											<TableCell class="text-right text-xs tabular-nums"
												>{quantityLabel(line.quantity)}</TableCell
											>
											<TableCell class="text-right text-xs tabular-nums"
												>{formatMoney(line.unit_cost)}</TableCell
											>
											<TableCell class="text-right text-xs font-medium tabular-nums">
												{formatMoney(line.subtotal)}
											</TableCell>
										</TableRow>
									{/each}
								</TableBody>
							</Table>
						</div>
					{/if}

					{#if loaded.ret.refunds.length > 0}
						{@const prPayDoc = formatDocNumber('payment', loaded.ret.payment_doc_number)}
						<div class="grid gap-1.5 text-xs">
							<div class="flex flex-wrap items-center justify-between gap-2">
								<span class="text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
									{t('account.document.walletRefunds')}
								</span>
								{#if prPayDoc}
									<Badge variant="secondary" class="font-mono text-[11px] tabular-nums">
										{prPayDoc}
									</Badge>
								{/if}
							</div>
							<div class="grid gap-1 rounded-md border border-border p-2.5">
								{#each loaded.ret.refunds as refund, idx (idx)}
									<div class="flex items-center justify-between gap-2">
										<span>
											{refund.payment_method_name}
											<span class="text-muted-foreground">→ {refund.wallet_name}</span>
										</span>
										<span class="font-medium tabular-nums">{formatMoney(refund.amount)}</span>
									</div>
								{/each}
							</div>
						</div>
					{/if}
				{:else}
					<p class="text-xs text-muted-foreground">
						{t('account.document.purchaseReturnMissing')}
					</p>
				{/if}

				<DialogFooter>
					{#if loaded.ret && isCommercialPdfAvailable('purchase_return')}
						<PdfActions
							class="sm:mr-auto"
							path={commercialPdfPath('purchase_return', loaded.ret.id)}
							filename={formatDocNumber('purchase_return', loaded.ret.doc_number) ?? undefined}
						/>
					{/if}
					{#if loaded.ret && !loaded.ret.is_reversed}
						<Button
							type="button"
							variant="destructive"
							size="sm"
							onclick={() => (reverseKind = 'purchase_return')}
						>
							{t('reversal.action')}
						</Button>
					{/if}
					<Button
						variant="outline"
						size="sm"
						href={`/operations/purchases/${loaded.purchaseId}/return`}
					>
						{t('account.document.openPurchaseReturns')}
					</Button>
					<Button variant="secondary" size="sm" onclick={onClose}>{t('common.close')}</Button>
				</DialogFooter>
			{:else if loaded?.kind === 'supplier_payment'}
				<dl class="grid grid-cols-2 gap-x-4 gap-y-2 rounded-lg border border-border bg-muted/30 p-3 text-xs">
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.document.amountPaid')}</dt>
						<dd class="font-semibold text-primary tabular-nums">
							{formatMoney(loaded.payment?.amount ?? target.entry.amount)}
						</dd>
					</div>
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.document.runningBalance')}</dt>
						<dd class="font-medium tabular-nums">{formatMoney(target.entry.running_balance)}</dd>
					</div>
					{#if loaded.methodName}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.paymentMethod')}</dt>
							<dd>{loaded.methodName}</dd>
						</div>
					{/if}
					{#if loaded.walletName}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.wallet')}</dt>
							<dd>{loaded.walletName}</dd>
						</div>
					{/if}
					{#if loaded.payment}
						<div>
							<dt class="text-[11px] text-muted-foreground"
								>{t('account.document.allocatedToPurchases')}</dt
							>
							<dd class="tabular-nums">{formatMoney(loaded.payment.allocated_total)}</dd>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.walletMovement')}</dt>
							<dd class="font-mono text-muted-foreground" title={loaded.payment.wallet_movement_id}>
								#{loaded.payment.wallet_movement_id.slice(0, 8)}
							</dd>
						</div>
					{/if}
					{#if loaded.payment?.operator ?? target.entry.operator}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('common.operator')}</dt>
							<dd>{(loaded.payment?.operator ?? target.entry.operator)?.display_name}</dd>
						</div>
					{/if}
					{#if loaded.payment?.reference_number ?? target.entry.reference_number}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.referenceNumber')}</dt>
							<dd class="font-mono">
								{loaded.payment?.reference_number ?? target.entry.reference_number}
							</dd>
						</div>
					{/if}
					{#if loaded.payment?.note ?? target.entry.note}
						<div class="col-span-2">
							<dt class="text-[11px] text-muted-foreground">{t('common.note')}</dt>
							<dd>{loaded.payment?.note ?? target.entry.note}</dd>
						</div>
					{/if}
					{#if loaded.payment?.is_reversed || target.entry.is_reversed}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('reversal.reversedAt')}</dt>
							<dd class="font-medium tabular-nums">
								{loaded.payment?.reversed_at
									? formatDateTime(loaded.payment.reversed_at)
									: t('common.none')}
							</dd>
						</div>
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('reversal.reversalReason')}</dt>
							<dd>{loaded.payment?.reversal_reason ?? t('common.none')}</dd>
						</div>
					{/if}
				</dl>

				{#if loaded.payment && loaded.payment.allocations.length > 0}
					<div class="grid gap-1.5 text-xs">
						<span class="text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
							{t('account.document.appliedToPurchases')}
						</span>
						<div class="grid gap-1 rounded-md border border-border p-2.5">
							{#each loaded.payment.allocations as alloc (alloc.purchase_id)}
								{@const purchaseDocNumber = formatDocNumber('purchase', alloc.purchase_doc_number)}
								<div class="flex items-center justify-between gap-2">
									<a
										href={`/operations/purchases/${alloc.purchase_id}/return`}
										class="inline-flex items-center gap-1.5 underline-offset-2 hover:underline"
										aria-label={`${t('account.document.purchaseTitle')}${purchaseDocNumber ? ` ${purchaseDocNumber}` : ''} · ${formatMoney(alloc.amount)}`}
									>
										<span>{t('account.document.purchaseTitle')}</span>
										{#if purchaseDocNumber}
											<span class="font-mono text-muted-foreground tabular-nums">
												{purchaseDocNumber}
											</span>
										{/if}
									</a>
									<span class="font-medium tabular-nums">{formatMoney(alloc.amount)}</span>
								</div>
							{/each}
						</div>
					</div>
				{/if}

				<DialogFooter>
					{#if loaded.payment && target.party === 'supplier'}
						<PdfActions
							class="sm:mr-auto"
							path={supplierPaymentPdfPath(target.supplierId, target.entry.id)}
							filename={formatDocNumber(
								'payment',
								loaded.payment.doc_number ?? target.entry.doc_number
							) ?? undefined}
							supportsTicket80={false}
						/>
					{/if}
					<Button variant="secondary" size="sm" onclick={onClose}>{t('common.close')}</Button>
				</DialogFooter>
			{:else if loaded?.kind === 'entry_only'}
				<dl class="grid grid-cols-2 gap-x-4 gap-y-2 rounded-lg border border-border bg-muted/30 p-3 text-xs">
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.amount')}</dt>
						<dd class="font-semibold tabular-nums">{signedMoney(target.entry.amount)}</dd>
					</div>
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.document.runningBalance')}</dt>
						<dd class="font-medium tabular-nums">{formatMoney(target.entry.running_balance)}</dd>
					</div>
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.document.entryId')}</dt>
						<dd class="font-mono text-muted-foreground" title={target.entry.id}>
							#{target.entry.id.slice(0, 8)}
						</dd>
					</div>
					{#if target.entry.wallet_movement_id}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.walletMovement')}</dt>
							<dd class="font-mono text-muted-foreground" title={target.entry.wallet_movement_id}>
								#{target.entry.wallet_movement_id.slice(0, 8)}
							</dd>
						</div>
					{/if}
					{#if target.entry.reverses_entry_id}
						<div class="col-span-2">
							<dt class="text-[11px] text-muted-foreground">{t('reversal.reversesEntry')}</dt>
							<dd class="font-mono text-xs text-muted-foreground [overflow-wrap:anywhere]">
								{target.entry.reverses_entry_id}
							</dd>
						</div>
					{/if}
					{#if target.entry.operator}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('common.operator')}</dt>
							<dd>{target.entry.operator.display_name}</dd>
						</div>
					{/if}
					{#if target.entry.reference_number}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('account.document.referenceNumber')}</dt>
							<dd class="font-mono">{target.entry.reference_number}</dd>
						</div>
					{/if}
					{#if target.entry.note}
						<div class="col-span-2">
							<dt class="text-[11px] text-muted-foreground">{t('common.note')}</dt>
							<dd>{target.entry.note}</dd>
						</div>
					{/if}
				</dl>

				<DialogFooter>
					<Button variant="secondary" size="sm" onclick={onClose}>{t('common.close')}</Button>
				</DialogFooter>
			{/if}
		{/if}
	</DialogContent>
</Dialog>

<ReversalDialog
	open={reverseKind !== null}
	title={reverseKind === 'purchase_return'
		? t('reversal.purchaseReturnTitle')
		: reverseKind === 'debit_note'
			? t('reversal.debitNoteTitle')
			: t('reversal.creditNoteTitle')}
	description={reverseKind === 'purchase_return'
		? t('reversal.purchaseReturnDescription')
		: reverseKind === 'debit_note'
			? t('reversal.debitNoteDescription')
			: t('reversal.creditNoteDescription')}
	onConfirm={confirmReverse}
	onClose={() => (reverseKind = null)}
/>
