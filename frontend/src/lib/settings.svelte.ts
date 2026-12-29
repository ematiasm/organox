/**
 * Reactive general store settings (`timezone`, default `locale`, `time_format`,
 * whether sales may complete without stock and the purchase-order supplier
 * fallback), loaded once in `(app)/+layout.ts` and updated when the owner saves
 * in System -> General or Administration -> Sales and stock / Orders.
 */

import type { AppSettings, AppTimeFormat } from './api/client';

let settings = $state<AppSettings>({
	timezone: 'UTC',
	locale: 'en',
	time_format: 'auto',
	allow_out_of_stock_sales: false,
	order_supplier_fallback: 'last_supplier',
	unpaid_sale_price_update_enabled: false,
	unpaid_sale_price_update_timing: 'immediately',
	unpaid_sale_price_update_direction: 'up_only',
	unpaid_sale_price_update_allow_waive: true,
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

/**
 * Whether a sale may complete without enough stock.
 *
 * Defaults to `false` before load, which is the behavior every build had
 * before this setting existed: the POS blocks out-of-stock products.
 */
export function currentAllowOutOfStockSales(): boolean {
	return settings.allow_out_of_stock_sales;
}

/** Replace the active store settings after initial load or a successful PATCH. */
export function setAppSettings(next: AppSettings): void {
	settings = next;
}
