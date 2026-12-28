<script lang="ts">
	import {
		api,
		ApiError,
		type Purchase,
		type PurchaseReturn,
		type PurchaseReturnsSummary
	} from '$lib/api/client';
	import PdfActions from '$lib/components/pdf-actions.svelte';
	import PurchaseReturnOriginCard from '$lib/components/purchase-return-origin-card.svelte';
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
		formatDateTime,
		formatDocNumber,
		formatMoney,
		formatNumber,
		t
	} from '$lib/i18n/index.svelte.ts';
	import { commercialPdfPath, isCommercialPdfAvailable } from '$lib/pdf';

	let {
		purchaseReturn,
		purchase,
		summary,
		onClose,
		onReversed
	}: {
		purchaseReturn: PurchaseReturn | null;
		purchase: Purchase | null;
		summary: PurchaseReturnsSummary | null;
		onClose: () => void;
		onReversed?: (ret: PurchaseReturn) => void | Promise<void>;
	} = $props();

	let reverseOpen = $state(false);
	let reverseTargetId = $state<string | null>(null);

	$effect(() => {
		const id = purchaseReturn?.id ?? null;
		if (id !== reverseTargetId) {
			reverseTargetId = id;
			reverseOpen = false;
		}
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
		const ret = purchaseReturn;
		if (!ret) return;
		let updated: PurchaseReturn;
		try {
			updated = await api.reversePurchaseReturn(ret.id, { reason });
		} catch (error) {
			throw new Error(reversalFailure(error));
		}
		reverseOpen = false;
		await onReversed?.(updated);
	}

	/** A quantity keeps up to three decimals and is never padded like money. */
	function quantityLabel(raw: string): string {
		const value = Number(raw);
		return Number.isFinite(value) ? formatNumber(value, { maximumFractionDigits: 3 }) : raw;
	}
</script>

<Dialog open={purchaseReturn !== null} onOpenChange={(open) => !open && onClose()}>
	<DialogContent class="max-h-[85vh] overflow-y-auto sm:max-w-xl" data-slot="purchase-return-detail-dialog">
		{#if purchaseReturn}
			{@const ret = purchaseReturn}
			{@const returnDocNumber = formatDocNumber('purchase_return', ret.doc_number)}
			<DialogHeader>
				<DialogTitle class="flex flex-wrap items-center gap-2 text-base">
					<span>{t('account.document.purchaseReturnTitle')}</span>
					{#if returnDocNumber}
						<Badge variant="secondary" class="font-mono text-xs tabular-nums">
							{returnDocNumber}
						</Badge>
					{/if}
					{#if ret.is_reversed}
						<Badge variant="destructive" class="text-xs">{t('reversal.reversed')}</Badge>
					{/if}
				</DialogTitle>
				<DialogDescription>
					{t('account.document.purchaseReturnSubtitle', {
						when: formatDateTime(ret.created_at)
					})}
				</DialogDescription>
			</DialogHeader>

			<PurchaseReturnOriginCard {purchase} {summary} />

			<dl class="grid grid-cols-2 gap-x-4 gap-y-2 rounded-lg border border-border bg-muted/30 p-3 text-xs sm:grid-cols-3">
				<div>
					<dt class="text-[11px] text-muted-foreground">{t('account.document.returnTotal')}</dt>
					<dd class="font-semibold tabular-nums">{formatMoney(ret.total)}</dd>
				</div>
				<div>
					<dt class="text-[11px] text-muted-foreground">{t('account.document.payableCancelled')}</dt>
					<dd class="font-medium text-primary tabular-nums">{formatMoney(ret.debt_cancelled)}</dd>
				</div>
				<div>
					<dt class="text-[11px] text-muted-foreground">{t('account.document.creditGranted')}</dt>
					<dd class="tabular-nums">{formatMoney(ret.credit_granted)}</dd>
				</div>
				{#if ret.operator}
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('common.operator')}</dt>
						<dd>{ret.operator.display_name}</dd>
					</div>
				{/if}
				<div class="col-span-2 sm:col-span-3">
					<dt class="text-[11px] text-muted-foreground">{t('common.reason')}</dt>
					<dd>{ret.reason ?? t('common.none')}</dd>
				</div>
				{#if ret.is_reversed}
					<div>
						<dt class="text-[11px] text-muted-foreground">{t('reversal.reversedAt')}</dt>
						<dd class="font-medium tabular-nums">
							{ret.reversed_at ? formatDateTime(ret.reversed_at) : t('common.none')}
						</dd>
					</div>
					<div class="col-span-2 sm:col-span-2">
						<dt class="text-[11px] text-muted-foreground">{t('reversal.reversalReason')}</dt>
						<dd>{ret.reversal_reason ?? t('common.none')}</dd>
					</div>
					{#if ret.reversal_entry_id}
						<div class="col-span-2 sm:col-span-3">
							<dt class="text-[11px] text-muted-foreground">{t('reversal.entryId')}</dt>
							<dd class="font-mono text-xs text-muted-foreground [overflow-wrap:anywhere]">
								{ret.reversal_entry_id}
							</dd>
						</div>
					{/if}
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
				{@const refundPayDocNumber = formatDocNumber('payment', ret.payment_doc_number)}
				<div class="grid gap-1.5 text-xs">
					<div class="flex flex-wrap items-center justify-between gap-2">
						<span class="text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
							{t('account.document.walletRefunds')}
						</span>
						{#if refundPayDocNumber}
							<Badge variant="secondary" class="font-mono text-[11px] tabular-nums">
								{refundPayDocNumber}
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

			<DialogFooter>
				{#if isCommercialPdfAvailable('purchase_return')}
					<PdfActions
						class="sm:mr-auto"
						path={commercialPdfPath('purchase_return', ret.id)}
						filename={returnDocNumber ?? undefined}
					/>
				{/if}
				{#if !ret.is_reversed}
					<Button
						type="button"
						variant="destructive"
						size="sm"
						onclick={() => (reverseOpen = true)}
					>
						{t('reversal.action')}
					</Button>
				{/if}
				<Button variant="secondary" size="sm" onclick={onClose}>{t('common.close')}</Button>
			</DialogFooter>
		{/if}
	</DialogContent>
</Dialog>

<ReversalDialog
	open={reverseOpen}
	title={t('reversal.purchaseReturnTitle')}
	description={t('reversal.purchaseReturnDescription')}
	onConfirm={confirmReverse}
	onClose={() => (reverseOpen = false)}
/>
