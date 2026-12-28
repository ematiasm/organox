<script lang="ts">
	import DownloadIcon from '@lucide/svelte/icons/download';
	import Loader2Icon from '@lucide/svelte/icons/loader-2';
	import PrinterIcon from '@lucide/svelte/icons/printer';
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { ApiError, type PdfFormat } from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import { currentLocale, t } from '$lib/i18n/index.svelte.ts';
	import { downloadPdf, printPdf } from '$lib/pdf';
	import { cn } from '$lib/utils';

	let {
		path,
		filename,
		supportsTicket80 = false,
		defaultFormat = 'a4',
		disabled = false,
		compact = false,
		class: className = ''
	}: {
		path: string;
		filename?: string;
		supportsTicket80?: boolean;
		defaultFormat?: PdfFormat;
		disabled?: boolean;
		compact?: boolean;
		class?: string;
	} = $props();

	let selectedFormat = $state<PdfFormat>(
		untrack(() => (supportsTicket80 ? defaultFormat : 'a4'))
	);
	let busy = $state<'print' | 'download' | null>(null);

	const effectiveFormat = $derived<PdfFormat>(supportsTicket80 ? selectedFormat : 'a4');
	const controlsDisabled = $derived(disabled || busy !== null);

	function describeError(err: unknown, fallback: string): string {
		if (err instanceof ApiError && err.problem?.detail) {
			return err.problem.detail;
		}
		return fallback;
	}

	async function handlePrint() {
		if (controlsDisabled) return;
		busy = 'print';
		try {
			await printPdf(path, {
				format: effectiveFormat,
				lang: currentLocale()
			});
		} catch (err) {
			if (!(err instanceof ApiError && err.isUnauthorized)) {
				toast.error(describeError(err, t('pdf.printFailed')));
			}
		} finally {
			busy = null;
		}
	}

	async function handleDownload() {
		if (controlsDisabled) return;
		busy = 'download';
		try {
			await downloadPdf(path, {
				format: effectiveFormat,
				lang: currentLocale(),
				fallbackFilename: filename
			});
		} catch (err) {
			if (!(err instanceof ApiError && err.isUnauthorized)) {
				toast.error(describeError(err, t('pdf.downloadFailed')));
			}
		} finally {
			busy = null;
		}
	}
</script>

<div class={cn('inline-flex flex-wrap items-center gap-1.5', className)}>
	{#if supportsTicket80}
		<div
			role="group"
			aria-label={t('pdf.formatLabel')}
			class="inline-flex items-center rounded-md border border-border bg-muted/40 p-0.5 text-xs"
		>
			<button
				type="button"
				disabled={controlsDisabled}
				aria-pressed={effectiveFormat === 'a4'}
				onclick={() => (selectedFormat = 'a4')}
				class={cn(
					'rounded-sm px-2 py-1 font-medium transition-colors disabled:pointer-events-none disabled:opacity-50',
					effectiveFormat === 'a4'
						? 'bg-background text-foreground shadow-xs'
						: 'text-muted-foreground hover:text-foreground'
				)}
			>
				{t('pdf.formatA4')}
			</button>
			<button
				type="button"
				disabled={controlsDisabled}
				aria-pressed={effectiveFormat === 'ticket80'}
				onclick={() => (selectedFormat = 'ticket80')}
				class={cn(
					'rounded-sm px-2 py-1 font-medium transition-colors disabled:pointer-events-none disabled:opacity-50',
					effectiveFormat === 'ticket80'
						? 'bg-background text-foreground shadow-xs'
						: 'text-muted-foreground hover:text-foreground'
				)}
			>
				{t('pdf.formatTicket80')}
			</button>
		</div>
	{/if}

	<Button
		type="button"
		variant="outline"
		size="sm"
		class={cn(compact && 'h-7 px-2.5 text-xs')}
		disabled={controlsDisabled}
		onclick={handlePrint}
	>
		{#if busy === 'print'}
			<Loader2Icon class="size-3.5 animate-spin" />
			<span>{t('pdf.printing')}</span>
		{:else}
			<PrinterIcon class="size-3.5" />
			<span>{t('pdf.print')}</span>
		{/if}
	</Button>

	<Button
		type="button"
		variant="outline"
		size="sm"
		class={cn(compact && 'h-7 px-2.5 text-xs')}
		disabled={controlsDisabled}
		onclick={handleDownload}
	>
		{#if busy === 'download'}
			<Loader2Icon class="size-3.5 animate-spin" />
			<span>{t('pdf.downloading')}</span>
		{:else}
			<DownloadIcon class="size-3.5" />
			<span>{t('pdf.download')}</span>
		{/if}
	</Button>
</div>
