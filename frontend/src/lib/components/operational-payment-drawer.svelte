<script lang="ts">
	import {
		api,
		ApiError,
		type OperationalPaymentDetail,
		type OperationalPaymentKind,
		type PaymentDirection,
		type Role
	} from '$lib/api/client';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import {
		Sheet,
		SheetContent,
		SheetHeader,
		SheetTitle
	} from '$lib/components/ui/sheet';
	import {
		Table,
		TableBody,
		TableCell,
		TableFooter,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import {
		PAYMENT_DIRECTION_LABEL,
		labelKey
	} from '$lib/i18n/enums.ts';
	import {
		formatDateTime,
		formatDocNumber,
		formatMoney,
		t,
		tp
	} from '$lib/i18n/index.svelte.ts';
	import {
		canReverseOperationalPayment,
		counterpartyFromPayment,
		isPayrollPaymentRedacted,
		operationalPaymentKindLabelKey,
		payrollPaymentHref,
		resolvePaymentDocument
	} from '$lib/operational-payments';
	import PdfActions from '$lib/components/pdf-actions.svelte';
	import ReversalDialog from '$lib/components/reversal-dialog.svelte';
	import { paymentPdfPath } from '$lib/pdf';
	import { cn } from '$lib/utils';

	let {
		paymentId,
		role,
		onClose,
		onReversed
	}: {
		paymentId: string | null;
		role: Role;
		onClose: () => void;
		onReversed?: () => void | Promise<void>;
	} = $props();

	let loading = $state(false);
	let loadError = $state<string | null>(null);
	let detail = $state<OperationalPaymentDetail | null>(null);
	let reverseOpen = $state(false);
	let loadSeq = 0;

	function kindLabel(kind: OperationalPaymentKind, redacted = false): string {
		return t(operationalPaymentKindLabelKey(kind, redacted));
	}

	function directionLabel(direction: PaymentDirection): string {
		const key = labelKey(PAYMENT_DIRECTION_LABEL, direction);
		return key ? t(key) : direction;
	}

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
		if (!detail) return;
		let updated: OperationalPaymentDetail;
		try {
			updated = await api.reversePayment(detail.id, { reason });
		} catch (error) {
			throw new Error(reversalFailure(error));
		}
		detail = updated;
		reverseOpen = false;
		try {
			await onReversed?.();
		} catch {
			// The drawer already reflects the reversed payment; a list refresh failure is non-fatal.
		}
	}

	async function loadPayment(id: string) {
		const seq = ++loadSeq;
		loading = true;
		loadError = null;
		detail = null;
		reverseOpen = false;
		try {
			const loaded = await api.getOperationalPayment(id);
			if (seq !== loadSeq) return;
			detail = loaded;
		} catch (error) {
			if (seq !== loadSeq) return;
			loadError =
				error instanceof ApiError
					? (error.problem?.detail ?? t('common.serverRejected', { status: error.status }))
					: t('operationalPayments.drawerLoadFailed');
		} finally {
			if (seq === loadSeq) loading = false;
		}
	}

	$effect(() => {
		const id = paymentId;
		if (!id) {
			++loadSeq;
			loading = false;
			loadError = null;
			detail = null;
			reverseOpen = false;
			return;
		}
		void loadPayment(id);
	});
</script>

{#snippet metaPair(label: string, value: string, mono = false)}
	<div class="grid min-w-0 gap-0.5">
		<dt class="text-[0.68rem] leading-[1.35] tracking-[0.05em] text-muted-foreground uppercase">
			{label}
		</dt>
		<dd
			class={cn(
				'text-[0.8125rem] leading-[1.35] font-medium tabular-nums [overflow-wrap:anywhere]',
				mono && 'font-mono'
			)}
		>
			{value}
		</dd>
	</div>
{/snippet}

<Sheet open={paymentId !== null} onOpenChange={(open) => !open && onClose()}>
	<SheetContent
		side="right"
		class="gap-0 overflow-hidden p-0 sm:max-w-[580px]"
		data-slot="operational-payment-drawer"
	>
		{#if loading && !detail}
			<SheetHeader class="border-b border-border px-5 py-4 pr-12">
				<SheetTitle class="text-base font-semibold">
					{t('operationalPayments.drawerTitle')}
				</SheetTitle>
			</SheetHeader>
			<div class="flex-1 px-5 py-10 text-center text-sm text-muted-foreground">
				{t('operationalPayments.drawerLoading')}
			</div>
		{:else if loadError}
			<SheetHeader class="border-b border-border px-5 py-4 pr-12">
				<SheetTitle class="text-base font-semibold">
					{t('operationalPayments.drawerTitle')}
				</SheetTitle>
			</SheetHeader>
			<div class="flex-1 px-5 py-6">
				<p class="text-sm text-destructive" role="alert">{loadError}</p>
			</div>
		{:else if detail}
			{@const payDocNumber = formatDocNumber('payment', detail.doc_number)}
			{@const isPayrollPayment = detail.kind === 'employee_payment'}
			{@const payrollRedacted = isPayrollPaymentRedacted(detail, role)}
			{@const payrollHref = payrollPaymentHref(detail, role)}
			{@const linkedDoc = resolvePaymentDocument(detail, role)}
			{@const linkedDocNumber = linkedDoc ? formatDocNumber(linkedDoc.kind, linkedDoc.docNumber) : null}
			{@const party = counterpartyFromPayment(detail, role)}
			<SheetHeader class="border-b border-border px-5 py-4 pr-12">
				<div class="flex items-start justify-between gap-4">
					<div class="flex min-w-0 flex-wrap items-center gap-2">
						<SheetTitle class="text-base font-semibold">
							{t('operationalPayments.drawerTitle')}
						</SheetTitle>
						{#if payDocNumber}
							<Badge variant="secondary" class="font-mono text-xs tabular-nums">
								{payDocNumber}
							</Badge>
						{/if}
						<Badge variant="outline" class="text-xs">
							{kindLabel(detail.kind, payrollRedacted)}
						</Badge>
						{#if isPayrollPayment && !payrollRedacted && payrollHref}
							{#if linkedDocNumber && linkedDoc?.kind === 'payroll_settlement'}
								<a
									href={payrollHref}
									class="rounded-sm focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
									data-testid="payment-payroll-doc-link"
								>
									<Badge
										variant="secondary"
										class="font-mono text-xs tabular-nums hover:underline"
									>
										{linkedDocNumber}
									</Badge>
								</a>
							{:else}
								<a
									href={payrollHref}
									class="rounded-sm focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
									data-testid="payment-payroll-advance-link"
								>
									<Badge variant="outline" class="text-xs hover:underline">
										{t('operationalPayments.payrollAdvance')}
									</Badge>
								</a>
							{/if}
						{/if}
						{#if detail.is_reversed}
							<Badge variant="destructive" class="text-xs">{t('reversal.reversed')}</Badge>
						{/if}
						<Badge
							variant="outline"
							class={cn(
								'text-xs',
								detail.direction === 'inflow'
									? 'border-primary/40 bg-primary/10 text-primary'
									: 'border-destructive/40 bg-destructive/10 text-destructive'
							)}
						>
							{directionLabel(detail.direction)}
						</Badge>
					</div>
					<div class="flex-none text-right">
						<div class="text-[0.68rem] tracking-[0.05em] text-muted-foreground uppercase">
							{t('common.total')}
						</div>
						<div class="text-lg font-semibold tabular-nums">
							{formatMoney(detail.total)}
						</div>
					</div>
				</div>

				<dl class="mt-2.5 grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-3">
					{@render metaPair(t('common.when'), formatDateTime(detail.created_at))}
					{@render metaPair(
						t('operationalPayments.counterparty'),
						payrollRedacted
							? t('operationalPayments.redactedEmployee')
							: party
								? party.name
								: isPayrollPayment
									? t('common.none')
									: t('operationalPayments.walkIn')
					)}
					{@render metaPair(
						t('common.operator'),
						detail.operator?.display_name ?? t('common.none')
					)}
					{@render metaPair(
						t('operationalPayments.linkedDocument'),
						linkedDocNumber ??
							(isPayrollPayment && !payrollRedacted
								? t('operationalPayments.payrollAdvance')
								: t('common.none')),
						Boolean(linkedDocNumber)
					)}
					{#if detail.is_reversed}
						{@render metaPair(
							t('reversal.reversedAt'),
							detail.reversed_at ? formatDateTime(detail.reversed_at) : t('common.none')
						)}
						{@render metaPair(
							t('reversal.reversalReason'),
							detail.reversal_reason ?? t('common.none')
						)}
						{@render metaPair(
							t('reversal.entryId'),
							detail.reversal_entry_id ?? t('common.none'),
							true
						)}
					{/if}
				</dl>
				{#if detail.note}
					<div class="mt-2 rounded-md border border-border bg-muted/30 px-3 py-2 text-xs">
						<span class="text-[11px] font-medium text-muted-foreground">{t('common.note')}:</span>
						<span class="ml-1 text-foreground">{detail.note}</span>
					</div>
				{/if}
			</SheetHeader>

			<div class="grid flex-1 content-start overflow-y-auto px-5 py-4">
				<section aria-labelledby="payment-detail-tenders-heading">
					<div class="mb-2 flex items-baseline justify-between gap-3">
						<h3 class="text-sm font-semibold" id="payment-detail-tenders-heading">
							{t('operationalPayments.tenders')}
						</h3>
						<span class="text-xs whitespace-nowrap text-muted-foreground tabular-nums">
							{tp('operationalPayments.tenderCount', detail.tenders.length)}
						</span>
					</div>

					{#if detail.tenders.length === 0}
						<p class="text-sm text-muted-foreground">{t('operationalPayments.noTenders')}</p>
					{:else}
						<div class="overflow-x-auto rounded-lg border border-border bg-background">
							<Table>
								<TableHeader>
									<TableRow>
										<TableHead>{t('operationalPayments.paymentMethod')}</TableHead>
										<TableHead>{t('common.wallet')}</TableHead>
										<TableHead>{t('operationalPayments.referenceNumber')}</TableHead>
										<TableHead class="text-right">{t('operationalPayments.amount')}</TableHead>
									</TableRow>
								</TableHeader>
								<TableBody>
									{#each detail.tenders as tender (tender.id)}
										<TableRow>
											<TableCell class="whitespace-normal">
												<div class="font-medium">{tender.payment_method_name}</div>
												{#if tender.note}
													<div class="mt-0.5 text-xs text-muted-foreground">
														{tender.note}
													</div>
												{/if}
											</TableCell>
											<TableCell class="text-muted-foreground">{tender.wallet_name}</TableCell>
											<TableCell class="font-mono text-xs text-muted-foreground">
												{tender.reference_number ?? t('common.none')}
											</TableCell>
											<TableCell class="text-right font-semibold tabular-nums">
												{formatMoney(tender.amount)}
											</TableCell>
										</TableRow>
									{/each}
								</TableBody>
								<TableFooter class="border-t border-input bg-muted/55">
									<TableRow class="hover:bg-transparent">
										<TableHead
											colspan={3}
											class="h-auto py-[0.7rem] pr-1.5 text-right text-[0.8125rem] font-semibold whitespace-nowrap"
										>
											{t('common.total')}
										</TableHead>
										<TableCell
											class="py-[0.7rem] pl-1.5 text-right text-lg font-bold tracking-[-0.01em] whitespace-nowrap tabular-nums"
										>
											{formatMoney(detail.total)}
										</TableCell>
									</TableRow>
								</TableFooter>
							</Table>
						</div>
					{/if}
				</section>
			</div>

			<footer
				class="flex flex-wrap items-center justify-between gap-3 border-t border-border px-5 py-3.5"
			>
				<div class="flex flex-wrap items-center gap-2">
					<PdfActions
						path={paymentPdfPath(detail.id)}
						filename={payDocNumber ?? undefined}
						supportsTicket80={false}
					/>
					<span class="text-xs text-muted-foreground">
						{t('operationalPayments.drawerHelper')}
					</span>
				</div>
				<div class="flex items-center gap-2">
					{#if canReverseOperationalPayment(detail, role)}
						<Button
							type="button"
							variant="destructive"
							size="sm"
							onclick={() => (reverseOpen = true)}
						>
							{t('reversal.action')}
						</Button>
					{/if}
					<Button type="button" size="sm" onclick={onClose}>
						{t('operationalPayments.done')}
					</Button>
				</div>
			</footer>
		{/if}
	</SheetContent>
</Sheet>

{#if detail}
	<ReversalDialog
		open={reverseOpen}
		title={t('reversal.paymentTitle')}
		description={t('reversal.paymentDescription')}
		onConfirm={confirmReverse}
		onClose={() => (reverseOpen = false)}
	/>
{/if}
