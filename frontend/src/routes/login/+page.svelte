<script lang="ts">
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import LocaleToggle from '$lib/components/locale-toggle.svelte';
	import { t, tp } from '$lib/i18n/index.svelte.ts';

	let username = $state('');
	let password = $state('');
	let error = $state<string | null>(null);
	let retryAfter = $state<number | null>(null);
	let loading = $state(false);

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		error = null;
		retryAfter = null;
		loading = true;

		try {
			const response = await fetch('/api/v1/auth/login', {
				method: 'POST',
				headers: { 'content-type': 'application/json' },
				credentials: 'same-origin',
				body: JSON.stringify({ username, password })
			});

			if (response.ok) {
				window.location.href = '/products';
				return;
			}

			// 429: account locked. The header indicates the remaining wait.
			if (response.status === 429) {
				const seconds = Number(response.headers.get('retry-after'));
				retryAfter = Number.isFinite(seconds) && seconds > 0 ? seconds : null;
				error =
					retryAfter !== null
						? tp('errors.rateLimitedWithWait', retryAfter)
						: t('errors.rateLimited');
				return;
			}

			// The backend returns RFC 7807; show its `detail` if present. It stays in
			// English by design (S10 of odd/tasks/frontend-i18n.md).
			const problem = await response.json().catch(() => null);
			error = problem?.detail ?? t('login.failed');
		} catch {
			error = t('errors.network');
		} finally {
			loading = false;
		}
	}
</script>

<main class="flex min-h-screen items-center justify-center p-4">
	<div class="w-full max-w-sm rounded-lg border border-border bg-card p-8">
		<div class="mb-1 flex items-start justify-between gap-2">
			<h1 class="text-lg font-semibold tracking-tight">{t('login.title')}</h1>
			<LocaleToggle class="justify-start" />
		</div>
		<p class="mb-6 text-sm text-muted-foreground">{t('login.subtitle')}</p>

		{#if error}
			<p
				role="alert"
				class="mb-4 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
			>
				{error}
			</p>
		{/if}

		<form onsubmit={submit} class="flex flex-col gap-4">
			<div class="flex flex-col gap-1.5">
				<Label for="username">{t('login.username')}</Label>
				<Input id="username" type="text" bind:value={username} autocomplete="username" required />
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="password">{t('login.password')}</Label>
				<Input
					id="password"
					type="password"
					bind:value={password}
					autocomplete="current-password"
					required
				/>
			</div>

			<Button type="submit" disabled={loading} class="mt-2">
				{loading ? t('login.submitting') : t('login.submit')}
			</Button>
		</form>
	</div>
</main>
