<script lang="ts">
	import CheckIcon from '@lucide/svelte/icons/check';
	import ChevronDownIcon from '@lucide/svelte/icons/chevron-down';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { t } from '$lib/i18n/index.svelte.ts';
	import { moveHighlight } from '$lib/picker.ts';

	interface Props {
		id: string;
		value: string;
		timezones: readonly string[];
		disabled?: boolean;
		searchPlaceholder?: string;
	}

	let {
		id,
		value = $bindable(),
		timezones,
		disabled = false,
		searchPlaceholder = ''
	}: Props = $props();

	let open = $state(false);
	let term = $state('');
	let highlighted = $state(-1);
	let containerEl: HTMLDivElement | null = $state(null);
	let searchBox: HTMLInputElement | null = $state(null);

	let filtered = $derived.by(() => {
		const needle = term.trim().toLowerCase();
		if (!needle) return timezones;
		return timezones.filter((tz) => tz.toLowerCase().includes(needle));
	});

	$effect(() => {
		if (open) {
			searchBox?.focus();
		}
	});

	$effect(() => {
		if (!open) {
			highlighted = -1;
			return;
		}
		if (filtered.length === 0) {
			highlighted = -1;
			return;
		}
		const currentIndex = filtered.indexOf(value);
		highlighted = currentIndex >= 0 ? currentIndex : 0;
	});

	function openPanel() {
		if (disabled) return;
		term = '';
		open = true;
	}

	function close() {
		open = false;
		term = '';
	}

	function toggle() {
		if (open) close();
		else openPanel();
	}

	function pick(tz: string) {
		value = tz;
		close();
	}

	function onKey(event: KeyboardEvent) {
		if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
			event.preventDefault();
			highlighted = moveHighlight(highlighted, event.key === 'ArrowDown' ? 1 : -1, filtered.length);
		} else if (event.key === 'Enter') {
			event.preventDefault();
			const selected = filtered[highlighted];
			if (selected) pick(selected);
		} else if (event.key === 'Escape') {
			event.preventDefault();
			close();
		}
	}

	function onWindowPointerDown(event: PointerEvent) {
		if (!open || !containerEl) return;
		const target = event.target;
		if (target instanceof Node && !containerEl.contains(target)) {
			close();
		}
	}
</script>

<svelte:window onpointerdown={onWindowPointerDown} />

<div bind:this={containerEl} class="relative">
	<Button
		{id}
		type="button"
		variant="outline"
		class="w-full justify-between font-normal"
		{disabled}
		aria-expanded={open}
		aria-haspopup="listbox"
		onclick={toggle}
	>
		<span class="truncate">{value}</span>
		<ChevronDownIcon class="size-4 shrink-0 opacity-50" />
	</Button>

	{#if open}
		<div
			class="absolute top-full z-50 mt-1 w-full rounded-md border border-border bg-popover p-2 shadow-md"
			role="dialog"
			aria-label={searchPlaceholder}
		>
			<Input
				bind:ref={searchBox}
				type="search"
				class="mb-2"
				bind:value={term}
				placeholder={searchPlaceholder}
				aria-label={searchPlaceholder}
				onkeydown={onKey}
			/>

			{#if filtered.length === 0}
				<p class="px-2 py-1.5 text-xs text-muted-foreground">
					{t('system.general.timezoneNoMatch', { term: term.trim() })}
				</p>
			{:else}
				<div class="max-h-60 overflow-y-auto" role="listbox" aria-label={searchPlaceholder}>
					{#each filtered as tz, index (tz)}
						<button
							type="button"
							role="option"
							aria-selected={tz === value}
							class="flex w-full items-center justify-between gap-2 rounded-sm px-2 py-1.5 text-left text-sm hover:bg-accent"
							class:bg-accent={index === highlighted}
							onclick={() => pick(tz)}
						>
							<span class="truncate">{tz}</span>
							{#if tz === value}
								<CheckIcon class="size-4 shrink-0 text-primary" />
							{/if}
						</button>
					{/each}
				</div>
			{/if}
		</div>
	{/if}
</div>
