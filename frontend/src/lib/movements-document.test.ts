import assert from 'node:assert/strict';
import test from 'node:test';

import { movementDocumentHref } from './movements-document.ts';

test('movementDocumentHref routes each originating document to its screen', () => {
	assert.equal(
		movementDocumentHref({ kind: 'sale', id: 'sale-1' }),
		'/operations/sales?id=sale-1'
	);
	assert.equal(
		movementDocumentHref({ kind: 'purchase', id: 'purchase-1' }),
		'/operations/purchases?id=purchase-1'
	);
	assert.equal(
		movementDocumentHref({ kind: 'credit_note', id: 'note-1', sale_id: 'sale-2' }),
		'/operations/sales/sale-2/credit-note?note=note-1'
	);
	assert.equal(
		movementDocumentHref({ kind: 'purchase_return', id: 'return-1', purchase_id: 'purchase-2' }),
		'/operations/purchases?id=purchase-2&return=return-1'
	);
});

test('movementDocumentHref encodes document ids into the query string', () => {
	assert.equal(
		movementDocumentHref({ kind: 'sale', id: 'sale/1?a=b' }),
		'/operations/sales?id=sale%2F1%3Fa%3Db'
	);
	assert.equal(
		movementDocumentHref({ kind: 'credit_note', id: 'note/1', sale_id: 'sale/2' }),
		'/operations/sales/sale%2F2/credit-note?note=note%2F1'
	);
	assert.equal(
		movementDocumentHref({ kind: 'purchase_return', id: 'return/1', purchase_id: 'purchase/2' }),
		'/operations/purchases?id=purchase%2F2&return=return%2F1'
	);
});
