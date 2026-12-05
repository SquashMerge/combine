import { ImageRefusedError, MAX_IMAGE_PASTE_PIXELS } from '../../model/imagePaste';

/**
 * Re-encodes an image the webview can decode (such as a TIFF screenshot) as PNG. One over
 * `MAX_IMAGE_PASTE_PIXELS` is refused, with an `ImageRefusedError`, before a canvas is made.
 */
export async function convertToPng(blob: Blob): Promise<Blob> {
  const bitmap = await createImageBitmap(blob);
  try {
    const { width, height } = bitmap;
    if (width * height > MAX_IMAGE_PASTE_PIXELS) {
      throw new ImageRefusedError(
        `Can't paste this image: it's ${width} × ${height} pixels; the limit is ${MAX_IMAGE_PASTE_PIXELS / 1_000_000} megapixels.`,
      );
    }
    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    const context = canvas.getContext('2d');
    if (!context) throw new Error('no 2d canvas context');
    context.drawImage(bitmap, 0, 0);
    return await new Promise<Blob>((resolve, reject) => {
      canvas.toBlob((png) => (png ? resolve(png) : reject(new Error('PNG encoding failed'))), 'image/png');
    });
  } finally {
    bitmap.close();
  }
}
