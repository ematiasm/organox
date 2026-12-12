import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
	BUSINESS_LOGO_ACCEPT,
	BUSINESS_LOGO_MAX_DIMENSION,
	fitWithinBox,
	isAcceptedLogoType
} from './business-logo.ts';

describe('fitWithinBox', () => {
	it('scales a large landscape image down to the box', () => {
		assert.deepEqual(fitWithinBox(2048, 1024), { width: 512, height: 256 });
	});

	it('scales a large portrait image down to the box', () => {
		assert.deepEqual(fitWithinBox(800, 1600), { width: 256, height: 512 });
	});

	it('never upscales an image that already fits', () => {
		assert.deepEqual(fitWithinBox(200, 100), { width: 200, height: 100 });
		assert.deepEqual(fitWithinBox(512, 512), { width: 512, height: 512 });
	});

	it('keeps the aspect ratio with integer dimensions at least 1', () => {
		const fitted = fitWithinBox(1023, 767);
		assert.ok(fitted.width <= BUSINESS_LOGO_MAX_DIMENSION);
		assert.ok(fitted.height <= BUSINESS_LOGO_MAX_DIMENSION);
		assert.ok(fitted.width > 0);
		assert.ok(fitted.height > 0);
		assert.ok(Math.abs(fitted.width / fitted.height - 1023 / 767) < 0.01);
	});

	it('caps one-past-the-box and extreme aspects inside 512', () => {
		assert.deepEqual(fitWithinBox(513, 513), { width: 512, height: 512 });
		const tall = fitWithinBox(100, 5000);
		assert.ok(tall.width >= 1 && tall.width <= 512);
		assert.ok(tall.height >= 1 && tall.height <= 512);
	});

	it('guards degenerate dimensions', () => {
		assert.deepEqual(fitWithinBox(0, 0), { width: 1, height: 1 });
		assert.deepEqual(fitWithinBox(-5, 100), { width: 1, height: 1 });
	});
});

describe('BUSINESS_LOGO_ACCEPT', () => {
	it('pins the exact accept list and rejects SVG client-side', () => {
		assert.equal(BUSINESS_LOGO_ACCEPT, 'image/png,image/jpeg,image/webp');
		assert.equal(isAcceptedLogoType('image/svg+xml'), false);
		assert.equal(isAcceptedLogoType('image/png'), true);
	});

	it('offers only the raster types the server accepts', () => {
		assert.ok(BUSINESS_LOGO_ACCEPT.includes('image/png'));
		assert.ok(BUSINESS_LOGO_ACCEPT.includes('image/jpeg'));
		assert.ok(BUSINESS_LOGO_ACCEPT.includes('image/webp'));
		assert.ok(!BUSINESS_LOGO_ACCEPT.includes('svg'));
		assert.ok(!BUSINESS_LOGO_ACCEPT.includes('*'));
	});
});
