<script lang="ts">
	import { toggleMode, mode } from 'mode-watcher';
	import SunIcon from '@lucide/svelte/icons/sun';
	import MoonIcon from '@lucide/svelte/icons/moon';
	import MonitorIcon from '@lucide/svelte/icons/monitor';
	import { Button } from '$lib/components/ui/button';
	import { cn } from '$lib/utils';
	import { t } from '$lib/i18n/index.svelte.ts';

	/**
	 * Toggle light and dark. It starts in `system` mode and the first click sets
	 * an explicit preference. Two states suffice: clicking requests the opposite
	 * of the current appearance.
	 */
	const isDark = $derived(mode.current === 'dark');
	const label = $derived(t(isDark ? 'theme.toLight' : 'theme.toDark'));

	// The mounting location controls width; only content is set here.
	let { class: className = '' } = $props();
</script>

<Button
	variant="ghost"
	size="sm"
	onclick={toggleMode}
	title={label}
	aria-label={label}
	class={cn('justify-start gap-2 font-normal', className)}
>
	{#if isDark}
		<SunIcon class="size-4" />
		{t('theme.light')}
	{:else}
		<MoonIcon class="size-4" />
		{t('theme.dark')}
	{/if}
</Button>
