<script lang="ts">
	import { api, ApiError, type Category } from '$lib/api/client';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { activeLabelKey } from '$lib/i18n/enums.ts';
	import { t, tp } from '$lib/i18n/index.svelte.ts';

	let {
		categories,
		total,
		onChanged,
		onOpen,
		onCreate
	}: {
		/** The first page of categories, inactive ones included so their state is visible. */
		categories: Category[];
		/** Every category the filters match, which may exceed the page on screen. */
		total: number;
		/** A write landed: the page invalidates its load data. */
		onChanged: () => Promise<void>;
		/** A row asks the page to open that category in the drawer (URL state). */
		onOpen: (id: string) => void;
		/** The header asks the page to open the drawer for a new category. */
		onCreate: () => void;
	} = $props();

	/** The pending confirmation is transient component state: it is not shareable,
	 * and reopening the page must not restore it. The editing surface is the page's
	 * drawer, driven by the URL like the product and group ones. */
	let confirmId = $state<string | null>(null);
	let deactivating = $state<string | null>(null);
	let error = $state<string | null>(null);

	/** The server is the only validator; its `problem.detail` is the message. */
	function failure(cause: unknown): string {
		if (cause instanceof ApiError) {
			return cause.problem?.detail ?? t('common.serverRejected', { status: cause.status });
		}
		return t('common.serverUnreachable');
	}

	async function deactivate(category: Category) {
		deactivating = category.id;
		error = null;
		try {
			await api.deactivateCategory(category.id);
			await onChanged();
		} catch (cause) {
			error = failure(cause);
		} finally {
			deactivating = null;
			confirmId = null;
		}
	}
</script>

<section>
	<div class="mb-3 flex flex-wrap items-start justify-between gap-3">
		<div>
			<h2 class="text-sm font-semibold uppercase tracking-wide text-muted-foreground">
				{t('categories.title')}
			</h2>
			<p class="mt-1 text-xs text-muted-foreground">{t('categories.description')}</p>
		</div>
		<div class="flex items-center gap-3">
			<span class="text-xs text-muted-foreground">{tp('categories.total', total)}</span>
			<Button size="sm" onclick={onCreate}>
				{t('categories.new')}
			</Button>
		</div>
	</div>

	{#if error}
		<p class="mb-2 text-xs text-destructive" role="alert">{error}</p>
	{/if}

	{#if categories.length === 0}
		<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
			{t('categories.empty')}
		</div>
	{:else}
		<div class="overflow-hidden rounded-lg border border-border">
			<Table>
				<TableHeader>
					<TableRow>
						<TableHead>{t('common.name')}</TableHead>
						<TableHead class="text-right">{t('categories.productCount')}</TableHead>
						<TableHead>{t('common.status')}</TableHead>
						<TableHead class="text-right">{t('common.actions')}</TableHead>
					</TableRow>
				</TableHeader>
				<TableBody>
					{#each categories as category (category.id)}
						<TableRow class="cursor-pointer" onclick={() => onOpen(category.id)}>
							<TableCell class="font-medium">
								<!-- A real button so the row is reachable by keyboard; the click bubbles
								     to the row handler. -->
								<button type="button" class="text-left">{category.name}</button>
								{#if category.description}
									<p class="max-w-md truncate text-xs font-normal text-muted-foreground">
										{category.description}
									</p>
								{/if}
							</TableCell>
							<TableCell class="text-right tabular-nums">
								{tp('categories.products', category.product_count)}
							</TableCell>
							<TableCell>
								<Badge variant={category.is_active ? 'outline' : 'secondary'}>
									{t(activeLabelKey(category.is_active))}
								</Badge>
							</TableCell>
							<TableCell class="text-right">
								<div class="flex flex-wrap justify-end gap-1.5">
									<Button
										variant="outline"
										size="xs"
										onclick={(event) => {
											event.stopPropagation();
											onOpen(category.id);
										}}
									>
										{t('common.edit')}
									</Button>
									{#if category.is_active}
										{#if confirmId === category.id}
											<Button
												variant="destructive"
												size="xs"
												disabled={deactivating === category.id}
												onclick={(event) => {
													event.stopPropagation();
													deactivate(category);
												}}
											>
												{deactivating === category.id
													? t('common.deactivating')
													: t('common.confirmDeactivation')}
											</Button>
											<Button
												variant="ghost"
												size="xs"
												onclick={(event) => {
													event.stopPropagation();
													confirmId = null;
												}}
											>
												{t('common.cancel')}
											</Button>
										{:else}
											<Button
												variant="destructive"
												size="xs"
												onclick={(event) => {
													event.stopPropagation();
													confirmId = category.id;
												}}
											>
												{t('common.deactivate')}
											</Button>
										{/if}
									{/if}
								</div>
							</TableCell>
						</TableRow>
					{/each}
				</TableBody>
			</Table>
		</div>

		{#if categories.length < total}
			<p class="mt-2 text-xs text-muted-foreground">
				{tp('categories.firstPage', total, { shown: categories.length })}
			</p>
		{/if}
	{/if}
</section>
