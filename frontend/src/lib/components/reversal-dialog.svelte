<script lang="ts">
	import { Button } from '$lib/components/ui/button';
	import {
		Dialog,
		DialogContent,
		DialogDescription,
		DialogFooter,
		DialogHeader,
		DialogTitle
	} from '$lib/components/ui/dialog';
	import { Label } from '$lib/components/ui/label';
	import { t } from '$lib/i18n/index.svelte.ts';
	import { REVERSAL_REASON_MAX_LENGTH, normalizeReversalReason } from '$lib/operational-payments';

	let {
		open,
		title,
		description,
		onConfirm,
		onClose
	}: {
		open: boolean;
		title: string;
		description: string;
		onConfirm: (reason: string) => Promise<void>;
		onClose: () => void;
	} = $props();

	let reason = $state('');
	let error = $state<string | null>(null);
	let busy = $state(false);

	$effect(() => {
		if (open) {
			reason = '';
			error = null;
		}
	});

	const trimmedReason = $derived(normalizeReversalReason(reason));
	const canConfirm = $derived(trimmedReason !== null && !busy);

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		const normalized = normalizeReversalReason(reason);
		if (!normalized || busy) return;
		busy = true;
		error = null;
		try {
			await onConfirm(normalized);
		} catch (cause) {
			error = cause instanceof Error ? cause.message : t('reversal.networkFailed');
		} finally {
			busy = false;
		}
	}
</script>

<Dialog open={open} onOpenChange={(value) => !value && !busy && onClose()}>
	<DialogContent class="sm:max-w-md" data-slot="reversal-dialog">
		<DialogHeader>
			<DialogTitle>{title}</DialogTitle>
			<DialogDescription>{description}</DialogDescription>
		</DialogHeader>

		<form class="grid gap-4" onsubmit={submit} novalidate>
			<div class="grid gap-1.5">
				<Label for="reversal-reason">{t('reversal.reason')}</Label>
				<textarea
					id="reversal-reason"
					rows="3"
					maxlength={REVERSAL_REASON_MAX_LENGTH}
					bind:value={reason}
					disabled={busy}
					placeholder={t('reversal.reasonPlaceholder')}
					class="flex min-h-20 w-full rounded-md border border-input bg-transparent px-2.5 py-2 text-sm shadow-xs outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-50"
				></textarea>
				<span class="text-xs text-muted-foreground">
					{t('reversal.reasonHint', { max: REVERSAL_REASON_MAX_LENGTH })}
				</span>
			</div>

			{#if error}
				<p class="text-sm text-destructive" role="alert">{error}</p>
			{/if}

			<DialogFooter>
				<Button type="button" variant="secondary" size="sm" disabled={busy} onclick={onClose}>
					{t('common.cancel')}
				</Button>
				<Button type="submit" variant="destructive" size="sm" disabled={!canConfirm}>
					{busy ? t('reversal.working') : t('reversal.confirm')}
				</Button>
			</DialogFooter>
		</form>
	</DialogContent>
</Dialog>
