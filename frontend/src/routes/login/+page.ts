import { api } from '$lib/api/client';
import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

export const load: PageLoad = async () => {
	try {
		const status = await api.setupStatus();
		if (status.needs_setup) {
			redirect(307, '/setup');
		}
	} catch (error) {
		// Re-throw SvelteKit redirects; ignore transient API errors so /login
		// still renders normally when the backend is temporarily unreachable.
		if (error && typeof error === 'object' && 'status' in error && 'location' in error) {
			throw error;
		}
	}
	return {};
};
