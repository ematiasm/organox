<script lang="ts">
	/**
	 * The party searcher both flows share: a customer in the point of sale, a
	 * supplier in a purchase draft (odd/tasks/shared-searchers.md, T2;
	 * odd/tasks/searcher-followups.md, T1 #216 and T2 #218).
	 *
	 * The registry is searched server-side by name or document, so a party far
	 * past any prefetched page is still findable. The panel opens on the first
	 * page, follows the box at the shared pace through `term-search.svelte.ts`,
	 * and never renders an answer that stopped answering the term on screen.
	 *
	 * The trigger states the state of the draft and the panel states the action:
	 * an empty draft reads "No customer", the panel offers "Choose a customer"
	 * and clears with "Remove customer".
	 */
	import { api, ApiError, type Customer, type Supplier } from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import { t } from '$lib/i18n/index.svelte.ts';
	import { moveHighlight, partyPickerRows, PICKER_LIMIT } from '$lib/picker.ts';
	import { createTermSearch } from '$lib/term-search.svelte.ts';

	let {
		party,
		selected = null,
		disabled = false,
		label = undefined,
		id = undefined,
		onPick
	}: {
		/** Which registry the panel searches. */
		party: 'customer' | 'supplier';
		/** The party the draft already holds, if any. */
		selected?: { id: string; name: string } | null;
		disabled?: boolean;
		/** Names the trigger; the panel carries its own accessible name. */
		label?: string;
		/** Put on the trigger so `<Label for>` and tests can reach it. */
		id?: string;
		/** `null` clears the choice. */
		onPick: (partyId: string | null) => void | Promise<void>;
	} = $props();

	/** The trigger states the draft; the panel states the action. */
	const stateLabel = $derived(party === 'customer' ? t('pickers.noCustomer') : t('pickers.noSupplier'));
	const chooseLabel = $derived(
		party === 'customer' ? t('pickers.chooseCustomer') : t('pickers.chooseSupplier')
	);
	const removeLabel = $derived(
		party === 'customer' ? t('pickers.removeCustomer') : t('pickers.removeSupplier')
	);
	const searchLabel = $derived(
		party === 'customer' ? t('pickers.searchCustomers') : t('pickers.searchSuppliers')
	);
	const loadFailedLabel = $derived(
		party === 'customer' ? t('pickers.customersLoadFailed') : t('pickers.suppliersLoadFailed')
	);

	const searcher = createTermSearch<Customer | Supplier>({
		loadEmpty: true,
		describeError: (e) => (e instanceof ApiError ? e.message : loadFailedLabel),
		fetchTerm: async (term) => {
			const params = { search: term || undefined, limit: PICKER_LIMIT };
			const list =
				party === 'customer' ? await api.listCustomers(params) : await api.listSuppliers(params);
			return list.items;
		}
	});

	let open = $state(false);
	let highlighted = $state(-1);
	let box: HTMLInputElement | null = $state(null);

	/** The rows still answering the term in the box. */
	const rows = $derived(searcher.settled ? partyPickerRows(searcher.settled) : []);

	$effect(() => {
		if (open) box?.focus();
	});

	// A landed answer starts the keyboard at its first row; an empty one clears it.
	$effect(() => {
		highlighted = rows.length > 0 ? 0 : -1;
	});

	function openPanel() {
		open = true;
		searcher.reset();
		void searcher.reload();
	}

	function close() {
		open = false;
		searcher.reset();
	}

	function toggle() {
		if (open) close();
		else openPanel();
	}

	async function pick(partyId: string | null) {
		close();
		await onPick(partyId);
	}

	function onKey(event: KeyboardEvent) {
		if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
			event.preventDefault();
			highlighted = moveHighlight(highlighted, event.key === 'ArrowDown' ? 1 : -1, rows.length);
		} else if (event.key === 'Enter') {
			event.preventDefault();
			const row = rows[highlighted];
			if (row) void pick(row.id);
		} else if (event.key === 'Escape') {
			event.preventDefault();
			close();
		}
	}
</script>

<div class="relative grid min-w-0 grid-cols-1 gap-1.5">
	{#if label}
		<Label for={id}>{label}</Label>
	{/if}
	<Button
		{id}
		type="button"
		variant="outline"
		class="w-full min-w-0 justify-start font-normal"
		{disabled}
		aria-expanded={open}
		aria-haspopup="dialog"
		onclick={toggle}
	>
		<span class="truncate" class:text-muted-foreground={!selected}>{selected?.name ?? stateLabel}</span>
	</Button>

	{#if open}
		<div
			class="absolute top-full z-50 mt-1 w-full rounded-md border border-border bg-popover p-2 shadow-md"
			role="dialog"
			aria-label={chooseLabel}
		>
			<Input
				bind:ref={box}
				type="search"
				class="mb-2"
				value={searcher.term}
				placeholder={searchLabel}
				aria-label={searchLabel}
				oninput={(e) => searcher.onInput(e.currentTarget.value)}
				onkeydown={onKey}
			/>
			<button
				type="button"
				class="w-full rounded-sm px-2 py-1.5 text-left text-sm hover:bg-accent"
				{disabled}
				onclick={() => void pick(null)}
			>
				{removeLabel}
			</button>
			<div class="max-h-64 overflow-y-auto" role="listbox" aria-label={chooseLabel}>
				{#each rows as row, index (row.id)}
					<button
						type="button"
						role="option"
						aria-selected={index === highlighted}
						class="flex w-full items-center justify-between gap-2 rounded-sm px-2 py-1.5 text-left text-sm hover:bg-accent"
						class:bg-accent={index === highlighted}
						{disabled}
						onclick={() => void pick(row.id)}
					>
						<span class="truncate">{row.label}</span>
						{#if row.detail}
							<span class="shrink-0 text-xs text-muted-foreground tabular-nums">{row.detail}</span>
						{/if}
					</button>
				{/each}
			</div>
			{#if searcher.error}
				<p class="px-2 py-1.5 text-xs text-destructive" role="alert">{searcher.error}</p>
			{:else if rows.length === 0 && searcher.wanted}
				<p class="px-2 py-1.5 text-xs text-muted-foreground">
					{#if searcher.settled === null}
						{t('pos.searching')}
					{:else}
						{party === 'customer'
							? t('pickers.noCustomerMatch', { term: searcher.wanted })
							: t('pickers.noSupplierMatch', { term: searcher.wanted })}
					{/if}
				</p>
			{/if}
		</div>
	{/if}
</div>
