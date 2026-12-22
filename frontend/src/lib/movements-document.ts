import type { MovementSource } from './api/client.ts';

/** The screen that owns the document whose completion wrote this movement. */
export function movementDocumentHref(source: MovementSource): string {
	switch (source.kind) {
		case 'sale':
			return `/operations/sales?id=${encodeURIComponent(source.id)}`;
		case 'purchase':
			return `/operations/purchases?id=${encodeURIComponent(source.id)}`;
		case 'credit_note':
			return `/operations/sales/${encodeURIComponent(source.sale_id)}/credit-note?note=${encodeURIComponent(source.id)}`;
		case 'purchase_return':
			return `/operations/purchases?id=${encodeURIComponent(source.purchase_id)}&return=${encodeURIComponent(source.id)}`;
	}
}
