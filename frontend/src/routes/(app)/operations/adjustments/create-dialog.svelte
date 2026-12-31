<script lang="ts">
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import {
		api,
		type Product,
		type StockAdjustmentDetail,
		type StockAdjustmentDirection,
		type StockAdjustmentReason
	} from '$lib/api/client';
	import { describeError } from '$lib/api/errors';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Select from '$lib/components/ui/select';
	import { labelKey, STOCK_ADJUSTMENT_DIRECTION_LABEL, STOCK_ADJUSTMENT_REASON_LABEL } from '$lib/i18n/enums.ts';
	import { formatDocNumber, formatMoney, formatNumber, t } from '$lib/i18n/index.svelte.ts';
	import {
		STOCK_ADJUSTMENT_NOTE_MAX_LENGTH,
		STOCK_ADJUSTMENT_REASONS,
		buildCreateAdjustmentRequest,
		draftHasErrors,
		lineCostAmount,
		lockDirectionsForReason,
		reasonLocksDirectionOut,
		resolveDirection,
		totalCostAmount,
		validateDraft,
		type AdjustmentDraftLine,
		type AdjustmentLineError
	} from './adjustments.ts';

	type Props = {
		open: boolean;
		products: Product[];
		productsError?: string | null;
		onClose: () => void;
		onCreated: (created: StockAdjustmentDetail) => void | Promise<void>;
	};

	let { open, products, productsError = null, onClose, onCreated }: Props = $props();

	type LineRow = {
		key: number;
		productId: string;
		direction: StockAdjustmentDirection;
		quantity: string;
		note: string;
	};

	let reason = $state<StockAdjustmentReason>('damage');
	let note = $state('');
	let rows = $state<LineRow[]>([]);
	let idempotencyKey = $state('');
	let saving = $state(false);
	let formError = $state<string | null>(null);
	let showErrors = $state(false);
	let lineSeq = 0;

	function newLine(forReason: StockAdjustmentReason): LineRow {
		return {
			key: ++lineSeq,
			productId: '',
			direction: resolveDirection(forReason, 'out'),
			quantity: '1',
			note: ''
		};
	}

	function resetKey() {
		idempotencyKey = crypto.randomUUID();
	}

	function resetForm() {
		reason = 'damage';
		note = '';
		rows = [newLine('damage')];
		idempotencyKey = crypto.randomUUID();
		saving = false;
		formError = null;
		showErrors = false;
	}

	$effect(() => {
		if (!open) return;
		untrack(resetForm);
	});

	const directionLocked = $derived(reasonLocksDirectionOut(reason));

	function productById(id: string): Product | null {
		return products.find((product) => product.id === id) ?? null;
	}

	function draftLines(): AdjustmentDraftLine[] {
		return rows.map((row) => {
			const product = productById(row.productId);
			return {
				product,
				direction: resolveDirection(reason, row.direction),
				quantity: row.quantity,
				note: row.note
			};
		});
	}

	function draft() {
		return { reason, note, idempotencyKey, items: draftLines() };
	}

	const validation = $derived(validateDraft(draft()));
	const totalPreview = $derived(totalCostAmount(draftLines()));

	function reasonLabel(value: StockAdjustmentReason): string {
		const key = labelKey(STOCK_ADJUSTMENT_REASON_LABEL, value);
		return key ? t(key) : value;
	}

	function directionLabel(value: StockAdjustmentDirection): string {
		const key = labelKey(STOCK_ADJUSTMENT_DIRECTION_LABEL, value);
		return key ? t(key) : value;
	}

	function stockLabel(product: Product): string {
		if (product.stock === null || product.stock === undefined) return t('common.none');
		const value = Number(product.stock);
		const quantity = Number.isFinite(value)
			? formatNumber(value, { maximumFractionDigits: 3 })
			: product.stock;
		return `${quantity} ${product.unit.code}`;
	}

	function lineErrorMessage(error: AdjustmentLineError, line: LineRow): string {
		const product = productById(line.productId);
		const errors = 'stockAdjustments.create.errors' as const;
		switch (error) {
			case 'product_required':
				return t(`${errors}.productRequired`);
			case 'duplicate_product':
				return t(`${errors}.duplicateProduct`);
			case 'direction_not_allowed':
				return t(`${errors}.directionNotAllowed`);
			case 'required':
				return t(`${errors}.quantityRequired`);
			case 'decimal':
				return t(`${errors}.quantityDecimal`);
			case 'positive':
				return t(`${errors}.quantityPositive`);
			case 'whole':
				return t(`${errors}.quantityWhole`, { unit: product?.unit.code ?? '' });
			case 'exceeds_stock':
				return t(`${errors}.exceedsStock`, {
					stock: product ? stockLabel(product) : t('common.none')
				});
			case 'note_too_long':
				return t(`${errors}.lineNoteTooLong`, { max: STOCK_ADJUSTMENT_NOTE_MAX_LENGTH });
		}
	}

	function availableProducts(rowKey: number): Product[] {
		const used = new Set(
			rows
				.filter((row) => row.key !== rowKey && row.productId !== '')
				.map((row) => row.productId)
		);
		return products.filter((product) => !used.has(product.id));
	}

	function selectedProductLabel(line: LineRow): string {
		const product = productById(line.productId);
		if (!product) return t('stockAdjustments.create.selectProduct');
		return product.sku ? `${product.name} · ${product.sku}` : product.name;
	}

	function setReason(next: StockAdjustmentReason) {
		reason = next;
		rows = lockDirectionsForReason(next, rows).map((row) => ({
			...row,
			direction: resolveDirection(next, row.direction)
		}));
		resetKey();
		formError = null;
	}

	function updateRow(key: number, patch: Partial<Omit<LineRow, 'key'>>) {
		rows = rows.map((row) => (row.key === key ? { ...row, ...patch } : row));
		resetKey();
		formError = null;
	}

	function setNote(value: string) {
		note = value;
		resetKey();
		formError = null;
	}

	function addRow() {
		rows = [...rows, newLine(reason)];
		resetKey();
		formError = null;
	}

	function removeRow(key: number) {
		if (rows.length <= 1) return;
		rows = rows.filter((row) => row.key !== key);
		resetKey();
		formError = null;
	}

	function lineCostPreview(line: LineRow): string {
		return formatMoney(
			lineCostAmount({
				product: productById(line.productId),
				direction: resolveDirection(reason, line.direction),
				quantity: line.quantity,
				note: line.note
			})
		);
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (saving) return;
		formError = null;
		const result = buildCreateAdjustmentRequest(draft());
		if (!result.ok || draftHasErrors(validation)) {
			showErrors = true;
			formError = t('stockAdjustments.create.errors.fixErrors');
			return;
		}
		saving = true;
		try {
			const created = await api.createStockAdjustment(result.payload);
			const docNumber = formatDocNumber('stock_adjustment', created.doc_number) ?? '';
			toast.success(t('stockAdjustments.create.created', { docNumber }));
			await onCreated(created);
			onClose();
		} catch (error) {
			formError = describeError(error);
		} finally {
			saving = false;
		}
	}
</script>

<Dialog.Root {open} onOpenChange={(next) => !next && !saving && onClose()}>
	<Dialog.Content
		class="flex max-h-[90vh] min-w-0 flex-col gap-0 overflow-hidden p-0 sm:max-w-3xl"
		data-slot="stock-adjustment-create-dialog"
	>
		<Dialog.Header class="min-w-0 shrink-0 border-b border-border px-6 pt-5 pb-4 pr-12">
			<Dialog.Title>{t('stockAdjustments.create.title')}</Dialog.Title>
			<Dialog.Description>{t('stockAdjustments.create.subtitle')}</Dialog.Description>
		</Dialog.Header>

		<form class="flex min-h-0 min-w-0 flex-1 flex-col" onsubmit={submit} novalidate>
			<div
				class="grid min-h-0 min-w-0 flex-1 content-start gap-4 overflow-x-hidden overflow-y-auto px-6 py-4"
			>
				{#if formError}
					<p
						role="alert"
						class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
					>
						{formError}
					</p>
				{/if}
				{#if productsError}
					<p
						role="alert"
						class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
					>
						{productsError}
					</p>
				{/if}

				<div
					class="adjustment-header-grid grid min-w-0 items-start gap-4 sm:grid-cols-2"
				>
					<div class="grid min-w-0 content-start gap-1.5">
						<Label for="adjustment-reason">{t('stockAdjustments.create.reason')}</Label>
						<Select.Root
							type="single"
							value={reason}
							onValueChange={(value) => setReason(value as StockAdjustmentReason)}
						>
							<Select.Trigger id="adjustment-reason" class="w-full" disabled={saving}>
								{reasonLabel(reason)}
							</Select.Trigger>
							<Select.Content>
								{#each STOCK_ADJUSTMENT_REASONS as option (option)}
									<Select.Item value={option} label={reasonLabel(option)} />
								{/each}
							</Select.Content>
						</Select.Root>
					</div>

					<div class="grid min-w-0 content-start gap-1.5">
						<Label for="adjustment-note">{t('stockAdjustments.create.note')}</Label>
						<Input
							id="adjustment-note"
							type="text"
							autocomplete="off"
							maxlength={STOCK_ADJUSTMENT_NOTE_MAX_LENGTH}
							value={note}
							placeholder={t('stockAdjustments.create.notePlaceholder')}
							oninput={(event) => setNote(event.currentTarget.value)}
							disabled={saving}
							aria-required="true"
							aria-invalid={showErrors && validation.note ? 'true' : undefined}
						/>
						<span class="text-xs text-muted-foreground">
							{t('stockAdjustments.create.noteHint', {
								max: STOCK_ADJUSTMENT_NOTE_MAX_LENGTH
							})}
						</span>
						{#if showErrors && validation.note === 'required'}
							<p class="text-xs text-destructive" role="alert">
								{t('stockAdjustments.create.noteRequired')}
							</p>
						{:else if showErrors && validation.note === 'too_long'}
							<p class="text-xs text-destructive" role="alert">
								{t('stockAdjustments.create.noteTooLong', {
									max: STOCK_ADJUSTMENT_NOTE_MAX_LENGTH
								})}
							</p>
						{/if}
					</div>
				</div>

				<section
					class="grid min-w-0 gap-3 rounded-lg border border-border bg-muted/20 p-3.5"
				>
					<div class="flex min-w-0 flex-wrap items-center justify-between gap-2">
						<div class="min-w-0">
							<h3
								class="text-xs font-semibold uppercase tracking-wide text-muted-foreground"
							>
								{t('stockAdjustments.create.items')}
							</h3>
							{#if directionLocked}
								<p class="mt-0.5 text-xs text-muted-foreground">
									{t('stockAdjustments.create.directionLockedHint')}
								</p>
							{/if}
						</div>
						<Button
							type="button"
							variant="outline"
							size="sm"
							onclick={addRow}
							disabled={saving || products.length === 0}
						>
							{t('stockAdjustments.create.addItem')}
						</Button>
					</div>

					{#if products.length === 0}
						<p class="text-sm text-muted-foreground">
							{productsError
								? t('stockAdjustments.create.productsLoadFailed')
								: t('stockAdjustments.create.noProducts')}
						</p>
					{/if}

					<div class="grid min-w-0 gap-3">
						{#each rows as line, index (line.key)}
							{@const product = productById(line.productId)}
							{@const lineError =
								showErrors && validation.lines.length > index
									? validation.lines[index]
									: null}
							<div
								class="grid min-w-0 gap-3 rounded-lg border border-border bg-background p-3"
							>
								<div
									class="adjustment-item-grid grid min-w-0 items-end gap-3 sm:grid-cols-[minmax(0,2fr)_minmax(0,1fr)_minmax(0,1fr)_auto]"
								>
									<div class="grid min-w-0 content-start gap-1.5">
										<Label for={`adjustment-product-${line.key}`}>
											{t('stockAdjustments.create.product')}
										</Label>
										<Select.Root
											type="single"
											value={line.productId}
											onValueChange={(value) =>
												updateRow(line.key, { productId: value })}
										>
											<Select.Trigger
												id={`adjustment-product-${line.key}`}
												class="w-full"
												disabled={saving}
											>
												{selectedProductLabel(line)}
											</Select.Trigger>
											<Select.Content>
												{#each availableProducts(line.key) as option (option.id)}
													<Select.Item
														value={option.id}
														label={option.sku
															? `${option.name} · ${option.sku}`
															: option.name}
													/>
												{/each}
											</Select.Content>
										</Select.Root>
									</div>

									<div class="grid min-w-0 content-start gap-1.5">
										<Label for={`adjustment-direction-${line.key}`}>
											{t('stockAdjustments.create.direction')}
										</Label>
										{#if directionLocked}
											<div
												class="flex h-9 min-h-9 min-w-0 items-center gap-1.5 overflow-hidden rounded-md border border-border bg-muted/30 px-2 whitespace-nowrap"
												title={t(
													'stockAdjustments.create.directionLocked'
												)}
											>
												<Badge
													variant="outline"
													class="h-5 shrink-0 px-2 text-[11px]"
												>
													{directionLabel('out')}
												</Badge>
												<span
													class="min-w-0 truncate text-[11px] leading-none text-muted-foreground"
												>
													{t(
														'stockAdjustments.create.directionLocked'
													)}
												</span>
											</div>
										{:else}
											<Select.Root
												type="single"
												value={line.direction}
												onValueChange={(value) =>
													updateRow(line.key, {
														direction: value as StockAdjustmentDirection
													})}
											>
												<Select.Trigger
													id={`adjustment-direction-${line.key}`}
													class="w-full"
													disabled={saving}
												>
													{directionLabel(line.direction)}
												</Select.Trigger>
												<Select.Content>
													<Select.Item value="in" label={directionLabel('in')} />
													<Select.Item
														value="out"
														label={directionLabel('out')}
													/>
												</Select.Content>
											</Select.Root>
										{/if}
									</div>

									<div class="grid min-w-0 content-start gap-1.5">
										<Label for={`adjustment-quantity-${line.key}`}>
											{t('stockAdjustments.create.quantity')}
										</Label>
										<Input
											id={`adjustment-quantity-${line.key}`}
											inputmode="decimal"
											value={line.quantity}
											placeholder={t(
												'stockAdjustments.create.quantityPlaceholder'
											)}
											oninput={(event) =>
												updateRow(line.key, {
													quantity: event.currentTarget.value
												})}
											disabled={saving}
											aria-invalid={lineError ? 'true' : undefined}
										/>
									</div>

									<div
										class="adjustment-item-actions flex items-end justify-end sm:justify-start"
									>
										<Button
											type="button"
											variant="ghost"
											size="sm"
											onclick={() => removeRow(line.key)}
											disabled={saving || rows.length <= 1}
											aria-label={t(
												'stockAdjustments.create.removeItem'
											)}
										>
											{t('common.remove')}
										</Button>
									</div>
								</div>

								{#if product}
									<div
										class="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-muted-foreground"
									>
										<span>
											{t('stockAdjustments.create.stock')}:
											<span class="font-medium text-foreground tabular-nums">
												{stockLabel(product)}
											</span>
										</span>
										<span>
											{t('stockAdjustments.create.cost')}:
											<span class="font-medium text-foreground tabular-nums">
												{formatMoney(product.cost)}
											</span>
										</span>
									</div>
								{/if}

								<div
									class="adjustment-item-meta grid min-w-0 items-end gap-3 sm:grid-cols-[minmax(0,1fr)_auto]"
								>
									<div class="grid min-w-0 gap-1.5">
										<Label for={`adjustment-line-note-${line.key}`}>
											{t('stockAdjustments.create.lineNote')}
										</Label>
										<Input
											id={`adjustment-line-note-${line.key}`}
											type="text"
											maxlength={STOCK_ADJUSTMENT_NOTE_MAX_LENGTH}
											value={line.note}
											placeholder={t(
												'stockAdjustments.create.lineNotePlaceholder'
											)}
											oninput={(event) =>
												updateRow(line.key, {
													note: event.currentTarget.value
												})}
											disabled={saving}
										/>
									</div>
									<div
										class="grid shrink-0 gap-1 text-right sm:min-w-[7.5rem]"
									>
										<span class="text-[11px] text-muted-foreground">
											{t('stockAdjustments.create.lineCost')}
										</span>
										<span class="text-sm font-medium tabular-nums">
											{lineCostPreview(line)}
										</span>
									</div>
								</div>

								{#if lineError}
									<p class="text-xs text-destructive" role="alert">
										{lineErrorMessage(lineError, line)}
									</p>
								{/if}
							</div>
						{/each}
					</div>

					<div
						class="flex min-w-0 flex-wrap items-center justify-between gap-3 border-t border-border pt-3 text-sm"
					>
						<span class="font-medium">{t('stockAdjustments.create.totalCost')}</span>
						<span class="text-base font-semibold tabular-nums">
							{formatMoney(totalPreview)}
						</span>
					</div>
				</section>
			</div>

			<Dialog.Footer class="min-w-0 shrink-0 border-t border-border bg-popover px-6 py-4">
				<Button type="button" variant="secondary" disabled={saving} onclick={onClose}>
					{t('common.cancel')}
				</Button>
				<Button type="submit" disabled={saving || products.length === 0}>
					{saving
						? t('stockAdjustments.create.creating')
						: t('stockAdjustments.create.submit')}
				</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>

<style>
	@media (max-width: 640px) {
		.adjustment-header-grid,
		.adjustment-item-grid,
		.adjustment-item-meta {
			grid-template-columns: minmax(0, 1fr);
		}

		.adjustment-item-actions {
			justify-content: flex-end;
		}
	}
</style>
