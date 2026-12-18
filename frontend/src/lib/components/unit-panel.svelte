<script lang="ts">
	import { api, ApiError, type ProductUnit } from '$lib/api/client';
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
		refresh,
		onOpen,
		onCreate
	}: {
		/** Bumped by the page after a save in the drawer reloads its data. */
		refresh: number;
		/** A row asks the page to open that unit in the drawer (URL state). */
		onOpen: (unit: ProductUnit) => void;
		/** The header asks the page to open the drawer for a new unit. */
		onCreate: () => void;
	} = $props();

	/** Units the panel lists, inactive included so their state is visible. */
	let units = $state<ProductUnit[]>([]);
	/** The units list failed to load; the panel keeps the rest of the tab usable. */
	let loadFailed = $state(false);
	/** Monotonic request id: stale responses from overlapping loads are ignored. */
	let loadSeq = 0;

	/** The pending confirmation is transient component state: it is not shareable,
	 * and reopening the page must not restore it. The editing surface is the page's
	 * drawer, driven by the URL like the product, group and category ones. */
	let confirmId = $state<string | null>(null);
	let deactivating = $state<string | null>(null);
	let reactivating = $state<string | null>(null);
	let error = $state<string | null>(null);

	async function load() {
		const seq = ++loadSeq;
		try {
			const next = await api.listProductUnits({ includeInactive: true });
			// A later load already started; its answer is the one that applies.
			if (seq !== loadSeq) return;
			units = next;
			loadFailed = false;
		} catch {
			if (seq !== loadSeq) return;
			loadFailed = true;
		}
	}

	// Fetch on mount and whenever the drawer reports a save. Reading `refresh`
	// before starting the async load keeps tracked state out of the synchronous
	// effect body.
	$effect(() => {
		void refresh;
		void load();
	});

	/** The server is the only validator; its `problem.detail` is the message. */
	function failure(cause: unknown): string {
		if (cause instanceof ApiError) {
			return cause.problem?.detail ?? t('common.serverRejected', { status: cause.status });
		}
		return t('common.serverUnreachable');
	}

	/**
	 * The seeded `unit` row is the fallback `products.unit_id` defaults to, so
	 * deactivating it would leave every later product insert dangling. The
	 * database trigger is the backstop; the panel simply never offers it.
	 */
	function isDefaultUnit(unit: ProductUnit): boolean {
		return unit.code.trim().toLowerCase() === 'unit';
	}

	async function deactivate(unit: ProductUnit) {
		deactivating = unit.id;
		error = null;
		try {
			await api.deactivateProductUnit(unit.id);
			await load();
		} catch (cause) {
			error = failure(cause);
		} finally {
			deactivating = null;
			confirmId = null;
		}
	}

	async function reactivate(unit: ProductUnit) {
		reactivating = unit.id;
		error = null;
		try {
			await api.updateProductUnit(unit.id, { is_active: true });
			await load();
		} catch (cause) {
			error = failure(cause);
		} finally {
			reactivating = null;
		}
	}
</script>

<section>
	<div class="mb-3 flex flex-wrap items-start justify-between gap-3">
		<div>
			<h2 class="text-sm font-semibold uppercase tracking-wide text-muted-foreground">
				{t('units.title')}
			</h2>
			<p class="mt-1 text-xs text-muted-foreground">{t('units.description')}</p>
		</div>
		<div class="flex items-center gap-3">
			<span class="text-xs text-muted-foreground">{tp('units.total', units.length)}</span>
			<Button size="sm" onclick={onCreate}>
				{t('units.new')}
			</Button>
		</div>
	</div>

	{#if error}
		<p class="mb-2 text-xs text-destructive" role="alert">{error}</p>
	{/if}

	{#if loadFailed}
		<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
			{t('units.loadFailed')}
		</div>
	{:else if units.length === 0}
		<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
			{t('units.empty')}
		</div>
	{:else}
		<div class="overflow-hidden rounded-lg border border-border">
			<Table>
				<TableHeader>
					<TableRow>
						<TableHead>{t('common.name')}</TableHead>
						<TableHead>{t('units.code')}</TableHead>
						<TableHead>{t('units.allowsFractional')}</TableHead>
						<TableHead class="text-right">{t('units.productCount')}</TableHead>
						<TableHead>{t('common.status')}</TableHead>
						<TableHead class="text-right">{t('common.actions')}</TableHead>
					</TableRow>
				</TableHeader>
				<TableBody>
					{#each units as unit (unit.id)}
						<TableRow class="cursor-pointer" onclick={() => onOpen(unit)}>
							<TableCell class="font-medium">
								<!-- A real button so the row is reachable by keyboard; the click bubbles
								     to the row handler. -->
								<button type="button" class="text-left">{unit.name}</button>
							</TableCell>
							<TableCell class="font-mono text-muted-foreground">{unit.code}</TableCell>
							<TableCell>
								<Badge variant={unit.allows_fractional ? 'outline' : 'secondary'}>
									{t(unit.allows_fractional ? 'units.fractional' : 'units.whole')}
								</Badge>
							</TableCell>
							<TableCell class="text-right tabular-nums">
								{tp('units.products', unit.product_count)}
							</TableCell>
							<TableCell>
								<Badge variant={unit.is_active ? 'outline' : 'secondary'}>
									{t(activeLabelKey(unit.is_active))}
								</Badge>
							</TableCell>
							<TableCell class="text-right">
								<div class="flex flex-wrap justify-end gap-1.5">
									<Button
										variant="outline"
										size="xs"
										onclick={(event) => {
											event.stopPropagation();
											onOpen(unit);
										}}
									>
										{t('common.edit')}
									</Button>
									{#if unit.is_active}
										{#if isDefaultUnit(unit)}
											<!-- Disabled, not hidden: hiding it would look like an
											     oversight, and the tooltip carries the reason. -->
											<Button variant="destructive" size="xs" disabled title={t('units.defaultUnitHint')}>
												{t('common.deactivate')}
											</Button>
										{:else if confirmId === unit.id}
											<Button
												variant="destructive"
												size="xs"
												disabled={deactivating === unit.id}
												onclick={(event) => {
													event.stopPropagation();
													deactivate(unit);
												}}
											>
												{deactivating === unit.id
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
													confirmId = unit.id;
												}}
											>
												{t('common.deactivate')}
											</Button>
										{/if}
									{:else}
										<Button
											variant="outline"
											size="xs"
											disabled={reactivating === unit.id}
											onclick={(event) => {
												event.stopPropagation();
												reactivate(unit);
											}}
										>
											{reactivating === unit.id ? t('common.activating') : t('common.activate')}
										</Button>
									{/if}
								</div>
							</TableCell>
						</TableRow>
					{/each}
				</TableBody>
			</Table>
		</div>
	{/if}
</section>
