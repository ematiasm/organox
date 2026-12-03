import { api } from '$lib/api/client';
import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

export const load: PageLoad = async () => {
	try {
		const status = await api.setupStatus();
		if (!status.needs_setup) {
			redirect(307, '/login');
		}
	} catch (error) {
		// Re-throw SvelteKit redirects; swallow network errors so the page can
		// render a connection error instead of crashing.
		if (error && typeof error === 'object' && 'status' in error && 'location' in error) {
			throw error;
		}
	}
	return {};
};
