<script lang="ts">
	import { api, ApiError, type ProductGroup } from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import { normalizeDecimalInput } from '$lib/money';
	import { t } from '$lib/i18n/index.svelte.ts';

	let {
		open,
		group,
		onClose,
		onSaved
	}: {
		/** The dialog is transient state of the panel, not URL state: it is not shareable. */
		open: boolean;
		/** `null` creates a group; a row edits that one. */
		group: ProductGroup | null;
		onClose: () => void;
		/** A write landed: the page invalidates its load data. */
		onSaved: () => Promise<void>;
	} = $props();

	let name = $state('');
	let description = $state('');
	let shareCost = $state(false);
	let isActive = $state(true);
	/** The optional unifying cost: only meaningful while the policy is on. */
	let cost = $state('');
	let saving = $state(false);
	let formError = $state<string | null>(null);

	// Never carry a previous attempt (or its error) into the next open.
	$effect(() => {
		open && group?.id;
		if (!open) return;
		name = group?.name ?? '';
		description = group?.description ?? '';
		shareCost = group?.share_cost ?? false;
		isActive = group?.is_active ?? true;
		cost = '';
		formError = null;
	});

	/** The server is the only validator; its `problem.detail` is the message. */
	function failure(error: unknown): string {
		if (error instanceof ApiError) {
			return error.problem?.detail ?? t('common.serverRejected', { status: error.status });
		}
		return t('common.serverUnreachable');
	}

	/**
	 * The unifying cost the request names, canonicalized to a dot decimal.
	 *
	 * Empty means "no cost": the group keeps the cost its members already agree
	 * on, and the server answers 422 when they do not agree. `null` means the
	 * operator typed something that is not a two-decimal amount, so nothing is
	 * sent. A cost never travels with the policy off: that pair is a 422.
	 */
	function unifyingCost(): string | undefined | null {
		if (!shareCost || !cost.trim()) return undefined;
		const normalized = normalizeDecimalInput(cost, 2);
		if (normalized === null) {
			formError = t('validation.decimal', { decimals: 2 });
			return null;
		}
		return normalized;
	}

	async function submit() {
		formError = null;
		const parsedCost = unifyingCost();
		if (parsedCost === null) return;
		saving = true;
		try {
			if (group) {
				await api.updateProductGroup(group.id, {
					name,
					description: description || undefined,
					share_cost: shareCost,
					is_active: isActive,
					...(parsedCost === undefined ? {} : { cost: parsedCost })
				});
			} else {
				await api.createProductGroup({
					name,
					description: description || undefined,
					share_cost: shareCost
				});
			}
			await onSaved();
			onClose();
		} catch (error) {
			formError = failure(error);
		} finally {
			saving = false;
		}
	}
</script>

<Dialog.Root {open} onOpenChange={(o) => !o && onClose()}>
	<Dialog.Content class="sm:max-w-md">
		<Dialog.Header>
			<Dialog.Title>{group ? t('productGroups.edit') : t('productGroups.new')}</Dialog.Title>
			<Dialog.Description>
				{group ? t('productGroups.editDescription') : t('productGroups.createDescription')}
			</Dialog.Description>
		</Dialog.Header>

		<form
			class="grid gap-4"
			onsubmit={(event) => {
				event.preventDefault();
				submit();
			}}
		>
			<div class="grid gap-2">
				<Label for="group-name">{t('common.name')}</Label>
				<Input id="group-name" bind:value={name} required maxlength={200} />
			</div>

			<div class="grid gap-2">
				<Label for="group-description">{t('common.description')}</Label>
				<!-- Empty leaves the description as it is on edit (the API COALESCEs
				     rather than clearing) and omits it on create. -->
				<textarea
					id="group-description"
					bind:value={description}
					rows="3"
					placeholder={t('common.optional')}
					class="flex min-h-20 w-full rounded-md border border-input bg-transparent px-3 py-2
						text-sm shadow-xs placeholder:text-muted-foreground focus-visible:outline-none
						focus-visible:ring-2 focus-visible:ring-ring/50"
				></textarea>
			</div>

			<div class="grid gap-2">
				<label class="flex items-center gap-2 text-sm">
					<input
						type="checkbox"
						class="size-4 accent-primary"
						bind:checked={shareCost}
					/>
					{t('productGroups.shareCost')}
				</label>
				<p class="text-xs text-muted-foreground">{t('productGroups.shareCostHint')}</p>
			</div>

			{#if shareCost}
				<div class="grid gap-2">
					<Label for="group-cost">{t('productGroups.unifyingCost')}</Label>
					<Input
						id="group-cost"
						bind:value={cost}
						inputmode="decimal"
						placeholder={t('common.optional')}
					/>
					<p class="text-xs text-muted-foreground">{t('productGroups.unifyingCostHint')}</p>
				</div>
			{/if}

			{#if group}
				<div class="grid gap-2">
					<label class="flex items-center gap-2 text-sm">
						<input
							type="checkbox"
							class="size-4 accent-primary"
							bind:checked={isActive}
						/>
						{t('enums.active')}
					</label>
					<p class="text-xs text-muted-foreground">{t('productGroups.activeHint')}</p>
				</div>
			{/if}

			{#if formError}
				<p role="alert" class="text-sm text-destructive">{formError}</p>
			{/if}

			<Dialog.Footer>
				<Button type="button" variant="outline" onclick={onClose}>{t('common.cancel')}</Button>
				<Button type="submit" disabled={saving}>
					{saving ? t('common.saving') : group ? t('common.save') : t('productGroups.create')}
				</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
