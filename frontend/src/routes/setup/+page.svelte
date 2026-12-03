<script lang="ts">
	import { api, ApiError } from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';

	let email = $state('');
	let password = $state('');
	let confirmPassword = $state('');
	let error = $state<string | null>(null);
	let loading = $state(false);

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		error = null;

		if (password !== confirmPassword) {
			error = 'Passwords do not match.';
			return;
		}

		loading = true;
		try {
			await api.setup({ email, password });
			window.location.href = '/products';
		} catch (err) {
			if (err instanceof ApiError) {
				if (err.status === 409) {
					window.location.replace('/login');
					return;
				}
				if (err.isRateLimited) {
					error =
						err.retryAfter !== null
							? `Too many attempts. Try again in ${err.retryAfter} ${err.retryAfter === 1 ? 'second' : 'seconds'}.`
							: 'Too many attempts. Wait a few minutes.';
					return;
				}
				error = err.problem?.detail ?? 'Could not complete initial setup.';
			} else {
				error = 'Could not connect to the server.';
			}
		} finally {
			loading = false;
		}
	}
</script>

<main class="flex min-h-screen items-center justify-center p-4">
	<div class="w-full max-w-sm rounded-lg border border-border bg-card p-8">
		<h1 class="text-lg font-semibold tracking-tight">Initial setup</h1>
		<p class="mb-6 text-sm text-muted-foreground">
			Create the first owner account to start using the app.
		</p>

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
				<Label for="setup-email">Email</Label>
				<Input
					id="setup-email"
					type="email"
					bind:value={email}
					autocomplete="username"
					required
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="setup-password">Password</Label>
				<Input
					id="setup-password"
					type="password"
					bind:value={password}
					autocomplete="new-password"
					minlength={12}
					required
				/>
				<p class="text-xs text-muted-foreground">Minimum 12 characters.</p>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="setup-confirm-password">Confirm password</Label>
				<Input
					id="setup-confirm-password"
					type="password"
					bind:value={confirmPassword}
					autocomplete="new-password"
					minlength={12}
					required
				/>
			</div>

			<Button type="submit" disabled={loading} class="mt-2">
				{loading ? 'Creating account…' : 'Create owner account'}
			</Button>
		</form>
	</div>
</main>
