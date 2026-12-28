<script module lang="ts">
	import type { MovementSource } from '$lib/api/client';

	export type MovementDocumentSource =
		| MovementSource
		| { kind: 'expense'; id: string }
		| { kind: 'payroll_settlement'; id: string };
</script>

<script lang="ts">
	import {
		api,
		type CreditNote,
		type Expense,
		type PayrollSettlement,
		type Purchase,
		type PurchaseReturn,
		type Role,
		type Sale
	} from '$lib/api/client';
	import { Badge } from '$lib/components/ui/badge';
	import {
		Table,
		TableBody,
		TableCell,
		TableFooter,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { formatIsoDate } from '$lib/dates';
	import {
		EXPENSE_DOCUMENT_TYPE_LABEL,
		EXPENSE_STATUS_LABEL,
		labelKey,
		payrollSettlementItemKindLabel,
		payrollSettlementStatusLabel
	} from '$lib/i18n/enums.ts';
	import {
		currentLocale,
		formatDateTime,
		formatDocNumber,
		formatMoney,
		formatNumber,
		t,
		tp
	} from '$lib/i18n/index.svelte.ts';

	import PdfActions from '$lib/components/pdf-actions.svelte';
	import { payrollSettlementHref } from '$lib/operational-payments';
	import {
		commercialPdfPath,
		expensePdfPath,
		isCommercialPdfAvailable,
		salePdfPath
	} from '$lib/pdf';

	let { source, role }: { source: MovementDocumentSource; role?: Role } = $props();

	type Loaded =
		| { kind: 'sale'; sale: Sale }
		| { kind: 'purchase'; purchase: Purchase }
		| { kind: 'credit_note'; note: CreditNote | null; saleDocNumber: number | null }
		| { kind: 'purchase_return'; ret: PurchaseReturn | null; purchaseDocNumber: number | null }
		| { kind: 'expense'; expense: Expense }
		| { kind: 'payroll_settlement'; settlement: PayrollSettlement };

	let loaded = $state<Loaded | null>(null);
	let loading = $state(true);
	let loadFailed = $state(false);
	let restricted = $state(false);
	let seq = 0;

	async function load(src: MovementDocumentSource, viewerRole: Role | undefined) {
		const current = ++seq;
		loading = true;
		loadFailed = false;
		restricted = false;
		loaded = null;
		try {
			if (src.kind === 'payroll_settlement') {
				if (viewerRole !== 'owner') {
					if (current !== seq) return;
					restricted = true;
					return;
				}
				const settlement = await api.getPayrollSettlement(src.id);
				if (current !== seq) return;
				loaded = { kind: 'payroll_settlement', settlement };
			} else if (src.kind === 'sale') {
				const sale = await api.getSale(src.id);
				if (current !== seq) return;
				loaded = { kind: 'sale', sale };
			} else if (src.kind === 'purchase') {
				const purchase = await api.getPurchase(src.id);
				if (current !== seq) return;
				loaded = { kind: 'purchase', purchase };
			} else if (src.kind === 'credit_note') {
				const summary = await api.saleCreditNotes(src.sale_id);
				if (current !== seq) return;
				const note = summary.credit_notes.find((entry) => entry.id === src.id) ?? null;
				loaded = { kind: 'credit_note', note, saleDocNumber: summary.sale_doc_number ?? null };
			} else if (src.kind === 'purchase_return') {
				const summary = await api.purchaseReturns(src.purchase_id);
				if (current !== seq) return;
				const ret = summary.returns.find((entry) => entry.id === src.id) ?? null;
				loaded = {
					kind: 'purchase_return',
					ret,
					purchaseDocNumber: summary.purchase_doc_number ?? null
				};
			} else {
				const expense = await api.getExpense(src.id);
				if (current !== seq) return;
				loaded = { kind: 'expense', expense };
			}
		} catch {
			if (current !== seq) return;
			loadFailed = true;
		} finally {
			if (current === seq) loading = false;
		}
	}

	$effect(() => {
		void load(source, role);
	});

	/** A quantity keeps up to three decimals and is never padded like money. */
	function quantityLabel(raw: string): string {
		const value = Number(raw);
		return Number.isFinite(value) ? formatNumber(value, { maximumFractionDigits: 3 }) : raw;
	}
</script>

{#snippet meta(label: string, value: string)}
	<div>
		<dt class="text-[11px] text-muted-foreground">{label}</dt>
		<dd class="text-xs font-medium tabular-nums [overflow-wrap:anywhere]">{value}</dd>
	</div>
{/snippet}

<div class="grid" data-slot="movement-document-detail">
	{#if loading}
		<p class="px-5 py-8 text-center text-sm text-muted-foreground">
			{t('account.document.loading')}
		</p>
	{:else if restricted}
		<p class="px-5 py-8 text-center text-sm text-muted-foreground" role="status">
			{t('payroll.ownerOnly')}
		</p>
	{:else if loadFailed}
		<p class="px-5 py-8 text-center text-sm text-destructive" role="alert">
			{t('account.document.loadFailed')}
		</p>
	{:else if loaded?.kind === 'sale'}
		{@const sale = loaded.sale}
		{@const docNumber = formatDocNumber('sale', sale.doc_number)}
		{@const paymentDocNumber = formatDocNumber('payment', sale.payment_doc_number)}
		<header class="border-b border-border px-5 py-4 pr-12">
			<div class="flex flex-wrap items-center gap-2">
				<h2 class="text-base font-semibold">{t('sales.sale')}</h2>
				{#if docNumber}
					<Badge variant="secondary" class="font-mono text-xs tabular-nums">{docNumber}</Badge>
				{/if}
				<Badge variant={sale.status === 'completed' ? 'outline' : 'secondary'}>
					{sale.status === 'completed' ? t('sales.statusCompleted') : t('sales.statusDraft')}
				</Badge>
			</div>
			<dl class="mt-2.5 grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-3">
				{@render meta(t('common.created'), formatDateTime(sale.created_at))}
				{@render meta(
					t('common.dueDate'),
					sale.due_date ? formatIsoDate(sale.due_date, currentLocale()) : t('common.none')
				)}
				{@render meta(
					t('common.customer'),
					sale.customer_name ?? t('common.none')
				)}
				{@render meta(
					t('common.operator'),
					sale.operator?.display_name ?? t('common.none')
				)}
			</dl>
			{#if sale.status === 'completed'}
				<div class="mt-3">
					<PdfActions
						path={salePdfPath(sale.id)}
						filename={docNumber ?? undefined}
						supportsTicket80
						defaultFormat="a4"
					/>
				</div>
			{/if}
		</header>
		<div class="grid gap-4 px-5 py-4">
			<section>
				<div class="mb-2 flex items-baseline justify-between gap-3">
					<h3 class="text-sm font-semibold">{t('sales.chargedItems')}</h3>
					<span class="text-xs whitespace-nowrap text-muted-foreground tabular-nums">
						{tp('common.itemCount', sale.item_count)}
					</span>
				</div>
				{#if sale.items.length === 0}
					<p class="text-sm text-muted-foreground">{t('sales.noItems')}</p>
				{:else}
					<div class="overflow-x-auto rounded-lg border border-border">
						<Table>
							<TableHeader>
								<TableRow>
									<TableHead>{t('common.product')}</TableHead>
									<TableHead class="text-right">{t('common.quantity')}</TableHead>
									<TableHead class="text-right">{t('sales.unitPrice')}</TableHead>
									<TableHead class="text-right">{t('common.subtotal')}</TableHead>
								</TableRow>
							</TableHeader>
							<TableBody>
								{#each sale.items as item (item.product_id)}
									<TableRow>
										<TableCell class="text-xs font-medium">{item.product_name}</TableCell>
										<TableCell class="text-right text-xs tabular-nums">
											{quantityLabel(item.quantity)}
										</TableCell>
										<TableCell class="text-right text-xs tabular-nums">
											{formatMoney(item.unit_price)}
										</TableCell>
										<TableCell class="text-right text-xs font-semibold tabular-nums">
											{formatMoney(item.subtotal)}
										</TableCell>
									</TableRow>
								{/each}
							</TableBody>
							<TableFooter class="border-t border-input bg-muted/55">
								<TableRow class="hover:bg-transparent">
									<TableHead colspan={3} class="text-right text-xs font-semibold">
										{t('common.total')}
									</TableHead>
									<TableCell class="text-right text-sm font-bold tabular-nums">
										{formatMoney(sale.total)}
									</TableCell>
								</TableRow>
							</TableFooter>
						</Table>
					</div>
				{/if}
			</section>
			<section class="border-t border-border pt-4">
				<div class="mb-2 flex flex-wrap items-center justify-between gap-2">
					<h3 class="text-sm font-semibold">{t('sales.payments')}</h3>
					{#if paymentDocNumber}
						<Badge variant="secondary" class="font-mono text-xs tabular-nums">
							{paymentDocNumber}
						</Badge>
					{/if}
				</div>
				{#if sale.payments.length === 0 && Number(sale.on_account) === 0}
					<p class="text-sm text-muted-foreground">{t('sales.noPayments')}</p>
				{:else}
					<div class="overflow-x-auto rounded-lg border border-border">
						<Table>
							<TableHeader>
								<TableRow>
									<TableHead>{t('sales.paymentMethod')}</TableHead>
									<TableHead>{t('sales.paymentWallet')}</TableHead>
									<TableHead class="text-right">{t('sales.paymentAmount')}</TableHead>
								</TableRow>
							</TableHeader>
							<TableBody>
								{#each sale.payments as payment, index (index)}
									<TableRow>
										<TableCell class="whitespace-normal">
											<div class="text-xs font-medium">{payment.payment_method_name}</div>
											{#if payment.reference_number}
												<div class="mt-0.5 font-mono text-[11px] text-muted-foreground">
													{t('sales.paymentReference')}: {payment.reference_number}
												</div>
											{/if}
											{#if payment.note}
												<div class="mt-0.5 text-[11px] text-muted-foreground">{payment.note}</div>
											{/if}
										</TableCell>
										<TableCell class="text-xs text-muted-foreground">
											{payment.wallet_name}
										</TableCell>
										<TableCell class="text-right text-xs font-semibold tabular-nums">
											{formatMoney(payment.amount)}
										</TableCell>
									</TableRow>
								{/each}
								{#if Number(sale.on_account) > 0}
									<TableRow>
										<TableCell class="text-xs font-medium">{t('pos.onAccount')}</TableCell>
										<TableCell class="text-xs text-muted-foreground"
											>{t('common.none')}</TableCell
										>
										<TableCell class="text-right text-xs font-semibold tabular-nums">
											{formatMoney(sale.on_account)}
										</TableCell>
									</TableRow>
								{/if}
							</TableBody>
						</Table>
					</div>
				{/if}
			</section>
		</div>
	{:else if loaded?.kind === 'purchase'}
		{@const purchase = loaded.purchase}
		{@const docNumber = formatDocNumber('purchase', purchase.doc_number)}
		{@const paymentDocNumber = formatDocNumber('payment', purchase.payment_doc_number)}
		<header class="border-b border-border px-5 py-4 pr-12">
			<div class="flex flex-wrap items-center gap-2">
				<h2 class="min-w-0 truncate text-base font-semibold">
					{purchase.supplier_name ?? t('purchases.noSupplier')}
				</h2>
				{#if docNumber}
					<Badge variant="secondary" class="font-mono text-xs tabular-nums">{docNumber}</Badge>
				{/if}
				<Badge variant={purchase.status === 'completed' ? 'outline' : 'secondary'}>
					{purchase.status === 'completed'
						? t('purchases.statusCompleted')
						: t('purchases.statusDraft')}
				</Badge>
			</div>
			<dl class="mt-2.5 grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-3">
				{@render meta(
					t('purchases.purchaseDate'),
					formatIsoDate(purchase.purchase_date, currentLocale())
				)}
				{@render meta(
					t('common.dueDate'),
					purchase.due_date ? formatIsoDate(purchase.due_date, currentLocale()) : t('common.none')
				)}
				{@render meta(
					t('common.operator'),
					purchase.operator?.display_name ?? t('common.none')
				)}
				{#if purchase.external_reference}
					{@render meta(t('purchases.externalReference'), purchase.external_reference)}
				{/if}
				{#if purchase.note}
					{@render meta(t('common.note'), purchase.note)}
				{/if}
			</dl>
			{#if isCommercialPdfAvailable('purchase', purchase.status)}
				<div class="mt-3">
					<PdfActions
						path={commercialPdfPath('purchase', purchase.id)}
						filename={docNumber ?? undefined}
					/>
				</div>
			{/if}
		</header>
		<div class="grid gap-4 px-5 py-4">
			<section>
				<div class="mb-2 flex items-baseline justify-between gap-2">
					<h3 class="text-sm font-semibold">{t('purchases.receivedItems')}</h3>
					<span class="text-xs text-muted-foreground tabular-nums">
						{tp('common.itemCount', purchase.item_count)}
					</span>
				</div>
				{#if purchase.items.length === 0}
					<p class="text-sm text-muted-foreground">{t('purchases.noItems')}</p>
				{:else}
					<div class="overflow-x-auto rounded-lg border border-border">
						<Table>
							<TableHeader>
								<TableRow>
									<TableHead>{t('common.product')}</TableHead>
									<TableHead class="text-right">{t('purchases.qty')}</TableHead>
									<TableHead class="text-right">{t('common.unitCost')}</TableHead>
									<TableHead class="text-right">{t('common.subtotal')}</TableHead>
								</TableRow>
							</TableHeader>
							<TableBody>
								{#each purchase.items as item (item.product_id)}
									<TableRow>
										<TableCell>
											<div class="text-xs font-medium">{item.product_name}</div>
											{#if item.product_sku}
												<span class="block font-mono text-[11px] text-muted-foreground">
													{item.product_sku}
												</span>
											{/if}
										</TableCell>
										<TableCell class="text-right text-xs tabular-nums">
											{quantityLabel(item.quantity)}
										</TableCell>
										<TableCell class="text-right text-xs tabular-nums">
											{formatMoney(item.unit_cost)}
										</TableCell>
										<TableCell class="text-right text-xs font-semibold tabular-nums">
											{formatMoney(item.subtotal)}
										</TableCell>
									</TableRow>
								{/each}
							</TableBody>
							<TableFooter class="border-t border-input bg-muted/55">
								<TableRow class="hover:bg-transparent">
									<TableHead colspan={3} class="text-right text-xs font-semibold">
										{t('common.total')}
									</TableHead>
									<TableCell class="text-right text-sm font-bold tabular-nums">
										{formatMoney(purchase.total)}
									</TableCell>
								</TableRow>
							</TableFooter>
						</Table>
					</div>
				{/if}
			</section>
			<section class="border-t border-border pt-4">
				<div class="mb-2 flex flex-wrap items-center justify-between gap-2">
					<h3 class="text-sm font-semibold">{t('purchases.payments')}</h3>
					{#if paymentDocNumber}
						<Badge variant="secondary" class="font-mono text-xs tabular-nums">
							{paymentDocNumber}
						</Badge>
					{/if}
				</div>
				{#if purchase.payments.length === 0 && Number(purchase.on_account) === 0}
					<p class="text-sm text-muted-foreground">{t('purchases.noPayments')}</p>
				{:else}
					<div class="overflow-x-auto rounded-lg border border-border">
						<Table>
							<TableHeader>
								<TableRow>
									<TableHead>{t('purchases.paymentMethod')}</TableHead>
									<TableHead>{t('purchases.paymentWallet')}</TableHead>
									<TableHead class="text-right">{t('purchases.paymentAmount')}</TableHead>
								</TableRow>
							</TableHeader>
							<TableBody>
								{#each purchase.payments as payment, index (index)}
									<TableRow>
										<TableCell class="whitespace-normal">
											<div class="text-xs font-medium">{payment.payment_method_name}</div>
											{#if payment.reference_number}
												<div class="mt-0.5 font-mono text-[11px] text-muted-foreground">
													{t('purchases.paymentReference')}: {payment.reference_number}
												</div>
											{/if}
											{#if payment.note}
												<div class="mt-0.5 text-[11px] text-muted-foreground">{payment.note}</div>
											{/if}
										</TableCell>
										<TableCell class="text-xs text-muted-foreground">
											{payment.wallet_name}
										</TableCell>
										<TableCell class="text-right text-xs font-semibold tabular-nums">
											{formatMoney(payment.amount)}
										</TableCell>
									</TableRow>
								{/each}
								{#if Number(purchase.on_account) > 0}
									<TableRow>
										<TableCell class="text-xs font-medium">{t('pos.onAccount')}</TableCell>
										<TableCell class="text-xs text-muted-foreground"
											>{t('common.none')}</TableCell
										>
										<TableCell class="text-right text-xs font-semibold tabular-nums">
											{formatMoney(purchase.on_account)}
										</TableCell>
									</TableRow>
								{/if}
							</TableBody>
						</Table>
					</div>
				{/if}
			</section>
		</div>
	{:else if loaded?.kind === 'credit_note'}
		{#if loaded.note}
			{@const note = loaded.note}
			{@const docNumber = formatDocNumber('credit_note', note.doc_number)}
			{@const saleDocNumber = formatDocNumber('sale', loaded.saleDocNumber)}
			<header class="border-b border-border px-5 py-4 pr-12">
				<div class="flex flex-wrap items-center gap-2">
					<h2 class="text-base font-semibold">{t('account.document.creditNoteTitle')}</h2>
					{#if docNumber}
						<Badge variant="secondary" class="font-mono text-xs tabular-nums">{docNumber}</Badge>
					{/if}
					{#if note.is_reversed}
						<Badge variant="destructive" class="text-xs">{t('reversal.reversed')}</Badge>
					{/if}
				</div>
				<dl class="mt-2.5 grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-3">
					{@render meta(t('common.created'), formatDateTime(note.created_at))}
					{#if saleDocNumber}
						{@render meta(t('sales.sale'), saleDocNumber)}
					{/if}
					{@render meta(t('common.operator'), note.operator?.display_name ?? t('common.none'))}
					{@render meta(t('common.reason'), note.reason ?? t('common.none'))}
				</dl>
				{#if isCommercialPdfAvailable('credit_note')}
					<div class="mt-3">
						<PdfActions
							path={commercialPdfPath('credit_note', note.id)}
							filename={docNumber ?? undefined}
						/>
					</div>
				{/if}
			</header>
			<div class="grid gap-4 px-5 py-4">
				<dl class="grid grid-cols-2 gap-x-4 gap-y-2 rounded-lg border border-border bg-muted/30 p-3 text-xs sm:grid-cols-3">
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.document.creditNoteTotal')}</dt>
						<dd class="font-semibold tabular-nums">{formatMoney(note.total)}</dd>
					</div>
					<div>
						<dt class="text-[11px] text-muted-foreground">
							{t('account.document.customerDebtCancelled')}
						</dt>
						<dd class="font-medium text-primary tabular-nums">{formatMoney(note.debt_cancelled)}</dd>
					</div>
					<div>
						<dt class="text-[11px] text-muted-foreground">
							{t('account.document.customerCreditGranted')}
						</dt>
						<dd class="tabular-nums">{formatMoney(note.credit_granted)}</dd>
					</div>
					{#if note.is_reversed}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('reversal.reversedAt')}</dt>
							<dd class="font-medium tabular-nums">
								{note.reversed_at ? formatDateTime(note.reversed_at) : t('common.none')}
							</dd>
						</div>
						<div class="col-span-2">
							<dt class="text-[11px] text-muted-foreground">{t('reversal.reversalReason')}</dt>
							<dd>{note.reversal_reason ?? t('common.none')}</dd>
						</div>
					{/if}
				</dl>
				{#if note.items.length > 0}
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
								{#each note.items as line (line.product_id)}
									<TableRow>
										<TableCell class="text-xs">{line.product_name}</TableCell>
										<TableCell class="text-right text-xs tabular-nums">
											{quantityLabel(line.quantity)}
										</TableCell>
										<TableCell class="text-right text-xs tabular-nums">
											{formatMoney(line.unit_price)}
										</TableCell>
										<TableCell class="text-right text-xs font-medium tabular-nums">
											{formatMoney(line.subtotal)}
										</TableCell>
									</TableRow>
								{/each}
							</TableBody>
						</Table>
					</div>
				{/if}
				{#if note.refunds.length > 0}
					{@const cnPayDoc = formatDocNumber('payment', note.payment_doc_number)}
					<div class="grid gap-1.5 text-xs">
						<div class="flex flex-wrap items-center justify-between gap-2">
							<span class="text-[11px] font-semibold tracking-wide text-muted-foreground uppercase">
								{t('account.document.walletRefunds')}
							</span>
							{#if cnPayDoc}
								<Badge variant="secondary" class="font-mono text-[11px] tabular-nums">
									{cnPayDoc}
								</Badge>
							{/if}
						</div>
						<div class="grid gap-1 rounded-md border border-border p-2.5">
							{#each note.refunds as refund, idx (idx)}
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
			</div>
		{:else}
			<p class="px-5 py-8 text-center text-sm text-muted-foreground">
				{t('account.document.creditNoteMissing')}
			</p>
		{/if}
	{:else if loaded?.kind === 'purchase_return'}
		{#if loaded.ret}
			{@const ret = loaded.ret}
			{@const docNumber = formatDocNumber('purchase_return', ret.doc_number)}
			{@const purchaseDocNumber = formatDocNumber('purchase', loaded.purchaseDocNumber)}
			<header class="border-b border-border px-5 py-4 pr-12">
				<div class="flex flex-wrap items-center gap-2">
					<h2 class="text-base font-semibold">{t('account.document.purchaseReturnTitle')}</h2>
					{#if docNumber}
						<Badge variant="secondary" class="font-mono text-xs tabular-nums">{docNumber}</Badge>
					{/if}
					{#if ret.is_reversed}
						<Badge variant="destructive" class="text-xs">{t('reversal.reversed')}</Badge>
					{/if}
				</div>
				<dl class="mt-2.5 grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-3">
					{@render meta(t('common.created'), formatDateTime(ret.created_at))}
					{#if purchaseDocNumber}
						{@render meta(t('purchases.purchase'), purchaseDocNumber)}
					{/if}
					{@render meta(t('common.operator'), ret.operator?.display_name ?? t('common.none'))}
					{@render meta(t('common.reason'), ret.reason ?? t('common.none'))}
				</dl>
				{#if isCommercialPdfAvailable('purchase_return')}
					<div class="mt-3">
						<PdfActions
							path={commercialPdfPath('purchase_return', ret.id)}
							filename={docNumber ?? undefined}
						/>
					</div>
				{/if}
			</header>
			<div class="grid gap-4 px-5 py-4">
				<dl class="grid grid-cols-2 gap-x-4 gap-y-2 rounded-lg border border-border bg-muted/30 p-3 text-xs sm:grid-cols-3">
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.document.returnTotal')}</dt>
						<dd class="font-semibold tabular-nums">{formatMoney(ret.total)}</dd>
					</div>
					<div>
						<dt class="text-[11px] text-muted-foreground">
							{t('account.document.payableCancelled')}
						</dt>
						<dd class="font-medium text-primary tabular-nums">
							{formatMoney(ret.debt_cancelled)}
						</dd>
					</div>
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('account.document.creditGranted')}</dt>
						<dd class="tabular-nums">{formatMoney(ret.credit_granted)}</dd>
					</div>
					{#if ret.is_reversed}
						<div>
							<dt class="text-[11px] text-muted-foreground">{t('reversal.reversedAt')}</dt>
							<dd class="font-medium tabular-nums">
								{ret.reversed_at ? formatDateTime(ret.reversed_at) : t('common.none')}
							</dd>
						</div>
						<div class="col-span-2">
							<dt class="text-[11px] text-muted-foreground">{t('reversal.reversalReason')}</dt>
							<dd>{ret.reversal_reason ?? t('common.none')}</dd>
						</div>
					{/if}
				</dl>
				{#if ret.items.length > 0}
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
								{#each ret.items as line (line.product_id)}
									<TableRow>
										<TableCell class="text-xs">{line.product_name}</TableCell>
										<TableCell class="text-right text-xs tabular-nums">
											{quantityLabel(line.quantity)}
										</TableCell>
										<TableCell class="text-right text-xs tabular-nums">
											{formatMoney(line.unit_cost)}
										</TableCell>
										<TableCell class="text-right text-xs font-medium tabular-nums">
											{formatMoney(line.subtotal)}
										</TableCell>
									</TableRow>
								{/each}
							</TableBody>
						</Table>
					</div>
				{/if}
				{#if ret.refunds.length > 0}
					{@const prPayDoc = formatDocNumber('payment', ret.payment_doc_number)}
					<div class="grid gap-1.5 text-xs">
						<div class="flex flex-wrap items-center justify-between gap-2">
							<span class="text-[11px] font-semibold tracking-wide text-muted-foreground uppercase">
								{t('account.document.walletRefunds')}
							</span>
							{#if prPayDoc}
								<Badge variant="secondary" class="font-mono text-[11px] tabular-nums">
									{prPayDoc}
								</Badge>
							{/if}
						</div>
						<div class="grid gap-1 rounded-md border border-border p-2.5">
							{#each ret.refunds as refund, idx (idx)}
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
			</div>
		{:else}
			<p class="px-5 py-8 text-center text-sm text-muted-foreground">
				{t('account.document.purchaseReturnMissing')}
			</p>
		{/if}
	{:else if loaded?.kind === 'expense'}
		{@const expense = loaded.expense}
		{@const docNumber = formatDocNumber('expense', expense.doc_number)}
		<header class="border-b border-border px-5 py-4 pr-12">
			<div class="flex flex-wrap items-center gap-2">
				<h2 class="text-base font-semibold">{t('expenses.detail.title')}</h2>
				{#if docNumber}
					<Badge variant="secondary" class="font-mono text-xs tabular-nums">{docNumber}</Badge>
				{/if}
				<Badge
					variant={expense.status === 'paid'
						? 'secondary'
						: expense.status === 'voided'
							? 'destructive'
							: 'outline'}
				>
					{t(labelKey(EXPENSE_STATUS_LABEL, expense.status) ?? 'enums.expenseStatus.pending')}
				</Badge>
				{#if expense.is_overdue}
					<Badge variant="destructive" class="text-xs">{t('common.overdue')}</Badge>
				{/if}
				<Badge variant="outline" class="text-xs">
					{t(
						labelKey(EXPENSE_DOCUMENT_TYPE_LABEL, expense.document_type) ??
							'enums.expenseDocumentType.other'
					)}
				</Badge>
			</div>
			<dl class="mt-2.5 grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-3">
				{@render meta(
					t('expenses.table.expenseDate'),
					formatIsoDate(expense.expense_date, currentLocale())
				)}
				{@render meta(
					t('common.dueDate'),
					expense.due_date
						? formatIsoDate(expense.due_date, currentLocale())
						: t('common.none')
				)}
				{@render meta(t('expenses.table.category'), expense.category_name)}
				{@render meta(t('expenses.table.payee'), expense.payee_name)}
				{@render meta(
					t('expenses.table.supplier'),
					expense.supplier_name ?? t('common.none')
				)}
				{@render meta(
					t('expenses.detail.externalReference'),
					expense.external_reference ?? t('common.none')
				)}
				{@render meta(
					t('common.operator'),
					expense.operator?.display_name ?? t('common.none')
				)}
				{@render meta(t('expenses.table.description'), expense.description)}
				{@render meta(t('expenses.detail.note'), expense.note ?? t('common.none'))}
			</dl>
			<div class="mt-3">
				<PdfActions
					path={expensePdfPath(expense.id)}
					filename={docNumber ?? undefined}
					supportsTicket80={false}
				/>
			</div>
		</header>
		<div class="grid gap-4 px-5 py-4">
			<dl
				class="grid grid-cols-2 gap-x-4 gap-y-2 rounded-lg border border-border bg-muted/30 p-3 text-xs sm:grid-cols-3"
			>
				<div>
					<dt class="text-[11px] text-muted-foreground">{t('common.total')}</dt>
					<dd class="font-semibold tabular-nums">{formatMoney(expense.total)}</dd>
				</div>
				<div>
					<dt class="text-[11px] text-muted-foreground">{t('expenses.table.paid')}</dt>
					<dd class="font-medium text-primary tabular-nums">
						{formatMoney(expense.paid_total)}
					</dd>
				</div>
				<div>
					<dt class="text-[11px] text-muted-foreground">
						{t('expenses.table.outstanding')}
					</dt>
					<dd class="tabular-nums">{formatMoney(expense.outstanding_total)}</dd>
				</div>
			</dl>

			<section class="border-t border-border pt-4">
				<div class="mb-2 flex items-baseline justify-between gap-2">
					<h3 class="text-sm font-semibold">{t('expenses.detail.payments')}</h3>
					<span class="text-xs text-muted-foreground tabular-nums">
						{tp('expenses.detail.paymentCount', expense.payments.length)}
					</span>
				</div>
				{#if expense.payments.length === 0}
					<p class="text-sm text-muted-foreground">
						{t('expenses.detail.paymentsEmpty')}
					</p>
				{:else}
					<div class="overflow-x-auto rounded-lg border border-border">
						<Table>
							<TableHeader>
								<TableRow>
									<TableHead>{t('expenses.detail.paymentDoc')}</TableHead>
									<TableHead>{t('expenses.detail.paymentDate')}</TableHead>
									<TableHead>{t('expenses.detail.paymentMethods')}</TableHead>
									<TableHead class="text-right">
										{t('expenses.detail.paymentAmount')}
									</TableHead>
								</TableRow>
							</TableHeader>
							<TableBody>
								{#each expense.payments as payment (payment.id)}
									{@const payDocNumber =
										formatDocNumber('payment', payment.doc_number) ?? t('common.none')}
									<TableRow>
										<TableCell class="align-top whitespace-normal">
											<div class="flex flex-wrap items-center gap-1">
												<Badge
													variant="secondary"
													class="font-mono text-[11px] tabular-nums"
												>
													{payDocNumber}
												</Badge>
												{#if payment.is_reversed}
													<Badge variant="destructive" class="text-[11px]">
														{t('expenses.detail.paymentReversed')}
													</Badge>
												{:else}
													<Badge variant="outline" class="text-[11px]">
														{t('expenses.detail.paymentActive')}
													</Badge>
												{/if}
											</div>
											{#if payment.is_reversed}
												<div class="mt-1 text-[11px] text-destructive">
													{#if payment.reversed_at}
														<div>
															{t('reversal.reversedAt')}:
															{formatDateTime(payment.reversed_at)}
														</div>
													{/if}
													{#if payment.reversal_reason}
														<div>
															{t('reversal.reversalReason')}:
															{payment.reversal_reason}
														</div>
													{/if}
												</div>
											{/if}
											{#if payment.note}
												<div class="mt-1 text-[11px] text-muted-foreground">
													{payment.note}
												</div>
											{/if}
										</TableCell>
										<TableCell
											class="align-top text-xs whitespace-nowrap text-muted-foreground tabular-nums"
										>
											{formatDateTime(payment.created_at)}
										</TableCell>
										<TableCell class="align-top whitespace-normal">
											<ul class="grid gap-1">
												{#each payment.tenders as tender (tender.id)}
													<li class="text-[11px]">
														<span class="font-medium">
															{tender.payment_method_name}
														</span>
														<span class="text-muted-foreground">
															· {tender.wallet_name}
														</span>
														{#if tender.reference_number}
															<span class="font-mono text-muted-foreground">
																· {tender.reference_number}
															</span>
														{/if}
														{#if tender.note}
															<span class="text-muted-foreground">
																· {tender.note}
															</span>
														{/if}
														<span class="font-medium tabular-nums">
															· {formatMoney(tender.amount)}
														</span>
													</li>
												{/each}
											</ul>
										</TableCell>
										<TableCell
											class="text-right align-top text-xs font-semibold tabular-nums"
										>
											{formatMoney(payment.total)}
										</TableCell>
									</TableRow>
								{/each}
							</TableBody>
						</Table>
					</div>
				{/if}
			</section>
		</div>
	{:else if loaded?.kind === 'payroll_settlement'}
		{@const settlement = loaded.settlement}
		{@const docNumber = formatDocNumber('payroll_settlement', settlement.doc_number)}
		{@const payrollHref = payrollSettlementHref(settlement.id)}
		<header class="border-b border-border px-5 py-4 pr-12">
			<div class="flex flex-wrap items-center gap-2">
				<h2 class="text-base font-semibold">{t('payroll.detail.title')}</h2>
				{#if docNumber}
					<Badge variant="secondary" class="font-mono text-xs tabular-nums">{docNumber}</Badge>
				{/if}
				<Badge
					variant={settlement.status === 'paid'
						? 'secondary'
						: settlement.status === 'voided'
							? 'destructive'
							: 'outline'}
				>
					{t(payrollSettlementStatusLabel(settlement.status))}
				</Badge>
			</div>
			<dl class="mt-2.5 grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-3">
				{@render meta(t('payroll.table.employee'), settlement.display_name)}
				{@render meta(
					t('payroll.detail.period'),
					t('payroll.detail.periodRange', {
						start: formatIsoDate(settlement.period_start, currentLocale()),
						end: formatIsoDate(settlement.period_end, currentLocale())
					})
				)}
				{@render meta(
					t('payroll.table.settlementDate'),
					formatIsoDate(settlement.settlement_date, currentLocale())
				)}
				{@render meta(
					t('common.dueDate'),
					settlement.due_date
						? formatIsoDate(settlement.due_date, currentLocale())
						: t('common.none')
				)}
				{@render meta(
					t('common.operator'),
					settlement.operator?.display_name ?? t('common.none')
				)}
				{@render meta(t('common.note'), settlement.note ?? t('common.none'))}
			</dl>
		</header>
		<div class="grid gap-4 px-5 py-4">
			<dl
				class="grid grid-cols-2 gap-x-4 gap-y-2 rounded-lg border border-border bg-muted/30 p-3 text-xs sm:grid-cols-3"
			>
				<div>
					<dt class="text-[11px] text-muted-foreground">{t('payroll.detail.netTotal')}</dt>
					<dd class="font-semibold tabular-nums">{formatMoney(settlement.net_total)}</dd>
				</div>
				<div>
					<dt class="text-[11px] text-muted-foreground">{t('payroll.table.paid')}</dt>
					<dd class="font-medium text-primary tabular-nums">
						{formatMoney(settlement.paid_total)}
					</dd>
				</div>
				<div>
					<dt class="text-[11px] text-muted-foreground">
						{t('payroll.table.outstanding')}
					</dt>
					<dd class="font-semibold tabular-nums">
						{formatMoney(settlement.outstanding_total)}
					</dd>
				</div>
			</dl>
			<section>
				<h3 class="mb-2 text-sm font-semibold">{t('payroll.detail.breakdown')}</h3>
				<dl
					class="grid grid-cols-2 gap-x-4 gap-y-2 rounded-lg border border-border p-3 text-xs sm:grid-cols-3"
				>
					<div>
						<dt class="text-[11px] text-muted-foreground">
							{t('payroll.detail.baseAmount')}
						</dt>
						<dd class="font-medium tabular-nums">
							{formatMoney(settlement.base_amount)}
						</dd>
					</div>
					<div>
						<dt class="text-[11px] text-muted-foreground">
							{t('payroll.detail.additions')}
						</dt>
						<dd class="font-medium tabular-nums">
							{formatMoney(settlement.additions_total)}
						</dd>
					</div>
					<div>
						<dt class="text-[11px] text-muted-foreground">
							{t('payroll.detail.deductions')}
						</dt>
						<dd class="font-medium tabular-nums">
							{formatMoney(settlement.deductions_total)}
						</dd>
					</div>
				</dl>
			</section>
			{#if settlement.items.length > 0}
				<section>
					<div class="mb-2 flex items-baseline justify-between gap-2">
						<h3 class="text-sm font-semibold">{t('payroll.detail.items')}</h3>
						<span class="text-xs text-muted-foreground tabular-nums">
							{tp('common.itemCount', settlement.items.length)}
						</span>
					</div>
					<div class="overflow-x-auto rounded-lg border border-border">
						<Table>
							<TableHeader>
								<TableRow>
									<TableHead>{t('payroll.create.adjustmentKind')}</TableHead>
									<TableHead>{t('payroll.create.adjustmentLabel')}</TableHead>
									<TableHead class="text-right">
										{t('payroll.create.adjustmentAmount')}
									</TableHead>
								</TableRow>
							</TableHeader>
							<TableBody>
								{#each settlement.items as item (item.position)}
									<TableRow>
										<TableCell>
											<Badge variant="outline" class="text-[11px]">
												{t(payrollSettlementItemKindLabel(item.kind))}
											</Badge>
										</TableCell>
										<TableCell class="text-xs">{item.label}</TableCell>
										<TableCell
											class="text-right text-xs font-medium tabular-nums"
										>
											{formatMoney(item.amount)}
										</TableCell>
									</TableRow>
								{/each}
							</TableBody>
						</Table>
					</div>
				</section>
			{:else}
				<p class="text-sm text-muted-foreground">{t('payroll.detail.itemsEmpty')}</p>
			{/if}
			{#if payrollHref}
				<a
					href={payrollHref}
					class="w-fit rounded-sm text-xs font-medium text-primary underline-offset-2 hover:underline focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
					data-testid="movement-payroll-settlement-link"
				>
					{t('payroll.openDetail')}
				</a>
			{/if}
		</div>
	{/if}
</div>
