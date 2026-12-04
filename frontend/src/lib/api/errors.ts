import { t, tp } from '$lib/i18n/index.svelte.ts';
import { ApiError } from './client';

/**
 * The one place a failed request becomes text a human reads.
 *
 * `problem.detail` wins whenever the server sent one: it is the only party that
 * knows why a write was refused, and v1 ships those strings in English by
 * design (S10 of the feature document). Everything else — a dropped connection,
 * a bare status with no body — comes from the catalog.
 *
 * `client.ts` stays free of the i18n facade on purpose: the fetch layer must not
 * depend on a reactive module to build an error it also logs.
 */
export function describeError(error: unknown): string {
	if (!(error instanceof ApiError)) return t('errors.network');
	if (error.problem?.detail) return error.problem.detail;

	if (error.isRateLimited) {
		return error.retryAfter !== null
			? tp('errors.rateLimitedWithWait', error.retryAfter)
			: t('errors.rateLimited');
	}
	if (error.status === 401) return t('errors.unauthorized');
	if (error.status === 403) return t('errors.forbidden');
	if (error.status === 404) return t('errors.notFound');
	if (error.status >= 500) return t('errors.server');
	return t('errors.request');
}
