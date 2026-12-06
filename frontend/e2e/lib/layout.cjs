/*
 * Geometric layout assertions for Playwright E2E scripts.
 *
 * Functional checks prove elements exist and respond, not that they line up.
 * These helpers check deterministic bounding-box invariants (shared row top,
 * shared control height, no horizontal overlap, no page overflow) without
 * brittle pixel snapshots.
 */

/**
 * Verify that a horizontal row of controls shares the same top (`y`) and
 * height within tolerance, and that controls do not overlap horizontally.
 *
 * @param {Array<{ name: string, locator: import('playwright').Locator }>} items
 * @param {{ maxDeltaY?: number, maxDeltaHeight?: number }} [options]
 */
async function assertAlignedRow(items, { maxDeltaY = 2, maxDeltaHeight = 2 } = {}) {
	const boxes = [];
	for (const { name, locator } of items) {
		const box = await locator.boundingBox();
		if (!box || box.width <= 0 || box.height <= 0) {
			return {
				ok: false,
				detail: `missing or empty box for ${name}: ${JSON.stringify(box)}`,
				boxes
			};
		}
		boxes.push({ name, ...box });
	}

	const ys = boxes.map((b) => b.y);
	const heights = boxes.map((b) => b.height);
	const deltaY = Math.max(...ys) - Math.min(...ys);
	const deltaHeight = Math.max(...heights) - Math.min(...heights);

	const ordered = [...boxes].sort((a, b) => a.x - b.x);
	let overlap = null;
	for (let i = 1; i < ordered.length; i++) {
		const prev = ordered[i - 1];
		const curr = ordered[i];
		if (prev.x + prev.width > curr.x + 1) {
			overlap = `${prev.name} (right=${(prev.x + prev.width).toFixed(1)}) overlaps ${curr.name} (x=${curr.x.toFixed(1)})`;
			break;
		}
	}

	const ok = deltaY <= maxDeltaY && deltaHeight <= maxDeltaHeight && overlap === null;
	const summary = boxes
		.map((b) => `${b.name}(x=${b.x.toFixed(1)},y=${b.y.toFixed(1)},w=${b.width.toFixed(1)},h=${b.height.toFixed(1)})`)
		.join(' ');
	const detail = ok
		? ''
		: `deltaY=${deltaY.toFixed(1)} deltaH=${deltaHeight.toFixed(1)}${overlap ? ` overlap=${overlap}` : ''} boxes=[${summary}]`;
	return { ok, detail, boxes };
}

/**
 * Verify that the document does not overflow horizontally past the viewport.
 *
 * @param {import('playwright').Page} page
 */
async function assertNoHorizontalOverflow(page) {
	const metrics = await page.evaluate(() => ({
		scrollWidth: document.documentElement.scrollWidth,
		clientWidth: document.documentElement.clientWidth
	}));
	const ok = metrics.scrollWidth <= metrics.clientWidth;
	return {
		ok,
		detail: ok ? '' : `scrollWidth=${metrics.scrollWidth} > clientWidth=${metrics.clientWidth}`
	};
}

module.exports = { assertAlignedRow, assertNoHorizontalOverflow };
