/** Tiny runtime decoders (no dependency). Each decoder throws {@link DecodeError} on mismatch. */

export class DecodeError extends Error {
  constructor(
    public readonly path: string,
    public readonly expected: string,
  ) {
    super(`${path || '$'}: expected ${expected}`);
    this.name = 'DecodeError';
  }
}

export type Decoder<T> = (v: unknown, path?: string) => T;

type Rec = Record<string, unknown>;

function isRec(v: unknown): v is Rec {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

export const str: Decoder<string> = (v, p = '') => {
  if (typeof v !== 'string') throw new DecodeError(p, 'string');
  return v;
};
export const num: Decoder<number> = (v, p = '') => {
  if (typeof v !== 'number' || !Number.isFinite(v)) throw new DecodeError(p, 'number');
  return v;
};
export const bool: Decoder<boolean> = (v, p = '') => {
  if (typeof v !== 'boolean') throw new DecodeError(p, 'boolean');
  return v;
};

export function literal<const T extends string>(...allowed: readonly T[]): Decoder<T> {
  return (v, p = '') => {
    if (typeof v !== 'string' || !(allowed as readonly string[]).includes(v)) {
      throw new DecodeError(p, allowed.map((a) => JSON.stringify(a)).join(' | '));
    }
    return v as T;
  };
}

/** Field that may be absent or `null` (serde `#[serde(default)] Option<T>`). */
export function opt<T>(d: Decoder<T>): Decoder<T | null | undefined> {
  return (v, p = '') => (v === undefined || v === null ? v : d(v, p));
}

/** Field that may be absent (serde `#[serde(default)] Vec<T>`); absent becomes `[]`. */
export function arr<T>(d: Decoder<T>, defaultEmpty = false): Decoder<T[]> {
  return (v, p = '') => {
    if (v === undefined && defaultEmpty) return [];
    if (!Array.isArray(v)) throw new DecodeError(p, 'array');
    return v.map((x: unknown, i) => d(x, `${p}[${i}]`));
  };
}

type Shape<T> = { [K in keyof T]-?: Decoder<T[K]> };

/** Object decoder; unknown extra fields are tolerated (forward compatible). */
export function obj<T>(shape: Shape<T>): Decoder<T> {
  return (v, p = '') => {
    if (!isRec(v)) throw new DecodeError(p, 'object');
    const out: Rec = {};
    for (const key of Object.keys(shape) as (keyof T & string)[]) {
      const d = shape[key] as Decoder<unknown>;
      const r = d(v[key], p ? `${p}.${key}` : key);
      if (r !== undefined) out[key] = r;
    }
    return out as T;
  };
}

/** Internally/adjacently tagged union keyed by `tag` field. */
export function tagged<T extends { [k: string]: unknown }>(
  tag: string,
  variants: { [name: string]: Decoder<T> },
): Decoder<T> {
  return (v, p = '') => {
    if (!isRec(v)) throw new DecodeError(p, 'object');
    const t = v[tag];
    const d = typeof t === 'string' ? variants[t] : undefined;
    if (!d) throw new DecodeError(p ? `${p}.${tag}` : tag, Object.keys(variants).join(' | '));
    return d(v, p);
  };
}

export function page<T>(item: Decoder<T>): Decoder<{ items: T[]; next_cursor?: string | null }> {
  return obj({ items: arr(item), next_cursor: opt(str) });
}
