import { describe, expect, it } from 'vitest';
import { MAX_THUMBNAIL_BYTES } from './contracts';
import { isUploadablePoster, MIN_THUMBNAIL_BYTES } from './thumbnails';

function jpeg(header: number[], length: number): Uint8Array {
  const bytes = new Uint8Array(length);
  bytes.set(header.slice(0, length));
  return bytes;
}

// FF D8 FF E0 <len> "JFIF\0" and FF D8 FF E1 <len> "Exif\0\0".
const JFIF = [0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00];
const EXIF = [0xff, 0xd8, 0xff, 0xe1, 0x00, 0x10, 0x45, 0x78, 0x69, 0x66, 0x00, 0x00];
const PNG = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

describe('poster validation (F-47)', () => {
  it('accepts JFIF and Exif JPEGs inside the size limits', () => {
    expect(isUploadablePoster(jpeg(JFIF, MIN_THUMBNAIL_BYTES))).toBe(true);
    expect(isUploadablePoster(jpeg(EXIF, 4096))).toBe(true);
    expect(isUploadablePoster(jpeg(JFIF, MAX_THUMBNAIL_BYTES))).toBe(true);
  });

  it('refuses posters the backend would discard', () => {
    expect(isUploadablePoster(jpeg(JFIF, MIN_THUMBNAIL_BYTES - 1))).toBe(false);
    expect(isUploadablePoster(jpeg(JFIF, MAX_THUMBNAIL_BYTES + 1))).toBe(false);
    expect(isUploadablePoster(jpeg([0xff, 0xd8, 0xff, 0xdb], 1024))).toBe(false);
    expect(isUploadablePoster(jpeg(PNG, 1024))).toBe(false);
    expect(isUploadablePoster(new Uint8Array(0))).toBe(false);
  });
});
