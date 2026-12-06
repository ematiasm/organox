/**
 * Reactive general store settings (`timezone` and default `locale`), loaded
 * once in `(app)/+layout.ts` and updated when the owner saves in System ->
 * General.
 */

import type { AppSettings } from './api/client';

let settings = $state<AppSettings>({
	timezone: 'UTC',
	locale: 'en',
	updated_at: ''
});

/** Current store settings; reactive inside templates, `$derived`, and `$effect`. */
export function currentSettings(): AppSettings {
	return settings;
}

/** Configured business IANA timezone (defaults to `'UTC'` before load). */
export function currentTimezone(): string {
	return settings.timezone;
}

/** Replace the active store settings after initial load or a successful PATCH. */
export function setAppSettings(next: AppSettings): void {
	settings = next;
}
