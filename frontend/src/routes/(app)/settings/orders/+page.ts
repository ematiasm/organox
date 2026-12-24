import { api } from '$lib/api/client';
import { setAppSettings } from '$lib/settings.svelte.ts';

/**
 * Reload the general settings when the screen opens so the selector always
 * starts from the backend value, even after another settings page saved.
 */
export async function load() {
	const settings = await api.getSettings();
	setAppSettings(settings);
	return { settings };
}
