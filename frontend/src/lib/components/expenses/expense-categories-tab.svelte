<script lang="ts">
	import { toast } from 'svelte-sonner';
	import { api, type ExpenseCategory } from '$lib/api/client';
	import { describeError } from '$lib/api/errors';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { visibleExpenseCategories } from '$lib/expenses';
	import { t, tp } from '$lib/i18n/index.svelte.ts';
	import PencilIcon from '@lucide/svelte/icons/pencil';

	type Props = {
		categories: ExpenseCategory[];
		loadError?: string | null;
		onChanged: () => void | Promise<void>;
	};

	let { categories, loadError = null, onChanged }: Props = $props();

	let showInactive = $state(false);
	let newName = $state('');
	let creating = $state(false);
	let createError = $state<string | null>(null);
	let actionError = $state<string | null>(null);
	let editingId = $state<string | null>(null);
	let editName = $state('');
	let renaming = $state(false);
	let statusBusyId = $state<string | null>(null);

	const visibleCategories = $derived(visibleExpenseCategories(categories, showInactive));

	async function createCategory(event: SubmitEvent) {
		event.preventDefault();
		if (creating) return;
		const name = newName.trim();
		if (name === '') return;
		creating = true;
		createError = null;
		try {
			await api.createExpenseCategory({ name });
			newName = '';
			toast.success(t('expenses.categories.created'));
			await onChanged();
		} catch (error) {
			createError = describeError(error);
		} finally {
			creating = false;
		}
	}

	function startRename(category: ExpenseCategory) {
		editingId = category.id;
		editName = category.name;
		actionError = null;
	}

	function cancelRename() {
		editingId = null;
		editName = '';
	}

	async function saveRename(category: ExpenseCategory) {
		if (renaming) return;
		const name = editName.trim();
		if (name === '' || name === category.name) {
			if (name === category.name) cancelRename();
			return;
		}
		renaming = true;
		actionError = null;
		try {
			await api.updateExpenseCategory(category.id, { name });
			editingId = null;
			editName = '';
			toast.success(t('expenses.categories.renamed'));
			await onChanged();
		} catch (error) {
			actionError = describeError(error);
		} finally {
			renaming = false;
		}
	}

	async function toggleActive(category: ExpenseCategory) {
		if (statusBusyId !== null) return;
		actionError = null;
		statusBusyId = category.id;
		try {
			await api.updateExpenseCategory(category.id, { is_active: !category.is_active });
			toast.success(t('expenses.categories.statusChanged'));
			await onChanged();
		} catch (error) {
			actionError = describeError(error);
		} finally {
			statusBusyId = null;
		}
	}
</script>

<section class="grid gap-4">
	<div>
		<h2 class="text-base font-semibold tracking-tight">{t('expenses.categories.title')}</h2>
		<p class="mt-1 text-sm text-muted-foreground">{t('expenses.categories.description')}</p>
	</div>

	{#if loadError}
		<p
			role="alert"
			class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
		>
			{loadError}
		</p>
	{/if}

	<form class="flex flex-wrap items-end gap-2" onsubmit={createCategory}>
		<div class="grid min-w-[220px] flex-1 gap-1.5">
			<Label for="expense-category-new-name">{t('expenses.categories.name')}</Label>
			<Input
				id="expense-category-new-name"
				type="text"
				autocomplete="off"
				placeholder={t('expenses.categories.namePlaceholder')}
				value={newName}
				oninput={(event) => (newName = event.currentTarget.value)}
				disabled={creating}
			/>
		</div>
		<Button type="submit" disabled={creating || newName.trim() === ''}>
			{creating ? t('expenses.categories.creating') : t('expenses.categories.create')}
		</Button>
	</form>

	{#if createError}
		<p
			role="alert"
			class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
		>
			{createError}
		</p>
	{/if}

	{#if actionError}
		<p
			role="alert"
			class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
		>
			{actionError}
		</p>
	{/if}

	<div class="flex flex-wrap items-center justify-between gap-2">
		<label class="inline-flex items-center gap-2 text-sm">
			<input type="checkbox" bind:checked={showInactive} />
			<span>{t('expenses.categories.showInactive')}</span>
		</label>
		<span class="text-xs text-muted-foreground tabular-nums">
			{tp('expenses.categories.categoryCount', visibleCategories.length)}
		</span>
	</div>

	{#if categories.length === 0}
		<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
			{t('expenses.categories.empty')}
		</div>
	{:else if visibleCategories.length === 0}
		<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
			{t('expenses.categories.emptyInactive')}
		</div>
	{:else}
		<div class="overflow-hidden rounded-lg border border-border">
			<Table>
				<TableHeader>
					<TableRow>
						<TableHead>{t('expenses.categories.name')}</TableHead>
						<TableHead>{t('common.status')}</TableHead>
						<TableHead class="text-right">{t('common.actions')}</TableHead>
					</TableRow>
				</TableHeader>
				<TableBody>
					{#each visibleCategories as category (category.id)}
						{@const editing = editingId === category.id}
						<TableRow class={category.is_active ? '' : 'opacity-70'}>
							<TableCell>
								{#if editing}
									<form
										class="flex flex-wrap items-center gap-2"
										onsubmit={(event) => {
											event.preventDefault();
											void saveRename(category);
										}}
									>
										<Input
											class="max-w-xs"
											aria-label={t('expenses.categories.name')}
											value={editName}
											oninput={(event) => (editName = event.currentTarget.value)}
											disabled={renaming}
										/>
										<Button
											type="submit"
											size="xs"
											disabled={renaming || editName.trim() === ''}
										>
											{renaming
												? t('expenses.categories.saving')
												: t('expenses.categories.saveName')}
										</Button>
										<Button
											type="button"
											size="xs"
											variant="ghost"
											disabled={renaming}
											onclick={cancelRename}
										>
											{t('common.cancel')}
										</Button>
									</form>
								{:else}
									<span class="font-medium">{category.name}</span>
								{/if}
							</TableCell>
							<TableCell>
								<Badge variant={category.is_active ? 'secondary' : 'outline'}>
									{category.is_active
										? t('expenses.categories.active')
										: t('expenses.categories.inactive')}
								</Badge>
							</TableCell>
							<TableCell>
								<div class="flex justify-end gap-1.5">
									{#if !editing}
										<Button
											type="button"
											size="xs"
											variant="outline"
											disabled={renaming || statusBusyId !== null}
											onclick={() => startRename(category)}
										>
											<PencilIcon />
											{t('expenses.categories.rename')}
										</Button>
									{/if}
									<Button
										type="button"
										size="xs"
										variant="outline"
										disabled={statusBusyId !== null || editing}
										onclick={() => toggleActive(category)}
									>
										{statusBusyId === category.id
											? t('common.saving')
											: category.is_active
												? t('expenses.categories.deactivateAction')
												: t('expenses.categories.activateAction')}
									</Button>
								</div>
							</TableCell>
						</TableRow>
					{/each}
				</TableBody>
			</Table>
		</div>
	{/if}
</section>
