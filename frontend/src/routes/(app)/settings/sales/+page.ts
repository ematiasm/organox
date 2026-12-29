import { api } from '$lib/api/client';
import { setAppSettings } from '$lib/settings.svelte.ts';

/**
 * Reload the general settings when the screen opens so the form always starts
 * from the backend value, even after System -> General saved a patch.
 */
export async function load() {
	const settings = await api.getSettings();
	setAppSettings(settings);
	return { settings };
}
