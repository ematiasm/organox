/**
 * Client-side helpers for the stored business logo.
 *
 * The image itself lives in the database (`business_profile.logo_data`);
 * this module only owns the path every consumer shares, the in-session
 * change notification between the Business tab and the app shell, and the
 * downscale applied before upload so a camera photo never lands on the
 * server at full size.
 */

/** Endpoint serving/storing the logo (GET any authenticated, PUT/DELETE owner). */
export const BUSINESS_LOGO_PATH = '/api/v1/business-profile/logo';

/** Window event fired after a successful logo upload/remove in this tab. */
export const BUSINESS_LOGO_CHANGED_EVENT = 'organox:business-logo-changed';

/** Largest width/height (px) kept for an uploaded logo. */
export const BUSINESS_LOGO_MAX_DIMENSION = 512;

/** Raster types accepted by the server; the picker offers nothing else. */
export const BUSINESS_LOGO_ACCEPT = 'image/png,image/jpeg,image/webp';

const ACCEPTED_LOGO_TYPES: readonly string[] = ['image/png', 'image/jpeg', 'image/webp'];

/** Whether a picker-claimed type is one the server accepts (magic bytes still rule server-side). */
export function isAcceptedLogoType(type: string): boolean {
	return ACCEPTED_LOGO_TYPES.includes(type);
}

/** Fit `width`×`height` inside a square box without upscaling; degenerate inputs collapse to 1×1. */
export function fitWithinBox(
	width: number,
	height: number,
	maxDimension: number = BUSINESS_LOGO_MAX_DIMENSION
): { width: number; height: number } {
	if (!(width > 0) || !(height > 0) || !(maxDimension > 0)) {
		return { width: 1, height: 1 };
	}
	const scale = Math.min(1, maxDimension / width, maxDimension / height);
	return {
		width: Math.max(1, Math.min(maxDimension, Math.round(width * scale))),
		height: Math.max(1, Math.min(maxDimension, Math.round(height * scale)))
	};
}

/**
 * Downscale an image blob to at most `BUSINESS_LOGO_MAX_DIMENSION` px per
 * side. An already-fitting raster image is returned untouched (no needless
 * re-encode); anything undecodable also passes through so the server's
 * magic-byte validation stays the single authority on rejection.
 */
export async function downscaleLogo(file: Blob): Promise<Blob> {
	let bitmap: ImageBitmap;
	try {
		bitmap = await createImageBitmap(file);
	} catch {
		return file;
	}
	try {
		const fitted = fitWithinBox(bitmap.width, bitmap.height);
		if (fitted.width === bitmap.width && fitted.height === bitmap.height && isAcceptedLogoType(file.type)) {
			return file;
		}
		const canvas = document.createElement('canvas');
		canvas.width = fitted.width;
		canvas.height = fitted.height;
		const context = canvas.getContext('2d');
		if (!context) return file;
		context.drawImage(bitmap, 0, 0, fitted.width, fitted.height);
		const outputType = file.type === 'image/jpeg' ? 'image/jpeg' : 'image/png';
		const blob = await new Promise<Blob | null>((resolve) =>
			canvas.toBlob(resolve, outputType, 0.92)
		);
		return blob ?? file;
	} finally {
		bitmap.close();
	}
}

/** Tell the app shell (same window) to re-read the logo after an upload/remove here. */
export function notifyBusinessLogoChanged(): void {
	window.dispatchEvent(new Event(BUSINESS_LOGO_CHANGED_EVENT));
}
