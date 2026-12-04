<script lang="ts">
	import LanguagesIcon from '@lucide/svelte/icons/languages';
	import { Button } from '$lib/components/ui/button';
	import { cn } from '$lib/utils';
	import { currentLocale, t, toggleLocale } from '$lib/i18n/index.svelte.ts';

	/**
	 * Switches between the two catalogs. The label shows the language in use and
	 * the accessible name announces the one a click selects.
	 */
	let { class: className = '' } = $props();

	const switchesTo = $derived(currentLocale() === 'en' ? t('locale.es') : t('locale.en'));
	const label = $derived(t('locale.switchTo', { language: switchesTo }));
</script>

<Button
	variant="ghost"
	size="sm"
	onclick={toggleLocale}
	title={label}
	aria-label={label}
	class={cn('justify-start gap-2 font-normal', className)}
>
	<LanguagesIcon class="size-4" />
	{currentLocale() === 'en' ? 'EN' : 'ES'}
</Button>
