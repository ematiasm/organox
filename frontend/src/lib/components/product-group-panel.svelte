<script lang="ts">
	import { api, ApiError, type ProductGroup } from '$lib/api/client';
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
		groups,
		total,
		onChanged,
		onOpen,
		onCreate
	}: {
		/** The first page of groups, inactive ones included so their state is visible. */
		groups: ProductGroup[];
		/** Every group the filters match, which may exceed the page on screen. */
		total: number;
		/** A write landed: the page invalidates its load data. */
		onChanged: () => Promise<void>;
		/** A row asks the page to open that group in the drawer (URL state). */
		onOpen: (id: string) => void;
		/** The header asks the page to open the drawer for a new group. */
		onCreate: () => void;
	} = $props();

	/** The pending confirmation is transient component state: it is not shareable,
	 * and reopening the page must not restore it. The editing surface is the page's
	 * drawer, driven by the URL like the product one. */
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

	async function deactivate(group: ProductGroup) {
		deactivating = group.id;
		error = null;
		try {
			// Idempotent on the server: a second press is a no-op, and the row
			// shows its new state from the refreshed load.
			await api.deactivateProductGroup(group.id);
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
				{t('productGroups.title')}
			</h2>
			<p class="mt-1 text-xs text-muted-foreground">{t('productGroups.description')}</p>
		</div>
		<div class="flex items-center gap-3">
			<span class="text-xs text-muted-foreground">{tp('productGroups.total', total)}</span>
			<Button size="sm" onclick={onCreate}>
				{t('productGroups.new')}
			</Button>
		</div>
	</div>

	{#if error}
		<p class="mb-2 text-xs text-destructive" role="alert">{error}</p>
	{/if}

	{#if groups.length === 0}
		<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
			{t('productGroups.empty')}
		</div>
	{:else}
		<div class="overflow-hidden rounded-lg border border-border">
			<Table>
				<TableHeader>
					<TableRow>
						<TableHead>{t('common.name')}</TableHead>
						<TableHead class="text-right">{t('productGroups.memberCount')}</TableHead>
						<TableHead>{t('productGroups.shareCost')}</TableHead>
						<TableHead>{t('productGroups.sharePrice')}</TableHead>
						<TableHead>{t('productGroups.shareCategory')}</TableHead>
						<TableHead>{t('common.status')}</TableHead>
						<TableHead class="text-right">{t('common.actions')}</TableHead>
					</TableRow>
				</TableHeader>
				<TableBody>
					{#each groups as group (group.id)}
						<TableRow class="cursor-pointer" onclick={() => onOpen(group.id)}>
							<TableCell class="font-medium">
								<!-- A real button so the row is reachable by keyboard; the click bubbles
								     to the row handler. -->
								<button type="button" class="text-left">{group.name}</button>
								{#if group.description}
									<p class="max-w-md truncate text-xs font-normal text-muted-foreground">
										{group.description}
									</p>
								{/if}
							</TableCell>
							<TableCell class="text-right tabular-nums">
								{tp('productGroups.members', group.member_count)}
							</TableCell>
							<TableCell>
								<Badge variant={group.share_cost ? 'outline' : 'secondary'}>
									{group.share_cost
										? t('productGroups.costShared')
										: t('productGroups.costIndependent')}
								</Badge>
							</TableCell>
							<TableCell>
								<Badge variant={group.share_price ? 'outline' : 'secondary'}>
									{group.share_price
										? t('productGroups.priceShared')
										: t('productGroups.priceIndependent')}
								</Badge>
							</TableCell>
							<TableCell>
								<Badge variant={group.share_category ? 'outline' : 'secondary'}>
									{group.share_category
										? t('productGroups.categoryShared')
										: t('productGroups.categoryIndependent')}
								</Badge>
							</TableCell>
							<TableCell>
								<Badge variant={group.is_active ? 'outline' : 'secondary'}>
									{t(activeLabelKey(group.is_active))}
								</Badge>
							</TableCell>
							<TableCell class="text-right">
								<div class="flex flex-wrap justify-end gap-1.5">
									<Button
										variant="outline"
										size="xs"
										onclick={(event) => {
											event.stopPropagation();
											onOpen(group.id);
										}}
									>
										{t('common.edit')}
									</Button>
									<!-- Deactivation is offered only while the group is active, exactly
									     like the product and supplier flows: the call is idempotent, so
									     the button would otherwise promise a change that does nothing. -->
									{#if group.is_active}
										{#if confirmId === group.id}
											<Button
												variant="destructive"
												size="xs"
												disabled={deactivating === group.id}
												onclick={(event) => {
													event.stopPropagation();
													deactivate(group);
												}}
											>
												{deactivating === group.id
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
													confirmId = group.id;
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

		{#if groups.length < total}
			<p class="mt-2 text-xs text-muted-foreground">
				{tp('productGroups.firstPage', total, { shown: groups.length })}
			</p>
		{/if}
	{/if}
</section>
