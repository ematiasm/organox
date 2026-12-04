<script lang="ts">
	import { ModeWatcher } from 'mode-watcher';
	import { currentLocaleTag } from '$lib/i18n/index.svelte.ts';
	import '@fontsource-variable/inter';
	import '../app.css';

	let { children } = $props();

	/**
	 * `app.html` applies the stored language before the first paint; this keeps
	 * `<html lang>` correct when the operator switches language at runtime.
	 */
	$effect(() => {
		document.documentElement.lang = currentLocaleTag();
	});
</script>

<!--
  `ModeWatcher` applies `.dark` to `<html>` from `localStorage` (key
  `mode-watcher-mode`), following `prefers-color-scheme` in `system` mode.
  Without it, the `.dark` variables in app.css are unreachable.
-->
<ModeWatcher defaultMode="system" />

{@render children()}
