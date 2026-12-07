/**
 * Client-side clip thumbnails.
 *
 * A hidden `<video>` loads the clip through the asset protocol, seeks to the highlight peak (or
 * 35 % in), and the frame is drawn to a 384×216 canvas and encoded as WebP (~10–20 KB).
 *
 * Cache (see DESIGN.md "Thumbnails"):
 *  1. in-memory `Map` of object URLs for this session (bounded, LRU-evicted);
 *  2. IndexedDB `csl-capture-thumbs` in the WebView profile (persists across launches).
 * Keys are `<clip id>:<size_bytes>` so a re-written file never shows a stale frame. Work is
 * de-duplicated and limited to two concurrent decodes so scrolling a large library never
 * stalls the UI or the game. Nothing is generated for clips that are not on screen.
 *
 * Cloud poster: when a frame is freshly decoded, a 640×360 JPEG (≤ 512 KiB) is also handed to
 * the core (`set_clip_thumbnail`), which keeps it next to the library and uploads it with the
 * clip (`POST /v1/clips/{id}/thumbnail`). The UI already decodes clips for the library, so the
 * core needs no video decoder of its own.
 */
import { useEffect, useState } from 'react';
import { api, assetUrl, hasTransport } from './api';
import { MAX_THUMBNAIL_BYTES, type ClipMetadata } from './contracts';
import { peakOffsetSeconds } from './format';

export const THUMB_WIDTH = 384;
export const THUMB_HEIGHT = 216;
/** Poster uploaded with the clip. */
export const POSTER_WIDTH = 640;
export const POSTER_HEIGHT = 360;
const MEMORY_LIMIT = 300;
const CONCURRENCY = 2;
const TIMEOUT_MS = 10_000;
const DB_NAME = 'csl-capture-thumbs';
const STORE = 'thumbs';

const memory = new Map<string, string>();
const inflight = new Map<string, Promise<string | null>>();
const failed = new Set<string>();

export function thumbnailKey(clip: Pick<ClipMetadata, 'id' | 'size_bytes'>): string {
  return `${clip.id}:${clip.size_bytes}`;
}

// ---------------------------------------------------------------- IndexedDB (best effort)

let dbPromise: Promise<IDBDatabase | null> | null = null;

function openDb(): Promise<IDBDatabase | null> {
  if (typeof indexedDB === 'undefined') return Promise.resolve(null);
  dbPromise ??= new Promise((resolve) => {
    try {
      const req = indexedDB.open(DB_NAME, 1);
      req.onupgradeneeded = () => req.result.createObjectStore(STORE);
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => resolve(null);
    } catch {
      resolve(null);
    }
  });
  return dbPromise;
}

async function idbGet(key: string): Promise<Blob | null> {
  const db = await openDb();
  if (!db) return null;
  return new Promise((resolve) => {
    const req = db.transaction(STORE, 'readonly').objectStore(STORE).get(key);
    req.onsuccess = () => resolve(req.result instanceof Blob ? req.result : null);
    req.onerror = () => resolve(null);
  });
}

async function idbPut(key: string, blob: Blob): Promise<void> {
  const db = await openDb();
  if (!db) return;
  await new Promise<void>((resolve) => {
    const tx = db.transaction(STORE, 'readwrite');
    tx.objectStore(STORE).put(blob, key);
    tx.oncomplete = () => resolve();
    tx.onerror = () => resolve();
  });
}

async function idbDeletePrefix(prefix: string): Promise<void> {
  const db = await openDb();
  if (!db) return;
  const range = IDBKeyRange.bound(prefix, `${prefix}￿`);
  db.transaction(STORE, 'readwrite').objectStore(STORE).delete(range);
}

// ---------------------------------------------------------------- decode queue

let running = 0;
const waiting: (() => void)[] = [];

async function withSlot<T>(job: () => Promise<T>): Promise<T> {
  if (running >= CONCURRENCY) await new Promise<void>((r) => waiting.push(r));
  running += 1;
  try {
    return await job();
  } finally {
    running -= 1;
    waiting.shift()?.();
  }
}

function once(target: HTMLVideoElement, event: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const onOk = () => {
      cleanup();
      resolve();
    };
    const onErr = () => {
      cleanup();
      reject(new Error(`video ${event} failed`));
    };
    const cleanup = () => {
      target.removeEventListener(event, onOk);
      target.removeEventListener('error', onErr);
    };
    target.addEventListener(event, onOk, { once: true });
    target.addEventListener('error', onErr, { once: true });
  });
}

function draw(video: HTMLVideoElement, width: number, height: number): HTMLCanvasElement | null {
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const ctx = canvas.getContext('2d');
  if (!ctx || !video.videoWidth) return null;
  // Cover-fit into 16:9.
  const scale = Math.max(width / video.videoWidth, height / video.videoHeight);
  const w = video.videoWidth * scale;
  const h = video.videoHeight * scale;
  ctx.drawImage(video, (width - w) / 2, (height - h) / 2, w, h);
  return canvas;
}

function toBlob(canvas: HTMLCanvasElement, type: string, quality: number): Promise<Blob | null> {
  return new Promise((resolve) => {
    canvas.toBlob(resolve, type, quality);
  });
}

export interface Frame {
  /** Library thumbnail (WebP, 384×216). */
  thumb: Blob;
  /** Cloud poster (JPEG, 640×360), when it fits the size limit. */
  poster: Blob | null;
}

/** Decode one frame of `src` at `atSeconds` into a WebP thumbnail and a JPEG poster. */
export async function captureFrame(src: string, atSeconds: number | null): Promise<Frame | null> {
  const video = document.createElement('video');
  video.muted = true;
  video.preload = 'auto';
  video.crossOrigin = 'anonymous';
  video.playsInline = true;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error('thumbnail timeout')), TIMEOUT_MS);
  });
  try {
    const work = (async () => {
      const loaded = once(video, 'loadeddata');
      video.src = src;
      await loaded;
      const duration = Number.isFinite(video.duration) ? video.duration : 0;
      const t = Math.min(Math.max(0, atSeconds ?? duration * 0.35), Math.max(0, duration - 0.05));
      if (t > 0) {
        const seeked = once(video, 'seeked');
        video.currentTime = t;
        await seeked;
      }
      const small = draw(video, THUMB_WIDTH, THUMB_HEIGHT);
      const thumb = small ? await toBlob(small, 'image/webp', 0.82) : null;
      if (!thumb) return null;
      const large = draw(video, POSTER_WIDTH, POSTER_HEIGHT);
      const poster = large ? await toBlob(large, 'image/jpeg', 0.85) : null;
      return {
        thumb,
        poster: poster && poster.size <= MAX_THUMBNAIL_BYTES ? poster : null,
      };
    })();
    return await Promise.race([work, timeout]);
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
    video.removeAttribute('src');
    video.load();
  }
}

/** F-47 / SEC-209: the backend refuses posters below this size. */
export const MIN_THUMBNAIL_BYTES = 128;

const JFIF_ID = [0x4a, 0x46, 0x49, 0x46, 0x00]; // "JFIF\0"
const EXIF_ID = [0x45, 0x78, 0x69, 0x66, 0x00, 0x00]; // "Exif\0\0"

const startsWith = (b: Uint8Array, at: number, id: number[]): boolean =>
  id.every((v, i) => b[at + i] === v);

/**
 * A poster the backend will accept: `128 B..=MAX_THUMBNAIL_BYTES`, a JPEG SOI followed by a JFIF
 * (APP0) or Exif (APP1) header. The core checks the same thing (`check_thumbnail`); checking here
 * avoids a pointless IPC round trip with half a megabyte of base64.
 */
export function isUploadablePoster(bytes: Uint8Array): boolean {
  if (bytes.length < MIN_THUMBNAIL_BYTES || bytes.length > MAX_THUMBNAIL_BYTES) return false;
  if (bytes[0] !== 0xff || bytes[1] !== 0xd8 || bytes[2] !== 0xff) return false;
  if (bytes[3] === 0xe0) return startsWith(bytes, 6, JFIF_ID);
  if (bytes[3] === 0xe1) return startsWith(bytes, 6, EXIF_ID);
  return false;
}

function toBase64(bytes: Uint8Array): string {
  let binary = '';
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(binary);
}

/** Hand the poster to the core for the cloud upload (best effort; it validates the JPEG). */
async function sendPoster(clip: ClipMetadata, poster: Blob): Promise<void> {
  try {
    const bytes = new Uint8Array(await poster.arrayBuffer());
    if (!isUploadablePoster(bytes)) return;
    await api.setClipThumbnail({ id: clip.id, jpeg_base64: toBase64(bytes) });
  } catch {
    // Not fatal: the clip uploads without a poster and the library thumbnail still works.
  }
}

function remember(key: string, url: string): void {
  memory.set(key, url);
  if (memory.size > MEMORY_LIMIT) {
    const oldest = memory.keys().next().value;
    if (oldest !== undefined) {
      const stale = memory.get(oldest);
      memory.delete(oldest);
      if (stale) URL.revokeObjectURL(stale);
    }
  }
}

/** Object URL of the clip's thumbnail, or `null` if it cannot be produced. */
export function getThumbnail(clip: ClipMetadata): Promise<string | null> {
  const key = thumbnailKey(clip);
  const hit = memory.get(key);
  if (hit) {
    // Refresh LRU position.
    memory.delete(key);
    memory.set(key, hit);
    return Promise.resolve(hit);
  }
  if (!clip.local_path || failed.has(key) || !hasTransport()) return Promise.resolve(null);
  const pending = inflight.get(key);
  if (pending) return pending;

  const localPath = clip.local_path;
  const job = (async () => {
    let blob = await idbGet(key);
    if (!blob) {
      const frame = await withSlot(() =>
        captureFrame(assetUrl(localPath), peakOffsetSeconds(clip)),
      );
      blob = frame?.thumb ?? null;
      if (frame) {
        void idbPut(key, frame.thumb);
        if (frame.poster) void sendPoster(clip, frame.poster);
      }
    }
    if (!blob) {
      failed.add(key);
      return null;
    }
    const url = URL.createObjectURL(blob);
    remember(key, url);
    return url;
  })().finally(() => inflight.delete(key));
  inflight.set(key, job);
  return job;
}

/** Peek without starting work (for synchronous first paint). */
export function peekThumbnail(clip: ClipMetadata): string | null {
  return memory.get(thumbnailKey(clip)) ?? null;
}

export function forgetThumbnail(clip: Pick<ClipMetadata, 'id'>): void {
  for (const [key, url] of memory) {
    if (key.startsWith(`${clip.id}:`)) {
      memory.delete(key);
      URL.revokeObjectURL(url);
    }
  }
  void idbDeletePrefix(`${clip.id}:`);
}

export function useThumbnail(clip: ClipMetadata | null): string | null {
  const key = clip ? thumbnailKey(clip) : null;
  // Result of the last async generation, tagged with the key it belongs to.
  const [loaded, setLoaded] = useState<{ key: string; url: string | null } | null>(null);
  const cached = clip ? peekThumbnail(clip) : null;

  useEffect(() => {
    if (!clip || cached) return;
    let alive = true;
    const k = thumbnailKey(clip);
    void getThumbnail(clip).then((url) => {
      if (alive) setLoaded({ key: k, url });
    });
    return () => {
      alive = false;
    };
  }, [clip, cached]);

  if (cached) return cached;
  return loaded && loaded.key === key ? loaded.url : null;
}
