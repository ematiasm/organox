<script lang="ts">
	/**
	 * Generation preview for Pedidos (odd/tasks/purchase-orders.md, T8, S4).
	 *
	 * The dialog shows every eligible product, lets the operator exclude lines,
	 * adjust quantities, override the supplier with an active one and edit the
	 * estimated unit cost. Unresolved lines must be assigned an active supplier
	 * and a positive cost, or excluded, before drafts can be created.
	 */
	import {
		api,
		type GenerationPreviewLine,
		type PurchaseOrder,
		type Supplier
	} from '$lib/api/client';
	import { describeError } from '$lib/api/errors';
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
	import { Input } from '$lib/components/ui/input';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { labelKey, SUPPLIER_RESOLUTION_REASON_LABEL } from '$lib/i18n/enums.ts';
	import { formatMoney, formatNumber, t, tp } from '$lib/i18n/index.svelte.ts';
	import { lineSubtotalCents } from '$lib/money';
	import {
		defaultPreviewSelection,
		evaluatePreviewLine,
		groupPreviewOrderLines,
		type PreviewLineIssue,
		type PreviewLineSelection
	} from '$lib/purchase-orders';

	let {
		open,
		suppliers,
		onClose,
		onCreated
	}: {
		open: boolean;
		suppliers: Supplier[];
		onClose: () => void;
		onCreated: (orders: PurchaseOrder[]) => void | Promise<void>;
	} = $props();

	let lines = $state<GenerationPreviewLine[]>([]);
	let selections = $state<Record<string, PreviewLineSelection>>({});
	let loading = $state(false);
	let submitting = $state(false);
	let error = $state<string | null>(null);
	let requestId = 0;

	$effect(() => {
		if (!open) return;
		void loadPreview();
	});

	async function loadPreview() {
		const currentRequest = ++requestId;
		loading = true;
		error = null;
		lines = [];
		selections = {};
		try {
			const preview = await api.getPurchaseOrderGenerationPreview();
			if (currentRequest !== requestId) return;
			const nextLines = preview.lines ?? [];
			lines = nextLines;
			selections = Object.fromEntries(
				nextLines.map((line) => [line.product_id, defaultPreviewSelection(line)])
			);
		} catch (cause) {
			if (currentRequest !== requestId) return;
			error = describeError(cause);
		} finally {
			if (currentRequest === requestId) loading = false;
		}
	}

	const activeSupplierIds = $derived(new Set(suppliers.map((supplier) => supplier.id)));
	const supplierNameById = $derived(
		Object.fromEntries(suppliers.map((supplier) => [supplier.id, supplier.name]))
	);
	const outcomes = $derived(
		lines.map((line) =>
			evaluatePreviewLine(
				line,
				selections[line.product_id] ?? defaultPreviewSelection(line),
				activeSupplierIds
			)
		)
	);
	const readyLines = $derived(
		outcomes.flatMap((outcome) => (outcome.status === 'ready' ? [outcome.line] : []))
	);
	const invalidCount = $derived(outcomes.filter((outcome) => outcome.status === 'invalid').length);
	const includedCount = $derived(
		outcomes.filter((outcome) => outcome.status !== 'excluded').length
	);
	const groups = $derived(groupPreviewOrderLines(readyLines, supplierNameById));
	const canCreate = $derived(
		!submitting && !loading && readyLines.length > 0 && invalidCount === 0
	);

	function selectionFor(line: GenerationPreviewLine): PreviewLineSelection {
		return selections[line.product_id] ?? defaultPreviewSelection(line);
	}

	function setSelection(
		line: GenerationPreviewLine,
		patch: Partial<PreviewLineSelection>
	) {
		const current = selectionFor(line);
		selections = { ...selections, [line.product_id]: { ...current, ...patch } };
	}

	function quantityLabel(raw: string): string {
		const value = Number(raw);
		return Number.isFinite(value) ? formatNumber(value, { maximumFractionDigits: 3 }) : raw;
	}

	function issueLabel(issue: PreviewLineIssue, line: GenerationPreviewLine): string {
		switch (issue) {
			case 'quantity_required':
				return t('purchaseOrders.errors.quantityRequired');
			case 'quantity_decimal':
				return t('purchaseOrders.errors.quantityDecimal');
			case 'quantity_positive':
				return t('purchaseOrders.errors.quantityPositive');
			case 'quantity_whole':
				return t('purchaseOrders.errors.quantityWhole', { unit: line.unit_code });
			case 'cost_required':
				return t('purchaseOrders.errors.costRequired');
			case 'cost_decimal':
				return t('purchaseOrders.errors.costDecimal');
			case 'cost_positive':
				return t('purchaseOrders.errors.costPositive');
			case 'supplier_required':
				return t('purchaseOrders.errors.supplierRequired');
			case 'supplier_inactive':
				return t('purchaseOrders.errors.supplierInactive');
		}
	}

	function reasonLabel(line: GenerationPreviewLine): string {
		const key = labelKey(SUPPLIER_RESOLUTION_REASON_LABEL, line.resolution_reason);
		return key ? t(key) : line.resolution_reason;
	}

	async function submit() {
		if (!canCreate) return;
		const payload = readyLines;
		submitting = true;
		error = null;
		try {
			const response = await api.createPurchaseOrders(payload);
			await onCreated(response.orders ?? []);
			onClose();
		} catch (cause) {
			error = describeError(cause);
		} finally {
			submitting = false;
		}
	}
</script>

<Dialog open={open} onOpenChange={(value) => !value && !submitting && onClose()}>
	<DialogContent
		class="max-h-[90vh] overflow-y-auto sm:max-w-6xl"
		data-slot="purchase-order-preview-dialog"
	>
		<DialogHeader>
			<DialogTitle>{t('purchaseOrders.preview.title')}</DialogTitle>
			<DialogDescription>{t('purchaseOrders.preview.description')}</DialogDescription>
		</DialogHeader>

		{#if loading}
			<p class="py-10 text-center text-sm text-muted-foreground" role="status">
				{t('purchaseOrders.preview.loading')}
			</p>
		{:else if error && lines.length === 0}
			<div class="grid justify-center gap-3 py-10 text-center">
				<p class="text-sm text-destructive" role="alert">{error}</p>
				<div>
					<Button type="button" variant="outline" size="sm" onclick={loadPreview}>
						{t('purchaseOrders.preview.retry')}
					</Button>
				</div>
			</div>
		{:else if lines.length === 0}
			<p class="py-10 text-center text-sm text-muted-foreground" role="status">
				{t('purchaseOrders.preview.empty')}
			</p>
		{:else}
			<div class="grid gap-3">
				<div class="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
					<span>{tp('purchaseOrders.preview.readyCount', readyLines.length)}</span>
					{#if invalidCount > 0}
						<span class="text-destructive">
							{tp('purchaseOrders.preview.invalidCount', invalidCount)}
						</span>
					{/if}
				</div>

				<div class="overflow-x-auto rounded-lg border border-border">
					<Table>
						<TableHeader>
							<TableRow>
								<TableHead class="w-10">{t('purchaseOrders.preview.include')}</TableHead>
								<TableHead>{t('common.product')}</TableHead>
								<TableHead class="text-right">{t('purchaseOrders.preview.stock')}</TableHead>
								<TableHead class="text-right">{t('purchaseOrders.preview.min')}</TableHead>
								<TableHead class="text-right">{t('purchaseOrders.preview.max')}</TableHead>
								<TableHead class="text-right">{t('purchaseOrders.preview.pending')}</TableHead>
								<TableHead class="text-right">{t('purchaseOrders.preview.suggested')}</TableHead>
								<TableHead class="text-right">{t('common.quantity')}</TableHead>
								<TableHead>{t('purchaseOrders.supplier')}</TableHead>
								<TableHead>{t('common.reason')}</TableHead>
								<TableHead class="text-right">{t('purchaseOrders.preview.estimatedCost')}</TableHead>
								<TableHead class="text-right">{t('purchaseOrders.preview.lineTotal')}</TableHead>
							</TableRow>
						</TableHeader>
						<TableBody>
							{#each lines as line, index (line.product_id)}
								{@const selection = selectionFor(line)}
								{@const outcome = outcomes[index]}
								{@const subtotal =
									outcome?.status === 'ready'
										? lineSubtotalCents(outcome.line.quantity, outcome.line.unit_cost ?? '0')
										: null}
								<TableRow class={outcome?.status === 'excluded' ? 'opacity-55' : undefined}>
									<TableCell>
										<input
											type="checkbox"
											class="size-4 accent-primary"
											checked={!selection.excluded}
											disabled={submitting}
											aria-label={t('purchaseOrders.preview.includeLine', {
												product: line.product_name
											})}
											onchange={(event) =>
												setSelection(line, { excluded: !event.currentTarget.checked })}
										/>
									</TableCell>
									<TableCell class="min-w-48">
										<div class="font-medium">{line.product_name}</div>
										<div class="text-xs text-muted-foreground">
											{#if line.product_sku}{line.product_sku} · {/if}{line.unit_code}
										</div>
									</TableCell>
									<TableCell class="text-right tabular-nums">
										{quantityLabel(line.current_stock)}
									</TableCell>
									<TableCell class="text-right tabular-nums">
										{quantityLabel(line.min_stock)}
									</TableCell>
									<TableCell class="text-right tabular-nums">
										{quantityLabel(line.max_stock)}
									</TableCell>
									<TableCell class="text-right tabular-nums">
										{quantityLabel(line.pending_quantity)}
									</TableCell>
									<TableCell class="text-right tabular-nums">
										{quantityLabel(line.suggested_quantity)}
									</TableCell>
									<TableCell class="text-right">
										<Input
											type="text"
											inputmode="decimal"
											aria-label={`${t('common.quantity')} ${line.product_name}`}
											value={selection.quantity}
											disabled={selection.excluded || submitting}
											class="ml-auto h-8 w-24 text-right tabular-nums"
											oninput={(event) =>
												setSelection(line, { quantity: event.currentTarget.value })}
										/>
									</TableCell>
									<TableCell class="min-w-48">
										<select
											aria-label={`${t('purchaseOrders.supplier')} ${line.product_name}`}
											class="flex h-8 w-full min-w-44 rounded-md border border-input bg-background px-2 py-1 text-sm shadow-xs focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none disabled:pointer-events-none disabled:opacity-50 dark:bg-input/30"
											value={selection.supplierId}
											disabled={selection.excluded || submitting}
											onchange={(event) =>
												setSelection(line, { supplierId: event.currentTarget.value })}
										>
											<option value="">{t('purchaseOrders.preview.chooseSupplier')}</option>
											{#each suppliers as supplier (supplier.id)}
												<option value={supplier.id}>{supplier.name}</option>
											{/each}
										</select>
									</TableCell>
									<TableCell>
										<Badge variant={line.supplier_id ? 'secondary' : 'outline'} class="whitespace-normal">
											{reasonLabel(line)}
										</Badge>
									</TableCell>
									<TableCell class="text-right">
										<Input
											type="text"
											inputmode="decimal"
											aria-label={`${t('common.unitCost')} ${line.product_name}`}
											value={selection.unitCost}
											disabled={selection.excluded || submitting}
											class="ml-auto h-8 w-24 text-right tabular-nums"
											oninput={(event) =>
												setSelection(line, { unitCost: event.currentTarget.value })}
										/>
									</TableCell>
									<TableCell class="text-right font-medium tabular-nums">
										{subtotal === null ? t('common.none') : formatMoney(subtotal)}
									</TableCell>
								</TableRow>
								{#if outcome?.status === 'invalid'}
									<TableRow class="bg-destructive/5">
										<TableCell></TableCell>
										<TableCell colspan={11} class="text-xs text-destructive" role="alert">
											{issueLabel(outcome.error, line)}
										</TableCell>
									</TableRow>
								{/if}
							{/each}
						</TableBody>
					</Table>
				</div>

				{#if groups.length > 0}
					<div class="rounded-lg border border-border bg-muted/30 p-3">
						<h3 class="mb-2 text-sm font-semibold">{t('purchaseOrders.preview.groupSummaryTitle')}</h3>
						<ul class="grid gap-1 text-sm">
							{#each groups as group (group.supplierId)}
								<li class="flex flex-wrap items-center justify-between gap-2">
									<span class="font-medium">
										{group.supplierName || group.supplierId}
									</span>
									<span class="text-muted-foreground tabular-nums">
										{tp('purchaseOrders.preview.groupLines', group.lineCount)} ·
										{formatMoney(group.totalCents)}
									</span>
								</li>
							{/each}
						</ul>
					</div>
				{/if}

				{#if error}
					<p class="text-sm text-destructive" role="alert">{error}</p>
				{/if}
			</div>
		{/if}

		<DialogFooter>
			<Button type="button" variant="outline" disabled={submitting} onclick={onClose}>
				{t('common.close')}
			</Button>
			{#if lines.length > 0}
				<Button type="button" disabled={!canCreate} onclick={submit}>
					{submitting ? t('purchaseOrders.preview.creating') : t('purchaseOrders.preview.create')}
				</Button>
			{/if}
		</DialogFooter>
	</DialogContent>
</Dialog>
