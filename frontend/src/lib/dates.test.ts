import assert from 'node:assert/strict';
import test from 'node:test';

import {
	dueDateOverrideForComplete,
	formatIsoDate,
	isOverdueDate,
	listSupportedTimezones,
	todayInTimezone
} from './dates.ts';

test('formatIsoDate formats YYYY-MM-DD in UTC without timezone day-shift', () => {
	assert.equal(formatIsoDate('2026-04-15', 'en'), 'Apr 15, 2026');
	assert.equal(formatIsoDate('2026-04-15', 'en', { includeYear: false }), 'Apr 15');
	assert.equal(formatIsoDate('not-a-date', 'en'), 'not-a-date');
});

test('todayInTimezone resolves the calendar day in the target IANA timezone', () => {
	const lateUtcEvening = new Date('2026-12-06T23:30:00Z');
	assert.equal(todayInTimezone('Pacific/Kiritimati', lateUtcEvening), '2026-12-07');
	assert.equal(todayInTimezone('America/Argentina/Buenos_Aires', lateUtcEvening), '2026-12-06');
	assert.equal(todayInTimezone('Pacific/Niue', lateUtcEvening), '2026-12-06');

	const afterUtcMidnight = new Date('2026-12-07T01:30:00Z');
	assert.equal(todayInTimezone('UTC', afterUtcMidnight), '2026-12-07');
	assert.equal(todayInTimezone('America/Argentina/Buenos_Aires', afterUtcMidnight), '2026-12-06');

	// Invalid timezone falls back to UTC cleanly.
	assert.equal(todayInTimezone('Not/A_Zone', afterUtcMidnight), '2026-12-07');
});

test('isOverdueDate marks only strictly earlier valid ISO dates as overdue', () => {
	assert.equal(isOverdueDate('2026-12-05', '2026-12-06'), true);
	assert.equal(isOverdueDate('2026-12-06', '2026-12-06'), false);
	assert.equal(isOverdueDate('2026-12-07', '2026-12-06'), false);
	assert.equal(isOverdueDate(null, '2026-12-06'), false);
	assert.equal(isOverdueDate(undefined, '2026-12-06'), false);
	assert.equal(isOverdueDate('invalid', '2026-12-06'), false);
});

test('listSupportedTimezones includes UTC, Buenos Aires, and any current value', () => {
	const zones = listSupportedTimezones('Custom/Zone');
	assert.ok(zones.includes('UTC'));
	assert.ok(zones.includes('America/Argentina/Buenos_Aires'));
	assert.ok(zones.includes('Custom/Zone'));
});

test('dueDateOverrideForComplete preserves tri-state semantics for draft completion', () => {
	assert.equal(dueDateOverrideForComplete('2026-05-01', '2026-05-01'), undefined);
	assert.equal(dueDateOverrideForComplete('', null), undefined);
	assert.equal(dueDateOverrideForComplete('', undefined), undefined);
	assert.equal(dueDateOverrideForComplete('   ', null), undefined);
	assert.equal(dueDateOverrideForComplete('2026-05-10', null), '2026-05-10');
	assert.equal(dueDateOverrideForComplete('2026-05-15', '2026-05-10'), '2026-05-15');
	assert.equal(dueDateOverrideForComplete('', '2026-05-10'), null);
	assert.equal(dueDateOverrideForComplete('  ', '2026-05-10'), null);
});
