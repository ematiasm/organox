<script lang="ts">
	import { onMount } from 'svelte';
	import { api, ApiError, type ProductUnit } from '$lib/api/client';
	import UnitDialog from '$lib/components/unit-dialog.svelte';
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

	// Unlike its siblings, this panel loads its own list: the products loader
	// page also has to keep its tab contract, and units are a handful of rows
	// with no pagination, so one request on mount (inactive included, so their
	// state stays visible) is the whole load.
	let units = $state<ProductUnit[]>([]);
	let loadFailed = $state(false);
	let dialogOpen = $state(false);
	let editing = $state<ProductUnit | null>(null);
	let confirmId = $state<string | null>(null);
	let deactivating = $state<string | null>(null);
	let reactivating = $state<string | null>(null);
	let error = $state<string | null>(null);

	async function load() {
		try {
			units = await api.listProductUnits({ includeInactive: true });
			loadFailed = false;
		} catch {
			loadFailed = true;
		}
	}

	onMount(load);

	/** Everything after a write: the panel is the only reader of this list. */
	async function changed() {
		await load();
	}

	function startCreate() {
		editing = null;
		dialogOpen = true;
	}

	function startEdit(unit: ProductUnit) {
		editing = unit;
		dialogOpen = true;
	}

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
			await changed();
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
			await changed();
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
			<Button size="sm" onclick={startCreate}>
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
						<TableRow>
							<TableCell class="font-medium">{unit.name}</TableCell>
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
									<Button variant="outline" size="xs" onclick={() => startEdit(unit)}>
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
												onclick={() => deactivate(unit)}
											>
												{deactivating === unit.id
													? t('common.deactivating')
													: t('common.confirmDeactivation')}
											</Button>
											<Button variant="ghost" size="xs" onclick={() => (confirmId = null)}>
												{t('common.cancel')}
											</Button>
										{:else}
											<Button
												variant="destructive"
												size="xs"
												onclick={() => (confirmId = unit.id)}
											>
												{t('common.deactivate')}
											</Button>
										{/if}
									{:else}
										<Button
											variant="outline"
											size="xs"
											disabled={reactivating === unit.id}
											onclick={() => reactivate(unit)}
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

<UnitDialog
	open={dialogOpen}
	unit={editing}
	onClose={() => (dialogOpen = false)}
	onSaved={changed}
/>
