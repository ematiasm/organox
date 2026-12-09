/**
 * Reactive general store settings (`timezone`, default `locale` and `time_format`),
 * loaded once in `(app)/+layout.ts` and updated when the owner saves in
 * System -> General.
 */

import type { AppSettings, AppTimeFormat } from './api/client';

let settings = $state<AppSettings>({
	timezone: 'UTC',
	locale: 'en',
	time_format: 'auto',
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

/**
 * Configured hour format for displayed timestamps.
 *
 * Defaults to `'auto'` before load and for stores that never set it: the
 * locale's own convention, which is what every build rendered before this
 * setting existed.
 */
export function currentTimeFormat(): AppTimeFormat {
	return settings.time_format;
}

/** Replace the active store settings after initial load or a successful PATCH. */
export function setAppSettings(next: AppSettings): void {
	settings = next;
}
