<script lang="ts">
	/**
	 * The party searcher both flows share: a customer in the point of sale, a
	 * supplier in a purchase draft (odd/tasks/shared-searchers.md, T2).
	 *
	 * The registry is searched server-side by name or document, so a party far
	 * past any prefetched page is still findable. The panel opens on the first
	 * page, follows the box at the shared pace, and never renders an answer that
	 * stopped answering the term on screen.
	 */
	import { api, ApiError } from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import { t } from '$lib/i18n/index.svelte.ts';
	import {
		currentRows,
		moveHighlight,
		partyPickerRows,
		PICKER_DEBOUNCE_MS,
		PICKER_LIMIT,
		type PickerRow
	} from '$lib/picker.ts';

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

	const chooseLabel = $derived(
		party === 'customer' ? t('pickers.chooseCustomer') : t('pickers.chooseSupplier')
	);
	const searchLabel = $derived(
		party === 'customer' ? t('pickers.searchCustomers') : t('pickers.searchSuppliers')
	);
	const clearLabel = $derived(party === 'customer' ? t('pickers.noCustomer') : t('pickers.noSupplier'));
	const loadFailedLabel = $derived(
		party === 'customer' ? t('pickers.customersLoadFailed') : t('pickers.suppliersLoadFailed')
	);

	let open = $state(false);
	let term = $state('');
	let answer = $state<{ term: string; rows: PickerRow[] } | null>(null);
	let failure = $state<string | null>(null);
	let highlighted = $state(-1);
	let box: HTMLInputElement | null = $state(null);
	let seq = 0;
	let timer: ReturnType<typeof setTimeout> | undefined;

	const rows = $derived(currentRows(term, answer));
	/** Whether the answer on screen still answers the term in the box. Until it
	 * does, the panel says it is searching instead of claiming no match. */
	const landed = $derived(answer !== null && answer.term === term.trim());

	$effect(() => {
		if (open) box?.focus();
	});

	/** Load the term's page; a slower answer for an older term is dropped. */
	async function load(value: string) {
		const asked = value.trim();
		const mine = ++seq;
		try {
			const list =
				party === 'customer'
					? await api.listCustomers({ search: asked || undefined, limit: PICKER_LIMIT })
					: await api.listSuppliers({ search: asked || undefined, limit: PICKER_LIMIT });
			if (mine !== seq) return;
			const loaded = partyPickerRows(list.items);
			answer = { term: asked, rows: loaded };
			failure = null;
			highlighted = loaded.length > 0 ? 0 : -1;
		} catch (e) {
			if (mine !== seq) return;
			answer = null;
			failure = e instanceof ApiError ? e.message : loadFailedLabel;
			highlighted = -1;
		}
	}

	function onInput(value: string) {
		term = value;
		clearTimeout(timer);
		timer = setTimeout(() => void load(value), PICKER_DEBOUNCE_MS);
	}

	function openPanel() {
		open = true;
		term = '';
		void load('');
	}

	function close() {
		open = false;
		clearTimeout(timer);
		seq += 1;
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

<div class="relative grid gap-1.5">
	{#if label}
		<Label for={id}>{label}</Label>
	{/if}
	<Button
		{id}
		type="button"
		variant="outline"
		class="w-full justify-start font-normal"
		disabled={disabled}
		aria-expanded={open}
		aria-haspopup="dialog"
		onclick={toggle}
	>
		<span class="truncate">{selected?.name ?? chooseLabel}</span>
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
				placeholder={searchLabel}
				aria-label={searchLabel}
				oninput={(e) => onInput(e.currentTarget.value)}
				onkeydown={onKey}
			/>
			<button
				type="button"
				class="w-full rounded-sm px-2 py-1.5 text-left text-sm hover:bg-accent"
				disabled={disabled}
				onclick={() => void pick(null)}
			>
				{clearLabel}
			</button>
			<div class="max-h-64 overflow-y-auto" role="listbox" aria-label={chooseLabel}>
				{#each rows as row, index (row.id)}
					<button
						type="button"
						role="option"
						aria-selected={index === highlighted}
						class="flex w-full items-center justify-between gap-2 rounded-sm px-2 py-1.5 text-left text-sm hover:bg-accent"
						class:bg-accent={index === highlighted}
						disabled={disabled}
						onclick={() => void pick(row.id)}
					>
						<span class="truncate">{row.label}</span>
						{#if row.detail}
							<span class="shrink-0 text-xs text-muted-foreground tabular-nums">{row.detail}</span>
						{/if}
					</button>
				{/each}
			</div>
			{#if failure}
				<p class="px-2 py-1.5 text-xs text-destructive" role="alert">{failure}</p>
			{:else if rows.length === 0}
				<p class="px-2 py-1.5 text-xs text-muted-foreground">
					{#if !landed}
						{t('pos.searching')}
					{:else if term.trim()}
						{party === 'customer'
							? t('pickers.noCustomerMatch', { term: term.trim() })
							: t('pickers.noSupplierMatch', { term: term.trim() })}
					{:else}
						{clearLabel}
					{/if}
				</p>
			{/if}
		</div>
	{/if}
</div>
