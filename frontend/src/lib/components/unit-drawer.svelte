<script lang="ts">
	import { api, ApiError, type ProductUnit } from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import {
		Sheet,
		SheetContent,
		SheetDescription,
		SheetHeader,
		SheetTitle
	} from '$lib/components/ui/sheet';
	import { t } from '$lib/i18n/index.svelte.ts';

	let {
		open,
		unit,
		onClose,
		onSaved
	}: {
		/** The drawer is URL state of the units panel: Back closes it and a link to a
		 * unit is shareable, exactly like the product, group, category, supplier and
		 * customer drawers. */
		open: boolean;
		/** `null` creates a unit; a row edits that one. */
		unit: ProductUnit | null;
		onClose: () => void;
		/** A write landed: the page invalidates its load data. */
		onSaved: () => Promise<void>;
	} = $props();

	// `code` and `allows_fractional` are fixed at creation (S1): they seed the
	// create form, and on edit they are shown read-only and never sent — the
	// server answers 422 when either travels on a PATCH.
	let code = $state('');
	let name = $state('');
	let allowsFractional = $state(false);
	let isActive = $state(true);
	let saving = $state(false);
	let formError = $state<string | null>(null);

	// Never carry a previous attempt (or its error) into the next open.
	$effect(() => {
		open && unit?.id;
		if (!open) return;
		code = unit?.code ?? '';
		name = unit?.name ?? '';
		allowsFractional = unit?.allows_fractional ?? false;
		isActive = unit?.is_active ?? true;
		formError = null;
	});

	/** The server is the only validator; its `problem.detail` is the message (422/409 included). */
	function failure(error: unknown): string {
		if (error instanceof ApiError) {
			return error.problem?.detail ?? t('common.serverRejected', { status: error.status });
		}
		return t('common.serverUnreachable');
	}

	async function submit() {
		formError = null;
		saving = true;
		try {
			if (unit) {
				// Only the rename and the active state travel: `code` and
				// `allows_fractional` stay on screen, read-only, and unsent.
				await api.updateProductUnit(unit.id, { name, is_active: isActive });
			} else {
				await api.createProductUnit({
					code: code.trim(),
					name,
					allows_fractional: allowsFractional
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

<Sheet {open} onOpenChange={(o) => !o && onClose()}>
	<SheetContent side="right" class="overflow-y-auto sm:max-w-md">
		<SheetHeader class="border-b border-border">
			<SheetTitle>{unit ? t('units.edit') : t('units.new')}</SheetTitle>
			<SheetDescription>
				{unit ? t('units.editDescription') : t('units.createDescription')}
			</SheetDescription>
		</SheetHeader>

		<form
			class="grid gap-4 px-4 pb-6"
			onsubmit={(event) => {
				event.preventDefault();
				submit();
			}}
		>
			<div class="grid gap-2">
				<Label for="unit-code">{t('units.code')}</Label>
				<Input id="unit-code" bind:value={code} required maxlength={16} disabled={!!unit} />
				{#if unit}
					<p class="text-xs text-muted-foreground">{t('units.immutableHint')}</p>
				{/if}
			</div>

			<div class="grid gap-2">
				<Label for="unit-name">{t('common.name')}</Label>
				<Input id="unit-name" bind:value={name} required maxlength={200} />
			</div>

			<div class="grid gap-2">
				<label class="flex items-center gap-2 text-sm">
					<input
						type="checkbox"
						class="size-4 accent-primary"
						bind:checked={allowsFractional}
						disabled={!!unit}
					/>
					{t('units.allowsFractional')}
				</label>
				{#if unit}
					<p class="text-xs text-muted-foreground">{t('units.immutableHint')}</p>
				{/if}
			</div>

			{#if unit}
				<div class="grid gap-2">
					<label class="flex items-center gap-2 text-sm">
						<input type="checkbox" class="size-4 accent-primary" bind:checked={isActive} />
						{t('enums.active')}
					</label>
					<p class="text-xs text-muted-foreground">{t('units.activeHint')}</p>
				</div>
			{/if}

			{#if formError}
				<p role="alert" class="text-sm text-destructive">{formError}</p>
			{/if}

			<div class="flex justify-end gap-2">
				<Button type="button" variant="outline" onclick={onClose}>{t('common.cancel')}</Button>
				<Button type="submit" disabled={saving}>
					{saving ? t('common.saving') : unit ? t('common.save') : t('units.create')}
				</Button>
			</div>
		</form>
	</SheetContent>
</Sheet>
