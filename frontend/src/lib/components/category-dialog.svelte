<script lang="ts">
	import { api, ApiError, type Category } from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import { t } from '$lib/i18n/index.svelte.ts';

	let {
		open,
		category,
		onClose,
		onSaved
	}: {
		/** The dialog is transient state of the panel, not URL state: it is not shareable. */
		open: boolean;
		/** `null` creates a category; a row edits that one. */
		category: Category | null;
		onClose: () => void;
		/** A write landed: the page invalidates its load data. */
		onSaved: () => Promise<void>;
	} = $props();

	let name = $state('');
	let description = $state('');
	let isActive = $state(true);
	let saving = $state(false);
	let formError = $state<string | null>(null);

	// Never carry a previous attempt (or its error) into the next open.
	$effect(() => {
		open && category?.id;
		if (!open) return;
		name = category?.name ?? '';
		description = category?.description ?? '';
		isActive = category?.is_active ?? true;
		formError = null;
	});

	/** The server is the only validator; its `problem.detail` is the message. */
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
			const trimmedDescription = description.trim();
			if (category) {
				const initialDescription = category.description ?? '';
				await api.updateCategory(category.id, {
					name,
					...(trimmedDescription !== initialDescription
						? { description: trimmedDescription || null }
						: {}),
					is_active: isActive
				});
			} else {
				await api.createCategory({
					name,
					description: trimmedDescription || undefined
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
			<Dialog.Title>{category ? t('categories.edit') : t('categories.new')}</Dialog.Title>
			<Dialog.Description>
				{category ? t('categories.editDescription') : t('categories.createDescription')}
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
				<Label for="category-name">{t('common.name')}</Label>
				<Input id="category-name" bind:value={name} required maxlength={200} />
			</div>

			<div class="grid gap-2">
				<Label for="category-description">{t('common.description')}</Label>
				<textarea
					id="category-description"
					bind:value={description}
					rows="3"
					placeholder={t('common.optional')}
					class="flex min-h-20 w-full rounded-md border border-input bg-transparent px-3 py-2
						text-sm shadow-xs placeholder:text-muted-foreground focus-visible:outline-none
						focus-visible:ring-2 focus-visible:ring-ring/50"
				></textarea>
			</div>

			{#if category}
				<div class="grid gap-2">
					<label class="flex items-center gap-2 text-sm">
						<input
							type="checkbox"
							class="size-4 accent-primary"
							bind:checked={isActive}
						/>
						{t('enums.active')}
					</label>
					<p class="text-xs text-muted-foreground">{t('categories.activeHint')}</p>
				</div>
			{/if}

			{#if formError}
				<p role="alert" class="text-sm text-destructive">{formError}</p>
			{/if}

			<Dialog.Footer>
				<Button type="button" variant="outline" onclick={onClose}>{t('common.cancel')}</Button>
				<Button type="submit" disabled={saving}>
					{saving ? t('common.saving') : category ? t('common.save') : t('categories.create')}
				</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
